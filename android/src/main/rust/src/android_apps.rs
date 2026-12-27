//! Android apps inside the shell.
//!
//! An Android app runs on a private virtual display owned by a root helper
//! (`VdHelper.java`, started through `su … app_process` from our APK). The display renders
//! into a SurfaceTexture of ours (`VdBridge.java`) that the render thread samples as an external
//! GL texture and draws into the frame the shell shows (`content rect`). Touches inside that
//! rect and the frame's Back button go to the helper over its stdin.

use std::io::{BufRead, BufReader, Write};
use crate::su::Child;

/// Snapshot id the renderer keeps the Android texture of surface slot 0 under (slot n: + n)
pub const ANDROID_GID: u32 = 0xFFFF_FF00;
/// Android apps at once: the phone shows one; desktop mode keeps the others as desktop windows
/// (VdBridge.SLOTS)
pub const SLOTS: u32 = 4;

/// The renderer's snapshot id of surface `slot`
pub fn gid(slot: u32) -> u32 {
    ANDROID_GID + slot
}

/// The surface slot whose texture snapshot `gid` is
pub fn slot_of_gid(gid: u32) -> Option<u32> {
    gid.checked_sub(ANDROID_GID).filter(|s| *s < SLOTS)
}
/// Display density for Android apps on the desktop (desktop mode): more room in a window than a phone-dense display gives
pub const DESKTOP_DPI: i32 = 240;

/// What waits for an Android app's display: a tapped notification (its sbn key) or a link
enum Pending {
    Notification(String),
    Link(String),
    /// EnzShare's share.send request (JSON), its display still to fill in
    Share(serde_json::Value),
}
/// Waiting for its app's display: (what, package, when)
/// Prefix of an Android app's id in the switcher and in the shell (`android:<component>`)
pub const CARD_PREFIX: &str = "android:";

static PENDING: std::sync::Mutex<Option<(Pending, String, std::time::Instant)>> = std::sync::Mutex::new(None);

/// Send a notification's content intent or a link onto display `display`
/// (EnzNotificationListener.openKey, EnzLinks.open)
fn fire(what: Pending, package: &str, display: i32) {
    let req = match what {
        Pending::Notification(key) => serde_json::json!({ "op": "notif.open", "key": key, "display": display }),
        Pending::Link(uri) => serde_json::json!({ "op": "links.open", "uri": uri, "package": package, "display": display }),
        Pending::Share(mut req) => {
            req["op"] = "share.send".into();
            req["display"] = display.into();
            req
        }
    }
    .to_string();
    let _ = std::thread::Builder::new().name("android-open".into()).spawn(move || {
        match crate::hardware_bridge::service_request(&req) {
            Ok(r) => log::info!("android: opened on display {display}: {r}"),
            Err(e) => log::warn!("android: open on display {display} failed: {e}"),
        }
    });
}

/// `what` for `pkg`: now when its session has a display, else once it has (the shell opens the
/// frame for that app at the same time)
fn open_on_display(what: Pending, pkg: &str, session: Option<&Session>) {
    if let Some(s) = session.filter(|s| s.package() == pkg) {
        let d = s.display.load(std::sync::atomic::Ordering::Acquire);
        if d >= 0 {
            fire(what, pkg, d);
            return;
        }
    }
    if let Ok(mut p) = PENDING.lock() {
        *p = Some((what, pkg.to_owned(), std::time::Instant::now()));
    }
}

/// A tap on an Android notification (`key` = "user|package|id|tag|uid")
pub fn open_notification(key: &str, session: Option<&Session>) {
    let Some(pkg) = key.split('|').nth(1).filter(|p| !p.is_empty()) else { return };
    open_on_display(Pending::Notification(key.to_owned()), pkg, session);
}

/// A link a Linux app opened, for Android app `package` (EnzLinks.app picked it)
pub fn open_uri(package: &str, uri: &str, session: Option<&Session>) {
    if !package_ok(package) || !uri_ok(uri) {
        return;
    }
    open_on_display(Pending::Link(uri.to_owned()), package, session);
}

/// Something shared with `package` (the shell's share sheet): EnzShare's share.send request, the
/// component one of that package's. Only the fields share.send reads go on.
pub fn share(package: &str, request: &str, session: Option<&Session>) {
    let Ok(r) = serde_json::from_str::<serde_json::Value>(request) else { return };
    let component = r["component"].as_str().unwrap_or("");
    if !package_ok(package) || !valid_component(component) || component.split('/').next() != Some(package) {
        return;
    }
    let req = serde_json::json!({
        "component": component,
        "files": r["files"].as_array().cloned().unwrap_or_default(),
        "text": r["text"].as_str().unwrap_or(""),
        "subject": r["subject"].as_str().unwrap_or(""),
        "mime": r["mime"].as_str().unwrap_or(""),
    });
    open_on_display(Pending::Share(req), package, session);
}

/// The session for `pkg` got its display: what was waiting for it goes there now
fn on_ready(pkg: &str, display: i32) {
    let due = PENDING.lock().ok().and_then(|mut p| match p.as_ref() {
        Some((_, k, t)) if k == pkg && t.elapsed() < std::time::Duration::from_secs(20) => p.take(),
        _ => None,
    });
    if let Some((what, pkg, _)) = due {
        fire(what, &pkg, display);
    }
}

fn package_ok(p: &str) -> bool {
    p.len() < 200
        && p.split('.').count() >= 2
        && p.split('.').all(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

/// A link for an Android app: no spaces or control characters, a scheme, bounded
fn uri_ok(u: &str) -> bool {
    u.len() <= 8192
        && !u.chars().any(|c| c.is_control() || c.is_whitespace())
        && u.split_once(':').is_some_and(|(s, _)| {
            !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        })
}

/// The phone service's `open_android_link` (component "pkg/activity", the link) as one gesture line
pub fn link_gesture_ok(component: &str, uri: &str) -> bool {
    component.split_once('/').is_some_and(|(p, a)| {
        package_ok(p) && !a.is_empty() && a.len() < 300 && a.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '$'))
    }) && uri_ok(uri)
}

const SHOW_HOLD: std::time::Duration = std::time::Duration::from_millis(250);

pub struct Session {
    /// The app's virtual display (-1 until the helper reports it)
    display: std::sync::Arc<std::sync::atomic::AtomicI32>,
    pub component: String,
    /// Its surface (VdBridge slot), texture (`gid`) and desktop window
    pub slot: u32,
    child: Option<Child>,
    stdin: Option<std::fs::File>,
    visible: bool,
    /// Back on screen: its last picture stays until then (the display starts out black and the
    /// app needs a moment to draw)
    hold_until: Option<std::time::Instant>,
    /// Virtual display size in pixels
    pub size_px: (i32, i32),
    /// SurfaceTexture generation attached to GL (0 = not yet)
    pub attached_gen: i32,
}

/// Only plain component names reach the root shell command
fn valid_component(c: &str) -> bool {
    !c.is_empty()
        && c.len() < 300
        && c.contains('/')
        && c.chars().all(|ch| ch.is_ascii_alphanumeric() || "._/$".contains(ch))
}

impl Session {
    pub fn start(component: &str, w_px: i32, h_px: i32, dpi: i32, slot: u32) -> Option<Session> {
        if !valid_component(component) {
            log::warn!("android: refusing component {component:?}");
            return None;
        }
        let apk = crate::hardware_bridge::apk_path()?;
        if !apk.chars().all(|ch| ch.is_ascii_alphanumeric() || "/._-=~".contains(ch)) {
            log::warn!("android: unexpected apk path {apk:?}");
            return None;
        }
        let script = format!(
            // single-quoted: an inner-class activity's `$` (Settings$BlueToothPairingActivity) was
            // expanded by su's shell, which opened the app's main screen instead (valid_component
            // allows no quote, so nothing can leave the quotes)
            "CLASSPATH={apk} exec app_process /system/bin dev.enzim.mobile.VdHelper serve '{component}' {w_px} {h_px} {dpi} {slot}"
        );
        // (vfork spawn: a fork in this many-threaded process could hang before exec)
        let mut child = crate::su::spawn_piped(&script)?;
        let display = std::sync::Arc::new(std::sync::atomic::AtomicI32::new(-1));
        if let Some(out) = child.stdout.take() {
            let comp = component.to_owned();
            let disp = display.clone();
            let _ = std::thread::Builder::new().name("android-helper".into()).spawn(move || {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    log::info!("android helper ({comp}): {line}");
                    if let Some(id) = line.strip_prefix("ready ").and_then(|n| n.trim().parse::<i32>().ok()) {
                        disp.store(id, std::sync::atomic::Ordering::Release);
                        on_ready(comp.split('/').next().unwrap_or(""), id);
                    } else if let Some(display) = line.strip_prefix("empty ").and_then(|n| n.parse::<i32>().ok()) {
                        let _ = crate::hardware_bridge::wm_send(crate::hardware_bridge::WmCommand::AndroidEmpty { display });
                    }
                }
            });
        }
        let stdin = child.stdin.take();
        log::info!("android: started {component} at {w_px}x{h_px} (surface {slot})");
        Some(Session { display, component: component.to_owned(), slot, child: Some(child), stdin, visible: true, hold_until: None, size_px: (w_px, h_px), attached_gen: 0 })
    }

    /// The renderer's snapshot id of its texture
    pub fn gid(&self) -> u32 {
        gid(self.slot)
    }

    pub fn on_display(&self, id: i32) -> bool {
        self.display.load(std::sync::atomic::Ordering::Acquire) == id
    }

    pub fn package(&self) -> &str {
        self.component.split('/').next().unwrap_or("")
    }

    /// The helper still runs (it exits when the app's display could not be made)
    pub fn alive(&mut self) -> bool {
        self.child.as_mut().is_some_and(|c| !c.try_wait())
    }

    /// Resize the app's display (and the frames it draws into) to `w`×`h` pixels
    pub fn resize(&mut self, w: i32, h: i32) {
        crate::hardware_bridge::vd_resize(self.slot, w, h);
        self.send(&format!("r {w} {h}"));
        self.size_px = (w, h);
        log::info!("android: display resized to {w}x{h}");
    }

    pub fn set_visible(&mut self, visible: bool) {
        if self.visible != visible {
            self.send(if visible { "v 1" } else { "v 0" });
            self.visible = visible;
            self.hold_until = visible.then(|| std::time::Instant::now() + SHOW_HOLD);
        }
    }

    /// New frames wait: the last picture before it was hidden is still the better one
    pub fn holding(&self) -> bool {
        self.hold_until.is_some_and(|t| std::time::Instant::now() < t)
    }

    pub fn send(&mut self, line: &str) {
        if let Some(s) = self.stdin.as_mut() {
            if writeln!(s, "{line}").and_then(|_| s.flush()).is_err() {
                self.stdin = None;
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // "q" then EOF: the helper releases the display (the app's windows go with it)
        self.send("q");
        self.stdin = None;
        let Some(mut child) = self.child.take() else { return };
        let _ = std::thread::Builder::new().name("android-helper-reap".into()).spawn(move || {
            for _ in 0..30 {
                if child.try_wait() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            child.kill();
            child.wait();
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn components() {
        assert!(super::valid_component("com.android.calculator2/.Calculator"));
        assert!(super::valid_component("org.lineageos.etar/com.android.calendar.AllInOneActivity"));
        assert!(!super::valid_component("x/y; rm -rf /"));
        assert!(!super::valid_component("noslash"));
    }

    #[test]
    fn surface_slots() {
        assert_eq!(super::slot_of_gid(super::gid(0)), Some(0));
        assert_eq!(super::slot_of_gid(super::gid(3)), Some(3));
        assert_eq!(super::slot_of_gid(super::gid(super::SLOTS)), None);
        assert_eq!(super::slot_of_gid(5), None);
    }
}
