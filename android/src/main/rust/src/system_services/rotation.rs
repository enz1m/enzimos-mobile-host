//! Auto-rotate JNI bindings
//!
//! Receives rotation state updates from Java's RotationController via JNI callbacks.
//! Uses a crossbeam channel to safely pass updates to the Slint UI thread.

use crossbeam_channel::{Receiver, Sender, unbounded};
use jni::objects::{GlobalRef, JClass, JObject};
use jni::sys::jboolean;
use jni::JNIEnv;
use once_cell::sync::OnceCell;
use std::sync::Mutex;

/// Rotation status from Android
#[derive(Debug, Clone)]
pub struct RotationStatus {
    pub auto_rotate: bool,
}

/// Update sent through the channel
#[derive(Debug)]
pub struct RotationUpdate {
    pub status: RotationStatus,
}

/// Global channel for receiving rotation updates from Java callbacks
static ROTATION_CHANNEL: OnceCell<(Sender<RotationUpdate>, Mutex<Receiver<RotationUpdate>>)> =
    OnceCell::new();

/// Global reference to the JVM for calling Java methods
static JVM: OnceCell<jni::JavaVM> = OnceCell::new();

/// Cached global reference to the RotationController class
static CONTROLLER_CLASS: OnceCell<GlobalRef> = OnceCell::new();

/// Initialize the channel (called from main)
pub fn init_channel() -> &'static (Sender<RotationUpdate>, Mutex<Receiver<RotationUpdate>>) {
    ROTATION_CHANNEL.get_or_init(|| {
        let (tx, rx) = unbounded();
        (tx, Mutex::new(rx))
    })
}

/// Get the sender for rotation updates
fn get_rotation_sender() -> Sender<RotationUpdate> {
    init_channel().0.clone()
}

/// Get the receiver for rotation updates
pub fn get_rotation_receiver() -> &'static Mutex<Receiver<RotationUpdate>> {
    &init_channel().1
}

/// Alias for get_rotation_receiver for consistent API
pub fn get_receiver() -> &'static Mutex<Receiver<RotationUpdate>> {
    get_rotation_receiver()
}

/// JNI callback from RotationController.onRotationStateChanged
#[no_mangle]
pub extern "system" fn Java_dev_enzim_mobile_RotationController_onRotationStateChanged(
    env: JNIEnv,
    obj: JObject,
    enabled: jboolean,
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

    let status = RotationStatus {
        auto_rotate: enabled != 0,
    };

    log::info!(
        "Rotation JNI callback: auto_rotate={}",
        status.auto_rotate
    );

    // Send update through channel
    let sender = get_rotation_sender();
    if let Err(e) = sender.try_send(RotationUpdate {
        status: status.clone(),
    }) {
        log::warn!("Failed to send rotation update: {}", e);
    }
    crate::hardware_bridge::wake_poll();
}

/// Alias for set_auto_rotate_enabled for consistent API
pub fn set_enabled(enable: bool) -> Result<(), String> {
    set_auto_rotate_enabled(enable)
}

/// Toggle auto-rotate via Java's RotationController.toggleRotation static method
pub fn set_auto_rotate_enabled(enable: bool) -> Result<(), String> {
    let jvm = JVM
        .get()
        .ok_or_else(|| "JVM not initialized (no callback received yet)".to_string())?;

    let controller_class = CONTROLLER_CLASS
        .get()
        .ok_or_else(|| "RotationController class not cached".to_string())?;

    let mut env = jvm
        .attach_current_thread()
        .map_err(|e| format!("Failed to attach thread: {}", e))?;

    // Call the static toggleRotation method
    let class: &JClass = unsafe { std::mem::transmute(controller_class.as_obj()) };
    
    let result = env
        .call_static_method(
            class,
            "toggleRotation",
            "(Z)Z",
            &[enable.into()],
        )
        .map_err(|e| format!("Failed to call toggleRotation: {}", e))?
        .z()
        .map_err(|e| format!("Failed to get boolean result: {}", e))?;

    if result {
        log::info!("Auto-rotate toggled: {}", if enable { "ON" } else { "OFF" });
        Ok(())
    } else {
        Err("Failed to toggle auto-rotate".to_string())
    }
}
