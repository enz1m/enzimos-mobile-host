package com.example.compositorapp;

import android.content.ContentResolver;
import android.content.Context;
import android.database.ContentObserver;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.util.Log;

/**
 * Controls and monitors screen brightness setting.
 * 
 * Uses Settings.System.SCREEN_BRIGHTNESS and SCREEN_BRIGHTNESS_MODE
 * to read/write brightness and auto-brightness settings.
 */
public class BrightnessController {
    private static final String TAG = "BrightnessController";
    
    // Android brightness range is 0-255
    private static final int MAX_BRIGHTNESS = 255;
    private static final int MIN_BRIGHTNESS = 1;  // Don't allow 0 as it's too dark
    
    private static BrightnessController instance;
    
    private final Context context;
    private final ContentResolver contentResolver;
    private final Handler mainHandler;
    private boolean isMonitoring = false;
    private int currentBrightness = 128;
    private boolean currentAutoBrightness = false;
    
    private final ContentObserver brightnessObserver = new ContentObserver(new Handler(Looper.getMainLooper())) {
        @Override
        public void onChange(boolean selfChange) {
            int brightness = getBrightness();
            boolean autoBrightness = isAutoBrightnessEnabled();
            
            if (brightness != currentBrightness || autoBrightness != currentAutoBrightness) {
                currentBrightness = brightness;
                currentAutoBrightness = autoBrightness;
                Log.i(TAG, "Brightness changed: " + brightness + "/255 (" + 
                      String.format("%.0f%%", brightness * 100.0 / MAX_BRIGHTNESS) + 
                      "), auto=" + autoBrightness);
                onBrightnessStateChanged(brightness / (float) MAX_BRIGHTNESS, autoBrightness);
            }
        }
    };
    
    private BrightnessController(Context context) {
        this.context = context.getApplicationContext();
        this.contentResolver = context.getContentResolver();
        this.mainHandler = new Handler(Looper.getMainLooper());
    }
    
    public static synchronized BrightnessController getInstance(Context context) {
        if (instance == null) {
            instance = new BrightnessController(context);
        }
        return instance;
    }
    
    /**
     * Get current screen brightness (0-255).
     */
    public int getBrightness() {
        try {
            return Settings.System.getInt(contentResolver, Settings.System.SCREEN_BRIGHTNESS, 128);
        } catch (Exception e) {
            Log.e(TAG, "Failed to read brightness: " + e.getMessage());
            return 128;
        }
    }
    
    /**
     * Get current screen brightness as normalized float (0.0-1.0).
     */
    public float getBrightnessNormalized() {
        return getBrightness() / (float) MAX_BRIGHTNESS;
    }
    
    /**
     * Check if auto-brightness is enabled.
     */
    public boolean isAutoBrightnessEnabled() {
        try {
            int mode = Settings.System.getInt(contentResolver, 
                    Settings.System.SCREEN_BRIGHTNESS_MODE, 
                    Settings.System.SCREEN_BRIGHTNESS_MODE_MANUAL);
            return mode == Settings.System.SCREEN_BRIGHTNESS_MODE_AUTOMATIC;
        } catch (Exception e) {
            Log.e(TAG, "Failed to read auto-brightness: " + e.getMessage());
            return false;
        }
    }
    
    /**
     * Start monitoring brightness changes.
     */
    public void startMonitoring() {
        if (isMonitoring) {
            return;
        }
        
        Log.i(TAG, "Starting brightness monitoring");
        
        // Monitor both brightness value and mode
        contentResolver.registerContentObserver(
                Settings.System.getUriFor(Settings.System.SCREEN_BRIGHTNESS),
                false,
                brightnessObserver
        );
        contentResolver.registerContentObserver(
                Settings.System.getUriFor(Settings.System.SCREEN_BRIGHTNESS_MODE),
                false,
                brightnessObserver
        );
        isMonitoring = true;
        
        // Send initial state
        sendCurrentState();
    }
    
    /**
     * Stop monitoring brightness changes.
     */
    public void stopMonitoring() {
        if (!isMonitoring) {
            return;
        }
        
        Log.i(TAG, "Stopping brightness monitoring");
        contentResolver.unregisterContentObserver(brightnessObserver);
        isMonitoring = false;
    }
    
    /**
     * Send current brightness state to native code.
     */
    public void sendCurrentState() {
        mainHandler.post(() -> {
            currentBrightness = getBrightness();
            currentAutoBrightness = isAutoBrightnessEnabled();
            float normalized = currentBrightness / (float) MAX_BRIGHTNESS;
            Log.i(TAG, "Sending brightness state: " + currentBrightness + "/255 (" + 
                  String.format("%.0f%%", normalized * 100) + "), auto=" + currentAutoBrightness);
            onBrightnessStateChanged(normalized, currentAutoBrightness);
        });
    }
    
    /**
     * Set screen brightness.
     * 
     * @param normalized Brightness level 0.0 to 1.0
     */
    public boolean setBrightness(float normalized) {
        int brightness = Math.round(normalized * MAX_BRIGHTNESS);
        brightness = Math.max(MIN_BRIGHTNESS, Math.min(MAX_BRIGHTNESS, brightness));
        
        Log.i(TAG, "Setting brightness: " + brightness + "/255 (" + 
              String.format("%.0f%%", normalized * 100) + ")");
        
        // Try Settings API first
        try {
            boolean success = Settings.System.putInt(contentResolver, 
                    Settings.System.SCREEN_BRIGHTNESS, brightness);
            if (success) {
                return true;
            }
        } catch (SecurityException e) {
            Log.w(TAG, "No WRITE_SETTINGS permission, trying root...");
        } catch (Exception e) {
            Log.e(TAG, "Settings API failed: " + e.getMessage());
        }
        
        // Fallback to root
        try {
            Process process = Runtime.getRuntime().exec(new String[] {
                    "su", "-c", "settings put system screen_brightness " + brightness
            });
            int exitCode = process.waitFor();
            if (exitCode == 0) {
                Log.i(TAG, "Brightness set via root");
                return true;
            }
        } catch (Exception e) {
            Log.e(TAG, "Root fallback failed: " + e.getMessage());
        }
        
        return false;
    }
    
    /**
     * Set auto-brightness mode.
     */
    public boolean setAutoBrightness(boolean enabled) {
        int mode = enabled ? 
                Settings.System.SCREEN_BRIGHTNESS_MODE_AUTOMATIC : 
                Settings.System.SCREEN_BRIGHTNESS_MODE_MANUAL;
        
        Log.i(TAG, "Setting auto-brightness: " + (enabled ? "ON" : "OFF"));
        
        // Try Settings API first
        try {
            boolean success = Settings.System.putInt(contentResolver, 
                    Settings.System.SCREEN_BRIGHTNESS_MODE, mode);
            if (success) {
                return true;
            }
        } catch (SecurityException e) {
            Log.w(TAG, "No WRITE_SETTINGS permission, trying root...");
        } catch (Exception e) {
            Log.e(TAG, "Settings API failed: " + e.getMessage());
        }
        
        // Fallback to root
        try {
            Process process = Runtime.getRuntime().exec(new String[] {
                    "su", "-c", "settings put system screen_brightness_mode " + mode
            });
            int exitCode = process.waitFor();
            if (exitCode == 0) {
                Log.i(TAG, "Auto-brightness set via root");
                return true;
            }
        } catch (Exception e) {
            Log.e(TAG, "Root fallback failed: " + e.getMessage());
        }
        
        return false;
    }
    
    /**
     * Static method to set brightness from native code.
     */
    public static boolean setSystemBrightness(float normalized) {
        if (instance == null) {
            Log.e(TAG, "BrightnessController not initialized");
            return false;
        }
        return instance.setBrightness(normalized);
    }
    
    /**
     * Static method to set auto-brightness from native code.
     */
    public static boolean setSystemAutoBrightness(boolean enabled) {
        if (instance == null) {
            Log.e(TAG, "BrightnessController not initialized");
            return false;
        }
        return instance.setAutoBrightness(enabled);
    }
    
    /**
     * Native callback method - implemented in Rust.
     * Called when brightness or auto-brightness changes.
     * 
     * @param brightness Normalized brightness 0.0 to 1.0
     * @param autoBrightness Whether auto-brightness is enabled
     */
    private native void onBrightnessStateChanged(float brightness, boolean autoBrightness);
}
