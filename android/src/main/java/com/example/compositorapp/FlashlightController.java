package com.example.compositorapp;

import android.content.Context;
import android.hardware.camera2.CameraAccessException;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraManager;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;

/**
 * Controls the device flashlight using Camera2 API.
 * 
 * Uses CameraManager.TorchCallback to monitor flashlight state changes
 * and sends updates back to native code via JNI.
 */
public class FlashlightController {
    private static final String TAG = "FlashlightController";
    
    private static FlashlightController instance;
    
    private final Context context;
    private final CameraManager cameraManager;
    private final Handler mainHandler;
    private String cameraId;
    private boolean isEnabled = false;
    private boolean isAvailable = false;
    private boolean isMonitoring = false;
    
    private final CameraManager.TorchCallback torchCallback = new CameraManager.TorchCallback() {
        @Override
        public void onTorchModeChanged(String camId, boolean enabled) {
            if (cameraId != null && cameraId.equals(camId)) {
                Log.i(TAG, "Torch mode changed: " + (enabled ? "ON" : "OFF"));
                isEnabled = enabled;
                // A mode callback means the torch is usable again (after another app used the
                // camera, or the camera provider restarted); availability was never restored before
                isAvailable = true;
                onFlashlightStateChanged(enabled, isAvailable);
            }
        }
        
        @Override
        public void onTorchModeUnavailable(String camId) {
            if (cameraId != null && cameraId.equals(camId)) {
                Log.i(TAG, "Torch mode unavailable");
                isAvailable = false;
                onFlashlightStateChanged(isEnabled, false);
            }
        }
    };
    
    private FlashlightController(Context context) {
        this.context = context.getApplicationContext();
        this.cameraManager = (CameraManager) context.getSystemService(Context.CAMERA_SERVICE);
        this.mainHandler = new Handler(Looper.getMainLooper());
        
        // Find the camera with flash
        findFlashCamera();
    }
    
    public static synchronized FlashlightController getInstance(Context context) {
        if (instance == null) {
            instance = new FlashlightController(context);
        }
        return instance;
    }
    
    /**
     * Find the camera that has a flash unit (typically the back camera).
     */
    private void findFlashCamera() {
        try {
            String[] cameraIds = cameraManager.getCameraIdList();
            for (String id : cameraIds) {
                CameraCharacteristics characteristics = cameraManager.getCameraCharacteristics(id);
                Boolean hasFlash = characteristics.get(CameraCharacteristics.FLASH_INFO_AVAILABLE);
                Integer facing = characteristics.get(CameraCharacteristics.LENS_FACING);
                
                if (hasFlash != null && hasFlash) {
                    // Prefer back-facing camera
                    if (facing != null && facing == CameraCharacteristics.LENS_FACING_BACK) {
                        cameraId = id;
                        isAvailable = true;
                        Log.i(TAG, "Found back camera with flash: " + id);
                        return;
                    } else if (cameraId == null) {
                        // Fallback to any camera with flash
                        cameraId = id;
                        isAvailable = true;
                    }
                }
            }
            
            if (cameraId != null) {
                Log.i(TAG, "Using camera with flash: " + cameraId);
            } else {
                Log.w(TAG, "No camera with flash found");
                isAvailable = false;
            }
        } catch (CameraAccessException e) {
            Log.e(TAG, "Failed to access camera: " + e.getMessage());
            isAvailable = false;
        }
    }
    
    /**
     * Start monitoring flashlight state changes.
     */
    public void startMonitoring() {
        if (isMonitoring || cameraId == null) {
            return;
        }
        
        Log.i(TAG, "Starting flashlight monitoring");
        cameraManager.registerTorchCallback(torchCallback, mainHandler);
        isMonitoring = true;
        
        // Send initial state
        sendCurrentState();
    }
    
    /**
     * Stop monitoring flashlight state changes.
     */
    public void stopMonitoring() {
        if (!isMonitoring) {
            return;
        }
        
        Log.i(TAG, "Stopping flashlight monitoring");
        cameraManager.unregisterTorchCallback(torchCallback);
        isMonitoring = false;
    }
    
    /**
     * Send current flashlight state to native code.
     */
    public void sendCurrentState() {
        mainHandler.post(() -> {
            Log.i(TAG, "Sending flashlight state: enabled=" + isEnabled + " available=" + isAvailable);
            onFlashlightStateChanged(isEnabled, isAvailable);
        });
    }
    
    /**
     * Toggle the flashlight on or off.
     */
    public boolean setEnabled(boolean enabled) {
        if (cameraId == null || !isAvailable) {
            Log.w(TAG, "Cannot toggle flashlight: camera not available");
            return false;
        }
        
        try {
            Log.i(TAG, "Setting torch mode: " + (enabled ? "ON" : "OFF"));
            cameraManager.setTorchMode(cameraId, enabled);
            return true;
        } catch (CameraAccessException e) {
            Log.e(TAG, "Failed to set torch mode: " + e.getMessage());
            return false;
        }
    }
    
    /**
     * Check if flashlight is currently enabled.
     */
    public boolean isEnabled() {
        return isEnabled;
    }
    
    /**
     * Check if flashlight is available.
     */
    public boolean isAvailable() {
        return isAvailable;
    }
    
    /**
     * Static method to toggle flashlight from native code.
     * This method can be called directly from JNI without needing to get the instance first.
     * 
     * @param enabled Whether to turn the flashlight on or off
     * @return true if toggle succeeded, false otherwise
     */
    public static boolean toggleFlashlight(boolean enabled) {
        if (instance == null) {
            Log.e(TAG, "FlashlightController not initialized");
            return false;
        }
        return instance.setEnabled(enabled);
    }
    
    /**
     * Native callback method - implemented in Rust.
     * Called when flashlight state changes.
     * 
     * @param enabled Whether the flashlight is currently on
     * @param available Whether the flashlight is available (not in use by camera app)
     */
    private native void onFlashlightStateChanged(boolean enabled, boolean available);
}
