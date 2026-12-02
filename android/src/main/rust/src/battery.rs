//! Battery status reader for Android
//!
//! Reads battery information from sysfs, which is available without root.
//! Falls back to reasonable defaults if files aren't readable.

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

/// Read battery status from sysfs
/// 
/// Android exposes battery info at /sys/class/power_supply/battery/
/// This works without root access.
pub fn read_battery_status() -> BatteryStatus {
    let mut status = BatteryStatus::default();
    
    // Common paths for battery info on Android
    let battery_paths = [
        "/sys/class/power_supply/battery",
        "/sys/class/power_supply/Battery",
        "/sys/class/power_supply/bms",  // Some devices use this
    ];
    
    let mut battery_path: Option<&str> = None;
    for path in &battery_paths {
        if Path::new(path).exists() {
            battery_path = Some(path);
            break;
        }
    }
    
    let Some(base_path) = battery_path else {
        log::warn!("No battery sysfs path found");
        return status;
    };
    
    // Read capacity (battery level percentage)
    let capacity_path = format!("{}/capacity", base_path);
    if let Ok(content) = fs::read_to_string(&capacity_path) {
        if let Ok(level) = content.trim().parse::<i32>() {
            status.level = level.clamp(0, 100);
        }
    } else {
        log::debug!("Could not read battery capacity from {}", capacity_path);
    }
    
    // Read charging status
    // Status can be: "Charging", "Discharging", "Full", "Not charging", "Unknown"
    let status_path = format!("{}/status", base_path);
    if let Ok(content) = fs::read_to_string(&status_path) {
        let charging_status = content.trim().to_lowercase();
        status.charging = charging_status == "charging" || charging_status == "full";
    } else {
        log::debug!("Could not read battery status from {}", status_path);
    }
    
    log::debug!("Battery: {}% {}", status.level, if status.charging { "(charging)" } else { "" });
    
    status
}
