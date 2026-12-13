//! Flashlight JNI bindings
//!
//! Receives flashlight state updates from Java's FlashlightController via JNI callbacks.
//! Uses a crossbeam channel to safely pass updates to the Slint UI thread.

use crossbeam_channel::{Receiver, Sender, unbounded};
use jni::objects::{GlobalRef, JClass, JObject};
use jni::sys::jboolean;
use jni::JNIEnv;
use once_cell::sync::OnceCell;
use std::sync::Mutex;

/// Flashlight status from Android
#[derive(Debug, Clone)]
pub struct FlashlightStatus {
    pub enabled: bool,
    pub available: bool,
}

/// Update sent through the channel
#[derive(Debug)]
pub struct FlashlightUpdate {
    pub status: FlashlightStatus,
}

/// Global channel for receiving flashlight updates from Java callbacks
static FLASHLIGHT_CHANNEL: OnceCell<(Sender<FlashlightUpdate>, Mutex<Receiver<FlashlightUpdate>>)> =
    OnceCell::new();

/// Global reference to the JVM for calling Java methods
static JVM: OnceCell<jni::JavaVM> = OnceCell::new();

/// Cached global reference to the FlashlightController class
static CONTROLLER_CLASS: OnceCell<GlobalRef> = OnceCell::new();

/// Initialize the channel (called from main)
pub fn init_channel() -> &'static (Sender<FlashlightUpdate>, Mutex<Receiver<FlashlightUpdate>>) {
    FLASHLIGHT_CHANNEL.get_or_init(|| {
        let (tx, rx) = unbounded();
        (tx, Mutex::new(rx))
    })
}

/// Get the sender for flashlight updates
fn get_flashlight_sender() -> Sender<FlashlightUpdate> {
    init_channel().0.clone()
}

/// Get the receiver for flashlight updates
pub fn get_flashlight_receiver() -> &'static Mutex<Receiver<FlashlightUpdate>> {
    &init_channel().1
}

/// Alias for get_flashlight_receiver for consistent API
pub fn get_receiver() -> &'static Mutex<Receiver<FlashlightUpdate>> {
    get_flashlight_receiver()
}

/// JNI callback from FlashlightController.onFlashlightStateChanged
#[no_mangle]
pub extern "system" fn Java_dev_enzim_mobile_FlashlightController_onFlashlightStateChanged(
    env: JNIEnv,
    obj: JObject,
    enabled: jboolean,
    available: jboolean,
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

    let status = FlashlightStatus {
        enabled: enabled != 0,
        available: available != 0,
    };

    log::debug!(
        "Flashlight JNI callback: enabled={} available={}",
        status.enabled,
        status.available
    );

    // Send update through channel
    let sender = get_flashlight_sender();
    if let Err(e) = sender.try_send(FlashlightUpdate {
        status: status.clone(),
    }) {
        log::warn!("Failed to send flashlight update: {}", e);
    }
    crate::hardware_bridge::wake_poll();
}

/// Alias for set_flashlight_enabled for consistent API
pub fn set_enabled(enable: bool) -> Result<(), String> {
    set_flashlight_enabled(enable)
}

/// Toggle flashlight via Java's FlashlightController.toggleFlashlight static method
pub fn set_flashlight_enabled(enable: bool) -> Result<(), String> {
    let jvm = JVM
        .get()
        .ok_or_else(|| "JVM not initialized (no callback received yet)".to_string())?;

    let controller_class = CONTROLLER_CLASS
        .get()
        .ok_or_else(|| "FlashlightController class not cached".to_string())?;

    let mut env = jvm
        .attach_current_thread()
        .map_err(|e| format!("Failed to attach thread: {}", e))?;

    // Call the static toggleFlashlight method
    // GlobalRef derefs to JObject, we can borrow it as JClass
    let class: &JClass = unsafe { std::mem::transmute(controller_class.as_obj()) };
    
    let result = env
        .call_static_method(
            class,
            "toggleFlashlight",
            "(Z)Z",
            &[enable.into()],
        )
        .map_err(|e| format!("Failed to call toggleFlashlight: {}", e))?
        .z()
        .map_err(|e| format!("Failed to get boolean result: {}", e))?;

    if result {
        log::info!("Flashlight toggled: {}", if enable { "ON" } else { "OFF" });
        Ok(())
    } else {
        Err("Failed to toggle flashlight (camera not available or not initialized)".to_string())
    }
}
