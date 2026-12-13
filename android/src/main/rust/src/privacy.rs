//! Privacy indicators: which Android apps use the camera, microphone or location.
//!
//! SystemUI's green/orange dots would be drawn over our status bar, so they are switched off
//! (DeviceConfig `privacy` flags) and the shell shows the same information itself. The signal
//! comes from a root helper in our APK (`PrivacyWatcher.java`) that watches "active" app ops.

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Sender};

use crate::hardware_bridge::{self, PrivacyUse};

const OWN_PACKAGE: &str = "dev.enzim.mobile";

fn kind_of(op: &str) -> Option<&'static str> {
    match op {
        "android:camera" | "android:phone_call_camera" => Some("camera"),
        "android:record_audio" | "android:phone_call_microphone" => Some("mic"),
        "android:monitor_location_high_power" => Some("location"),
        _ => None,
    }
}

/// Hide SystemUI's indicators (the shell draws its own). Re-applied at every start, since a
/// config sync could turn them back on.
fn hide_system_dots() {
    let _ = crate::su::output(
        "device_config put privacy camera_mic_icons_enabled false; \
         device_config put privacy location_indicators_enabled false",
    );
}

/// Resolve labels off the pipe reader so a slow package lookup cannot delay prompts.
/// Dropping the sender clears the previous process's snapshot before a restart.
pub fn start() -> Sender<String> {
    let (tx, rx) = mpsc::channel::<String>();
    let _ = std::thread::Builder::new().name("privacy".into()).spawn(move || {
        hide_system_dots();
        let mut active: BTreeMap<(&'static str, String), u32> = BTreeMap::new();
        let mut labels: BTreeMap<String, String> = BTreeMap::new();
        for line in rx {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() != 5 || f[0] != "op" {
                log::info!("privacy watcher: {line}");
                continue;
            }
            let (Some(kind), pkg, on) = (kind_of(f[1]), f[3], f[4] == "1") else { continue };
            if pkg == OWN_PACKAGE {
                continue;
            }
            let key = (kind, pkg.to_owned());
            if on {
                *active.entry(key).or_insert(0) += 1;
            } else if let Some(n) = active.get_mut(&key) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    active.remove(&key);
                }
            }
            let list: Vec<PrivacyUse> = active
                .keys()
                .map(|(k, p)| PrivacyUse {
                    kind: (*k).to_owned(),
                    package: p.clone(),
                    app: labels.entry(p.clone()).or_insert_with(|| hardware_bridge::app_label(p)).clone(),
                })
                .collect();
            log::info!("privacy: {kind} {} by {pkg}", if on { "on" } else { "off" });
            hardware_bridge::set_privacy(list);
        }
        hardware_bridge::set_privacy(Vec::new());
    });
    tx
}
