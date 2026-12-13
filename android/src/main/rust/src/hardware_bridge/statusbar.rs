//! Android's status bar, answered by the shell (`EnzStatusBarRoot`, root, through `app_process`):
//! with SystemUI left out, Android hands its status bar what apps ask of it (toasts first). The
//! helper registers as that status bar while the compositor runs; what it reports goes to the
//! shell as bridge messages (`android_toast` / `android_toast_hide`). Not started again once it
//! said SystemUI is there (SystemUI is the status bar then).

use std::io::{BufRead, BufReader};
use std::time::Duration;

use super::{apk_path, broadcast, BRIDGE_CLIENTS};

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
            "CLASSPATH={apk} exec app_process /system/bin dev.enzim.mobile.EnzStatusBarRoot"
        )) else {
            std::thread::sleep(Duration::from_secs(10));
            continue;
        };
        let mut systemui = false;
        if let Some(out) = child.stdout.take() {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let mut f = line.splitn(5, ' ');
                match f.next() {
                    Some("systemui") => systemui = true,
                    Some("ready") => log::info!("statusbar: the shell is Android's status bar"),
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
                    Some("toasthide") => {
                        if let Some(id) = f.next().and_then(|i| i.parse::<u64>().ok()) {
                            send(&serde_json::json!({ "type": "android_toast_hide", "id": id }));
                        }
                    }
                    _ => log::info!("statusbar: {line}"),
                }
            }
        }
        child.wait();
        if systemui {
            log::info!("statusbar: SystemUI is there, it is the status bar");
            return;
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
