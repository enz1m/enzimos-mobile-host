//! Airplane mode JNI bindings
//!
//! Receives airplane mode state updates from Java's AirplaneModeController via JNI callbacks.
//! Uses a crossbeam channel to safely pass updates to the Slint UI thread.

use crossbeam_channel::{Receiver, Sender, unbounded};
use jni::objects::{GlobalRef, JClass, JObject};
use jni::sys::jboolean;
use jni::JNIEnv;
use once_cell::sync::OnceCell;
use std::sync::Mutex;

/// Airplane mode status from Android
#[derive(Debug, Clone)]
pub struct AirplaneModeStatus {
    pub enabled: bool,
}

/// Update sent through the channel
#[derive(Debug)]
pub struct AirplaneModeUpdate {
    pub status: AirplaneModeStatus,
}

/// Global channel for receiving airplane mode updates from Java callbacks
static AIRPLANE_CHANNEL: OnceCell<(Sender<AirplaneModeUpdate>, Mutex<Receiver<AirplaneModeUpdate>>)> =
    OnceCell::new();

/// Global reference to the JVM for calling Java methods
static JVM: OnceCell<jni::JavaVM> = OnceCell::new();

/// Cached global reference to the AirplaneModeController class
static CONTROLLER_CLASS: OnceCell<GlobalRef> = OnceCell::new();

/// Initialize the channel (called from main)
pub fn init_channel() -> &'static (Sender<AirplaneModeUpdate>, Mutex<Receiver<AirplaneModeUpdate>>) {
    AIRPLANE_CHANNEL.get_or_init(|| {
        let (tx, rx) = unbounded();
        (tx, Mutex::new(rx))
    })
}

/// Get the sender for airplane mode updates
fn get_airplane_sender() -> Sender<AirplaneModeUpdate> {
    init_channel().0.clone()
}

/// Get the receiver for airplane mode updates
pub fn get_airplane_receiver() -> &'static Mutex<Receiver<AirplaneModeUpdate>> {
    &init_channel().1
}

/// Alias for get_airplane_receiver for consistent API
pub fn get_receiver() -> &'static Mutex<Receiver<AirplaneModeUpdate>> {
    get_airplane_receiver()
}

/// JNI callback from AirplaneModeController.onAirplaneModeStateChanged
#[no_mangle]
pub extern "system" fn Java_dev_enzim_mobile_AirplaneModeController_onAirplaneModeStateChanged(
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

    let status = AirplaneModeStatus {
        enabled: enabled != 0,
    };

    log::info!(
        "Airplane mode JNI callback: enabled={}",
        status.enabled
    );

    // Send update through channel
    let sender = get_airplane_sender();
    if let Err(e) = sender.try_send(AirplaneModeUpdate {
        status: status.clone(),
    }) {
        log::warn!("Failed to send airplane mode update: {}", e);
    }
    crate::hardware_bridge::wake_poll();
}

/// Alias for set_airplane_mode_enabled for consistent API
pub fn set_enabled(enable: bool) -> Result<(), String> {
    set_airplane_mode_enabled(enable)
}

/// Toggle airplane mode via Java's AirplaneModeController.toggleAirplaneMode static method
pub fn set_airplane_mode_enabled(enable: bool) -> Result<(), String> {
    let jvm = JVM
        .get()
        .ok_or_else(|| "JVM not initialized (no callback received yet)".to_string())?;

    let controller_class = CONTROLLER_CLASS
        .get()
        .ok_or_else(|| "AirplaneModeController class not cached".to_string())?;

    let mut env = jvm
        .attach_current_thread()
        .map_err(|e| format!("Failed to attach thread: {}", e))?;

    // Call the static toggleAirplaneMode method
    let class: &JClass = unsafe { std::mem::transmute(controller_class.as_obj()) };
    
    let result = env
        .call_static_method(
            class,
            "toggleAirplaneMode",
            "(Z)Z",
            &[enable.into()],
        )
        .map_err(|e| format!("Failed to call toggleAirplaneMode: {}", e))?
        .z()
        .map_err(|e| format!("Failed to get boolean result: {}", e))?;

    if result {
        log::info!("Airplane mode toggled: {}", if enable { "ON" } else { "OFF" });
        Ok(())
    } else {
        Err("Failed to toggle airplane mode".to_string())
    }
}
