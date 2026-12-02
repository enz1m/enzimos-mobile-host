//! Desktop mode with the nested desktop: the phone's panel is a touchpad for the monitor's
//! cursor (as on a laptop, or Samsung DeX). One finger moves the cursor, a tap clicks, a
//! two-finger tap right-clicks, two fingers scroll (pixels, with a stop so apps can glide), and a
//! tap followed by a press drags (the button stays held until the finger lifts).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use android_activity::input::{MotionAction, MotionEvent};

use crate::wayland_compositor::WaylandCompositor;

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
/// A touch shorter than this that travelled less than TAP_TRAVEL is a tap
const TAP_TIME: Duration = Duration::from_millis(220);
const TAP_TRAVEL: f64 = 24.0;
/// A press this soon after a tap drags
const DRAG_AFTER_TAP: Duration = Duration::from_millis(260);
/// Panel pixels → monitor pixels for slow motion; faster strokes travel further
const GAIN: f64 = 1.3;

#[derive(Default)]
struct Touchpad {
    /// Fingers down: id → last panel position
    fingers: HashMap<i32, (f64, f64)>,
    down_at: Option<Instant>,
    /// Most fingers down during this touch, and how far they travelled (panel px)
    most: usize,
    travel: f64,
    scrolling: bool,
    /// A tap ended here (a press soon after drags)
    last_tap: Option<Instant>,
    dragging: bool,
}

static PAD: Mutex<Option<Touchpad>> = Mutex::new(None);

pub fn handle(compositor: &mut WaylandCompositor, motion: &MotionEvent) {
    let Ok(mut guard) = PAD.lock() else { return };
    let pad = guard.get_or_insert_with(Touchpad::default);
    let positions = || -> Vec<(i32, (f64, f64))> {
        motion.pointers().map(|p| (p.pointer_id(), (p.x() as f64, p.y() as f64))).collect()
    };
    match motion.action() {
        MotionAction::Down => {
            let now = Instant::now();
            pad.fingers = positions().into_iter().collect();
            pad.down_at = Some(now);
            pad.most = 1;
            pad.travel = 0.0;
            pad.scrolling = false;
            if pad.last_tap.take().is_some_and(|t| now.duration_since(t) < DRAG_AFTER_TAP) {
                pad.dragging = true;
                compositor.mouse_button(BTN_LEFT, true);
            }
        }
        MotionAction::PointerDown => {
            pad.fingers = positions().into_iter().collect();
            pad.most = pad.most.max(pad.fingers.len());
        }
        MotionAction::Move => {
            let now = positions();
            let mut moved = (0.0, 0.0);
            let mut n = 0.0;
            for (id, (x, y)) in &now {
                if let Some((px, py)) = pad.fingers.get(id) {
                    moved.0 += x - px;
                    moved.1 += y - py;
                    n += 1.0;
                }
            }
            pad.fingers = now.into_iter().collect();
            if n == 0.0 {
                return;
            }
            let (dx, dy) = (moved.0 / n, moved.1 / n);
            pad.travel += (dx * dx + dy * dy).sqrt();
            if pad.fingers.len() >= 2 && !pad.dragging {
                // natural scrolling: content follows the fingers
                pad.scrolling = true;
                compositor.touchpad_scroll(-dx * 1.5, -dy * 1.5, false);
            } else if pad.fingers.len() == 1 && pad.most == 1 {
                let speed = (dx * dx + dy * dy).sqrt();
                let k = GAIN * (1.0 + (speed / 16.0).min(1.2));
                compositor.mouse_move(None, (dx * k, dy * k));
            }
        }
        MotionAction::PointerUp => {
            let up = motion.pointer_at_index(motion.pointer_index()).pointer_id();
            pad.fingers.remove(&up);
        }
        MotionAction::Up | MotionAction::Cancel => {
            let cancelled = motion.action() == MotionAction::Cancel;
            let quick = pad.down_at.is_some_and(|t| t.elapsed() < TAP_TIME);
            if pad.scrolling {
                compositor.touchpad_scroll(0.0, 0.0, true);
            }
            if pad.dragging {
                pad.dragging = false;
                compositor.mouse_button(BTN_LEFT, false);
            } else if !cancelled && quick && pad.travel < TAP_TRAVEL {
                let button = if pad.most >= 2 { BTN_RIGHT } else { BTN_LEFT };
                compositor.mouse_button(button, true);
                compositor.mouse_button(button, false);
                if button == BTN_LEFT {
                    pad.last_tap = Some(Instant::now());
                }
            }
            pad.fingers.clear();
            pad.down_at = None;
            pad.scrolling = false;
        }
        _ => {}
    }
}
