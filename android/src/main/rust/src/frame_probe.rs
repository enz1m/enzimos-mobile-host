//! A development probe for animation smoothness: while `/data/local/tmp/enz-frame-probe` exists,
//! the Home window's commits are timed and each burst of drawing (ended by 400 ms without one)
//! is logged as `FrameProbe: N frames, median / p90 / max interval`. Compare a gesture before and
//! after a change with the same `tools/dev/touch.sh` path.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MARKER: &str = "/data/local/tmp/enz-frame-probe";

static ON: AtomicBool = AtomicBool::new(false);
static CHECKED_S: AtomicU64 = AtomicU64::new(0);
static BURST: Mutex<Vec<Instant>> = Mutex::new(Vec::new());
static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// The probe is on (cheap: the marker is looked for once a second)
pub fn enabled() -> bool {
    let now = Instant::now();
    let s = now.duration_since(*START.get_or_init(|| now)).as_secs() + 1;
    if CHECKED_S.swap(s, Ordering::Relaxed) != s {
        ON.store(std::path::Path::new(MARKER).exists(), Ordering::Relaxed);
    }
    let on = ON.load(Ordering::Relaxed);
    if on {
        // any commit ends a burst that went quiet
        if let Ok(mut b) = BURST.try_lock() {
            if b.last().is_some_and(|t| now.duration_since(*t) > Duration::from_millis(400)) {
                report(&b);
                b.clear();
            }
        }
    }
    on
}

/// A Home commit (call from the commit handler while `enabled`)
pub fn home_commit() {
    let now = Instant::now();
    let Ok(mut b) = BURST.lock() else { return };
    if b.last().is_some_and(|t| now.duration_since(*t) > Duration::from_millis(400)) {
        report(&b);
        b.clear();
    }
    b.push(now);
}

fn report(b: &[Instant]) {
    if b.len() < 8 {
        return;
    }
    let mut d: Vec<f64> = b.windows(2).map(|w| w[1].duration_since(w[0]).as_secs_f64() * 1000.0).collect();
    d.sort_by(|a, b| a.total_cmp(b));
    let at = |q: f64| d[((d.len() - 1) as f64 * q) as usize];
    let slow = d.iter().filter(|x| **x > 20.0).count();
    log::info!(
        "FrameProbe: {} frames, interval median {:.1} ms, p90 {:.1}, max {:.1}, {} over 20 ms",
        b.len(),
        at(0.5),
        at(0.9),
        at(1.0),
        slow
    );
}
