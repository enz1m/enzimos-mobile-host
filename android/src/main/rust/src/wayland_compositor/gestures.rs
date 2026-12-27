//! Touch, the home swipe and panel drags, the Android app's touches, desktop mode's mouse

use super::*;

/// Release speed is in 340 dp/s units, positive toward open. A reversal
/// takes priority over how far the panel travelled before the finger turned.
fn panel_stays_open(progress: f32, started_open: bool, velocity: Option<f32>, open_flick: f32) -> bool {
    let Some(velocity) = velocity else { return started_open };
    if started_open {
        if velocity > 0.25 {
            true
        } else {
            progress > 2.0 / 3.0 && velocity >= -1.1
        }
    } else {
        progress >= 0.25 || velocity > open_flick
    }
}

impl WaylandCompositor {
    /// One finger sample of a home swipe at its touchscreen event time (CLOCK_MONOTONIC ns);
    /// `start` begins a new swipe
    pub(crate) fn home_swipe_sample(&mut self, t_ns: i64, progress: f32, dx: f32, start: bool) {
        let q = &mut self.state.anims.home_swipe_samples;
        if start {
            q.clear();
        }
        if q.back().is_some_and(|b| t_ns <= b.0) {
            return;
        }
        q.push_back((t_ns, progress.max(0.0), dx));
        while q.len() > 2 && t_ns - q.front().map_or(t_ns, |f| f.0) > 120_000_000 {
            q.pop_front();
        }
    }

    /// The finger's position at the frame's time, from its samples (Android's input resampling):
    /// interpolated a fixed 12 ms in the past (events reach us ~7 ms after the touchscreen stamps
    /// them, ~7 ms apart: two samples straddle that time on most frames); a late sample is
    /// bridged by extrapolating along the last movement (at most one sample gap, 10 ms), never
    /// past a finger that has stopped. Steady motion every frame for ~12 ms of latency.
    pub(crate) fn resample_home_swipe(&self) -> Option<(f32, f32)> {
        const LATENCY_NS: i64 = 12_000_000;
        let q = &self.state.anims.home_swipe_samples;
        let last = *q.back()?;
        let t = mono_ns() - LATENCY_NS;
        if q.len() == 1 || t <= q.front()?.0 {
            return Some((last.1, last.2));
        }
        if t <= last.0 {
            for w in q.iter().collect::<Vec<_>>().windows(2) {
                let (a, b) = (w[0], w[1]);
                if t >= a.0 && t <= b.0 {
                    let k = (t - a.0) as f32 / (b.0 - a.0).max(1) as f32;
                    return Some((a.1 + (b.1 - a.1) * k, a.2 + (b.2 - a.2) * k));
                }
            }
            return Some((last.1, last.2));
        }
        // past the last sample: a short extrapolation along the last movement
        let prev = q.iter().rev().skip(1).find(|s| last.0 - s.0 >= 2_000_000)?;
        let gap = last.0 - prev.0;
        let since = t - last.0;
        if since > 20_000_000 || gap > 40_000_000 {
            return Some((last.1, last.2)); // the finger has stopped
        }
        let ahead = since.min(gap).min(10_000_000) as f32 / gap as f32;
        Some(((last.1 + (last.1 - prev.1) * ahead).max(0.0), last.2 + (last.2 - prev.2) * ahead))
    }

    pub(crate) fn home_swipe_update(&mut self, progress: f32, dx: f32, velocity: f32) {
        self.state.anims.home_swipe_dragging = true;
        self.state.anims.home_swipe_committing = false;
        self.state.anims.home_swipe.value = progress.max(0.0);
        self.state.anims.home_swipe_dx = dx;
        self.state.anims.home_swipe.velocity = velocity;
    }

    pub(crate) fn home_swipe_end(&mut self) {
        // where the card is drawn now is where the release spring starts
        if let Some((p, dx)) = self.resample_home_swipe() {
            self.state.anims.home_swipe.value = p;
            self.state.anims.home_swipe_dx = dx;
        }
        self.state.anims.home_swipe_samples.clear();
        self.state.anims.home_swipe_dragging = false;
        let p = self.state.anims.home_swipe.value;
        let v = self.state.anims.home_swipe.velocity;
        if p >= 0.28 || v > 1.0 {
            self.state.anims.home_swipe.target = 1.0;
            self.state.anims.home_swipe_committing = true;
            // iOS: the card flies back into its home-screen icon when we know where it is
            if let Some(rect) = self
                .state
                .active_app
                .and_then(|id| self.state.icon_rects.get(&id).copied())
                .filter(|_| !hardware_bridge::reduce_motion())
            {
                let from = self.state.active_swipe_rect();
                self.state.anims.close_icon = crate::compositor::Spring {
                    value: 0.0,
                    velocity: 0.0,
                    target: 1.0,
                };
                self.state.anims.close_icon_from = Some((from, rect));
                self.state.anims.close_icon_id = self.state.active_app;
            }
        } else {
            self.state.anims.home_swipe.target = 0.0;
            self.state.anims.home_swipe_committing = false;
        }
    }

    /// The Back swipe moved: the bubble follows the finger (`inward` px from the edge); crossing
    /// the commit point arms it with a tick of vibration (and pulling back disarms it)
    pub(crate) fn back_swipe_update(&mut self, left: bool, y: f64, inward: f64) {
        use crate::compositor::{BackIndicator, BACK_COMMIT};
        let pull = (inward / BACK_COMMIT).max(0.0);
        let was_armed = self.state.back_ind.is_some_and(|b| b.armed && b.released.is_none());
        // (a little hysteresis: it disarms only clearly short of the point)
        let armed = if was_armed { pull >= 0.85 } else { pull >= 1.0 };
        if armed && !was_armed {
            crate::hardware_bridge::haptic(14);
        }
        self.state.back_ind = Some(BackIndicator { left, y, pull, armed, released: None });
        self.state.needs_redraw = true;
    }

    /// The Back swipe's finger lifted (`lifted`; false: the touch was taken away): Back if the
    /// bubble was armed; it leaves either way. Whether it was Back
    pub(crate) fn back_swipe_end(&mut self, lifted: bool) -> bool {
        let Some(mut b) = self.state.back_ind.filter(|b| b.released.is_none()) else { return false };
        let back = lifted && b.armed;
        b.released = Some((std::time::Instant::now(), back));
        self.state.back_ind = Some(b);
        self.state.needs_redraw = true;
        back
    }

    pub(crate) fn shade_drag_end(&mut self, started_open: bool, velocity: Option<f32>) {
        self.state.anims.shade_dragging = false;
        let p = self.state.anims.shade.value;
        // (judged by how much of the panel shows: the Frame style's curtain eases out)
        let p = if crate::shell_style::current().0 == crate::shell_style::ShellStyle::Frame {
            1.0 - (1.0 - p.clamp(0.0, 1.0)).powi(3)
        } else {
            p
        };
        let keep_open = panel_stays_open(p, started_open, velocity, 1.1);
        if velocity.is_none() {
            self.state.anims.shade.velocity = 0.0;
        }
        self.state.anims.shade.target = if keep_open { 1.0 } else { 0.0 };
        if !keep_open && self.state.anims.shade.value <= 0.002 {
            hardware_bridge::send_gesture("shade_hidden");
        }
        hardware_bridge::send_gesture(if keep_open {
            "shade_opened"
        } else {
            "shade_closed"
        });
    }

    pub(crate) fn drawer_drag_end(&mut self, started_open: bool, velocity: Option<f32>) {
        self.state.anims.drawer_dragging = false;
        let p = self.state.anims.drawer.value;
        let keep_open = panel_stays_open(p, started_open, velocity, 1.0);
        if velocity.is_none() {
            self.state.anims.drawer.velocity = 0.0;
        }
        self.state.anims.drawer.target = if keep_open { 1.0 } else { 0.0 };
        if !keep_open && self.state.anims.drawer.value <= 0.002 {
            hardware_bridge::send_gesture("drawer_hidden");
        }
        hardware_bridge::send_gesture(if keep_open {
            "drawer_opened"
        } else {
            "drawer_closed"
        });
    }

    /// Handle touch down event
    /// x, y are in logical pixels relative to the viewport
    /// Land a committed go-home now (end of the flight, or a tap that interrupts it)
    pub(crate) fn finish_go_home(&mut self) {
        self.state.active_app = None;
        self.state.anims.close_icon = crate::compositor::Spring::new(0.0);
        self.state.anims.close_icon_from = None;
        self.state.anims.close_icon_id = None;
        self.state.anims.home_swipe = crate::compositor::Spring::new(0.0);
        self.state.anims.home_swipe_dx = 0.0;
        self.state.anims.home_swipe_committing = false;
        self.state.needs_redraw = true;
        hardware_bridge::send_gesture("home_committed");
    }

    pub(crate) fn touch_down(&mut self, x: f64, y: f64, id: i32) {
        self.state.needs_redraw = true;
        // iOS: touching the screen while an app flies home lands it immediately and the touch
        // belongs to the Home Screen, never to the shrinking app
        if self.state.anims.close_icon_from.is_some() || self.state.anims.home_swipe_committing {
            log::info!("WM: touch during go-home -> land on Home");
            self.finish_go_home();
        }
        // a second finger while one is on the Android app joins it (a pinch), wherever it lands
        if let Some((tid, _)) = self.state.android_touch {
            if tid != id && self.state.android_touch2.is_none() && self.state.android.is_some() {
                let p = self.android_local(x, y);
                self.state.android_touch2 = Some((id, p));
                if let Some(s) = self.state.android.as_mut() {
                    s.send(&format!("pd 1 {:.1} {:.1}", p.0, p.1));
                }
                return;
            }
        }
        if let Some(p) = self.android_point(x, y) {
            if self.state.android_touch.is_none() {
                if let Some(s) = self.state.android.as_mut() {
                    s.send(&format!("d {:.1} {:.1}", p.0, p.1));
                    self.state.android_touch = Some((id, p));
                }
            }
            return;
        }
        InputHandler::touch_down(
            &mut self.state,
            &self.surface_manager,
            self.start_time,
            x,
            y,
            id,
        );
    }

    /// Handle touch move event
    pub(crate) fn touch_move(&mut self, x: f64, y: f64, id: i32) {
        self.state.needs_redraw = true;
        if let Some((tid, _)) = self.state.android_touch {
            if tid == id {
                let p = self.android_local(x, y);
                self.state.android_touch = Some((id, p));
                if let Some(s) = self.state.android.as_mut() {
                    s.send(&format!("m {:.1} {:.1}", p.0, p.1));
                }
                return;
            }
        }
        if let Some((tid, _)) = self.state.android_touch2 {
            if tid == id {
                let p = self.android_local(x, y);
                self.state.android_touch2 = Some((id, p));
                if let Some(s) = self.state.android.as_mut() {
                    s.send(&format!("pm 1 {:.1} {:.1}", p.0, p.1));
                }
                return;
            }
        }
        InputHandler::touch_move(&mut self.state, self.start_time, x, y, id);
    }

    /// Handle touch up event
    pub(crate) fn touch_up(&mut self, x: f64, y: f64, id: i32) {
        self.state.needs_redraw = true;
        if let Some((tid, _)) = self.state.android_touch {
            if tid == id {
                let p = self.android_local(x, y);
                self.state.android_touch = None;
                if let Some(s) = self.state.android.as_mut() {
                    s.send(&format!("u {:.1} {:.1}", p.0, p.1));
                }
                return;
            }
        }
        if let Some((tid, _)) = self.state.android_touch2 {
            if tid == id {
                let p = self.android_local(x, y);
                self.state.android_touch2 = None;
                if let Some(s) = self.state.android.as_mut() {
                    s.send(&format!("pu 1 {:.1} {:.1}", p.0, p.1));
                }
                return;
            }
        }
        InputHandler::touch_up(&mut self.state, self.start_time, x, y, id);
    }

    /// Handle touch cancel event
    pub(crate) fn touch_cancel(&mut self) {
        self.state.needs_redraw = true;
        self.android_release_touch();
        InputHandler::touch_cancel(&mut self.state);
    }

    /// A touch at (x, y) lands in the Android app (nothing of the shell's covers it)
    pub(crate) fn android_point(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        if self.state.android_hide_pending {
            return None;
        }
        let (rx, ry, rw, rh) = self.android_screen_rect()?;
        let a = &self.state.anims;
        if a.shade.value > 0.01 || a.drawer.value > 0.01 || a.switcher.value > 0.01 || self.state.has_grabbed_popups() {
            return None;
        }
        // an app's BiometricPrompt covers it (the prompt takes every touch)
        if self.state.space.elements().any(|w| crate::compositor::window_shell_role(w) == crate::compositor::ShellRole::Prompt) {
            return None;
        }
        (x >= rx && x < rx + rw && y >= ry && y < ry + rh).then(|| self.android_local(x, y))
    }

    pub(crate) fn android_release_touch(&mut self) {
        if let Some((_, (px, py))) = self.state.android_touch2.take() {
            if let Some(s) = self.state.android.as_mut() {
                s.send(&format!("pu 1 {px:.1} {py:.1}"));
            }
        }
        if let Some((_, (px, py))) = self.state.android_touch.take() {
            if let Some(s) = self.state.android.as_mut() {
                s.send(&format!("u {px:.1} {py:.1}"));
            }
        }
    }

    /// Display pixel position of a screen point (logical)
    pub(crate) fn android_local(&self, x: f64, y: f64) -> (f64, f64) {
        let (rx, ry, rw, rh) = self.android_screen_rect().unwrap_or(self.state.android_rect);
        let (pw, ph) = self.state.android.as_ref().map(|s| s.size_px).unwrap_or((1, 1));
        (
            ((x - rx) / rw.max(1.0) * pw as f64).clamp(0.0, pw as f64 - 1.0),
            ((y - ry) / rh.max(1.0) * ph as f64).clamp(0.0, ph as f64 - 1.0),
        )
    }

    /// Desktop mode's mouse: move the cursor by (dx, dy) or to (x, y) (logical), kept on screen
    pub(crate) fn mouse_move(&mut self, to: Option<(f64, f64)>, delta: (f64, f64)) {
        let (w, h) = (self.state.screen_size.0 as f64, self.state.screen_size.1 as f64);
        let (cx, cy) = self.state.cursor_pos.unwrap_or((w / 2.0, h / 2.0));
        let (x, y) = to.unwrap_or((cx + delta.0, cy + delta.1));
        let p = (x.clamp(0.0, w - 1.0), y.clamp(0.0, h - 1.0));
        self.state.cursor_pos = Some(p);
        self.state.needs_redraw = true;
        InputHandler::pointer_motion(&mut self.state, &self.surface_manager, self.start_time, p.0, p.1);
    }

    pub(crate) fn mouse_button(&mut self, button: u32, pressed: bool) {
        if self.state.cursor_pos.is_none() {
            self.mouse_move(None, (0.0, 0.0));
        }
        self.state.needs_redraw = true;
        InputHandler::pointer_button(&mut self.state, &self.surface_manager, self.start_time, button, pressed);
    }

    pub(crate) fn mouse_scroll(&mut self, h: f64, v: f64) {
        self.state.needs_redraw = true;
        InputHandler::pointer_axis(&mut self.state, self.start_time, h, v);
    }

    /// Desktop mode on / off (a call pauses it: the nested desktop is then hidden)
    pub(crate) fn set_desktop_active(&mut self, on: bool) {
        self.state.desktop_active = on;
        self.state.desktop_since = on.then(std::time::Instant::now);
        if on {
            // (the screen is the monitor's again: the nested desktop is sized to it)
            self.state.relayout_all_windows();
        }
        self.state.needs_redraw = true;
    }

    /// Touchpad scrolling in pixels (see touchpad.rs)
    pub(crate) fn touchpad_scroll(&mut self, h: f64, v: f64, stop: bool) {
        if self.state.cursor_pos.is_none() {
            self.mouse_move(None, (0.0, 0.0));
        }
        self.state.needs_redraw = true;
        InputHandler::pointer_axis_finger(&mut self.state, self.start_time, h, v, stop);
    }

    /// The nested desktop is up (desktop mode's session): the panel works as its touchpad
    pub(crate) fn nested_desktop(&self) -> bool {
        crate::surface_manager::SurfaceManager::nested_window(&self.state).is_some()
    }

    /// The cursor to draw on the monitor: position and image (None: hidden or mouse unused)
    pub(crate) fn cursor(&self) -> Option<((f64, f64), smithay::input::pointer::CursorImageStatus)> {
        self.state.cursor_pos.map(|p| (p, self.state.cursor_image.clone()))
    }

    /// Desktop mode ended: no cursor on the panel
    pub(crate) fn mouse_reset(&mut self) {
        self.state.cursor_pos = None;
    }
}


#[cfg(test)]
mod panel_tests {
    use super::panel_stays_open;

    #[test]
    fn closing_uses_lift_direction_before_distance() {
        for (progress, velocity, stays_open) in [
            (0.95, Some(0.0), true),
            (0.60, Some(0.0), false),
            (0.95, Some(-2.0), false),
            (0.60, Some(0.8), true),
            (0.20, None, true),
        ] {
            assert_eq!(panel_stays_open(progress, true, velocity, 1.0), stays_open);
        }
    }

    #[test]
    fn opening_keeps_its_drag_and_flick_thresholds() {
        assert!(panel_stays_open(0.3, false, Some(0.0), 1.0));
        assert!(panel_stays_open(0.1, false, Some(1.2), 1.0));
        assert!(!panel_stays_open(0.1, false, Some(0.0), 1.0));
        assert!(!panel_stays_open(0.7, false, None, 1.0));
    }
}
