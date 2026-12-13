//! Bluetooth status monitoring via Java callbacks
//!
//! This module receives Bluetooth state updates from Java's BluetoothStateMonitor
//! via JNI callbacks. No polling - all updates come from Android's
//! BroadcastReceiver system.

use crossbeam_channel::{Receiver, Sender, unbounded};
use once_cell::sync::OnceCell;
use jni::objects::{JString, JClass};
use jni::sys::{jboolean, jint, jstring, JNI_TRUE};
use jni::JNIEnv;
use std::sync::Mutex;

/// Bluetooth status information
#[derive(Debug, Clone)]
pub struct BluetoothStatus {
    /// Whether Bluetooth is enabled
    pub enabled: bool,
    /// Whether any device is connected
    pub connected: bool,
    /// Name of the connected device (if any)
    pub device_name: Option<String>,
    /// Number of connected devices
    #[allow(dead_code)]
    pub connected_count: i32,
}

impl Default for BluetoothStatus {
    fn default() -> Self {
        BluetoothStatus {
            enabled: false,
            connected: false,
            device_name: None,
            connected_count: 0,
        }
    }
}

/// Bluetooth status update sent from callback
#[derive(Debug, Clone)]
pub struct BluetoothUpdate {
    pub status: BluetoothStatus,
}

/// Global channel for receiving Bluetooth updates from Java callbacks
static BLUETOOTH_CHANNEL: OnceCell<(Sender<BluetoothUpdate>, Mutex<Receiver<BluetoothUpdate>>)> = OnceCell::new();

/// Initialize the Bluetooth monitoring channel
pub fn init_channel() -> &'static (Sender<BluetoothUpdate>, Mutex<Receiver<BluetoothUpdate>>) {
    BLUETOOTH_CHANNEL.get_or_init(|| {
        let (tx, rx) = unbounded();
        (tx, Mutex::new(rx))
    })
}

/// Get the sender for Bluetooth updates (called from JNI callback)
fn get_bluetooth_sender() -> Sender<BluetoothUpdate> {
    init_channel().0.clone()
}

/// Get the receiver for Bluetooth updates (called from Slint main loop)
pub fn get_bluetooth_receiver() -> &'static Mutex<Receiver<BluetoothUpdate>> {
    &init_channel().1
}

/// Alias for consistent API across all system services
pub fn get_receiver() -> &'static Mutex<Receiver<BluetoothUpdate>> {
    get_bluetooth_receiver()
}

/// Alias for consistent API across all system services
pub fn set_enabled(enable: bool) -> Result<(), String> {
    set_bluetooth_enabled(enable)
}

/// JNI export: Called from Java BluetoothStateMonitor when Bluetooth state changes
/// 
/// This is the native method that Java calls to notify Rust of state changes.
/// The Java side handles:
/// - BroadcastReceiver for Bluetooth on/off state changes
/// - Device connection/disconnection events
/// - Root-based device info retrieval when API permissions are missing
#[no_mangle]
pub extern "system" fn Java_dev_enzim_mobile_BluetoothStateMonitor_onBluetoothStateChanged(
    mut env: JNIEnv,
    _class: JClass,
    enabled: jboolean,
    connected: jboolean,
    device_name: jstring,
    connected_count: jint,
) {
    let enabled = enabled == JNI_TRUE;
    let connected = connected == JNI_TRUE;
    
    // Convert device name string
    let device_name_str: Option<String> = if device_name.is_null() {
        None
    } else {
        let name_jstring = unsafe { JString::from_raw(device_name) };
        env.get_string(&name_jstring)
            .map(|s| {
                let owned: String = s.into();
                owned
            })
            .ok()
            .filter(|s| !s.is_empty())
    };
    
    log::info!("Bluetooth callback: enabled={}, connected={}, device={:?}, count={}", 
               enabled, connected, device_name_str, connected_count);
    
    let status = BluetoothStatus {
        enabled,
        connected,
        device_name: device_name_str,
        connected_count,
    };
    
    // Send update through channel to UI thread
    let sender = get_bluetooth_sender();
    if let Err(e) = sender.send(BluetoothUpdate { status }) {
        log::error!("Failed to send Bluetooth update: {:?}", e);
    }
    crate::hardware_bridge::wake_poll();
}

/// Toggle Bluetooth enabled state
/// 
/// On Android 13+, apps cannot directly enable/disable Bluetooth via API.
/// We use root to call `svc bluetooth enable/disable` as a workaround.
pub fn set_bluetooth_enabled(enable: bool) -> Result<(), String> {
    use std::process::Command;
    
    let action = if enable { "enable" } else { "disable" };
    log::info!("Toggling Bluetooth {} via root...", action);
    
    let output = Command::new("su")
        .args(["-c", &format!("svc bluetooth {}", action)])
        .output()
        .map_err(|e| format!("Failed to run su command: {:?}", e))?;
    
    if output.status.success() {
        log::info!("Bluetooth {} successful", action);
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!("Failed to {} Bluetooth: {}", action, stderr))
    }
}
