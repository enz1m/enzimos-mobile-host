package com.example.compositorapp;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.util.Log;

/**
 * Controls and monitors airplane mode setting.
 * 
 * Uses Settings.Global.AIRPLANE_MODE_ON to read the setting
 * and BroadcastReceiver to monitor changes.
 */
public class AirplaneModeController {
    private static final String TAG = "AirplaneModeController";
    
    private static AirplaneModeController instance;
    
    private final Context context;
    private final Handler mainHandler;
    private boolean isMonitoring = false;
    private boolean currentState = false;
    
    private final BroadcastReceiver airplaneModeReceiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            if (Intent.ACTION_AIRPLANE_MODE_CHANGED.equals(intent.getAction())) {
                boolean enabled = intent.getBooleanExtra("state", false);
                if (enabled != currentState) {
                    currentState = enabled;
                    Log.i(TAG, "Airplane mode changed: " + (enabled ? "ON" : "OFF"));
                    onAirplaneModeStateChanged(enabled);
                }
            }
        }
    };
    
    private AirplaneModeController(Context context) {
        this.context = context.getApplicationContext();
        this.mainHandler = new Handler(Looper.getMainLooper());
    }
    
    public static synchronized AirplaneModeController getInstance(Context context) {
        if (instance == null) {
            instance = new AirplaneModeController(context);
        }
        return instance;
    }
    
    /**
     * Check if airplane mode is currently enabled.
     */
    public boolean isAirplaneModeEnabled() {
        try {
            int mode = Settings.Global.getInt(context.getContentResolver(), 
                    Settings.Global.AIRPLANE_MODE_ON, 0);
            return mode == 1;
        } catch (Exception e) {
            Log.e(TAG, "Failed to read airplane mode setting: " + e.getMessage());
            return false;
        }
    }
    
    /**
     * Start monitoring airplane mode changes.
     */
    public void startMonitoring() {
        if (isMonitoring) {
            return;
        }
        
        Log.i(TAG, "Starting airplane mode monitoring");
        IntentFilter filter = new IntentFilter(Intent.ACTION_AIRPLANE_MODE_CHANGED);
        context.registerReceiver(airplaneModeReceiver, filter);
        isMonitoring = true;
        
        // Send initial state
        sendCurrentState();
    }
    
    /**
     * Stop monitoring airplane mode changes.
     */
    public void stopMonitoring() {
        if (!isMonitoring) {
            return;
        }
        
        Log.i(TAG, "Stopping airplane mode monitoring");
        try {
            context.unregisterReceiver(airplaneModeReceiver);
        } catch (Exception e) {
            Log.w(TAG, "Error unregistering receiver: " + e.getMessage());
        }
        isMonitoring = false;
    }
    
    /**
     * Send current airplane mode state to native code.
     */
    public void sendCurrentState() {
        mainHandler.post(() -> {
            currentState = isAirplaneModeEnabled();
            Log.i(TAG, "Sending airplane mode state: " + (currentState ? "ON" : "OFF"));
            onAirplaneModeStateChanged(currentState);
        });
    }
    
    /**
     * Toggle airplane mode on or off.
     * Requires root access on modern Android versions.
     */
    public boolean setEnabled(boolean enabled) {
        Log.i(TAG, "Setting airplane mode: " + (enabled ? "ON" : "OFF"));
        
        // Airplane mode requires root on Android 4.2+
        try {
            String value = enabled ? "1" : "0";
            
            // Set the setting
            Process process = Runtime.getRuntime().exec(new String[] {
                    "su", "-c", "settings put global airplane_mode_on " + value
            });
            int exitCode = process.waitFor();
            
            if (exitCode != 0) {
                Log.e(TAG, "Failed to set airplane_mode_on setting");
                return false;
            }
            
            // Broadcast the change so system reacts to it
            String broadcastCmd = "am broadcast -a android.intent.action.AIRPLANE_MODE --ez state " + enabled;
            process = Runtime.getRuntime().exec(new String[] {
                    "su", "-c", broadcastCmd
            });
            exitCode = process.waitFor();
            
            if (exitCode == 0) {
                Log.i(TAG, "Airplane mode set via root");
                return true;
            } else {
                Log.e(TAG, "Failed to broadcast airplane mode change");
                return false;
            }
        } catch (Exception e) {
            Log.e(TAG, "Root command failed: " + e.getMessage());
            return false;
        }
    }
    
    /**
     * Static method to toggle airplane mode from native code.
     */
    public static boolean toggleAirplaneMode(boolean enabled) {
        if (instance == null) {
            Log.e(TAG, "AirplaneModeController not initialized");
            return false;
        }
        return instance.setEnabled(enabled);
    }
    
    /**
     * Native callback method - implemented in Rust.
     * Called when airplane mode changes.
     * 
     * @param enabled Whether airplane mode is currently enabled
     */
    private native void onAirplaneModeStateChanged(boolean enabled);
}
