//! Calls, SMS, contacts and SIMs: Android content queries and root telephony commands

use super::*;

/// Settings → SIMs: change one setting. Privileged ones go through the root helper
/// (EnzPhoneRoot via app_process), network type and mobile data through `cmd phone`.
pub(crate) fn set_sim_setting(sub_id: i32, key: &str, value: &str) -> Result<(), String> {
    if !(-1..10_000).contains(&sub_id) {
        return Err("bad SIM".into());
    }
    let flag = |v: &str| if v == "1" || v == "true" { "1" } else { "0" };
    match key {
        "data" => run_su(&format!("cmd phone data {}", if flag(value) == "1" { "enable" } else { "disable" })).map(|_| ()),
        "network" => {
            // "<slot>:<5g|4g|3g|2g>"
            let (slot, pref) = value.split_once(':').ok_or("bad value")?;
            let slot: u8 = slot.parse().map_err(|_| "bad slot")?;
            let mask = match pref {
                "5g" => NT_NR | NT_LTE | NT_3G | NT_2G,
                "4g" => NT_LTE | NT_3G | NT_2G,
                "3g" => NT_3G | NT_2G,
                "2g" => NT_2G,
                _ => return Err("bad network".into()),
            };
            run_su(&format!("cmd phone set-allowed-network-types-for-users -s {slot} {mask:b}")).map(|_| ())
        }
        "default_data" | "default_voice" | "default_sms" => root_phone(key, sub_id, ""),
        "roaming" | "enabled" | "volte" | "wfc" => root_phone(key, sub_id, flag(value)),
        "name" => {
            let name: String = value.trim().chars().take(30).collect();
            if name.is_empty() {
                return Err("empty name".into());
            }
            let hex: String = name.bytes().map(|b| format!("{b:02x}")).collect();
            root_phone(key, sub_id, &hex)
        }
        _ => Err(format!("unknown setting {key}")),
    }
}

/// Mobile data on with no SIM chosen for data (a new phone, a changed SIM): Android's data switch
/// does nothing then, so the SMS SIM (else the first active one) becomes the data SIM first
pub(crate) fn ensure_data_sim() {
    let Some(info) = call_activity_static_string("mobileInfoJson")
        .ok()
        .and_then(|j| serde_json::from_str::<serde_json::Value>(&j).ok())
    else {
        return;
    };
    let num = |k: &str| info.get(k).and_then(|v| v.as_i64()).unwrap_or(-1);
    if num("default_data") >= 0 {
        return;
    }
    let first = info
        .get("sims")
        .and_then(|s| s.as_array())
        .and_then(|s| s.iter().find_map(|x| x.get("sub_id").and_then(|v| v.as_i64())))
        .unwrap_or(-1);
    let sub = if num("default_sms") >= 0 { num("default_sms") } else { first };
    if sub >= 0 {
        let _ = root_phone("default_data", sub as i32, "");
    }
}

pub(crate) fn root_phone(op: &str, sub_id: i32, arg: &str) -> Result<(), String> {
    root_phone_output(op, sub_id, arg).map(|_| ())
}

/// Run EnzPhoneRoot; Ok(what it printed before "ok")
pub(crate) fn root_phone_output(op: &str, sub_id: i32, arg: &str) -> Result<String, String> {
    let apk = apk_path()
        .filter(|a| a.chars().all(|c| c.is_ascii_alphanumeric() || "/._-=~".contains(c)))
        .ok_or("no APK path")?;
    let out = run_su(&format!(
        "CLASSPATH={apk} app_process /system/bin dev.enzim.mobile.EnzPhoneRoot {op} {sub_id} {arg}"
    ))?;
    let last = out.lines().last().unwrap_or("").trim().to_owned();
    if last == "ok" {
        if op != "ims_state" {
            log::info!("SIM setting {op} (sub {sub_id}) changed");
        }
        Ok(out.lines().rev().nth(1).unwrap_or("").trim().to_owned())
    } else {
        log::warn!("SIM setting {op} (sub {sub_id}): {last}");
        Err(last)
    }
}

pub(crate) fn mark_sms_read(address: &str) {
    let r = (|| -> Result<(), String> {
        let jvm = ACTIVITY_JVM.get().ok_or("no JVM")?;
        let cls = ACTIVITY_CLASS.get().ok_or("no class")?;
        let mut env = jvm.attach_current_thread().map_err(|e| e.to_string())?;
        let class = <&JClass>::from(cls.as_obj());
        let jaddr = env.new_string(address).map_err(|e| e.to_string())?;
        env.call_static_method(class, "markSmsRead", "(Ljava/lang/String;)V", &[JValue::Object(&jaddr)])
            .map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = r {
        log::warn!("mark SMS read: {e}");
    }
}

/// Send a text through CompositorActivity.sendSms (Android SmsManager, our app's SEND_SMS)
pub(crate) fn send_sms(sub_id: i32, number: &str, body: &str) -> Result<(), String> {
    let jvm = ACTIVITY_JVM.get().ok_or("no JVM")?;
    let cls = ACTIVITY_CLASS.get().ok_or("no class")?;
    let mut env = jvm.attach_current_thread().map_err(|e| e.to_string())?;
    let class = <&JClass>::from(cls.as_obj());
    let jnum = env.new_string(number).map_err(|e| e.to_string())?;
    let jbody = env.new_string(body).map_err(|e| e.to_string())?;
    let obj = env
        .call_static_method(
            class,
            "sendSms",
            "(ILjava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
            &[JValue::Int(sub_id), JValue::Object(&jnum), JValue::Object(&jbody)],
        )
        .and_then(|v| v.l())
        .map_err(|e| e.to_string())?;
    let err: String = env.get_string(&jni::objects::JString::from(obj)).map_err(|e| e.to_string())?.into();
    if err.is_empty() {
        log::info!("SMS handed to telephony (sub {sub_id})");
        Ok(())
    } else {
        Err(err)
    }
}

pub(crate) fn sanitize_phone_number(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_digit() || matches!(c, '+' | '*' | '#'))
        .collect()
}

/// What the "phone" topic sees, one line per kind: call state, device state, notifications
pub(crate) fn phone_lines(st: &HardwareState) -> [String; 3] {
    let line = |v: serde_json::Value| {
        let mut j = v.to_string();
        j.push('\n');
        j
    };
    [
        line(serde_json::json!({
            "type": "phone_state",
            "call_state": st.call_state,
            "call_number": st.call_number,
            "call_name": st.call_name,
            "call_muted": st.call_muted,
            "call_speaker": st.call_speaker,
        })),
        line(serde_json::json!({
            "type": "device_state",
            "battery_level": st.battery_level,
            "battery_charging": st.battery_charging,
            "wifi_enabled": st.wifi_enabled,
            "wifi_connected": st.wifi_connected,
            "wifi_ssid": if super::demo::active() && st.wifi_ssid.is_some() { "Home Wi-Fi".to_owned() } else { st.wifi_ssid.clone().unwrap_or_default() },
            "wifi_signal": if st.wifi_connected { wifi_bars(st.wifi_rssi) } else { -1 },
            "mobile_data": st.mobile_data_enabled,
            "airplane": st.airplane_mode,
            "bluetooth_enabled": st.bluetooth_enabled,
            "bluetooth_connected": st.bluetooth_connected,
            "bluetooth_device": if super::demo::active() && st.bluetooth_device.is_some() { "Headphones".to_owned() } else { st.bluetooth_device.clone().unwrap_or_default() },
            "ringer_mode": st.ringer_mode,
            "dnd": st.dnd_enabled,
            "torch": st.flashlight_on,
            "torch_available": st.flashlight_available,
            "dark": st.android_dark,
            "brightness": st.brightness,
            "auto_brightness": st.auto_brightness,
            "media_volume": st.media_volume,
            "ring_volume": st.ring_volume,
            "alarm_volume": st.alarm_volume,
            "notification_volume": st.notification_volume,
            "auto_rotate": st.auto_rotate,
            "night_light": st.night_light,
            "screen_timeout": st.screen_timeout_sec,
            "model": st.device_model,
            "android_version": st.android_version,
        })),
        line(serde_json::json!({ "type": "notifications", "items": super::demo::notifications(&st.notifications) })),
    ]
}

/// "phone" topic: each kind only to clients that haven't seen that exact line yet
pub(crate) fn broadcast_phone_state(st: &HardwareState, clients: &Arc<Mutex<Vec<BridgeClient>>>) {
    let Ok(mut list) = clients.lock() else { return };
    if !list.iter().any(|c| c.phone.is_some()) {
        return;
    }
    let lines = phone_lines(st);
    list.retain(|c| {
        let Some(last) = &c.phone else { return true };
        let Ok(mut last) = last.lock() else { return true };
        for (i, l) in lines.iter().enumerate() {
            if last[i] != *l {
                last[i] = l.clone();
                if !c.send(&Arc::from(l.as_bytes())) {
                    return false;
                }
            }
        }
        true
    });
}

/// "phone" topic events (a text arrived / was sent)
pub(crate) fn broadcast_phone_event(clients: &Arc<Mutex<Vec<BridgeClient>>>, bytes: &[u8]) {
    let msg: Arc<[u8]> = Arc::from(bytes);
    if let Ok(mut list) = clients.lock() {
        list.retain(|c| c.phone.is_none() || c.send(&msg));
    }
}

pub(crate) fn query_call_log() -> Vec<CallLogEntry> {
    // Fast path: ContentResolver in our own process (needs the runtime permission)
    if let Ok(json) = call_activity_static_string("queryCallLogJson") {
        if let Ok(items) = serde_json::from_str::<Vec<CallLogEntry>>(&json) {
            return items;
        }
    }
    let Ok(out) = run_su(
        "content query --uri content://call_log/calls --projection number:name:type:date:duration:presentation --sort 'date DESC' 2>/dev/null | head -n 25",
    ) else {
        return Vec::new();
    };
    out.lines()
        .filter(|l| l.starts_with("Row:"))
        .filter_map(|l| {
            let m = parse_content_row(l);
            let number = m.get("number").filter(|s| *s != "NULL").cloned().unwrap_or_default();
            let presentation = m.get("presentation").and_then(|s| s.parse().ok()).unwrap_or(1);
            let name = m
                .get("name")
                .filter(|s| *s != "NULL" && !s.is_empty())
                .cloned()
                .unwrap_or_else(|| number.clone());
            let call_type = match m.get("type").map(|s| s.as_str()) {
                Some("1") => "Incoming",
                Some("2") => "Outgoing",
                Some("3") => "Missed",
                Some("4") => "Voicemail",
                Some("5") => "Rejected",
                Some("6") => "Blocked",
                _ => "Call",
            }
            .to_owned();
            let date = m.get("date").cloned().unwrap_or_default();
            let duration = m.get("duration").cloned().unwrap_or_else(|| "0".to_owned());
            Some(CallLogEntry {
                number,
                name,
                call_type,
                date,
                duration,
                presentation,
                app: String::new(),
                app_package: String::new(),
            })
        })
        .collect()
}

pub(crate) fn query_sms_list() -> Vec<SmsEntry> {
    // Fast path: ContentResolver in our own process (needs the runtime permission)
    if let Ok(json) = call_activity_static_string("querySmsJson") {
        if let Ok(items) = serde_json::from_str::<Vec<SmsEntry>>(&json) {
            return items;
        }
    }
    let Ok(out) = run_su(
        "content query --uri content://sms --projection address:body:date:type --sort 'date DESC' 2>/dev/null | head -n 30",
    ) else {
        return Vec::new();
    };
    out.lines()
        .filter(|l| l.starts_with("Row:"))
        .filter_map(|l| {
            let m = parse_content_row(l);
            let address = m.get("address")?.clone();
            let body = m.get("body").cloned().unwrap_or_default();
            let date = m.get("date").cloned().unwrap_or_default();
            let incoming = m.get("type").map(|s| s == "1").unwrap_or(true);
            Some(SmsEntry {
                address,
                body,
                date,
                incoming,
            })
        })
        .collect()
}

pub(crate) fn query_contacts() -> Vec<ContactEntry> {
    // Fast path: ContentResolver in our own process (needs the runtime permission)
    if let Ok(json) = call_activity_static_string("queryContactsJson") {
        if let Ok(items) = serde_json::from_str::<Vec<ContactEntry>>(&json) {
            return items;
        }
    }
    let Ok(out) = run_su(
        "content query --uri content://com.android.contacts/data/phones --projection display_name:data1 --sort 'display_name ASC' 2>/dev/null | head -n 40",
    ) else {
        return Vec::new();
    };
    out.lines()
        .filter(|l| l.starts_with("Row:"))
        .filter_map(|l| {
            let m = parse_content_row(l);
            let name = m.get("display_name")?.clone();
            let number = m.get("data1")?.clone();
            Some(ContactEntry { name, number })
        })
        .collect()
}

pub(crate) fn parse_content_row(line: &str) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    let body = match line.find(' ') {
        Some(i) => &line[i + 1..],
        None => return map,
    };
    for part in body.split(", ") {
        if let Some((k, v)) = part.split_once('=') {
            map.insert(k.trim().to_owned(), v.trim().to_owned());
        }
    }
    map
}

/// APN credentials must never appear in su arguments, diagnostics or broadcasts.
pub(crate) fn apn_request(request: &serde_json::Value) -> Option<String> {
    use std::io::{Read, Write};
    let apk = apk_path().filter(|a| a.chars().all(|c| c.is_ascii_alphanumeric() || "/._-=~".contains(c)))?;
    let mut child = crate::su::spawn_piped(&format!(
        "CLASSPATH={apk} exec app_process /system/bin dev.enzim.mobile.ApnRoot"
    ))?;
    let mut reply = String::new();
    let written = child.stdin.take().map(|mut input| writeln!(input, "{request}"));
    let read = child.stdout.take().map(|mut output| output.read_to_string(&mut reply));
    child.wait();
    written?.ok()?;
    read?.ok()?;
    Some(reply)
}
