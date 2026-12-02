//! Privacy indicators: which Android apps use the camera, microphone or location.
//!
//! SystemUI's green/orange dots would be drawn over our status bar, so they are switched off
//! (DeviceConfig `privacy` flags) and the shell shows the same information itself. The signal
//! comes from a root helper in our APK (`PrivacyWatcher.java`) that watches "active" app ops.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};

use crate::hardware_bridge::{self, PrivacyUse};

const OWN_PACKAGE: &str = "com.example.compositorapp";

fn kind_of(op: &str) -> Option<&'static str> {
    match op {
        "android:camera" | "android:phone_call_camera" => Some("camera"),
        "android:record_audio" | "android:phone_call_microphone" => Some("mic"),
        "android:monitor_location_high_power" => Some("location"),
        _ => None,
    }
}

fn su_path() -> Option<&'static str> {
    ["/system/bin/su", "/debug_ramdisk/su", "/sbin/su"]
        .into_iter()
        .find(|p| std::path::Path::new(p).exists())
}

/// Hide SystemUI's indicators (the shell draws its own). Re-applied at every start, since a
/// config sync could turn them back on.
fn hide_system_dots() {
    let _ = crate::su::output(
        "device_config put privacy camera_mic_icons_enabled false; \
         device_config put privacy location_indicators_enabled false",
    );
}

/// Run the watcher for the compositor's lifetime (restarted if it dies)
pub fn start() {
    let _ = std::thread::Builder::new().name("privacy".into()).spawn(|| {
        if su_path().is_none() {
            return;
        }
        hide_system_dots();
        let mut backoff = 1u64;
        loop {
            // The APK path comes over JNI: wait until the activity is up
            let Some(apk) = hardware_bridge::apk_path()
                .filter(|a| a.chars().all(|c| c.is_ascii_alphanumeric() || "/._-=~".contains(c)))
            else {
                std::thread::sleep(std::time::Duration::from_secs(1));
                continue;
            };
            // (vfork spawn: a fork at the compositor's start could hang before exec)
            let child = crate::su::spawn_piped(&format!(
                "CLASSPATH={apk} exec app_process /system/bin com.example.compositorapp.PrivacyWatcher"
            ));
            let Some(mut child) = child else {
                std::thread::sleep(std::time::Duration::from_secs(backoff));
                backoff = (backoff * 2).min(60);
                continue;
            };
            // keep stdin open: the watcher exits when it closes (with us)
            let _stdin = child.stdin.take();
            let started = std::time::Instant::now();
            // (kind, package) -> number of active ops
            let mut active: BTreeMap<(&'static str, String), u32> = BTreeMap::new();
            let mut labels: BTreeMap<String, String> = BTreeMap::new();
            if let Some(out) = child.stdout.take() {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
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
            }
            child.kill();
            child.wait();
            hardware_bridge::set_privacy(Vec::new());
            if started.elapsed().as_secs() > 60 {
                backoff = 1;
            }
            log::warn!("privacy watcher exited; restarting in {backoff}s");
            std::thread::sleep(std::time::Duration::from_secs(backoff));
            backoff = (backoff * 2).min(60);
        }
    });
}
