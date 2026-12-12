//! The lock screen's fingerprint without Android's dialog: `EnzFingerprintRoot` (root, through
//! `app_process`) asks Android as its lock screen, which a side / under-display sensor needs to
//! listen silently (any other caller gets Android's BiometricPrompt over the shell). One helper
//! runs while it's wanted; commands go to its stdin, its events come back as the shell's
//! `biometric_ok` / `biometric_fail` gestures. If it can't run, the caller falls back to the
//! activity's own request.

use std::io::{BufRead, BufReader, Write};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{apk_path, send_gesture};

static HELPER: Mutex<Option<crate::su::Child>> = Mutex::new(None);
/// The helper said Android won't let it (then the activity's request is used from now on)
static UNAVAILABLE: AtomicBool = AtomicBool::new(false);

/// Start listening for a fingerprint; false: not possible here (use the fallback)
pub(crate) fn listen() -> bool {
    if UNAVAILABLE.load(Ordering::Relaxed) {
        return false;
    }
    let Ok(mut helper) = HELPER.lock() else { return false };
    if helper.as_mut().is_some_and(|c| c.try_wait()) {
        *helper = None;
    }
    if helper.is_none() {
        let Some(apk) = apk_path().filter(|a| a.chars().all(|c| c.is_ascii_alphanumeric() || "/._-=~".contains(c))) else {
            return false;
        };
        let Some(mut child) = crate::su::spawn_piped(&format!(
            "CLASSPATH={apk} exec app_process /system/bin dev.enzim.mobile.EnzFingerprintRoot"
        )) else {
            return false;
        };
        let Some(out) = child.stdout.take() else { return false };
        let _ = std::thread::Builder::new().name("fingerprint".into()).spawn(move || {
            for line in BufReader::new(out).lines() {
                let Ok(line) = line else { break };
                match line.trim() {
                    "ok" => send_gesture("biometric_ok"),
                    "fail" => send_gesture("biometric_fail"),
                    "ready" => {}
                    e if e.starts_with("error ") => {
                        // 5 / 10: canceled (by us: unlocked by PIN, screen off, a new request)
                        if !matches!(e, "error 5" | "error 10") {
                            log::warn!("fingerprint: {e}");
                            send_gesture("biometric_fail");
                        }
                    }
                    e if e.starts_with("unavailable") => {
                        log::warn!("fingerprint helper: {e}; Android's own prompt from now on");
                        UNAVAILABLE.store(true, Ordering::Relaxed);
                        let _ = super::call_activity_static_void("requestBiometricAuth");
                    }
                    _ => {}
                }
            }
        });
        *helper = Some(child);
    }
    let sent = helper.as_mut().and_then(|c| c.stdin.as_mut()).is_some_and(|i| i.write_all(b"listen\n").is_ok());
    if !sent {
        if let Some(mut c) = helper.take() {
            c.kill();
            c.wait();
        }
    }
    sent
}

/// Stop listening (the helper stays, idle)
pub(crate) fn cancel() {
    if let Ok(mut helper) = HELPER.lock() {
        if let Some(stdin) = helper.as_mut().and_then(|c| c.stdin.as_mut()) {
            let _ = stdin.write_all(b"cancel\n");
        }
    }
}

// ── Settings → Fingerprints (EnzFingerprintRoot's one-shot operations) ──

/// One enrolled print
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct FingerprintEntry {
    pub id: i32,
    pub name: String,
}

fn admin(args: &str) -> Result<Vec<String>, String> {
    let apk = apk_path()
        .filter(|a| a.chars().all(|c| c.is_ascii_alphanumeric() || "/._-=~".contains(c)))
        .ok_or("no APK path")?;
    let out = super::run_su(&format!(
        "CLASSPATH={apk} app_process /system/bin dev.enzim.mobile.EnzFingerprintRoot {args}"
    ))?;
    let lines: Vec<String> = out.lines().map(|l| l.trim().to_owned()).filter(|l| !l.is_empty()).collect();
    match lines.last().map(String::as_str) {
        Some("ok") => Ok(lines),
        other => Err(other.unwrap_or("no answer").to_owned()),
    }
}

fn hex(s: &str) -> String {
    if s.is_empty() {
        return "-".to_owned();
    }
    s.bytes().map(|b| format!("{b:02x}")).collect()
}

fn unhex(h: &str) -> String {
    if h == "-" {
        return String::new();
    }
    let bytes: Vec<u8> = (0..h.len() / 2).filter_map(|i| u8::from_str_radix(h.get(i * 2..i * 2 + 2)?, 16).ok()).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

pub(crate) fn list() -> Vec<FingerprintEntry> {
    match admin("list") {
        Ok(lines) => lines
            .iter()
            .filter_map(|l| {
                let mut it = l.strip_prefix("fp ")?.split(' ');
                Some(FingerprintEntry { id: it.next()?.parse().ok()?, name: unhex(it.next().unwrap_or("-")) })
            })
            .collect(),
        Err(e) => {
            log::warn!("fingerprints: list: {e}");
            Vec::new()
        }
    }
}

/// The fingerprint sensor: Android's type (1 rear, 2 / 3 under the screen, 4 power key, 5 home
/// key) and, under the screen, where (the panel's pixels) and whether its HAL lights it itself
#[derive(Debug, Clone, Copy, serde::Serialize)]
pub(crate) struct FingerprintSensor {
    pub kind: i32,
    pub x: f32,
    pub y: f32,
    pub r: f32,
    pub hal_light: bool,
}

/// Asked once (a helper run); an answer that failed is asked again next time
static SENSOR: Mutex<Option<Option<FingerprintSensor>>> = Mutex::new(None);

pub(crate) fn sensor() -> Option<FingerprintSensor> {
    if let Some(s) = SENSOR.lock().ok().and_then(|known| *known) {
        return s;
    }
    let lines = match admin("sensor") {
        Ok(l) => l,
        Err(e) => {
            log::warn!("fingerprints: sensor: {e}");
            return None;
        }
    };
    let found = lines.iter().find_map(|l| l.strip_prefix("sensor ")).and_then(|rest| {
        let f: Vec<&str> = rest.split(' ').collect();
        Some(FingerprintSensor {
            kind: f.first()?.parse().ok()?,
            x: f.get(1)?.parse().ok()?,
            y: f.get(2)?.parse().ok()?,
            r: f.get(3)?.parse().ok()?,
            hal_light: f.get(4)? != &"0",
        })
    });
    if let Ok(mut known) = SENSOR.lock() {
        *known = Some(found);
    }
    found
}

/// A finger on (`down`) or off an under-display sensor, in the panel's pixels: to the helper
/// that is enrolling, else to the lock screen's (Android only reads the sensor while told a
/// finger is on it)
pub(crate) fn touch(down: bool, x: f32, y: f32, size: f32) {
    if !(x.is_finite() && y.is_finite() && size.is_finite()) {
        return;
    }
    let line = format!("{} {x:.1} {y:.1} {size:.1}\n", if down { "down" } else { "up" });
    for slot in [&ENROLL, &HELPER] {
        let Ok(mut child) = slot.lock() else { continue };
        if let Some(stdin) = child.as_mut().and_then(|c| c.stdin.as_mut()) {
            let _ = stdin.write_all(line.as_bytes());
            return;
        }
    }
}

pub(crate) fn rename(id: i32, name: &str) -> Result<(), String> {
    admin(&format!("rename {id} {}", hex(name))).map(|_| ())
}

pub(crate) fn remove(id: i32) -> Result<(), String> {
    let r = admin(&format!("remove {id}")).map(|_| ());
    refresh_availability();
    r
}

/// Whether a print is enrolled (the shell offers fingerprint unlock by it)
fn refresh_availability() {
    let _ = super::call_activity_static_void("refreshBiometricAvailability");
}

static ENROLL: Mutex<Option<crate::su::Child>> = Mutex::new(None);

/// Add a print: Android's own PIN first (Android checks it before a print is added). Its steps
/// reach the shell as `fp_enroll:<event>` gestures: acquired <info> | progress <remaining> |
/// done | error <code> | wrongpin <timeout ms> | err … | end
pub(crate) fn enroll(pin: &str) -> Result<(), String> {
    if !pin.chars().all(|c| c.is_ascii_digit()) || pin.is_empty() || pin.len() > 16 {
        return Err("PIN digits only".to_owned());
    }
    enroll_cancel();
    let apk = apk_path()
        .filter(|a| a.chars().all(|c| c.is_ascii_alphanumeric() || "/._-=~".contains(c)))
        .ok_or("no APK path")?;
    let mut child = crate::su::spawn_piped(&format!(
        "CLASSPATH={apk} exec app_process /system/bin dev.enzim.mobile.EnzFingerprintRoot enroll"
    ))
    .ok_or("helper didn't start")?;
    // the PIN goes on stdin only (never a command line, never a log)
    let sent = child.stdin.as_mut().is_some_and(|i| i.write_all(format!("{pin}\n").as_bytes()).is_ok());
    if !sent {
        child.kill();
        child.wait();
        return Err("helper didn't take the PIN".to_owned());
    }
    let out = child.stdout.take().ok_or("no output")?;
    let _ = std::thread::Builder::new().name("fingerprint-enroll".into()).spawn(move || {
        for line in BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            let line = line.trim();
            if !line.is_empty() {
                send_gesture(&format!("fp_enroll:{line}"));
            }
            if line == "done" {
                refresh_availability();
            }
        }
        send_gesture("fp_enroll:end");
        if let Ok(mut e) = ENROLL.lock() {
            if let Some(mut c) = e.take() {
                c.wait();
            }
        }
    });
    if let Ok(mut e) = ENROLL.lock() {
        *e = Some(child);
    }
    Ok(())
}

pub(crate) fn enroll_cancel() {
    if let Ok(mut e) = ENROLL.lock() {
        if let Some(stdin) = e.as_mut().and_then(|c| c.stdin.as_mut()) {
            let _ = stdin.write_all(b"cancel\n");
        }
    }
}

/// Unlock Android's user with its PIN after a reboot (`EnzUnlockRoot`, root): the shell's lock
/// screen stands in for Android's. The answer reaches the shell as an `android_unlock:<line>`
/// gesture: ok | wrongpin <timeout ms> | err …
pub(crate) fn unlock_android(pin: &str) -> Result<(), String> {
    lock_helper("unlock", Some(pin), "android_unlock")
}

/// Android's screen lock for Settings → Security (`EnzUnlockRoot <mode>`, root): `status` (none |
/// pin | pattern | password), `clear` (remove the PIN, checked first) or `set` (a new PIN while
/// there is none). The answer reaches the shell as an `android_lock:<line>` gesture
pub(crate) fn android_lock(mode: &'static str, pin: Option<&str>) -> Result<(), String> {
    lock_helper(mode, pin, "android_lock")
}

/// Change Android's PIN in place (`EnzUnlockRoot change`: the current one, then the new one, on
/// stdin): answered as an `android_lock:<line>` gesture
pub(crate) fn android_lock_change(old: &str, new: &str) -> Result<(), String> {
    if !digits_ok(new) {
        return Err("PIN digits only".to_owned());
    }
    lock_helper("change", Some(&format!("{old}\n{new}")), "android_lock")
}

fn digits_ok(pin: &str) -> bool {
    pin.chars().all(|c| c.is_ascii_digit()) && !pin.is_empty() && pin.len() <= 16
}

fn lock_helper(mode: &'static str, pin: Option<&str>, prefix: &'static str) -> Result<(), String> {
    // (`change` carries two PINs, a line each)
    if pin.is_some_and(|pin| !pin.split('\n').all(digits_ok)) {
        return Err("PIN digits only".to_owned());
    }
    let apk = apk_path()
        .filter(|a| a.chars().all(|c| c.is_ascii_alphanumeric() || "/._-=~".contains(c)))
        .ok_or("no APK path")?;
    let mut child = crate::su::spawn_piped(&format!(
        "CLASSPATH={apk} exec app_process /system/bin dev.enzim.mobile.EnzUnlockRoot {mode}"
    ))
    .ok_or("helper didn't start")?;
    // the PIN goes on stdin only (never a command line, never a log)
    let sent = match pin {
        Some(pin) => child.stdin.as_mut().is_some_and(|i| i.write_all(format!("{pin}\n").as_bytes()).is_ok()),
        None => true,
    };
    drop(child.stdin.take());
    if !sent {
        child.kill();
        child.wait();
        send_gesture(&format!("{prefix}:err helper didn't take the PIN"));
        return Err("helper didn't take the PIN".to_owned());
    }
    let out = child.stdout.take().ok_or("no output")?;
    let _ = std::thread::Builder::new().name("android-lock".into()).spawn(move || {
        let mut answer = None;
        for line in BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            let line = line.trim();
            if ["ok", "wrongpin", "err", "status", "notpin", "notnone"].iter().any(|k| line.starts_with(k)) {
                answer = Some(line.to_owned());
                break;
            }
        }
        child.wait();
        let answer = answer.unwrap_or_else(|| "err no answer".to_owned());
        if answer.starts_with("err") {
            log::warn!("{prefix} ({mode}): {answer}");
        } else {
            log::info!("{prefix} ({mode}): {}", answer.split(' ').next().unwrap_or(""));
        }
        // (a gesture is sent as a JSON string as is: no quotes or backslashes in it)
        let answer: String = answer.chars().map(|c| if c == '"' || c == '\\' { '\'' } else { c }).collect();
        send_gesture(&format!("{prefix}:{answer}"));
    });
    Ok(())
}
