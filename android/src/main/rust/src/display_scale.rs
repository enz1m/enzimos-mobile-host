//! The phone's output scale: dp → panel pixels. Whole numbers only (the Wayland output's scale).
//!
//! Auto follows Android's own screen density, rounded: 440 dpi (Android's 2.75) is 3×,
//! a 720-pixel phone at 320 dpi is 2×, a 1440-pixel one at 560 dpi is 4×; so a screen is about as
//! wide in dp as Android makes it, whatever its pixels. Settings → Display can pick 2×, 3× or 4×
//! instead (the shell sends `SetDisplayScale`); the choice is kept in the shared folder
//! (`/androidcache/display-scale` on the Linux side, which shows the shell what is in use) and
//! applies at once.

use std::sync::atomic::{AtomicI32, Ordering};

static SCALE: AtomicI32 = AtomicI32::new(3);
static AUTO: AtomicI32 = AtomicI32::new(3);
static CHOICE: AtomicI32 = AtomicI32::new(0);
static DENSITY: AtomicI32 = AtomicI32::new(440);
static PANEL: std::sync::Mutex<(i32, i32)> = std::sync::Mutex::new((0, 0));
/// A choice the shell sent that the main loop hasn't applied yet (-1: none)
static PENDING: AtomicI32 = AtomicI32::new(-1);

fn file() -> String {
    format!("{}/display-scale", crate::SHARED_DIR)
}

/// The scale in use now
pub fn scale() -> i32 {
    SCALE.load(Ordering::Relaxed)
}

/// Android's screen density (dpi): Android apps shown in the shell get it too
pub fn density() -> i32 {
    DENSITY.load(Ordering::Relaxed)
}

/// The scale Auto picks for a density
pub fn auto_for(dpi: i32) -> i32 {
    ((dpi as f64 / 160.0).round() as i32).clamp(2, 4)
}

fn effective(choice: i32) -> i32 {
    if (2..=4).contains(&choice) { choice } else { AUTO.load(Ordering::Relaxed) }
}

fn save() {
    let s = format!(
        "choice={}\nauto={}\nscale={}\ndensity={}\npanel={}x{}\n",
        CHOICE.load(Ordering::Relaxed),
        AUTO.load(Ordering::Relaxed),
        scale(),
        density(),
        panel().0,
        panel().1
    );
    let f = file();
    let tmp = format!("{f}.new");
    if std::fs::write(&tmp, s).and_then(|_| std::fs::rename(&tmp, &f)).is_err() {
        log::warn!("display scale: couldn't write {f}");
    }
}

fn panel() -> (i32, i32) {
    PANEL.lock().map(|p| *p).unwrap_or((0, 0))
}

/// The panel's size in pixels (the window Android gives us): the shell offers the scales that
/// leave it a phone's width
pub fn set_panel(w: i32, h: i32) {
    let changed = PANEL.lock().map(|mut p| std::mem::replace(&mut *p, (w, h)) != (w, h)).unwrap_or(false);
    if changed {
        save();
    }
}

/// At start: Android's density (None: unknown, then 3×) and the kept choice
pub fn init(dpi: Option<u32>) {
    if let Some(d) = dpi.filter(|d| (100..=1000).contains(d)) {
        DENSITY.store(d as i32, Ordering::Relaxed);
        AUTO.store(auto_for(d as i32), Ordering::Relaxed);
    }
    let choice = std::fs::read_to_string(file())
        .ok()
        .and_then(|s| s.lines().find_map(|l| l.strip_prefix("choice=").and_then(|v| v.trim().parse().ok())))
        .unwrap_or(0);
    CHOICE.store(choice, Ordering::Relaxed);
    SCALE.store(effective(choice), Ordering::Relaxed);
    log::info!("Display scale {}× (density {} dpi, auto {}×, choice {})", scale(), density(), AUTO.load(Ordering::Relaxed), choice);
    save();
}

/// The shell's choice (0 Auto, 2–4): applied by the main loop ([`take_change`])
pub fn request(choice: i32) {
    PENDING.store(if (2..=4).contains(&choice) { choice } else { 0 }, Ordering::Relaxed);
}

/// A new scale to switch to, once, after [`request`]
pub fn take_change() -> Option<i32> {
    let choice = PENDING.swap(-1, Ordering::Relaxed);
    if choice < 0 {
        return None;
    }
    CHOICE.store(choice, Ordering::Relaxed);
    let new = effective(choice);
    let changed = SCALE.swap(new, Ordering::Relaxed) != new;
    save();
    changed.then_some(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_follows_android_density() {
        assert_eq!(auto_for(440), 3); // 1080 × 2400, Android's 2.75
        assert_eq!(auto_for(320), 2); // 720p
        assert_eq!(auto_for(480), 3);
        assert_eq!(auto_for(560), 4); // 1440p
        assert_eq!(auto_for(640), 4);
        assert_eq!(auto_for(160), 2);
    }
}
