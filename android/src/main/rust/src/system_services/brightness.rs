//! Brightness JNI bindings
//!
//! Receives brightness state updates from Java's BrightnessController via JNI callbacks.
//! Uses a crossbeam channel to safely pass updates to the Slint UI thread.

use crossbeam_channel::{Receiver, Sender, unbounded};
use jni::objects::{GlobalRef, JClass, JObject};
use jni::sys::{jboolean, jfloat};
use jni::JNIEnv;
use once_cell::sync::OnceCell;
use std::sync::Mutex;

/// Brightness status from Android
#[derive(Debug, Clone)]
pub struct BrightnessStatus {
    /// Brightness level 0.0 to 1.0
    pub level: f32,
    /// Whether auto-brightness is enabled
    pub auto: bool,
}

/// Update sent through the channel
#[derive(Debug)]
pub struct BrightnessUpdate {
    pub status: BrightnessStatus,
}

/// Global channel for receiving brightness updates from Java callbacks
static BRIGHTNESS_CHANNEL: OnceCell<(Sender<BrightnessUpdate>, Mutex<Receiver<BrightnessUpdate>>)> =
    OnceCell::new();

/// Global reference to the JVM for calling Java methods
static JVM: OnceCell<jni::JavaVM> = OnceCell::new();

/// Cached global reference to the BrightnessController class
static CONTROLLER_CLASS: OnceCell<GlobalRef> = OnceCell::new();

/// Initialize the channel (called from main)
pub fn init_channel() -> &'static (Sender<BrightnessUpdate>, Mutex<Receiver<BrightnessUpdate>>) {
    BRIGHTNESS_CHANNEL.get_or_init(|| {
        let (tx, rx) = unbounded();
        (tx, Mutex::new(rx))
    })
}

/// Get the sender for brightness updates
fn get_brightness_sender() -> Sender<BrightnessUpdate> {
    init_channel().0.clone()
}

/// Get the receiver for brightness updates
pub fn get_brightness_receiver() -> &'static Mutex<Receiver<BrightnessUpdate>> {
    &init_channel().1
}

/// Alias for get_brightness_receiver for consistent API
pub fn get_receiver() -> &'static Mutex<Receiver<BrightnessUpdate>> {
    get_brightness_receiver()
}

/// JNI callback from BrightnessController.onBrightnessStateChanged
#[no_mangle]
pub extern "system" fn Java_dev_enzim_mobile_BrightnessController_onBrightnessStateChanged(
    env: JNIEnv,
    obj: JObject,
    brightness: jfloat,
    auto_brightness: jboolean,
) {
    // Store JVM reference on first callback
    if JVM.get().is_none() {
        if let Ok(jvm) = env.get_java_vm() {
            let _ = JVM.set(jvm);
        }
    }
    
    // Cache the class reference on first callback
    if CONTROLLER_CLASS.get().is_none() {
        if let Ok(class) = env.get_object_class(&obj) {
            if let Ok(global_ref) = env.new_global_ref(class) {
                let _ = CONTROLLER_CLASS.set(global_ref);
            }
        }
    }

    let status = BrightnessStatus {
        level: brightness,
        auto: auto_brightness != 0,
    };

    log::info!(
        "Brightness JNI callback: level={:.0}% auto={}",
        status.level * 100.0,
        status.auto
    );

    // Send update through channel
    let sender = get_brightness_sender();
    if let Err(e) = sender.try_send(BrightnessUpdate {
        status: status.clone(),
    }) {
        log::warn!("Failed to send brightness update: {}", e);
    }
    crate::hardware_bridge::wake_poll();
}

/// Set brightness via Java's BrightnessController.setSystemBrightness static method
pub fn set_brightness(level: f32) -> Result<(), String> {
    let jvm = JVM
        .get()
        .ok_or_else(|| "JVM not initialized (no callback received yet)".to_string())?;

    let controller_class = CONTROLLER_CLASS
        .get()
        .ok_or_else(|| "BrightnessController class not cached".to_string())?;

    let mut env = jvm
        .attach_current_thread()
        .map_err(|e| format!("Failed to attach thread: {}", e))?;

    // Call the static setSystemBrightness method
    let class: &JClass = unsafe { std::mem::transmute(controller_class.as_obj()) };
    
    let result = env
        .call_static_method(
            class,
            "setSystemBrightness",
            "(F)Z",
            &[level.into()],
        )
        .map_err(|e| format!("Failed to call setSystemBrightness: {}", e))?
        .z()
        .map_err(|e| format!("Failed to get boolean result: {}", e))?;

    if result {
        log::info!("Brightness set: {:.0}%", level * 100.0);
        Ok(())
    } else {
        Err("Failed to set brightness".to_string())
    }
}

/// Set auto-brightness via Java's BrightnessController.setSystemAutoBrightness static method
pub fn set_auto_brightness(enabled: bool) -> Result<(), String> {
    let jvm = JVM
        .get()
        .ok_or_else(|| "JVM not initialized (no callback received yet)".to_string())?;

    let controller_class = CONTROLLER_CLASS
        .get()
        .ok_or_else(|| "BrightnessController class not cached".to_string())?;

    let mut env = jvm
        .attach_current_thread()
        .map_err(|e| format!("Failed to attach thread: {}", e))?;

    // Call the static setSystemAutoBrightness method
    let class: &JClass = unsafe { std::mem::transmute(controller_class.as_obj()) };
    
    let result = env
        .call_static_method(
            class,
            "setSystemAutoBrightness",
            "(Z)Z",
            &[enabled.into()],
        )
        .map_err(|e| format!("Failed to call setSystemAutoBrightness: {}", e))?
        .z()
        .map_err(|e| format!("Failed to get boolean result: {}", e))?;

    if result {
        log::info!("Auto-brightness set: {}", if enabled { "ON" } else { "OFF" });
        Ok(())
    } else {
        Err("Failed to set auto-brightness".to_string())
    }
}
