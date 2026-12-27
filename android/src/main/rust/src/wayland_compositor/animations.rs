//! Per-frame animation ticks

use super::*;

impl WaylandCompositor {
    /// Advance native GPU spring animations by frame delta time
    pub(crate) fn tick_animations(&mut self) {
        let was_animating = self.is_animating();
        self.tick_animations_inner();
        // The tick that ends an animation (a spring settling, or a gesture landing and
        // snapping its state to rest) must still be drawn, or its last in-between frame stays
        // on screen until something else redraws
        if was_animating && !self.is_animating() {
            self.state.needs_redraw = true;
        }
    }

    pub(crate) fn tick_animations_inner(&mut self) {
        // the Back bubble has left
        if self.state.back_ind.is_some_and(|b| b.done()) {
            self.state.back_ind = None;
        }
        let now = std::time::Instant::now();
        let dt = now
            .duration_since(self.state.anims.last_tick)
            .as_secs_f32()
            .clamp(0.001, 0.033);
        self.state.anims.last_tick = now;

        // Crisp iOS/Android spring constants (stiffness=290, damping=29 -> ~240ms settle, zero bounce)
        if !self.state.anims.shade_dragging {
            let shade = &mut self.state.anims.shade;
            let visible = shade.value > 0.002;
            shade.step(dt, 290.0, 29.0);
            // Reset the prewarmed panel only once it is out of sight, including Back closes.
            if visible && shade.target == 0.0 && shade.value <= 0.002 {
                hardware_bridge::send_gesture("shade_hidden");
            }
        }
        if !self.state.anims.drawer_dragging {
            let drawer = &mut self.state.anims.drawer;
            let visible = drawer.value > 0.002;
            drawer.step(dt, 300.0, 29.5);
            if visible && drawer.target == 0.0 && drawer.value <= 0.002 {
                hardware_bridge::send_gesture("drawer_hidden");
            }
            if drawer.value == drawer.target && drawer.velocity == 0.0 {
                self.state.anims.drawer_slide_close = false;
            }
        }

        if self.state.anims.home_swipe_dragging {
            if let Some((p, dx)) = self.resample_home_swipe() {
                self.state.anims.home_swipe.value = p;
                self.state.anims.home_swipe_dx = dx;
            }
        }
        if !self.state.anims.home_swipe_dragging {
            self.state.anims.home_swipe.step(dt, 310.0, 30.0);
            // Smoothly decay horizontal drag offset back to center during snap-back/commit
            self.state.anims.home_swipe_dx *= (1.0_f32 - 14.0 * dt).max(0.0);

            if self.state.anims.close_icon_from.is_some()
                && self.state.anims.close_icon_id != self.state.active_app
            {
                // Another app took focus mid-flight: drop the flight, keep that app
                self.state.anims.close_icon_from = None;
                self.state.anims.close_icon_id = None;
                self.state.anims.close_icon = crate::compositor::Spring::new(0.0);
                self.state.anims.home_swipe = crate::compositor::Spring::new(0.0);
                self.state.anims.home_swipe_committing = false;
            } else if self.state.anims.close_icon_from.is_some() {
                self.state.anims.close_icon.step(dt, 260.0, 30.0);
                if self.state.anims.close_icon.value >= 0.985 {
                    log::info!("WM: closed into icon -> Home");
                    self.finish_go_home();
                }
            } else if self.state.anims.home_swipe_committing && self.state.anims.home_swipe.value >= 0.94 {
                log::info!("WM: Home swipe committed -> returning to Home");
                self.state.active_app = None;
                self.state.anims.home_swipe = crate::compositor::Spring::new(0.0);
                self.state.anims.home_swipe_dx = 0.0;
                self.state.anims.home_swipe_committing = false;
                // Every spring is settled now: without this the half-faded app card stayed on
                // screen until the 1 s keep-alive redraw
                self.state.needs_redraw = true;
                hardware_bridge::send_gesture("home_committed");
            }
        }

        // The cold-start launch card grows like the icon zoom (an app arriving mid-way takes over
        // the same spring); it goes once the shell's launch screen or the opened app covers it
        if let Some(c) = self.state.launch_card.as_mut() {
            // a fixed ease-out (cubic, like the shell's old one): a spring's tail left the far
            // edge creeping in for ~0.15 s
            const GROW_S: f32 = 0.24;
            let t = (c.born.elapsed().as_secs_f32() / GROW_S).min(1.0);
            c.grow = if t >= 1.0 {
                crate::compositor::Spring::new(1.0)
            } else {
                crate::compositor::Spring {
                    value: 1.0 - (1.0 - t).powi(3),
                    velocity: 3.0 * (1.0 - t).powi(2) / GROW_S,
                    target: 1.0,
                }
            };
            let grown = c.grow.is_settled();
            let new_app = self.state.active_app.is_some() && self.state.active_app != c.app_before;
            let app_open = new_app
                && self.state.anims.app_open.value >= 0.999;
            // (an app whose window exists but hasn't drawn yet is invisible: the hand-over goes on)
            let opening = new_app && self.state.anims.app_open.value < 0.999;
            if app_open || (grown && !opening && c.handed_over()) || c.born.elapsed() > std::time::Duration::from_secs(12) {
                log::info!(
                    "Launch card done after {} ms ({})",
                    c.born.elapsed().as_millis(),
                    if app_open { "app open" } else { "shell's launch screen" }
                );
                self.state.launch_card = None;
                self.state.needs_redraw = true;
            }
        }
        // Slightly softer spring when zooming out of an icon (iOS-like ~0.4 s)
        if self.state.launch_origin_active {
            self.state.anims.app_open.step(dt, 230.0, 28.0);
            if self.state.anims.app_open.is_settled() && self.state.anims.app_open.value >= 0.999 {
                self.state.launch_origin = None;
                self.state.launch_origin_active = false;
            }
        } else {
            // An origin no launch picked up within 10 s is stale (e.g. a built-in view)
            if self
                .state
                .launch_origin_at
                .map(|t| t.elapsed() > std::time::Duration::from_secs(10))
                .unwrap_or(false)
            {
                self.state.launch_origin = None;
                self.state.launch_origin_at = None;
            }
            self.state.anims.app_open.step(dt, 340.0, 31.0);
        }
        let old_inset = self.state.keyboard_inset();
        if self.state.has_osk_mapped() && !self.state.osk_has_buffer() {
            // hold at 0 until the keyboard's first frame (see osk_has_buffer)
            self.state.anims.osk.value = 0.0;
            self.state.anims.osk.velocity = 0.0;
        } else if hardware_bridge::reduce_motion() {
            self.state.anims.osk = crate::compositor::Spring::new(self.state.anims.osk.target);
        } else {
            let spring = &mut self.state.anims.osk;
            let rate = if spring.target < 0.5 { 36.0 } else { 28.0 };
            let steps = (dt / 0.006).ceil().clamp(1., 6.) as usize;
            for _ in 0..steps {
                spring.step(dt / steps as f32, rate * rate, 1.9 * rate);
            }
        }
        if old_inset != self.state.keyboard_inset() {
            self.state.resize_for_keyboard();
        }
        self.tick_switcher(dt);
        let a = &mut self.state.anims;
        if !a.qs_dragging && a.qs_other.is_some() {
            a.qs_off.step(dt, 300.0, 32.0);
            if a.qs_off.is_settled() {
                a.qs_other = None;
            }
        }
    }

    /// True while any spring animation is moving or a finger-driven gesture is active
    pub(crate) fn is_animating(&self) -> bool {
        let a = &self.state.anims;
        !(a.shade.is_settled()
            && a.drawer.is_settled()
            && a.home_swipe.is_settled()
            && a.app_open.is_settled()
            && self.state.launch_card.is_none()
            && a.close_icon_from.is_none()
            && a.osk.is_settled()
            && a.switcher.is_settled()
            && a.switcher_arrival.is_settled()
            && a.switcher_armed.is_settled()
            && a.switcher_scroll.is_settled())
            || self.state.back_ind.is_some()
            || a.shade_dragging
            || a.drawer_dragging
            || a.home_swipe_dragging
            || a.home_swipe_committing
            || a.switcher_scroll_dragging
            || a.card_dismiss.is_some()
            || a.switcher_closing_to.is_some()
            || a.qs_dragging
            || a.qs_other.is_some()
            || crate::renderer::flash_active()
    }
}
