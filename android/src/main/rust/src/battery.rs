//! Battery status reader for Android
//!
//! Reads battery information from sysfs, which is available without root; some phones keep those
//! files from apps, and there Android's battery service is asked.

use std::fs;
use std::path::Path;

/// Battery status information
#[derive(Debug, Clone)]
pub struct BatteryStatus {
    /// Battery level as percentage (0-100)
    pub level: i32,
    /// Whether the battery is currently charging
    pub charging: bool,
}

impl Default for BatteryStatus {
    fn default() -> Self {
        BatteryStatus {
            level: 50,
            charging: false,
        }
    }
}

/// The battery's status: from sysfs, else from Android
pub fn read_battery_status() -> BatteryStatus {
    // Common paths for battery info on Android
    ["battery", "Battery", "bms"]
        .iter()
        .find_map(|name| from_sysfs(&Path::new("/sys/class/power_supply").join(name)))
        .or_else(|| crate::hardware_bridge::android_battery().and_then(from_android))
        .unwrap_or_default()
}

/// A power supply folder's level and status; None when the app can't read them
fn from_sysfs(dir: &Path) -> Option<BatteryStatus> {
    let level = fs::read_to_string(dir.join("capacity")).ok()?.trim().parse::<i32>().ok()?;
    // "Charging", "Discharging", "Full", "Not charging" or "Unknown"
    let status = fs::read_to_string(dir.join("status")).ok()?.trim().to_lowercase();
    Some(BatteryStatus { level: level.clamp(0, 100), charging: status == "charging" || status == "full" })
}

/// CompositorActivity.batteryState: the level, + 256 while charging or full; negative when unknown
fn from_android(state: i32) -> Option<BatteryStatus> {
    (state >= 0).then(|| BatteryStatus { level: (state & 0xff).clamp(0, 100), charging: state & 0x100 != 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_state_unpacks() {
        let b = from_android(82 + 256).unwrap();
        assert_eq!((b.level, b.charging), (82, true));
        let b = from_android(7).unwrap();
        assert_eq!((b.level, b.charging), (7, false));
        assert!(from_android(-1).is_none());
    }
}
