//! Demo mode, for screen recordings (marketing): while `<shared>/demo-mode` exists, the bridge
//! shows made-up calls, texts, contacts and notifications from `<shared>/demo-data.json` instead
//! of the phone's, and swallows calls and texts (nothing real is dialled, sent or marked read).
//! The phone's own data is never touched: removing the marker brings it all back.
//!
//! demo-data.json: { "contacts": [{name, number}],
//!                   "calls": [{name, number, type: Incoming|Outgoing|Missed|…, ago_min, duration_s}],
//!                   "sms": [{address, body, incoming, ago_min}],
//!                   "notifications": [{app, title, text, ago_min, key?}] }
//! (times relative to when demo mode was switched on, so a recording looks fresh)

use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize, Serializer};

use super::{CallLogEntry, ContactEntry, NotificationItem, SmsEntry};

fn marker() -> String {
    format!("{}/demo-mode", crate::SHARED_DIR)
}
fn data_path() -> String {
    format!("{}/demo-data.json", crate::SHARED_DIR)
}

/// Demo mode is on (checked at most every half second)
pub(crate) fn active() -> bool {
    static LAST: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let Ok(mut last) = LAST.lock() else { return false };
    if let Some((at, on)) = *last {
        if at.elapsed() < Duration::from_millis(500) {
            return on;
        }
    }
    let on = std::path::Path::new(&marker()).exists();
    *last = Some((Instant::now(), on));
    on
}

#[derive(Deserialize, Default, Clone)]
struct Data {
    #[serde(default)]
    contacts: Vec<ContactEntry>,
    #[serde(default)]
    calls: Vec<Call>,
    #[serde(default)]
    sms: Vec<Sms>,
    #[serde(default)]
    notifications: Vec<Notif>,
}
#[derive(Deserialize, Clone)]
struct Call {
    name: String,
    number: String,
    #[serde(rename = "type")]
    kind: String,
    ago_min: u64,
    #[serde(default)]
    duration_s: u64,
}
#[derive(Deserialize, Clone)]
struct Sms {
    address: String,
    body: String,
    incoming: bool,
    ago_min: u64,
}
#[derive(Deserialize, Clone)]
struct Notif {
    app: String,
    title: String,
    text: String,
    ago_min: u64,
    #[serde(default)]
    key: String,
}

/// The demo data (re-read when the file changes); empty if missing or broken
fn data() -> Data {
    static CACHE: Mutex<Option<(SystemTime, Data)>> = Mutex::new(None);
    let path = data_path();
    let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    let Ok(mut cache) = CACHE.lock() else { return Data::default() };
    if let (Some(m), Some((at, d))) = (mtime, cache.as_ref()) {
        if *at == m {
            return d.clone();
        }
    }
    let d = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<Data>(&s).map_err(|e| log::warn!("demo data: {e}")).ok())
        .unwrap_or_default();
    if let Some(m) = mtime {
        *cache = Some((m, d.clone()));
    }
    d
}

/// The demo's "now": when demo mode was switched on (the marker's mtime). Fixed, so the made-up
/// items keep their times (a time that moved with every state would make the shell show each
/// notification as new again, its banner coming back every few seconds)
fn now_ms() -> u64 {
    std::fs::metadata(marker())
        .and_then(|m| m.modified())
        .unwrap_or_else(|_| SystemTime::now())
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(crate) fn call_log() -> Vec<CallLogEntry> {
    let now = now_ms();
    data()
        .calls
        .into_iter()
        .map(|c| CallLogEntry {
            number: c.number,
            name: c.name,
            call_type: c.kind,
            date: now.saturating_sub(c.ago_min * 60_000).to_string(),
            duration: c.duration_s.to_string(),
            presentation: 1,
            app: String::new(),
            app_package: String::new(),
        })
        .collect()
}

pub(crate) fn sms_list() -> Vec<SmsEntry> {
    let now = now_ms();
    let mut v: Vec<SmsEntry> = data()
        .sms
        .into_iter()
        .map(|s| SmsEntry {
            address: s.address,
            body: s.body,
            date: now.saturating_sub(s.ago_min * 60_000).to_string(),
            incoming: s.incoming,
        })
        .collect();
    v.sort_by(|a, b| b.date.parse::<u64>().unwrap_or(0).cmp(&a.date.parse::<u64>().unwrap_or(0)));
    v
}

pub(crate) fn contacts() -> Vec<ContactEntry> {
    let mut v = data().contacts;
    v.sort_by_key(|c| c.name.to_lowercase());
    v
}

fn content_hash(n: &Notif) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (&n.app, &n.title, &n.text, n.ago_min).hash(&mut h);
    h.finish()
}

fn notification_items() -> Vec<NotificationItem> {
    let now = now_ms() / 1000;
    data()
        .notifications
        .into_iter()
        .enumerate()
        .map(|(i, n)| NotificationItem {
            when: now.saturating_sub(n.ago_min * 60),
            // keyed by content: a notification in a new data set is new to the shell (a key by
            // position could be one the shell has already seen: no banner, no badge)
            key: if n.key.is_empty() { format!("0|demo|{i}-{:x}|demo|0", content_hash(&n)) } else { n.key.clone() },
            app: n.app,
            title: n.title,
            text: n.text,
            clearable: true,
            pkg: String::new(), app_label: String::new(), channel: String::new(), channel_name: String::new(), importance: 0, progress: None, has_intent: true, actions: Vec::new(),
        })
        .collect()
}

/// The notifications the shell is shown: the demo ones in demo mode
pub(crate) fn notifications(real: &[NotificationItem]) -> Vec<NotificationItem> {
    if active() { notification_items() } else { real.to_vec() }
}

/// `serialize_with` for HardwareState::notifications: every state the shell gets goes through it
pub(crate) fn serialize_notifications<S: Serializer>(real: &[NotificationItem], s: S) -> Result<S::Ok, S::Error> {
    if active() { notification_items().serialize(s) } else { real.serialize(s) }
}

/// SIM names in demo mode: "SIM 1", "SIM 2" (never the carrier's)
pub(crate) fn scrub_sims(sims: &mut [super::SimEntry]) {
    if active() {
        for sim in sims.iter_mut() {
            sim.name = format!("SIM {}", sim.slot + 1);
        }
    }
}

/// Settings → Mobile network in demo mode: no carrier, SIM name or phone number of the phone's
pub(crate) fn scrub_mobile_info(info: &mut serde_json::Value) {
    if !active() {
        return;
    }
    if let Some(sims) = info.get_mut("sims").and_then(|s| s.as_array_mut()) {
        for sim in sims {
            let slot = sim.get("slot").and_then(|v| v.as_i64()).unwrap_or(0);
            sim["name"] = serde_json::json!(format!("SIM {}", slot + 1));
            sim["carrier"] = serde_json::json!("Carrier");
            sim["number"] = serde_json::json!(format!("+1 555 019{slot}"));
        }
    }
}

/// `serialize_with` for the state's place / name strings: generic ones in demo mode
pub(crate) fn serialize_ssid<S: Serializer>(real: &Option<String>, s: S) -> Result<S::Ok, S::Error> {
    if active() { real.as_ref().map(|_| "Home Wi-Fi").serialize(s) } else { real.serialize(s) }
}
pub(crate) fn serialize_bt_device<S: Serializer>(real: &Option<String>, s: S) -> Result<S::Ok, S::Error> {
    if active() { real.as_ref().map(|_| "Headphones").serialize(s) } else { real.serialize(s) }
}
/// (a generic zone name in place of the real one)
pub(crate) fn serialize_timezone<S: Serializer>(real: &String, s: S) -> Result<S::Ok, S::Error> {
    if active() { "Europe/London".serialize(s) } else { real.serialize(s) }
}
