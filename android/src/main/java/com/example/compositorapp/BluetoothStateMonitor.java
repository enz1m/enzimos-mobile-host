package com.example.compositorapp;

import android.bluetooth.BluetoothAdapter;
import android.bluetooth.BluetoothDevice;
import android.bluetooth.BluetoothManager;
import android.bluetooth.BluetoothProfile;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.os.Build;
import android.util.Log;

import java.util.Set;

/**
 * Bluetooth state monitor that notifies Rust code when Bluetooth state changes.
 * 
 * Uses BroadcastReceiver for:
 * - Bluetooth on/off state changes
 * - Device connection state changes
 * - Bonded device changes
 */
public class BluetoothStateMonitor {
    private static final String TAG = "BluetoothStateMonitor";
    
    private static BluetoothStateMonitor instance;
    private Context context;
    private BluetoothManager bluetoothManager;
    private BluetoothAdapter bluetoothAdapter;
    private BroadcastReceiver bluetoothReceiver;
    private boolean isRegistered = false;
    
    // Native method to notify Rust of Bluetooth state changes
    private static native void onBluetoothStateChanged(
        boolean enabled, 
        boolean connected, 
        String deviceName,
        int connectedDeviceCount
    );
    
    private BluetoothStateMonitor(Context context) {
        this.context = context.getApplicationContext();
        this.bluetoothManager = (BluetoothManager) this.context.getSystemService(Context.BLUETOOTH_SERVICE);
        if (bluetoothManager != null) {
            this.bluetoothAdapter = bluetoothManager.getAdapter();
        }
        
        Log.i(TAG, "BluetoothStateMonitor initialized, adapter=" + (bluetoothAdapter != null));
    }
    
    public static synchronized BluetoothStateMonitor getInstance(Context context) {
        if (instance == null) {
            instance = new BluetoothStateMonitor(context);
        }
        return instance;
    }
    
    /**
     * Start monitoring Bluetooth state changes.
     */
    public void startMonitoring() {
        if (isRegistered) {
            Log.w(TAG, "Already monitoring, skipping registration");
            return;
        }
        
        Log.i(TAG, "Starting Bluetooth monitoring...");
        
        registerBluetoothReceiver();
        isRegistered = true;
        
        // Send initial state
        sendCurrentState();
        
        Log.i(TAG, "Bluetooth monitoring started");
    }
    
    /**
     * Stop monitoring Bluetooth state changes.
     */
    public void stopMonitoring() {
        if (!isRegistered) {
            return;
        }
        
        Log.i(TAG, "Stopping Bluetooth monitoring...");
        
        if (bluetoothReceiver != null) {
            try {
                context.unregisterReceiver(bluetoothReceiver);
            } catch (Exception e) {
                Log.w(TAG, "Error unregistering receiver: " + e.getMessage());
            }
        }
        
        isRegistered = false;
        Log.i(TAG, "Bluetooth monitoring stopped");
    }
    
    private void registerBluetoothReceiver() {
        bluetoothReceiver = new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                String action = intent.getAction();
                Log.d(TAG, "Received broadcast: " + action);
                
                if (BluetoothAdapter.ACTION_STATE_CHANGED.equals(action)) {
                    int state = intent.getIntExtra(BluetoothAdapter.EXTRA_STATE, BluetoothAdapter.ERROR);
                    Log.i(TAG, "Bluetooth state changed: " + stateToString(state));
                    sendCurrentState();
                } else if (BluetoothDevice.ACTION_ACL_CONNECTED.equals(action)) {
                    BluetoothDevice device = intent.getParcelableExtra(BluetoothDevice.EXTRA_DEVICE);
                    Log.i(TAG, "Device connected: " + getDeviceName(device));
                    sendCurrentState();
                } else if (BluetoothDevice.ACTION_ACL_DISCONNECTED.equals(action)) {
                    BluetoothDevice device = intent.getParcelableExtra(BluetoothDevice.EXTRA_DEVICE);
                    Log.i(TAG, "Device disconnected: " + getDeviceName(device));
                    sendCurrentState();
                } else if (BluetoothDevice.ACTION_BOND_STATE_CHANGED.equals(action)) {
                    Log.i(TAG, "Bond state changed");
                    sendCurrentState();
                }
            }
        };
        
        IntentFilter filter = new IntentFilter();
        filter.addAction(BluetoothAdapter.ACTION_STATE_CHANGED);
        filter.addAction(BluetoothDevice.ACTION_ACL_CONNECTED);
        filter.addAction(BluetoothDevice.ACTION_ACL_DISCONNECTED);
        filter.addAction(BluetoothDevice.ACTION_BOND_STATE_CHANGED);
        filter.addAction(BluetoothAdapter.ACTION_CONNECTION_STATE_CHANGED);
        
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            context.registerReceiver(bluetoothReceiver, filter, Context.RECEIVER_NOT_EXPORTED);
        } else {
            context.registerReceiver(bluetoothReceiver, filter);
        }
        
        Log.d(TAG, "Registered Bluetooth receiver");
    }
    
    /**
     * Get current Bluetooth state and notify Rust.
     */
    public void sendCurrentState() {
        boolean enabled = false;
        boolean connected = false;
        String deviceName = null;
        int connectedCount = 0;
        
        try {
            if (bluetoothAdapter != null) {
                enabled = bluetoothAdapter.isEnabled();
                
                if (enabled) {
                    // Get connected devices
                    // Check common profiles for connected devices
                    connectedCount = getConnectedDeviceCount();
                    connected = connectedCount > 0;
                    
                    if (connected) {
                        deviceName = getConnectedDeviceName();
                    }
                }
            }
        } catch (SecurityException e) {
            Log.w(TAG, "Permission denied getting Bluetooth state: " + e.getMessage());
        } catch (Exception e) {
            Log.e(TAG, "Error getting Bluetooth state: " + e.getMessage());
        }
        
        Log.i(TAG, String.format("Bluetooth state: enabled=%b, connected=%b, device=%s, count=%d", 
                                  enabled, connected, deviceName, connectedCount));
        
        // Notify Rust
        try {
            onBluetoothStateChanged(enabled, connected, deviceName != null ? deviceName : "", connectedCount);
        } catch (UnsatisfiedLinkError e) {
            Log.e(TAG, "Native method not linked: " + e.getMessage());
        }
    }
    
    /**
     * Get count of connected Bluetooth devices using root if needed.
     */
    private int getConnectedDeviceCount() {
        int count = 0;
        
        try {
            // Try to get connected devices via BluetoothManager
            // This checks profiles like A2DP, Headset, etc.
            if (bluetoothManager != null) {
                // Check A2DP profile (audio)
                count += bluetoothManager.getConnectedDevices(BluetoothProfile.A2DP).size();
                // Check Headset profile
                count += bluetoothManager.getConnectedDevices(BluetoothProfile.HEADSET).size();
                // Check GATT profile (BLE)
                count += bluetoothManager.getConnectedDevices(BluetoothProfile.GATT).size();
            }
        } catch (SecurityException e) {
            Log.w(TAG, "Permission denied, trying root method: " + e.getMessage());
            count = getConnectedDeviceCountViaRoot();
        } catch (Exception e) {
            Log.w(TAG, "Error getting connected devices: " + e.getMessage());
        }
        
        return count;
    }
    
    /**
     * Get connected device count via root dumpsys.
     */
    private int getConnectedDeviceCountViaRoot() {
        try {
            String output = tryCommand("su -c \"dumpsys bluetooth_manager | grep -c 'state: connected'\"");
            if (output != null && !output.isEmpty()) {
                return Integer.parseInt(output.trim());
            }
        } catch (Exception e) {
            Log.w(TAG, "Failed to get connected count via root: " + e.getMessage());
        }
        return 0;
    }
    
    /**
     * Get name of a connected device.
     */
    private String getConnectedDeviceName() {
        try {
            // Try via BluetoothManager first
            if (bluetoothManager != null) {
                // Check A2DP (most common for audio devices)
                for (BluetoothDevice device : bluetoothManager.getConnectedDevices(BluetoothProfile.A2DP)) {
                    String name = getDeviceName(device);
                    if (name != null && !name.isEmpty()) {
                        return name;
                    }
                }
                // Check Headset
                for (BluetoothDevice device : bluetoothManager.getConnectedDevices(BluetoothProfile.HEADSET)) {
                    String name = getDeviceName(device);
                    if (name != null && !name.isEmpty()) {
                        return name;
                    }
                }
            }
        } catch (SecurityException e) {
            Log.w(TAG, "Permission denied, trying root method");
            return getConnectedDeviceNameViaRoot();
        } catch (Exception e) {
            Log.w(TAG, "Error getting connected device name: " + e.getMessage());
        }
        
        return getConnectedDeviceNameViaRoot();
    }
    
    /**
     * Get connected device name via root dumpsys.
     */
    private String getConnectedDeviceNameViaRoot() {
        try {
            String output = tryCommand("su -c \"dumpsys bluetooth_manager | grep -A5 'state: connected' | grep 'name:' | head -1\"");
            if (output != null && output.contains("name:")) {
                return output.substring(output.indexOf("name:") + 5).trim();
            }
        } catch (Exception e) {
            Log.w(TAG, "Failed to get device name via root: " + e.getMessage());
        }
        return null;
    }
    
    private String getDeviceName(BluetoothDevice device) {
        if (device == null) return null;
        try {
            String name = device.getName();
            if (name != null && !name.isEmpty()) {
                return name;
            }
            // Fall back to address if name is not available
            return device.getAddress();
        } catch (SecurityException e) {
            return null;
        }
    }
    
    private String tryCommand(String command) {
        try {
            Process process = Runtime.getRuntime().exec(new String[]{"sh", "-c", command});
            java.io.BufferedReader reader = new java.io.BufferedReader(
                new java.io.InputStreamReader(process.getInputStream()));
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
    
    private String stateToString(int state) {
        switch (state) {
            case BluetoothAdapter.STATE_OFF: return "OFF";
            case BluetoothAdapter.STATE_TURNING_ON: return "TURNING_ON";
            case BluetoothAdapter.STATE_ON: return "ON";
            case BluetoothAdapter.STATE_TURNING_OFF: return "TURNING_OFF";
            default: return "UNKNOWN(" + state + ")";
        }
    }
}
