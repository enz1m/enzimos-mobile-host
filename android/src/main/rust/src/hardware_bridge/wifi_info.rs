//! Wi-Fi: signal bars, networks, status and scan parsing

use super::*;

/// Each enabled SIM's preferred network ("5g" / "4g" / "3g" / "2g") from `cmd phone` (root:
/// reading it needs a privileged permission our app doesn't have)
pub(crate) fn with_network_prefs(mut info: serde_json::Value) -> serde_json::Value {
    if let Some(sims) = info.get_mut("sims").and_then(|v| v.as_array_mut()) {
        for sim in sims {
            let enabled = sim.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false);
            let Some(slot) = sim.get("slot").and_then(|v| v.as_i64()).filter(|s| (0..4).contains(s)) else { continue };
            if !enabled {
                continue;
            }
            let Ok(out) = run_su(&format!("cmd phone get-allowed-network-types-for-users -s {slot}")) else { continue };
            let types: Vec<&str> = out.trim().split('|').map(str::trim).collect();
            let has = |n: &str| types.iter().any(|t| *t == n);
            let pref = if has("NR") {
                "5g"
            } else if has("LTE") || has("LTE_CA") {
                "4g"
            } else if has("UMTS") || has("HSPA") || has("HSPA+") || has("HSDPA") {
                "3g"
            } else {
                "2g"
            };
            if !out.trim().is_empty() {
                sim["pref_network"] = serde_json::Value::from(pref);
            }
            // 4G / Wi-Fi calling state (a switch where the carrier lets the user change it,
            // shown as set by the carrier otherwise)
            {
                let sub = sim.get("sub_id").and_then(|v| v.as_i64()).unwrap_or(-1) as i32;
                if let Ok(line) = root_phone_output("ims_state", sub, "") {
                    sim["volte"] = serde_json::Value::from(line.contains("volte=1"));
                    sim["wfc"] = serde_json::Value::from(line.contains("wfc=1"));
                }
            }
        }
    }
    info
}

/// Wi-Fi strength as 0–4 bars (the raw dBm jitters; bars change rarely)
pub(crate) fn wifi_bars(rssi: Option<i32>) -> i32 {
    match rssi {
        Some(r) if r >= -55 => 4,
        Some(r) if r >= -66 => 3,
        Some(r) if r >= -77 => 2,
        Some(r) if r >= -88 => 1,
        Some(_) => 0,
        None => -1,
    }
}

pub(crate) fn query_wifi_networks() -> Vec<WifiNetworkEntry> {
    let Ok(out) = run_su("cmd wifi list-scan-results 2>/dev/null | tail -n +2 | head -n 60") else {
        return Vec::new();
    };
    parse_wifi_scan(&out)
}

/// Connected-network facts from `cmd wifi status` (first WifiInfo line)
pub(crate) fn parse_wifi_status(out: &str) -> Vec<DetailEntry> {
    let Some(info) = out.lines().find(|l| l.trim_start().starts_with("WifiInfo:")) else {
        return Vec::new();
    };
    let field = |key: &str| -> Option<String> {
        let i = info.find(&format!("{key}: "))? + key.len() + 2;
        let rest = &info[i..];
        let end = rest.find(", ").unwrap_or(rest.len());
        Some(rest[..end].trim().to_owned())
    };
    let mut v = Vec::new();
    let mut push = |label: &str, value: Option<String>| {
        if let Some(value) = value.filter(|x| !x.is_empty() && x != "<none>") {
            v.push(DetailEntry { label: label.to_owned(), value });
        }
    };
    push("IP address", field("IP").map(|x| x.trim_start_matches('/').to_owned()));
    push(
        "Signal",
        field("RSSI").map(|r| {
            let dbm: i32 = r.parse().unwrap_or(-100);
            let q = if dbm >= -55 { "Excellent" } else if dbm >= -67 { "Good" } else if dbm >= -78 { "Fair" } else { "Weak" };
            format!("{q} ({dbm} dBm)")
        }),
    );
    push(
        "Frequency",
        field("Frequency").map(|f| {
            let mhz: u32 = f.trim_end_matches("MHz").parse().unwrap_or(0);
            let band = if mhz >= 5925 { "6 GHz" } else if mhz >= 4900 { "5 GHz" } else { "2.4 GHz" };
            format!("{band} ({mhz} MHz)")
        }),
    );
    push("Standard", field("Wi-Fi standard").map(|s| match s.as_str() {
        "11ax" => "Wi-Fi 6 (802.11ax)".to_owned(),
        "11ac" => "Wi-Fi 5 (802.11ac)".to_owned(),
        "11n" => "Wi-Fi 4 (802.11n)".to_owned(),
        "11be" => "Wi-Fi 7 (802.11be)".to_owned(),
        o => o.to_owned(),
    }));
    push("Link speed", field("Link speed"));
    let sec = if info.contains("wpa3") || info.contains("sae") {
        Some("WPA3".to_owned())
    } else if info.contains("wpa2") {
        Some("WPA2".to_owned())
    } else if info.contains("Security type: 0") {
        Some("Open".to_owned())
    } else {
        None
    };
    push("Security", sec);
    v
}

/// Parse `cmd wifi list-scan-results` rows:
/// `BSSID  Frequency  RSSI(e.g. -86(0:-96/1:-86))  Age  [SSID words…]  [Flags]`
/// Hidden networks (no SSID) are skipped; one entry per SSID (strongest), strongest first.
pub(crate) fn parse_wifi_scan(out: &str) -> Vec<WifiNetworkEntry> {
    let mut best: std::collections::HashMap<String, WifiNetworkEntry> = std::collections::HashMap::new();
    for line in out.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 5 {
            continue;
        }
        let rssi = cols[2]
            .split('(')
            .next()
            .and_then(|v| v.parse::<i32>().ok())
            .unwrap_or(-90);
        let flags_at = cols.iter().rposition(|c| c.starts_with('[')).unwrap_or(cols.len());
        if flags_at <= 4 {
            continue; // hidden SSID
        }
        let ssid = cols[4..flags_at].join(" ");
        let flags = cols[flags_at..].join("");
        let secured = flags.contains("WPA") || flags.contains("WEP") || flags.contains("SAE") || flags.contains("RSN");
        let e = best.entry(ssid.clone()).or_insert(WifiNetworkEntry { ssid, rssi, secured });
        if rssi > e.rssi {
            e.rssi = rssi;
        }
    }
    let mut res: Vec<WifiNetworkEntry> = best.into_values().collect();
    res.sort_by(|a, b| b.rssi.cmp(&a.rssi));
    res.truncate(20);
    res
}

/// A saved network's MAC address privacy (`EnzWifiRoot`, root): 0 the device's own MAC, 1 / 2 a
/// random one (kept / per connection), 3 Android decides (random by default)
pub(crate) fn wifi_mac_mode(ssid: &str) -> Option<u8> {
    let out = wifi_root(&format!("mac {}", hex(ssid))).ok()?;
    out.lines().find_map(|l| l.trim().strip_prefix("mac ").and_then(|m| m.trim().parse().ok()))
}

/// Use a random MAC (Android's default, automatic) or the device's own on this saved network; Android
/// reconnects to it (a new MAC needs a new connection)
pub(crate) fn set_wifi_mac_random(ssid: &str, random: bool) -> Result<(), String> {
    wifi_root(&format!("setmac {} {}", hex(ssid), if random { 3 } else { 0 })).map(|_| ())
}

/// The details entry for the connected network: how it shows its MAC address
pub(crate) fn privacy_entry(ssid: &str) -> Option<DetailEntry> {
    let value = match wifi_mac_mode(ssid)? {
        0 => "Device MAC",
        _ => "Randomized MAC",
    };
    Some(DetailEntry { label: "Privacy".to_owned(), value: value.to_owned() })
}

fn hex(s: &str) -> String {
    s.bytes().map(|b| format!("{b:02x}")).collect()
}

fn wifi_root(args: &str) -> Result<String, String> {
    let apk = apk_path()
        .filter(|a| a.chars().all(|c| c.is_ascii_alphanumeric() || "/._-=~".contains(c)))
        .ok_or("no APK path")?;
    let out = run_su(&format!("CLASSPATH={apk} app_process /system/bin com.example.compositorapp.EnzWifiRoot {args}"))?;
    match out.lines().last().map(str::trim) {
        Some("ok") => Ok(out),
        other => Err(other.unwrap_or("no answer").to_owned()),
    }
}
