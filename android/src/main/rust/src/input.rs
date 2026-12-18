//! Input handling module
//!
//! Handles Wayland touch input with per-slot surface grabbing so dragging,
//! sliders, kinetic scrolling, long-press/hold, and multi-touch work reliably.

use smithay::backend::input::TouchSlot;
use smithay::input::touch::{DownEvent, MotionEvent, UpEvent};
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent as PointerMotion};
use smithay::backend::input::{Axis, AxisSource, ButtonState};
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::seat::WaylandFocus;

use crate::compositor::{window_shell_role, AppState, ShellRole};
use crate::surface_manager::SurfaceManager;

pub struct InputHandler;

impl InputHandler {
    fn is_popup_surface(
        state: &AppState,
        surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    ) -> bool {
        state.popup_manager.find_popup(surface).is_some()
    }

    /// Handle touch down event (x, y in logical pixels)
    pub fn touch_down(
        state: &mut AppState,
        surface_manager: &SurfaceManager,
        start_time: std::time::Instant,
        x: f64,
        y: f64,
        id: i32,
    ) {
        let time = start_time.elapsed().as_millis() as u32;
        let serial = SERIAL_COUNTER.next_serial();

        if let Some((surface, (local_x, local_y))) = surface_manager.surface_at(state, x, y) {
            let clicked_popup = Self::is_popup_surface(state, &surface);

            // Do not steal keyboard focus or dismiss grabbed popups when tapping shell chrome (StatusBar, NavBar, OSK)
            let is_non_focus_chrome = state
                .space
                .elements()
                .find(|w| w.wl_surface().map(|s| *s == surface).unwrap_or(false))
                .map(|w| {
                    matches!(
                        window_shell_role(w),
                        ShellRole::StatusBar | ShellRole::NavBar | ShellRole::Osk | ShellRole::Hud | ShellRole::HudWide | ShellRole::Preview | ShellRole::Banner | ShellRole::Prompt
                    )
                })
                .unwrap_or(false);

            if state.has_grabbed_popups() && !clicked_popup && !is_non_focus_chrome {
                state.dismiss_grabbed_popups();
                return;
            }

            // Lock this touch slot to the initial surface & its logical screen origin
            let k = surface_manager.scale_of_surface(state, &surface);
            let origin = (x - local_x * k, y - local_y * k);
            state.active_touches.insert(id, (surface.clone(), origin, k));

            let keyboard = state.keyboard.clone();
            let touch = state.touch.clone();

            if !is_non_focus_chrome {
                keyboard.set_focus(state, Some(surface.clone()), serial);
            }

            let slot: TouchSlot = Some(id as u32).into();
            touch.down(
                state,
                Some((surface, (0.0, 0.0).into())),
                &DownEvent {
                    serial,
                    time,
                    slot,
                    location: (local_x, local_y).into(),
                },
            );
            touch.frame(state);
        } else if state.has_grabbed_popups() {
            state.dismiss_grabbed_popups();
        }
    }

    /// Handle touch move event — stays locked to the grabbed surface from touch_down
    /// so dragging sliders and kinetic scrolling never drop when crossing boundaries.
    pub fn touch_move(
        state: &mut AppState,
        start_time: std::time::Instant,
        x: f64,
        y: f64,
        id: i32,
    ) {
        let Some((surface, origin, k)) = state.active_touches.get(&id).cloned() else {
            return;
        };
        let time = start_time.elapsed().as_millis() as u32;
        let local_x = (x - origin.0) / k;
        let local_y = (y - origin.1) / k;

        let touch = state.touch.clone();
        let slot: TouchSlot = Some(id as u32).into();

        touch.motion(
            state,
            Some((surface, (0.0, 0.0).into())),
            &MotionEvent {
                time,
                slot,
                location: (local_x, local_y).into(),
            },
        );
        touch.frame(state);
    }

    /// Handle touch up event for a grabbed slot
    pub fn touch_up(
        state: &mut AppState,
        start_time: std::time::Instant,
        x: f64,
        y: f64,
        id: i32,
    ) {
        let Some((surface, origin, k)) = state.active_touches.remove(&id) else {
            return;
        };
        let time = start_time.elapsed().as_millis() as u32;
        let serial = SERIAL_COUNTER.next_serial();
        let local_x = (x - origin.0) / k;
        let local_y = (y - origin.1) / k;

        let touch = state.touch.clone();
        let slot: TouchSlot = Some(id as u32).into();

        touch.motion(
            state,
            Some((surface, (0.0, 0.0).into())),
            &MotionEvent {
                time,
                slot,
                location: (local_x, local_y).into(),
            },
        );
        touch.up(state, &UpEvent { serial, time, slot });
        touch.frame(state);
    }

    /// Cancel all active touch sequences (Android MotionAction::Cancel)
    pub fn touch_cancel(state: &mut AppState) {
        if state.active_touches.is_empty() {
            return;
        }
        state.active_touches.clear();
        let touch = state.touch.clone();
        touch.cancel(state);
        touch.frame(state);
        // Also notify enzimos-mobile over IPC because iced's mouse_area does not emit
        // on_release when a Wayland touch sequence is cancelled.
        crate::hardware_bridge::send_gesture("touch_cancelled");
    }

    /// The surface under a logical point and that surface's origin (pointer focus)
    fn pointer_focus(
        state: &AppState,
        surface_manager: &SurfaceManager,
        x: f64,
        y: f64,
    ) -> Option<(
        smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
        smithay::utils::Point<f64, smithay::utils::Logical>,
    )> {
        let (surface, (lx, ly)) = surface_manager.surface_at(state, x, y)?;
        let k = surface_manager.scale_of_surface(state, &surface);
        Some((surface, (x - lx * k, y - ly * k).into()))
    }

    /// The mouse moved to (x, y) (logical)
    pub fn pointer_motion(state: &mut AppState, surface_manager: &SurfaceManager, start_time: std::time::Instant, x: f64, y: f64) {
        let time = start_time.elapsed().as_millis() as u32;
        let focus = Self::pointer_focus(state, surface_manager, x, y);
        let pointer = state.pointer.clone();
        pointer.motion(state, focus, &PointerMotion { location: (x, y).into(), serial: SERIAL_COUNTER.next_serial(), time });
        pointer.frame(state);
    }

    /// A mouse button (Linux code, e.g. BTN_LEFT 0x110) at the cursor
    pub fn pointer_button(
        state: &mut AppState,
        surface_manager: &SurfaceManager,
        start_time: std::time::Instant,
        button: u32,
        pressed: bool,
    ) {
        let time = start_time.elapsed().as_millis() as u32;
        let serial = SERIAL_COUNTER.next_serial();
        let (x, y) = state.cursor_pos.unwrap_or((0.0, 0.0));
        if pressed {
            // click to focus (as a tap does), and a click outside a menu closes it
            if let Some((surface, _)) = surface_manager.surface_at(state, x, y) {
                let clicked_popup = Self::is_popup_surface(state, &surface);
                if state.has_grabbed_popups() && !clicked_popup {
                    state.dismiss_grabbed_popups();
                }
                let keyboard = state.keyboard.clone();
                keyboard.set_focus(state, Some(surface), serial);
            } else if state.has_grabbed_popups() {
                state.dismiss_grabbed_popups();
            }
        }
        let pointer = state.pointer.clone();
        pointer.button(
            state,
            &ButtonEvent { serial, time, button, state: if pressed { ButtonState::Pressed } else { ButtonState::Released } },
        );
        pointer.frame(state);
    }

    /// Wheel / touchpad scroll: `v`, `h` in Android's units (one wheel notch = 1.0, down = negative)
    /// Two-finger touchpad scrolling: pixels in Wayland's direction (positive = down / right);
    /// `stop` ends the gesture (apps may glide on)
    pub fn pointer_axis_finger(state: &mut AppState, start_time: std::time::Instant, h: f64, v: f64, stop: bool) {
        let time = start_time.elapsed().as_millis() as u32;
        let mut frame = AxisFrame::new(time).source(AxisSource::Finger);
        if stop {
            frame = frame.stop(Axis::Vertical).stop(Axis::Horizontal);
        } else {
            if v != 0.0 {
                frame = frame.value(Axis::Vertical, v);
            }
            if h != 0.0 {
                frame = frame.value(Axis::Horizontal, h);
            }
        }
        let pointer = state.pointer.clone();
        pointer.axis(state, frame);
        pointer.frame(state);
    }

    pub fn pointer_axis(state: &mut AppState, start_time: std::time::Instant, h: f64, v: f64) {
        let time = start_time.elapsed().as_millis() as u32;
        let mut frame = AxisFrame::new(time).source(AxisSource::Wheel);
        // Wayland: positive = down / right, 15 px per notch, v120 = 120 per notch
        if v != 0.0 {
            frame = frame.value(Axis::Vertical, -v * 15.0).v120(Axis::Vertical, (-v * 120.0) as i32);
        }
        if h != 0.0 {
            frame = frame.value(Axis::Horizontal, h * 15.0).v120(Axis::Horizontal, (h * 120.0) as i32);
        }
        let pointer = state.pointer.clone();
        pointer.axis(state, frame);
        pointer.frame(state);
    }
}
