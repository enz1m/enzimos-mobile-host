//! Android's status bar, answered by the shell (`EnzStatusBarRoot`, root, through `app_process`):
//! with SystemUI left out, Android hands its status bar what apps ask of it (toasts first). The
//! helper registers as that status bar while the compositor runs; what it reports goes to the
//! shell as bridge messages (`android_toast` / `android_toast_hide`, `android_prompt` for apps'
//! BiometricPrompt), and the shell's answers to a prompt go back to its stdin. RootServices also routes the
//! independent fingerprint and privacy streams when SystemUI owns the status bar.

use std::io::{BufRead, BufReader, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use super::{apk_path, broadcast, BRIDGE_CLIENTS};

// Serialize command writes and state replay across restarts.
static LISTENING: AtomicBool = AtomicBool::new(false);
static STDIN: Mutex<Option<std::fs::File>> = Mutex::new(None);
// Fail closed until the shell connects. Replay the state after a helper restart.
static LOCKED: AtomicBool = AtomicBool::new(true);

pub(crate) fn locked() -> bool {
    LOCKED.load(Ordering::SeqCst)
}

pub(crate) fn keyguard(locked: bool) {
    LOCKED.store(locked, Ordering::SeqCst);
    answer(if locked { "keyguard locked" } else { "keyguard unlocked" });
}
/// An app's prompt is up with a fingerprint sensor (a finger on the mark is for it)
static PROMPT_FINGER: AtomicBool = AtomicBool::new(false);

/// The shell's answer to the prompt on screen
pub(crate) fn answer(a: &str) {
    if a.contains(['\n', '\r']) {
        return;
    }
    if let Ok(mut g) = STDIN.lock() {
        if let Some(stdin) = g.as_mut() {
            let _ = stdin.write_all(format!("bar {a}\n").as_bytes());
        }
    }
}

pub(super) fn fingerprint(command: &str) -> bool {
    let Ok(mut pipe) = STDIN.lock() else { return false };
    match command {
        "listen" => LISTENING.store(true, Ordering::Relaxed),
        "cancel" => LISTENING.store(false, Ordering::Relaxed),
        _ => {}
    }
    // A listen during startup is replayed as soon as the pipe connects.
    let Some(stdin) = pipe.as_mut() else { return command == "listen" };
    stdin.write_all(format!("fp {command}\n").as_bytes()).is_ok()
}

/// A finger on an under-display sensor's mark while an app's prompt is up: true when it went there
pub(crate) fn touch(down: bool, x: f32, y: f32, size: f32) -> bool {
    if !PROMPT_FINGER.load(Ordering::Relaxed) || !(x.is_finite() && y.is_finite() && size.is_finite()) {
        return false;
    }
    answer(&format!("touch {} {x:.1} {y:.1} {size:.1}", if down { "down" } else { "up" }));
    true
}

/// Keep the helper running (a thread of its own; restarted 10 s after it ends)
pub(crate) fn spawn() {
    // (once per process: the activity can be made again, the helper keeps running)
    static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new().name("statusbar".into()).spawn(|| loop {
        let Some(apk) = apk_path().filter(|a| a.chars().all(|c| c.is_ascii_alphanumeric() || "/._-=~".contains(c))) else {
            std::thread::sleep(Duration::from_secs(5));
            continue;
        };
        let Some(mut child) = crate::su::spawn_piped(&format!(
            "CLASSPATH={apk} exec app_process /system/bin dev.enzim.mobile.RootServices 2>>/data/local/tmp/enzimos-statusbar.log"
        )) else {
            std::thread::sleep(Duration::from_secs(10));
            continue;
        };
        let privacy = crate::privacy::start();
        if let Ok(mut g) = STDIN.lock() {
            *g = child.stdin.take();
            if LISTENING.load(Ordering::Relaxed) {
                if let Some(stdin) = g.as_mut() {
                    let _ = stdin.write_all(b"fp listen\n");
                }
            }
        }
        if let Some(out) = child.stdout.take() {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if let Some(event) = line.strip_prefix("privacy ") {
                    let _ = privacy.send(event.to_owned());
                    continue;
                }
                if let Some(event) = line.strip_prefix("fp ") {
                    super::fingerprint::event(event);
                    continue;
                }
                let mut f = line.splitn(5, ' ');
                match f.next() {
                    Some("systemui") => log::info!("statusbar: SystemUI owns the status bar"),
                    Some("ready") => {
                        log::info!("statusbar: the shell is Android's status bar");
                        if let Ok(mut g) = STDIN.lock() {
                            if let Some(stdin) = g.as_mut() {
                                let state = if LOCKED.load(Ordering::SeqCst) { "locked" } else { "unlocked" };
                                let _ = writeln!(stdin, "bar keyguard {state}");
                            }
                        }
                    }
                    Some("toast") => {
                        let (Some(id), Some(long), Some(pkg), Some(b64)) = (f.next(), f.next(), f.next(), f.next()) else {
                            continue;
                        };
                        let text = decode_b64(b64).and_then(|b| String::from_utf8(b).ok()).unwrap_or_default();
                        let msg = serde_json::json!({
                            "type": "android_toast",
                            "id": id.parse::<u64>().unwrap_or(0),
                            "long": long == "1",
                            "package": pkg,
                            "text": text,
                        });
                        send(&msg);
                    }
                    Some(event @ ("power" | "powerhide" | "shutdown" | "restarting")) => {
                        send(&serde_json::json!({"type":"android_prompt", "event":event}));
                    }
                    Some("sim") => {
                        let fields: Vec<_> = line.split_whitespace().skip(1).filter_map(|s| s.parse::<i32>().ok()).collect();
                        if let [slot, sub, mode, attempts] = fields.as_slice() {
                            send(&serde_json::json!({"type":"android_prompt", "event":"sim",
                                "slot":slot, "sub":sub, "mode":mode, "attempts":attempts}));
                        }
                    }
                    Some(event @ ("simend" | "simerror")) => {
                        send(&serde_json::json!({"type":"android_prompt", "event":event}));
                    }
                    Some("auth") => {
                        // auth <request> <biometric> <pin> <confirm> <sensor> <json, base64>
                        let mut it = line.split(' ').skip(1);
                        let (Some(req), Some(bio), Some(pin), Some(confirm), Some(_sensor), Some(b64)) =
                            (it.next(), it.next(), it.next(), it.next(), it.next(), it.next())
                        else {
                            continue;
                        };
                        let info = decode_b64(b64)
                            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                            .unwrap_or_default();
                        PROMPT_FINGER.store(bio == "1", Ordering::Relaxed);
                        send(&serde_json::json!({
                            "type": "android_prompt",
                            "event": "show",
                            "request": req.parse::<i64>().unwrap_or(0),
                            "biometric": bio == "1",
                            "pin": pin == "1",
                            "confirm": confirm == "1",
                            "title": info["title"],
                            "subtitle": info["subtitle"],
                            "description": info["description"],
                            "negative": info["negative"],
                            "package": info["package"],
                        }));
                    }
                    Some("authok") => send(&serde_json::json!({ "type": "android_prompt", "event": "ok" })),
                    Some("authhelp") => {
                        let text = f.next().and_then(decode_b64).and_then(|b| String::from_utf8(b).ok()).unwrap_or_default();
                        send(&serde_json::json!({ "type": "android_prompt", "event": "help", "text": text }));
                    }
                    Some("autherror") => {
                        let code = f.next().and_then(|c| c.parse::<i64>().ok()).unwrap_or(-1);
                        send(&serde_json::json!({ "type": "android_prompt", "event": "error", "code": code }));
                    }
                    Some("authpin") => {
                        let ok = f.next() == Some("ok");
                        let wait = f.nth(0).and_then(|w| w.parse::<i64>().ok()).unwrap_or(0);
                        send(&serde_json::json!({ "type": "android_prompt", "event": "pin", "ok": ok, "wait_ms": wait }));
                    }
                    Some("authend") => {
                        PROMPT_FINGER.store(false, Ordering::Relaxed);
                        send(&serde_json::json!({ "type": "android_prompt", "event": "end" }));
                    }
                    Some("toasthide") => {
                        if let Some(id) = f.next().and_then(|i| i.parse::<u64>().ok()) {
                            send(&serde_json::json!({ "type": "android_toast_hide", "id": id }));
                        }
                    }
                    Some("error") => log::warn!("statusbar: registration failed"),
                    _ => {}
                }
            }
        }
        child.wait();
        if let Ok(mut g) = STDIN.lock() {
            *g = None;
        }
        PROMPT_FINGER.store(false, Ordering::Relaxed);
        drop(privacy);
        // Replies to a dead helper can never complete. Release its input surfaces.
        for event in ["powerhide", "end", "simend"] {
            send(&serde_json::json!({ "type": "android_prompt", "event": event }));
        }
        log::warn!("statusbar: helper ended, starting it again in 10 s");
        std::thread::sleep(Duration::from_secs(10));
    });
}

fn send(msg: &serde_json::Value) {
    if let Some(clients) = BRIDGE_CLIENTS.get() {
        let mut line = msg.to_string();
        line.push('\n');
        broadcast(clients, line.as_bytes());
    }
}

fn decode_b64(s: &str) -> Option<Vec<u8>> {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes().filter(|c| *c != b'=') {
        let v = T.iter().position(|t| *t == c)? as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}
