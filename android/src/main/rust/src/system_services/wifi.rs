//! WiFi status monitoring via Java callbacks
//!
//! This module receives WiFi state updates from Java's WifiStateMonitor
//! via JNI callbacks. No polling - all updates come from Android's
//! BroadcastReceiver and NetworkCallback systems.

use crossbeam_channel::{Receiver, Sender, unbounded};
use once_cell::sync::OnceCell;
use jni::objects::{JString, JClass};
use jni::sys::{jboolean, jint, jstring, JNI_TRUE};
use jni::JNIEnv;
use std::sync::Mutex;

/// WiFi status information
#[derive(Debug, Clone)]
pub struct WifiStatus {
    /// Whether WiFi is enabled (radio on)
    pub enabled: bool,
    /// Whether WiFi is connected to a network
    pub connected: bool,
    /// Network name (SSID), if connected
    pub ssid: Option<String>,
    /// Signal strength in dBm (typically -30 to -90)
    pub rssi: Option<i32>,
}

impl Default for WifiStatus {
    fn default() -> Self {
        WifiStatus {
            enabled: false,
            connected: false,
            ssid: None,
            rssi: None,
        }
    }
}

/// WiFi status update sent from callback
#[derive(Debug, Clone)]
pub struct WifiUpdate {
    pub status: WifiStatus,
}

/// Global channel for receiving WiFi updates from Java callbacks
static WIFI_CHANNEL: OnceCell<(Sender<WifiUpdate>, Mutex<Receiver<WifiUpdate>>)> = OnceCell::new();

/// Initialize the WiFi monitoring channel
pub fn init_channel() -> &'static (Sender<WifiUpdate>, Mutex<Receiver<WifiUpdate>>) {
    WIFI_CHANNEL.get_or_init(|| {
        let (tx, rx) = unbounded();
        (tx, Mutex::new(rx))
    })
}

/// Get the sender for WiFi updates (called from JNI callback)
fn get_wifi_sender() -> Sender<WifiUpdate> {
    init_channel().0.clone()
}

/// Get the receiver for WiFi updates (called from Slint main loop)
pub fn get_wifi_receiver() -> &'static Mutex<Receiver<WifiUpdate>> {
    &init_channel().1
}

/// Alias for consistent API across all system services
pub fn get_receiver() -> &'static Mutex<Receiver<WifiUpdate>> {
    get_wifi_receiver()
}

/// Alias for consistent API across all system services
pub fn set_enabled(enable: bool) -> Result<(), String> {
    set_wifi_enabled(enable)
}

/// JNI export: Called from Java WifiStateMonitor when WiFi state changes
/// 
/// This is the native method that Java calls to notify Rust of state changes.
/// The Java side handles:
/// - BroadcastReceiver for WiFi on/off state changes
/// - NetworkCallback for connection state changes
/// - Root-based SSID retrieval when API returns <unknown ssid>
#[no_mangle]
pub extern "system" fn Java_dev_enzim_mobile_WifiStateMonitor_onWifiStateChanged(
    mut env: JNIEnv,
    _class: JClass,
    enabled: jboolean,
    connected: jboolean,
    ssid: jstring,
    rssi: jint,
) {
    let enabled = enabled == JNI_TRUE;
    let connected = connected == JNI_TRUE;
    
    // Convert SSID string
    let ssid_str: Option<String> = if ssid.is_null() {
        None
    } else {
        let ssid_jstring = unsafe { JString::from_raw(ssid) };
        env.get_string(&ssid_jstring)
            .map(|s| {
                let owned: String = s.into();
                owned
            })
            .ok()
            .filter(|s| !s.is_empty())
    };
    
    log::info!("WiFi callback: enabled={}, connected={}, ssid={:?}, rssi={}", 
               enabled, connected, ssid_str, rssi);
    
    let status = WifiStatus {
        enabled,
        connected,
        ssid: ssid_str,
        rssi: if rssi > -127 { Some(rssi) } else { None },
    };
    
    // Send update through channel to UI thread
    let sender = get_wifi_sender();
    if let Err(e) = sender.send(WifiUpdate { status }) {
        log::error!("Failed to send WiFi update: {:?}", e);
    }
    crate::hardware_bridge::wake_poll();
}

/// Toggle WiFi enabled state
/// 
/// On Android 10+, apps cannot directly enable/disable WiFi via API.
/// We use root to call `svc wifi enable/disable` as a workaround.
pub fn set_wifi_enabled(enable: bool) -> Result<(), String> {
    use std::process::Command;
    
    let action = if enable { "enable" } else { "disable" };
    log::info!("Toggling WiFi {} via root...", action);
    
    let output = Command::new("su")
        .args(["-c", &format!("svc wifi {}", action)])
        .output()
        .map_err(|e| format!("Failed to run su command: {:?}", e))?;
    
    if output.status.success() {
        log::info!("WiFi {} successful", action);
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!("Failed to {} WiFi: {}", action, stderr))
    }
}

/// Convert RSSI to signal bars (0-4)
#[allow(dead_code)]
pub fn rssi_to_bars(rssi: i32) -> i32 {
    match rssi {
        r if r >= -50 => 4,  // Excellent
        r if r >= -60 => 3,  // Good
        r if r >= -70 => 2,  // Fair
        r if r >= -80 => 1,  // Weak
        _ => 0,              // Very weak or disconnected
    }
}
