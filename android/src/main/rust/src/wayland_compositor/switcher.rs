//! The app switcher: arming, opening, scrolling, dismissing cards, quick switch

use super::*;

impl WaylandCompositor {
    pub(crate) fn tick_switcher(&mut self, dt: f32) {
        let a = &mut self.state.anims;
        a.switcher.step(dt, 330.0, 33.0);
        a.switcher_arrival.step(dt, 330.0, 33.0);
        a.switcher_armed.step(dt, 380.0, 36.0);
        if !a.switcher_scroll_dragging {
            a.switcher_scroll.step(dt, 260.0, 30.0);
        }
        // Card flick-away
        let mut close_id = None;
        if let Some((id, ref mut spring, dragging)) = a.card_dismiss {
            if !dragging {
                spring.step(dt, 220.0, 26.0);
                if spring.target < -500.0 && spring.value < -650.0 {
                    close_id = Some(id);
                } else if spring.target == 0.0 && spring.value == 0.0 {
                    a.card_dismiss = None;
                }
            }
        }
        if let Some(id) = close_id {
            a.card_dismiss = None;
            log::info!("Switcher: closing app {}", id);
            if crate::compositor::is_ghost_id(id) {
                self.close_ghost(id);
            } else {
                self.state
                    .closing_apps
                    .insert(id, std::time::Instant::now());
            }
            if let Some(w) = self.state.find_app_window(id) {
                if let Some(t) = w.toplevel() {
                    t.send_close();
                }
            }
            hardware_bridge::send_gesture(&format!("switcher_card_closed:{id}"));
            let n = self.state.switcher_cards().len() as f32;
            let a = &mut self.state.anims;
            if n < 0.5 {
                a.switcher.target = 0.0;
                a.switcher_closing_to = None;
                hardware_bridge::send_gesture("switcher_closed");
            } else {
                a.switcher_scroll.target = a.switcher_scroll.target.clamp(0.0, n - 1.0);
            }
        }
        // Collapse finished
        let a = &mut self.state.anims;
        if a.switcher.target < 0.5 && a.switcher.value <= 0.015 {
            if let Some(id) = a.switcher_closing_to.take() {
                a.switcher.value = 0.0;
                a.switcher.velocity = 0.0;
                a.app_open = crate::compositor::Spring::new(1.0);
                if self.state.find_ghost(id).is_some_and(|g| g.is_android()) {
                    // (the shell was told in `switcher_close_to`: its frame is there by now)
                    self.state.active_app = None;
                } else if let Some(g) = self.state.find_ghost(id).cloned() {
                    log::info!("Switcher: relaunching hibernated {} ({})", g.key, id);
                    self.state.splash = Some((id, std::time::Instant::now()));
                    self.state.active_app = None;
                    // Most-recent position while it relaunches
                    self.state.app_mru.retain(|m| *m != id);
                    self.state.app_mru.insert(0, id);
                    hardware_bridge::send_gesture(&format!("relaunch:{}", g.key));
                } else if self.state.find_app_window(id).is_some() {
                    log::info!("Switcher: entering app {}", id);
                    self.state.active_app = Some(id);
                    self.state.sync_mru();
                }
                hardware_bridge::send_gesture("switcher_closed");
            }
            self.state.anims.switcher_from = None;
        }
    }

    /// Reveal neighbour cards while the user pauses mid home-swipe
    pub(crate) fn switcher_arm(&mut self, armed: bool) {
        let a = &mut self.state.anims;
        let t = if armed { 1.0 } else { 0.0 };
        if a.switcher_armed.target != t {
            a.switcher_armed.target = t;
            if armed {
                a.switcher_scroll = crate::compositor::Spring::new(0.0);
                // (no message to the shell: it has no use for it, and any message makes it
                // rebuild and redraw its windows, ~30 ms of GPU work in the middle of the gesture)
                // iOS: a light tick when the paused swipe turns into the app switcher
                hardware_bridge::haptic(12);
            }
        }
    }

    /// Open the switcher. With `from_swipe`, the foreground app card morphs from its
    /// current finger-tracked transform into its carousel slot.
    pub(crate) fn switcher_open(&mut self, from_swipe: bool) {
        self.state.sync_mru();
        let from = if from_swipe {
            self.state
                .active_app
                .map(|id| (id, self.state.active_swipe_rect()))
        } else {
            None
        };
        let st = &mut self.state;
        let a = &mut st.anims;
        a.switcher_from = from;
        // The neighbours may already be fully visible. The live card starts moving only at lift.
        if from.is_some() {
            a.switcher_arrival = crate::compositor::Spring::new(0.0);
            a.switcher_arrival.target = 1.0;
        }
        a.switcher_closing_to = None;
        a.card_dismiss = None;
        if a.switcher.value < 0.05 {
            a.switcher_scroll = crate::compositor::Spring::new(0.0);
        }
        a.switcher_scroll_dragging = false;
        // Take over from the armed preview (drag-and-hold) where it stands: it fades out as the
        // switcher fades in, and both started near 0 left the cards gone for a few frames
        if a.switcher.value < a.switcher_armed.value {
            a.switcher.value = a.switcher_armed.value;
            a.switcher.velocity = a.switcher.velocity.max(0.0);
        }
        a.switcher.target = 1.0;
        a.switcher_armed.target = 0.0;
        a.home_swipe = crate::compositor::Spring::new(0.0);
        a.home_swipe_dragging = false;
        a.home_swipe_committing = false;
        a.home_swipe_dx = 0.0;
        a.shade.target = 0.0;
        a.drawer.target = 0.0;
        st.active_app = None;
        st.dismiss_grabbed_popups();
        hardware_bridge::send_gesture("switcher_opened");
    }

    pub(crate) fn switcher_close_home(&mut self) {
        let a = &mut self.state.anims;
        if a.switcher.target < 0.5 && a.switcher_armed.target < 0.5 {
            return;
        }
        a.switcher.target = 0.0;
        a.switcher_armed.target = 0.0;
        a.switcher_closing_to = None;
        a.switcher_from = None;
        a.card_dismiss = None;
        hardware_bridge::send_gesture("switcher_closed");
    }

    pub(crate) fn switcher_close_to(&mut self, id: u32) {
        let id = self.state.open_dialog_of(id).unwrap_or(id);
        let a = &mut self.state.anims;
        a.switcher.target = 0.0;
        a.switcher_armed.target = 0.0;
        a.switcher_closing_to = Some(id);
        a.switcher_from = None;
        a.card_dismiss = None;
        // An Android app still runs: the shell puts its frame up while the card grows over it
        if let Some(g) = self.state.find_ghost(id).filter(|g| g.is_android()) {
            hardware_bridge::send_gesture(&format!("relaunch:{}", g.key));
        }
        thaw_hint(id);
    }

    /// A card without a window is closed: a sleeping app's picture goes, an Android app stops
    pub(crate) fn close_ghost(&mut self, id: u32) {
        if self.state.find_ghost(id).is_some_and(|g| g.is_android()) {
            self.android_stop();
            hardware_bridge::send_gesture("android_closed");
        }
        self.state.remove_ghost(id);
    }

    /// `dx` = finger travel since drag start (dp, + = right reveals older apps)
    pub(crate) fn switcher_scroll_update(&mut self, start: f32, dx: f64) {
        let unit = self.state.switcher_unit();
        let n = self.state.switcher_cards().len().max(1) as f32;
        let raw = start + (dx / unit) as f32;
        let max = n - 1.0;
        // Rubber-band past both ends
        let v = if raw < 0.0 {
            raw * 0.35
        } else if raw > max {
            max + (raw - max) * 0.35
        } else {
            raw
        };
        self.state.anims.switcher_scroll.value = v;
    }

    /// `v` = finger velocity in dp/s (+ = right)
    pub(crate) fn switcher_scroll_end(&mut self, v: f64) {
        let unit = self.state.switcher_unit();
        let n = self.state.switcher_cards().len().max(1) as f32;
        let a = &mut self.state.anims;
        a.switcher_scroll_dragging = false;
        let projected = a.switcher_scroll.value + (v / unit) as f32 * 0.22;
        a.switcher_scroll.target = projected.round().clamp(0.0, n - 1.0);
        a.switcher_scroll.velocity = (v / unit) as f32;
    }

    pub(crate) fn card_dismiss_update(&mut self, id: u32, dy: f64) {
        let off = if dy < 0.0 { dy } else { dy * 0.18 } as f32;
        let a = &mut self.state.anims;
        let mut spring = crate::compositor::Spring::new(off);
        spring.target = off;
        a.card_dismiss = Some((id, spring, true));
    }

    /// `v` = vertical velocity in dp/s (negative = upward flick)
    pub(crate) fn card_dismiss_end(&mut self, v: f64) {
        let a = &mut self.state.anims;
        if let Some((id, mut spring, _)) = a.card_dismiss.take() {
            let throw = spring.value < -150.0 || (v < -700.0 && spring.value < -30.0);
            spring.velocity = (v as f32).clamp(-6000.0, 2000.0);
            spring.target = if throw { -1100.0 } else { 0.0 };
            a.card_dismiss = Some((id, spring, false));
        }
    }

    /// Most recent other app (live window) to quick-switch to
    pub(crate) fn quick_switch_target(&self) -> Option<u32> {
        let active = self.state.active_app?;
        self.state
            .app_mru
            .iter()
            .copied()
            .find(|id| *id != active && self.state.find_app_window(*id).is_some())
    }

    /// Finger moved `dx` dp along the home bar: current app follows, neighbour slides in
    pub(crate) fn quick_switch_drag(&mut self, dx: f32) {
        let Some(other) = self.quick_switch_target() else { return };
        if !self.state.anims.qs_dragging {
            thaw_hint(other);
        }
        let a = &mut self.state.anims;
        a.qs_dragging = true;
        a.qs_other = Some(other);
        a.qs_side = if dx >= 0.0 { -1.0 } else { 1.0 };
        a.qs_off = crate::compositor::Spring::new(dx);
    }

    /// `v` = finger velocity (dp/s)
    pub(crate) fn quick_switch_end(&mut self, v: f32) {
        let w = self.state.screen_size.0 as f32;
        let a = &mut self.state.anims;
        a.qs_dragging = false;
        let off = a.qs_off.value;
        let commit = off.abs() > w * 0.22 || (v.abs() > 500.0 && v.signum() == off.signum());
        if commit {
            if let Some(other) = a.qs_other {
                let old = self.state.active_app;
                // Neighbour becomes active at its current x; old app keeps sliding out
                let side = a.qs_side;
                a.qs_off = crate::compositor::Spring::new(off + side * w);
                a.qs_off.velocity = v;
                a.qs_off.target = 0.0;
                a.qs_side = -side;
                a.qs_other = old;
                self.state.active_app = Some(other);
                self.state.sync_mru();
                hardware_bridge::send_gesture(&format!("app_will_focus:{other}"));
            }
        } else {
            a.qs_off.velocity = v;
            a.qs_off.target = 0.0;
        }
    }
}
