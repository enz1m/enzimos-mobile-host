//! Keys into apps, text-input focus and the on-screen keyboard's guards, Back

use super::*;

impl WaylandCompositor {
    /// Inject a virtual key press+release (evdev keycode, optional held modifier such as
    /// Left Shift 42 / Left Alt 56) into the currently focused Linux Wayland app.
    pub(crate) fn inject_key(&mut self, evdev_keycode: u32, modifier: Option<u32>) {
        use smithay::backend::input::KeyState;
        use smithay::input::keyboard::{FilterResult, Keycode};
        use smithay::utils::SERIAL_COUNTER;

        let keyboard = self.state.keyboard.clone();
        let time = self.elapsed_ms();
        self.ensure_key_focus();

        let send = |state: &mut AppState, code: u32, ks: KeyState| {
            let serial = SERIAL_COUNTER.next_serial();
            keyboard.input::<(), _>(
                state,
                Keycode::from(code + 8),
                ks,
                serial,
                time,
                |_, _, _| FilterResult::Forward,
            );
        };

        if let Some(m) = modifier {
            send(&mut self.state, m, KeyState::Pressed);
        }
        send(&mut self.state, evdev_keycode, KeyState::Pressed);
        send(&mut self.state, evdev_keycode, KeyState::Released);
        if let Some(m) = modifier {
            send(&mut self.state, m, KeyState::Released);
        }
    }

    /// A hardware keyboard's key (evdev code) pressed or released, to what has keyboard focus
    pub(crate) fn key_input(&mut self, evdev_keycode: u32, pressed: bool) {
        use smithay::backend::input::KeyState;
        use smithay::input::keyboard::{FilterResult, Keycode};
        use smithay::utils::SERIAL_COUNTER;
        self.ensure_key_focus();
        let keyboard = self.state.keyboard.clone();
        let time = self.elapsed_ms();
        keyboard.input::<(), _>(
            &mut self.state,
            Keycode::from(evdev_keycode + 8),
            if pressed { KeyState::Pressed } else { KeyState::Released },
            SERIAL_COUNTER.next_serial(),
            time,
            |_, _, _| FilterResult::Forward,
        );
        let _ = self.display.flush_clients();
    }

    /// Keyboard focus follows what is on top: the nested desktop (desktop mode), App Library /
    /// Control Center panels (their search fields), else the active Linux app, else the Home
    /// window (Settings etc.)
    pub(crate) fn ensure_key_focus(&mut self) {
        use smithay::utils::SERIAL_COUNTER;
        use smithay::wayland::seat::WaylandFocus;
        let keyboard = self.state.keyboard.clone();
        if let Some(nested) = crate::surface_manager::SurfaceManager::nested_window(&self.state) {
            if let Some(s) = nested.wl_surface().map(|s| s.into_owned()) {
                if keyboard.current_focus().as_ref() != Some(&s) {
                    keyboard.set_focus(&mut self.state, Some(s), SERIAL_COUNTER.next_serial());
                }
            }
            return;
        }
        let role_surface = |state: &AppState, role: ShellRole| {
            state
                .space
                .elements()
                .find(|w| window_shell_role(w) == role)
                .and_then(|w| w.wl_surface().map(|s| s.into_owned()))
        };
        let a = &self.state.anims;
        let focus_target = if a.drawer.target > 0.5 {
            role_surface(&self.state, ShellRole::Drawer)
        } else if a.shade.target > 0.5 {
            role_surface(&self.state, ShellRole::Shade)
        } else if let Some(active_id) = self.state.active_app {
            self.state
                .space
                .elements()
                .find(|w| window_shell_role(w) == ShellRole::App && window_protocol_id(w) == active_id)
                .and_then(|w| w.wl_surface().map(|s| s.into_owned()))
        } else {
            role_surface(&self.state, ShellRole::Home)
        };
        if let Some(target) = focus_target {
            let needs_focus = keyboard
                .current_focus()
                .map(|f| f != target)
                .unwrap_or(true);
            if needs_focus {
                let serial = SERIAL_COUNTER.next_serial();
                keyboard.set_focus(&mut self.state, Some(target), serial);
            }
        }
    }

    /// The focused text field belongs to something on screen (not a background app window)
    pub(crate) fn text_input_focus_visible(&self) -> bool {
        use smithay::wayland::seat::WaylandFocus;
        let Some(focus) = self.state.keyboard.current_focus() else { return false };
        let mut root = focus.clone();
        while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
            root = parent;
        }
        if let Some(popup) = self.state.popup_manager.find_popup(&root) {
            if let Ok(parent) = smithay::desktop::find_popup_root_surface(&popup) {
                root = parent;
            }
        }
        for w in self.state.space.elements() {
            if w.wl_surface().map(|s| *s == root).unwrap_or(false) {
                if crate::compositor::window_shell_role(w) == crate::compositor::ShellRole::App {
                    return self.state.active_app == Some(crate::compositor::window_protocol_id(w));
                }
                return true;
            }
        }
        true
    }

    /// An app is opening, closing, being swiped or switched, or just changed: no keyboard now
    pub(crate) fn osk_transition_guard(&self) -> bool {
        let a = &self.state.anims;
        let opening = self.state.active_app.is_some() && a.app_open.value < 0.999;
        opening
            || a.close_icon_from.is_some()
            || a.home_swipe_committing
            || a.home_swipe.value > 0.01
            || a.switcher.value > 0.01
            || self.state.splash.is_some()
            || self.state.osk_app_changed_at.elapsed() < std::time::Duration::from_millis(450)
    }

    /// Back gave the app Alt+Left 400 ms ago: if it hasn't drawn anything since, there was nothing
    /// to go back to, so Back leaves the app (Home)
    pub(crate) fn check_back_probe(&mut self) {
        let Some((id, t)) = self.state.back_probe else { return };
        if self.state.active_app != Some(id) {
            self.state.back_probe = None;
            return;
        }
        if self.state.active_app_commit > t {
            self.state.back_probe = None; // it reacted (navigated back)
            return;
        }
        if t.elapsed() >= std::time::Duration::from_millis(400) {
            self.state.back_probe = None;
            log::info!("WM: Back -> nothing to go back to in app {id} -> Home");
            self.state.active_app = None;
            self.state.needs_redraw = true;
        }
    }
}
