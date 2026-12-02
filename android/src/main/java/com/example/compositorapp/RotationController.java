package com.example.compositorapp;

import android.content.ContentResolver;
import android.content.Context;
import android.database.ContentObserver;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.util.Log;

/**
 * Controls and monitors auto-rotate setting.
 * 
 * Uses Settings.System.ACCELEROMETER_ROTATION to read/write the setting
 * and ContentObserver to monitor changes.
 */
public class RotationController {
    private static final String TAG = "RotationController";
    
    private static RotationController instance;
    
    private final Context context;
    private final ContentResolver contentResolver;
    private final Handler mainHandler;
    private boolean isMonitoring = false;
    private boolean currentState = false;
    
    private final ContentObserver rotationObserver = new ContentObserver(new Handler(Looper.getMainLooper())) {
        @Override
        public void onChange(boolean selfChange) {
            boolean enabled = isAutoRotateEnabled();
            if (enabled != currentState) {
                currentState = enabled;
                Log.i(TAG, "Auto-rotate changed: " + (enabled ? "ON" : "OFF"));
                onRotationStateChanged(enabled);
            }
        }
    };
    
    private RotationController(Context context) {
        this.context = context.getApplicationContext();
        this.contentResolver = context.getContentResolver();
        this.mainHandler = new Handler(Looper.getMainLooper());
    }
    
    public static synchronized RotationController getInstance(Context context) {
        if (instance == null) {
            instance = new RotationController(context);
        }
        return instance;
    }
    
    /**
     * Check if auto-rotate is currently enabled.
     */
    public boolean isAutoRotateEnabled() {
        try {
            int rotation = Settings.System.getInt(contentResolver, 
                    Settings.System.ACCELEROMETER_ROTATION, 0);
            return rotation == 1;
        } catch (Exception e) {
            Log.e(TAG, "Failed to read auto-rotate setting: " + e.getMessage());
            return false;
        }
    }
    
    /**
     * Start monitoring rotation setting changes.
     */
    public void startMonitoring() {
        if (isMonitoring) {
            return;
        }
        
        Log.i(TAG, "Starting rotation monitoring");
        contentResolver.registerContentObserver(
                Settings.System.getUriFor(Settings.System.ACCELEROMETER_ROTATION),
                false,
                rotationObserver
        );
        isMonitoring = true;
        
        // Send initial state
        sendCurrentState();
    }
    
    /**
     * Stop monitoring rotation setting changes.
     */
    public void stopMonitoring() {
        if (!isMonitoring) {
            return;
        }
        
        Log.i(TAG, "Stopping rotation monitoring");
        contentResolver.unregisterContentObserver(rotationObserver);
        isMonitoring = false;
    }
    
    /**
     * Send current rotation state to native code.
     */
    public void sendCurrentState() {
        mainHandler.post(() -> {
            currentState = isAutoRotateEnabled();
            Log.i(TAG, "Sending rotation state: " + (currentState ? "ON" : "OFF"));
            onRotationStateChanged(currentState);
        });
    }
    
    /**
     * Toggle auto-rotate on or off.
     * Requires WRITE_SETTINGS permission or root access.
     */
    public boolean setEnabled(boolean enabled) {
        Log.i(TAG, "Setting auto-rotate: " + (enabled ? "ON" : "OFF"));
        
        // Try using Settings API first (requires WRITE_SETTINGS permission)
        try {
            boolean success = Settings.System.putInt(contentResolver, 
                    Settings.System.ACCELEROMETER_ROTATION, 
                    enabled ? 1 : 0);
            if (success) {
                Log.i(TAG, "Auto-rotate set via Settings API");
                return true;
            }
        } catch (SecurityException e) {
            Log.w(TAG, "No WRITE_SETTINGS permission, trying root...");
        } catch (Exception e) {
            Log.e(TAG, "Settings API failed: " + e.getMessage());
        }
        
        // Fallback to root
        try {
            String value = enabled ? "1" : "0";
            Process process = Runtime.getRuntime().exec(new String[] {
                    "su", "-c", "settings put system accelerometer_rotation " + value
            });
            int exitCode = process.waitFor();
            if (exitCode == 0) {
                Log.i(TAG, "Auto-rotate set via root");
                return true;
            } else {
                Log.e(TAG, "Root command failed with exit code: " + exitCode);
            }
        } catch (Exception e) {
            Log.e(TAG, "Root fallback failed: " + e.getMessage());
        }
        
        return false;
    }
    
    /**
     * Static method to toggle rotation from native code.
     */
    public static boolean toggleRotation(boolean enabled) {
        if (instance == null) {
            Log.e(TAG, "RotationController not initialized");
            return false;
        }
        return instance.setEnabled(enabled);
    }
    
    /**
     * Native callback method - implemented in Rust.
     * Called when rotation setting changes.
     * 
     * @param enabled Whether auto-rotate is currently enabled
     */
    private native void onRotationStateChanged(boolean enabled);
}
