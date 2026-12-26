//! The Android settings behind the shell's Settings pages that have no command of their own
//! (System → Date & time / Developer options, Network → Private DNS / Data Saver / NFC, Display →
//! refresh rate / always-on / wake gestures / screen saver / colour inversion and correction,
//! Security → Location). Only the settings listed here are
//! read or changed, each value checked against its kind: the bridge admits only root and the
//! app, and this keeps it from becoming a general `settings put`.

use super::*;
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// 0 / 1
    Bool,
    /// one of these words
    Choice(&'static [&'static str]),
    /// a host name (Private DNS provider)
    Host,
    /// an animation scale, 0–10
    Scale,
    /// a refresh rate in Hz, 0–240; empty: Android's default (the setting removed)
    Rate,
}

/// (table, name, kind)
const KEYS: &[(&str, &str, Kind)] = &[
    ("global", "private_dns_mode", Kind::Choice(&["off", "opportunistic", "hostname"])),
    ("global", "private_dns_specifier", Kind::Host),
    ("global", "auto_time", Kind::Bool),
    ("global", "auto_time_zone", Kind::Bool),
    ("global", "development_settings_enabled", Kind::Bool),
    ("global", "adb_enabled", Kind::Bool),
    ("global", "stay_on_while_plugged_in", Kind::Choice(&["0", "7"])),
    ("global", "window_animation_scale", Kind::Scale),
    ("global", "transition_animation_scale", Kind::Scale),
    ("global", "animator_duration_scale", Kind::Scale),
    ("system", "show_touches", Kind::Bool),
    ("system", "pointer_location", Kind::Bool),
    ("system", "peak_refresh_rate", Kind::Rate),
    ("system", "min_refresh_rate", Kind::Rate),
    ("secure", "doze_always_on", Kind::Bool),
    ("secure", "double_tap_to_wake", Kind::Bool),
    ("secure", "wake_gesture_enabled", Kind::Bool),
    ("secure", "screensaver_enabled", Kind::Bool),
    ("secure", "screensaver_activate_on_sleep", Kind::Bool),
    ("secure", "screensaver_activate_on_dock", Kind::Bool),
    // Android's colour transforms (SurfaceFlinger's, so the whole screen: the shell too)
    ("secure", "accessibility_display_inversion_enabled", Kind::Bool),
    ("secure", "accessibility_display_daltonizer_enabled", Kind::Bool),
    // 0 grayscale, 11 red-weak (protanomaly), 12 green-weak (deuteranomaly), 13 blue-yellow (tritanomaly)
    ("secure", "accessibility_display_daltonizer", Kind::Choice(&["0", "11", "12", "13"])),
    ("secure", "reduce_bright_colors_activated", Kind::Bool),
    // Emergency SOS: the power button pressed five times (Android's countdown, then the call)
    ("secure", "emergency_gesture_enabled", Kind::Bool),
    ("secure", "emergency_gesture_sound_enabled", Kind::Bool),
];

/// Android's own screens the pages hand flows over to: (name, how to find it). Standard intents
/// where Android has one, else AOSP Settings' class; each looked up on the device, so a ROM without
/// it just doesn't get the row
const SCREENS: &[(&str, &str)] = &[
    ("tether", "-a android.settings.TETHER_SETTINGS"),
    ("vpn", "-a android.settings.VPN_SETTINGS"),
    ("cast", "-a android.settings.CAST_SETTINGS"),
    ("dreams", "-a android.settings.DREAM_SETTINGS"),
    ("date", "-a android.settings.DATE_SETTINGS"),
    ("locale", "-a android.settings.LOCALE_SETTINGS"),
    ("dev", "-a android.settings.APPLICATION_DEVELOPMENT_SETTINGS"),
    ("backup", "-n com.android.settings/.backup.UserBackupSettingsActivity"),
    ("factory_reset", "-n 'com.android.settings/.Settings$FactoryResetActivity'"),
    ("reset_mobile", "-n 'com.android.settings/.Settings$ResetMobileNetworkSettingsActivity'"),
];

/// Build properties shown in System update and Developer options
const PROPS: &[&str] = &[
    "ro.build.version.release",
    "ro.build.version.security_patch",
    "ro.lineage.display.version",
    "service.adb.tcp.port",
    "persist.adb.tcp.port",
    "persist.sys.timezone",
];

#[derive(Serialize, Debug, PartialEq)]
pub(crate) struct Item {
    /// "global/auto_time", "prop/ro.build…", or a state: "nfc" (on / off / empty: no NFC),
    /// "data_saver" (enabled / disabled), "refresh_rates" ("60,90,120,144")
    pub key: String,
    pub value: String,
}

fn valid(kind: Kind, value: &str) -> bool {
    match kind {
        Kind::Bool => value == "0" || value == "1",
        Kind::Choice(words) => words.contains(&value),
        Kind::Host => {
            !value.is_empty()
                && value.len() <= 253
                && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
                && !value.starts_with(['.', '-'])
        }
        Kind::Scale => value.parse::<f32>().is_ok_and(|v| (0.0..=10.0).contains(&v)) && value.len() <= 5,
        Kind::Rate => {
            value.is_empty() || (value.parse::<f32>().is_ok_and(|v| (0.0..=240.0).contains(&v)) && value.len() <= 8)
        }
    }
}

/// Every listed setting, the build properties and the states, in one root shell
pub(crate) fn read_all() -> Vec<Item> {
    let props: String = PROPS.iter().map(|p| format!("printf 'prop/{p}=%s\\n' \"$(getprop {p})\"; ")).collect();
    // the screens, looked up side by side (each a second's binder round trip on its own)
    let screens: String = SCREENS
        .iter()
        .map(|(name, how)| {
            format!(
                "(c=$(cmd package resolve-activity --brief {how} 2>/dev/null | tail -1); \
                 case \"$c\" in */*) printf 'screen/{name}=%s\\n' \"$c\";; esac) & "
            )
        })
        .collect();
    // what the device has: features Android's own Settings checks the same way (framework
    // resources, the sensor list, the services); unknown counts as absent
    let features = "printf 'feature/aod=%s\\n' \"$(cmd overlay lookup android android:bool/config_dozeAlwaysOnDisplayAvailable 2>/dev/null | tail -1)\"; \
         printf 'feature/dreams=%s\\n' \"$(cmd overlay lookup android android:bool/config_dreamsSupported 2>/dev/null | tail -1)\"; \
         dumpsys sensorservice 2>/dev/null | grep -q -i 'android.sensor.wake_gesture' && echo feature/lift_to_wake=true; \
         cmd -l 2>/dev/null | grep -q -w time_zone_detector && echo feature/time_detector=true; \
         printf 'feature/extra_dim=%s\\n' \"$(cmd overlay lookup android android:bool/config_reduceBrightColorsAvailable 2>/dev/null | tail -1)\"; ";
    let script = format!(
        "echo '#global'; settings list global; echo '#secure'; settings list secure; echo '#system'; settings list system; \
         echo '#'; printf 'nfc=%s\\n' \"$(dumpsys nfc 2>/dev/null | grep -m1 -o 'mState=[a-z_]*' | cut -d= -f2)\"; \
         printf 'location=%s\\n' \"$(cmd location is-location-enabled 2>/dev/null | grep -o -E -m1 'true|false')\"; \
         printf 'data_saver=%s\\n' \"$(cmd netpolicy get restrict-background 2>/dev/null | grep -o -E 'enabled|disabled')\"; \
         printf 'adb_tls_port=%s\\n' \"$(dumpsys adb 2>/dev/null | sed -n 's/^[[:space:]]*tls_port=\\([0-9]*\\)$/\\1/p' | head -1)\"; \
         if listeners=$(ss -ltnp 2>/dev/null); then printf 'adb_listeners=%s\\n' \"$(echo \"$listeners\" | awk '/\"adbd\"/ {{sub(/^.*:/, \"\", $4); print $4}}' | tr '\\n' ' ')\"; fi; \
         printf 'refresh_rates=%s\\n' \"$(dumpsys display 2>/dev/null | grep -m1 -o 'supportedRefreshRates \\[[^]]*\\]')\"; {props}{features}{screens}wait"
    );
    parse(&run_su(&script).unwrap_or_default())
}

fn parse(out: &str) -> Vec<Item> {
    let mut items = Vec::new();
    let mut table = "";
    for line in out.lines() {
        if let Some(t) = line.strip_prefix('#') {
            table = match t {
                "global" => "global",
                "secure" => "secure",
                "system" => "system",
                _ => "",
            };
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        if table.is_empty() {
            let value = if k == "refresh_rates" {
                // "supportedRefreshRates [144.00002, 120.00001, 90.0, 60.000004]" → "60,90,120,144"
                let mut rates: Vec<u32> = v
                    .split(|c: char| !(c.is_ascii_digit() || c == '.'))
                    .filter_map(|x| x.parse::<f32>().ok())
                    .map(|r| r.round() as u32)
                    .filter(|r| *r > 0)
                    .collect();
                rates.sort_unstable();
                rates.dedup();
                rates.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
            } else if k.starts_with("feature/") {
                // a resource that points at another prints "@17891912 -> true": its last word
                v.split_whitespace().last().unwrap_or("").to_owned()
            } else {
                v.trim().to_owned()
            };
            if k == "nfc"
                || k == "location"
                || k == "data_saver"
                || k == "refresh_rates"
                || k == "adb_tls_port"
                || k == "adb_listeners"
                || k.starts_with("prop/")
                || k.starts_with("feature/")
                || k.starts_with("screen/")
            {
                items.push(Item { key: k.to_owned(), value });
            }
        } else if (table == "global" && k == "adb_wifi_enabled") || KEYS.iter().any(|(t, n, _)| *t == table && *n == k) {
            items.push(Item { key: format!("{table}/{k}"), value: v.trim().to_owned() });
        }
    }
    items
}

/// Change one listed setting ("table/name"); an empty Rate puts Android's default back
pub(crate) fn set(key: &str, value: &str) -> Result<(), String> {
    let (table, name) = key.split_once('/').ok_or("not table/name")?;
    let &(_, _, kind) = KEYS
        .iter()
        .find(|(t, n, _)| *t == table && *n == name)
        .ok_or_else(|| format!("{key}: not a setting the shell changes"))?;
    if !valid(kind, value) {
        return Err(format!("{key}: invalid value"));
    }
    let cmd = if value.is_empty() {
        format!("settings delete {table} {name}")
    } else {
        format!("settings put {table} {name} {value}")
    };
    run_su(&cmd).map(|_| ())
}

/// An installed app's package name that may be blocked (not Android's own, not ours)
fn valid_package(p: &str) -> bool {
    p.contains('.')
        && p.len() < 200
        && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
        && !matches!(p, "android" | "com.android.systemui" | "com.android.phone" | "dev.enzim.mobile")
}

/// A system change that is a command rather than a setting: nfc / data_saver (on|off), location
/// (true|false; Android 11+), auto_time / auto_time_zone (true|false), time_zone (an Olson ID),
/// notif_block / notif_allow (a package name)
pub(crate) fn action(action: &str, value: &str) -> Result<(), String> {
    let on = match value {
        "on" | "true" => Some(true),
        "off" | "false" => Some(false),
        _ => None,
    };
    let cmd = match (action, on) {
        ("nfc", Some(on)) => format!("svc nfc {}", if on { "enable" } else { "disable" }),
        ("data_saver", Some(on)) => format!("cmd netpolicy set restrict-background {on}"),
        ("location", Some(on)) => format!("cmd location set-location-enabled {on}"),
        // (the detectors since Android 12; before them the plain settings)
        ("auto_time", Some(on)) => format!(
            "if cmd -l | grep -q -w time_detector; then cmd time_detector set_auto_detection_enabled {on}; \
             else settings put global auto_time {}; fi",
            u8::from(on)
        ),
        ("auto_time_zone", Some(on)) => format!(
            "if cmd -l | grep -q -w time_zone_detector; then cmd time_zone_detector set_auto_detection_enabled {on}; \
             else settings put global auto_time_zone {}; fi",
            u8::from(on)
        ),
        // an Android app's notifications off / on in Android itself, as its own switch does (the
        // notification permission): it no longer posts, rings or buzzes. Android's own packages
        // can't be blocked (it refuses; the shell hides them instead)
        ("notif_block" | "notif_allow", _) if valid_package(value) => format!(
            "pm {} {value} android.permission.POST_NOTIFICATIONS 2>/dev/null; true",
            if action == "notif_block" { "revoke" } else { "grant" }
        ),
        ("time_zone", _) if valid_zone(value) => {
            format!("cmd time_zone_detector suggest_manual_time_zone --zone_id {value}")
        }
        _ => return Err(format!("{action}: not a system action the shell runs ({value})")),
    };
    let out = run_su(&cmd)?;
    // (the detectors answer a refused suggestion in their output, with success)
    if out.to_lowercase().contains("false") && action == "time_zone" {
        return Err("Android didn't take the time zone (is automatic time zone on?)".to_owned());
    }
    Ok(())
}

/// "Europe/Paris", "America/Argentina/Buenos_Aires", "Etc/GMT+1", "UTC"
fn valid_zone(z: &str) -> bool {
    !z.is_empty()
        && z.len() <= 64
        && !z.contains("..")
        && !z.starts_with(['/', '-', '+'])
        && z.chars().all(|c| c.is_ascii_alphanumeric() || "/_+-".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_listed_settings_with_valid_values() {
        assert!(valid(Kind::Bool, "1") && !valid(Kind::Bool, "1; reboot"));
        assert!(valid(Kind::Host, "dns.quad9.net") && !valid(Kind::Host, "a b") && !valid(Kind::Host, "-x"));
        assert!(!valid(Kind::Host, "x;reboot") && !valid(Kind::Host, ""));
        assert!(valid(Kind::Scale, "0.5") && !valid(Kind::Scale, "11") && !valid(Kind::Scale, "1e9"));
        assert!(valid(Kind::Rate, "") && valid(Kind::Rate, "144.0") && !valid(Kind::Rate, "999"));
        assert!(valid(Kind::Choice(&["0", "7"]), "7") && !valid(Kind::Choice(&["0", "7"]), "3"));
        assert!(set("global/airplane_mode_on", "1").is_err());
        assert!(set("global/auto_time", "2").is_err());
        assert!(set("nonsense", "1").is_err());
    }

    #[test]
    fn zones_and_actions_are_checked() {
        assert!(valid_zone("Europe/Paris") && valid_zone("Etc/GMT+1") && valid_zone("America/Argentina/Buenos_Aires"));
        assert!(!valid_zone("../etc") && !valid_zone("Europe/Paris; reboot") && !valid_zone("/x") && !valid_zone(""));
        assert!(action("location", "1; reboot").is_err());
        assert!(action("nfc", "maybe").is_err() && action("reboot", "on").is_err() && action("time_zone", "a b").is_err());
        assert!(valid_package("org.telegram.messenger") && valid_package("com.whatsapp"));
        assert!(!valid_package("android") && !valid_package("com.android.phone") && !valid_package("x; reboot"));
        assert!(!valid_package("dev.enzim.mobile") && !valid_package("a b.c"));
        assert!(action("notif_block", "android").is_err() && action("notif_allow", "com.x;reboot").is_err());
    }

    #[test]
    fn reads_the_listed_settings_and_states() {
        let out = "#global\nauto_time=1\nairplane_mode_on=0\n#secure\ndoze_always_on=0\n#system\nshow_touches=0\n#\n\
                   nfc=on\nlocation=true\ndata_saver=disabled\nrefresh_rates=supportedRefreshRates [144.00002, 120.00001, 90.0, 60.000004]\n\
                   prop/ro.build.version.release=16\nfeature/aod=false\nfeature/extra_dim=@17891912 -> true\n\
                   screen/vpn=com.android.settings/.Settings$VpnSettingsActivity\n";
        let items = parse(out);
        let get = |k: &str| items.iter().find(|i| i.key == k).map(|i| i.value.as_str());
        assert_eq!(get("global/auto_time"), Some("1"));
        assert_eq!(get("global/airplane_mode_on"), None);
        assert_eq!(get("secure/doze_always_on"), Some("0"));
        assert_eq!(get("system/show_touches"), Some("0"));
        assert_eq!(get("nfc"), Some("on"));
        assert_eq!(get("data_saver"), Some("disabled"));
        assert_eq!(get("location"), Some("true"));
        assert_eq!(get("refresh_rates"), Some("60,90,120,144"));
        assert_eq!(get("prop/ro.build.version.release"), Some("16"));
        assert_eq!(get("feature/aod"), Some("false"));
        assert_eq!(get("feature/extra_dim"), Some("true"));
        assert_eq!(get("screen/vpn"), Some("com.android.settings/.Settings$VpnSettingsActivity"));
    }
}
