package com.example.compositorapp;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.NetworkRequest;
import android.net.wifi.WifiInfo;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.util.Log;

import java.io.BufferedReader;
import java.io.InputStreamReader;

/**
 * WiFi state monitor that notifies Rust code when WiFi state changes.
 * 
 * Uses both BroadcastReceiver (for WiFi on/off) and NetworkCallback
 * (for connection state changes on modern Android).
 * 
 * When connected but SSID is unavailable (due to location permission),
 * falls back to using root commands to get the SSID.
 */
public class WifiStateMonitor {
    private static final String TAG = "WifiStateMonitor";
    
    // Load native library
    static {
        try {
            System.loadLibrary("compositor");
            Log.i(TAG, "Native library loaded successfully");
        } catch (UnsatisfiedLinkError e) {
            Log.e(TAG, "Failed to load native library: " + e.getMessage());
        }
    }
    
    private static WifiStateMonitor instance;
    private Context context;
    private WifiManager wifiManager;
    private ConnectivityManager connectivityManager;
    private BroadcastReceiver wifiStateReceiver;
    private ConnectivityManager.NetworkCallback networkCallback;
    private boolean isRegistered = false;
    
    // Native method to notify Rust of WiFi state changes
    private static native void onWifiStateChanged(boolean enabled, boolean connected, String ssid, int rssi);
    
    private WifiStateMonitor(Context context) {
        this.context = context.getApplicationContext();
        this.wifiManager = (WifiManager) this.context.getSystemService(Context.WIFI_SERVICE);
        this.connectivityManager = (ConnectivityManager) this.context.getSystemService(Context.CONNECTIVITY_SERVICE);
        
        Log.i(TAG, "WifiStateMonitor initialized");
    }
    
    public static synchronized WifiStateMonitor getInstance(Context context) {
        if (instance == null) {
            instance = new WifiStateMonitor(context);
        }
        return instance;
    }
    
    /**
     * Start monitoring WiFi state changes.
     * Registers both BroadcastReceiver and NetworkCallback.
     */
    public void startMonitoring() {
        if (isRegistered) {
            Log.w(TAG, "Already monitoring, skipping registration");
            return;
        }
        
        Log.i(TAG, "Starting WiFi monitoring...");
        
        // Register BroadcastReceiver for WiFi state (on/off)
        registerWifiStateReceiver();
        
        // Register NetworkCallback for connection state changes
        registerNetworkCallback();
        
        isRegistered = true;
        
        // Send initial state
        sendCurrentState();
        
        Log.i(TAG, "WiFi monitoring started");
    }
    
    /**
     * Stop monitoring WiFi state changes.
     */
    public void stopMonitoring() {
        if (!isRegistered) {
            return;
        }
        
        Log.i(TAG, "Stopping WiFi monitoring...");
        
        if (wifiStateReceiver != null) {
            try {
                context.unregisterReceiver(wifiStateReceiver);
            } catch (Exception e) {
                Log.w(TAG, "Error unregistering receiver: " + e.getMessage());
            }
        }
        
        if (networkCallback != null && connectivityManager != null) {
            try {
                connectivityManager.unregisterNetworkCallback(networkCallback);
            } catch (Exception e) {
                Log.w(TAG, "Error unregistering network callback: " + e.getMessage());
            }
        }
        
        isRegistered = false;
        Log.i(TAG, "WiFi monitoring stopped");
    }
    
    private void registerWifiStateReceiver() {
        wifiStateReceiver = new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                String action = intent.getAction();
                Log.d(TAG, "Received broadcast: " + action);
                
                if (WifiManager.WIFI_STATE_CHANGED_ACTION.equals(action)) {
                    int wifiState = intent.getIntExtra(WifiManager.EXTRA_WIFI_STATE, WifiManager.WIFI_STATE_UNKNOWN);
                    Log.i(TAG, "WiFi state changed: " + wifiStateToString(wifiState));
                    sendCurrentState();
                }
            }
        };
        
        IntentFilter filter = new IntentFilter();
        filter.addAction(WifiManager.WIFI_STATE_CHANGED_ACTION);
        
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            context.registerReceiver(wifiStateReceiver, filter, Context.RECEIVER_NOT_EXPORTED);
        } else {
            context.registerReceiver(wifiStateReceiver, filter);
        }
        
        Log.d(TAG, "Registered WiFi state receiver");
    }
    
    private void registerNetworkCallback() {
        networkCallback = new ConnectivityManager.NetworkCallback() {
            @Override
            public void onAvailable(Network network) {
                Log.i(TAG, "Network available");
                sendCurrentState();
            }
            
            @Override
            public void onLost(Network network) {
                Log.i(TAG, "Network lost");
                sendCurrentState();
            }
            
            @Override
            public void onCapabilitiesChanged(Network network, NetworkCapabilities capabilities) {
                Log.d(TAG, "Network capabilities changed");
                sendCurrentState();
            }
        };
        
        NetworkRequest.Builder builder = new NetworkRequest.Builder();
        builder.addTransportType(NetworkCapabilities.TRANSPORT_WIFI);
        
        try {
            connectivityManager.registerNetworkCallback(builder.build(), networkCallback);
            Log.d(TAG, "Registered network callback");
        } catch (Exception e) {
            Log.e(TAG, "Failed to register network callback: " + e.getMessage());
        }
    }
    
    /**
     * Get current WiFi state and notify Rust.
     */
    public void sendCurrentState() {
        boolean enabled = false;
        boolean connected = false;
        String ssid = null;
        int rssi = -127;
        
        try {
            if (wifiManager != null) {
                enabled = wifiManager.isWifiEnabled();
                
                if (enabled) {
                    // Check if actually connected via ConnectivityManager (more reliable)
                    Network activeNetwork = connectivityManager.getActiveNetwork();
                    if (activeNetwork != null) {
                        NetworkCapabilities caps = connectivityManager.getNetworkCapabilities(activeNetwork);
                        if (caps != null && caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)) {
                            connected = true;
                        }
                    }
                    
                    // Get WiFi info for SSID and RSSI
                    WifiInfo wifiInfo = wifiManager.getConnectionInfo();
                    if (wifiInfo != null) {
                        rssi = wifiInfo.getRssi();
                        
                        // Check network ID - if -1, not connected
                        int networkId = wifiInfo.getNetworkId();
                        if (networkId != -1) {
                            connected = true;
                        }
                        
                        ssid = wifiInfo.getSSID();
                        
                        // Clean up SSID
                        if (ssid != null) {
                            ssid = ssid.replace("\"", "");
                            if (ssid.equals("<unknown ssid>") || ssid.isEmpty()) {
                                // SSID unavailable due to location permission
                                // If we're connected, try to get it via root
                                if (connected) {
                                    Log.i(TAG, "SSID unavailable via API, trying root method...");
                                    ssid = getSsidViaRoot();
                                } else {
                                    ssid = null;
                                }
                            }
                        }
                    }
                }
            }
        } catch (Exception e) {
            Log.e(TAG, "Error getting WiFi state: " + e.getMessage());
        }
        
        Log.i(TAG, String.format("WiFi state: enabled=%b, connected=%b, ssid=%s, rssi=%d", 
                                  enabled, connected, ssid, rssi));
        
        // Notify Rust
        try {
            onWifiStateChanged(enabled, connected, ssid != null ? ssid : "", rssi);
        } catch (UnsatisfiedLinkError e) {
            Log.e(TAG, "Native method not linked: " + e.getMessage());
        }
    }
    
    /**
     * Get SSID using root access when Android API returns <unknown ssid>.
     * This bypasses the location permission requirement.
     */
    private String getSsidViaRoot() {
        // Try dumpsys wifi first
        String ssid = tryCommand("su -c \"dumpsys wifi | grep 'mWifiInfo' | head -1\"");
        if (ssid != null) {
            ssid = parseSsidFromDumpsys(ssid);
            if (ssid != null) {
                Log.i(TAG, "Got SSID via dumpsys: " + ssid);
                return ssid;
            }
        }
        
        // Try iw command
        ssid = tryCommand("su -c \"iw dev wlan0 link 2>/dev/null | grep SSID\"");
        if (ssid != null && ssid.contains("SSID:")) {
            ssid = ssid.substring(ssid.indexOf("SSID:") + 5).trim();
            if (!ssid.isEmpty()) {
                Log.i(TAG, "Got SSID via iw: " + ssid);
                return ssid;
            }
        }
        
        Log.w(TAG, "Could not get SSID via root");
        return null;
    }
    
    private String parseSsidFromDumpsys(String output) {
        // Look for SSID: "NetworkName" pattern
        int ssidIdx = output.indexOf("SSID:");
        if (ssidIdx == -1) {
            ssidIdx = output.indexOf("SSID\"");
        }
        if (ssidIdx == -1) return null;
        
        String afterSsid = output.substring(ssidIdx + 5);
        
        // Find quoted string
        int quoteStart = afterSsid.indexOf('"');
        if (quoteStart != -1) {
            int quoteEnd = afterSsid.indexOf('"', quoteStart + 1);
            if (quoteEnd != -1) {
                String ssid = afterSsid.substring(quoteStart + 1, quoteEnd);
                if (!ssid.isEmpty() && !ssid.equals("<unknown ssid>")) {
                    return ssid;
                }
            }
        }
        
        // Try without quotes - take until comma or space
        String cleaned = afterSsid.trim();
        int endIdx = Math.min(
            cleaned.indexOf(',') != -1 ? cleaned.indexOf(',') : cleaned.length(),
            cleaned.indexOf(' ') != -1 ? cleaned.indexOf(' ') : cleaned.length()
        );
        String ssid = cleaned.substring(0, endIdx).replace("\"", "").trim();
        if (!ssid.isEmpty() && !ssid.equals("<unknown ssid>")) {
            return ssid;
        }
        
        return null;
    }
    
    private String tryCommand(String command) {
        try {
            Process process = Runtime.getRuntime().exec(new String[]{"sh", "-c", command});
            BufferedReader reader = new BufferedReader(new InputStreamReader(process.getInputStream()));
            StringBuilder output = new StringBuilder();
            String line;
            while ((line = reader.readLine()) != null) {
                output.append(line);
            }
            process.waitFor();
            String result = output.toString().trim();
            return result.isEmpty() ? null : result;
        } catch (Exception e) {
            Log.w(TAG, "Command failed: " + e.getMessage());
            return null;
        }
    }
    
    /**
     * Force a refresh of WiFi state.
     * Call this after toggling WiFi to get updated state.
     */
    public void refresh() {
        sendCurrentState();
    }
    
    private String wifiStateToString(int state) {
        switch (state) {
            case WifiManager.WIFI_STATE_DISABLED: return "DISABLED";
            case WifiManager.WIFI_STATE_DISABLING: return "DISABLING";
            case WifiManager.WIFI_STATE_ENABLED: return "ENABLED";
            case WifiManager.WIFI_STATE_ENABLING: return "ENABLING";
            case WifiManager.WIFI_STATE_UNKNOWN: return "UNKNOWN";
            default: return "UNKNOWN(" + state + ")";
        }
    }
}
