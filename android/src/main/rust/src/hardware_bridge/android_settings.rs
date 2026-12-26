//! Android settings, notifications and time polled for the shell

use super::*;

pub(crate) fn poll_android_settings(st: &mut HardwareState) {
    // Settings now arrive from AndroidSettingsMonitor; only the call-state safety net remains
    let script_call_only = r#"
echo "CALL=$(dumpsys telephony.registry 2>/dev/null | grep -m1 'mCallState=' | sed 's/.*mCallState=//')"
"#;
    // Fast single-invocation shell query for Android settings + call state (fallback)
    let script_full = r#"
echo "TIMEOUT=$(settings get system screen_off_timeout 2>/dev/null)"
echo "DATA=$(settings get global mobile_data 2>/dev/null)"
echo "ZEN=$(settings get global zen_mode 2>/dev/null)"
echo "RINGER=$(settings get global mode_ringer 2>/dev/null)"
echo "VOL_M=$(settings get system volume_music_speaker 2>/dev/null)"
echo "VOL_R=$(settings get system volume_ring_speaker 2>/dev/null)"
echo "VOL_A=$(settings get system volume_alarm_speaker 2>/dev/null)"
echo "CALL=$(dumpsys telephony.registry 2>/dev/null | grep -m1 'mCallState=' | sed 's/.*mCallState=//')"
"#;
    let script = if LIVE_SETTINGS.load(Ordering::Relaxed) {
        script_call_only
    } else {
        script_full
    };
    if let Ok(out) = run_su(script) {
        for line in out.lines() {
            if let Some(v) = line.strip_prefix("TIMEOUT=") {
                if let Ok(ms) = v.trim().parse::<i32>() {
                    st.screen_timeout_sec = (ms / 1000).max(15);
                }
            } else if let Some(v) = line.strip_prefix("DATA=") {
                st.mobile_data_enabled = v.trim() == "1";
            } else if let Some(v) = line.strip_prefix("ZEN=") {
                st.dnd_enabled = v.trim() != "0" && !v.trim().is_empty() && v.trim() != "null";
            } else if let Some(v) = line.strip_prefix("RINGER=") {
                st.ringer_mode = match v.trim() {
                    "0" => "silent".to_owned(),
                    "1" => "vibrate".to_owned(),
                    _ => "normal".to_owned(),
                };
            } else if let Some(v) = line.strip_prefix("VOL_M=") {
                if let Ok(n) = v.trim().parse::<i32>() {
                    st.media_volume = ((n * 100) / 15).clamp(0, 100);
                }
            } else if let Some(v) = line.strip_prefix("VOL_R=") {
                if let Ok(n) = v.trim().parse::<i32>() {
                    st.ring_volume = ((n * 100) / 7).clamp(0, 100);
                }
            } else if let Some(v) = line.strip_prefix("VOL_A=") {
                if let Ok(n) = v.trim().parse::<i32>() {
                    st.alarm_volume = ((n * 100) / 7).clamp(0, 100);
                }
            } else if let Some(v) = line.strip_prefix("CALL=") {
                let first = v.trim().chars().next().unwrap_or('0');
                st.call_state = match first {
                    '1' => "ringing".to_owned(),
                    '2' => "offhook".to_owned(),
                    _ => "idle".to_owned(),
                };
            }
        }
    }

    // Active Android notifications (skip dumpsys when event-driven EnzNotificationListener is active!)
    if !LIVE_NOTIF_LISTENER.load(Ordering::Relaxed) {
        st.notifications = query_notifications();
    }
}

pub(crate) fn query_notifications() -> Vec<NotificationItem> {
    let mut items = Vec::new();
    let Ok(out) = run_su(
        "dumpsys notification --noredact 2>/dev/null | grep -E 'pkg=|android\\.title=|android\\.text=' | head -n 45",
    ) else {
        return items;
    };
    let mut cur_pkg = String::new();
    let mut cur_title = String::new();
    let mut cur_text = String::new();
    for line in out.lines() {
        let t = line.trim();
        if let Some(idx) = t.find("pkg=") {
            if !cur_title.is_empty() && items.len() < 8 {
                items.push(NotificationItem {
                    app: cur_pkg.clone(),
                    title: cur_title.clone(),
                    text: cur_text.clone(),
                    when: 0,
                    key: String::new(),
                    clearable: false,
                    pkg: String::new(), app_label: String::new(), channel: String::new(), channel_name: String::new(), importance: 0, progress: None, has_intent: true, actions: Vec::new(),
                });
            }
            cur_pkg = t[idx + 4..]
                .split_whitespace()
                .next()
                .unwrap_or("")
                .rsplit('.')
                .next()
                .unwrap_or("App")
                .to_owned();
            cur_title.clear();
            cur_text.clear();
        } else if t.contains("android.title=") {
            if let Some(val) = t.split("String (").nth(1) {
                cur_title = val.trim_end_matches(')').to_owned();
            }
        } else if t.contains("android.text=") {
            if let Some(val) = t.split("String (").nth(1) {
                cur_text = val.trim_end_matches(')').to_owned();
            }
        }
    }
    if !cur_title.is_empty() && items.len() < 8 {
        items.push(NotificationItem {
            app: cur_pkg,
            title: cur_title,
            text: cur_text,
            when: 0,
            key: String::new(),
            clearable: false,
            pkg: String::new(), app_label: String::new(), channel: String::new(), channel_name: String::new(), importance: 0, progress: None, has_intent: true, actions: Vec::new(),
        });
    }
    items
}

/// Refresh time zone / 24h / locale from Android (DST-aware offset)
pub(crate) fn poll_time_info(st: &mut HardwareState) -> bool {
    let Ok(json) = call_activity_static_string("getTimeInfoJson") else {
        return false;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&json) else {
        return false;
    };
    let off = v["utc_offset_sec"].as_i64().unwrap_or(0) as i32;
    let tz = v["timezone"].as_str().unwrap_or("").to_owned();
    let h24 = v["time_24h"].as_bool().unwrap_or(true);
    let locale = v["locale"].as_str().unwrap_or("").to_owned();
    let changed = st.utc_offset_sec != off || st.timezone != tz || st.time_24h != h24 || st.locale != locale;
    st.utc_offset_sec = off;
    st.timezone = tz;
    st.time_24h = h24;
    st.locale = locale;
    changed
}
