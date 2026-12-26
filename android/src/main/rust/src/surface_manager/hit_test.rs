//! Which surface is under a point (input routing), and the scale a surface is drawn at

use super::*;

impl SurfaceManager {
    pub(super) fn hit_test_layer(
        state: &AppState,
        layer_kind: Layer,
        x: f64,
        y: f64,
    ) -> Option<(WlSurface, (f64, f64))> {
        let map = layer_map_for_output(&state.output);
        for layer in map.layers_on(layer_kind).rev() {
            if let Some(geo) = map.layer_geometry(layer) {
                let local_x = x - geo.loc.x as f64;
                let local_y = y - geo.loc.y as f64;

                if local_x >= 0.0
                    && local_y >= 0.0
                    && local_x < geo.size.w as f64
                    && local_y < geo.size.h as f64
                {
                    let wl_surface = layer.wl_surface();
                    if let Some((found_surface, _offset)) =
                        smithay::desktop::utils::under_from_surface_tree(
                            wl_surface,
                            (local_x, local_y).into(),
                            (0, 0),
                            WindowSurfaceType::ALL,
                        )
                    {
                        return Some((found_surface, (local_x, local_y)));
                    }
                    return Some((wl_surface.clone(), (local_x, local_y)));
                }
            }
        }
        None
    }

    pub(super) fn hit_test_window(
        state: &AppState,
        window: &Window,
        x: f64,
        y: f64,
    ) -> Option<(WlSurface, (f64, f64))> {
        let wl_surface = window.wl_surface()?;
        let location = state.space.element_location(window).unwrap_or((0, 0).into());

        // Scaled apps are drawn (popups included) at `fit`; map touches back the same way
        let role = window_shell_role(window);
        let (_, size) = state.geometry_for_role(role);
        let fit = if role == ShellRole::App {
            Self::app_fit_scale_for(state, window, size.0 as f64, size.1 as f64)
        } else {
            1.0
        };

        // Check popups for this window first. Rendered at
        // location + (popup_location - geo_off) * fit, so invert that (menus of scaled apps
        // used to take taps one or more items above the touched one)
        let popups: Vec<_> = PopupManager::popups_for_surface(&wl_surface).collect();
        for (popup, popup_location) in popups.iter().rev() {
            let pop_geo_off = popup.geometry().loc;
            let local_x = (x - location.x as f64) / fit - (popup_location.x - pop_geo_off.x) as f64;
            let local_y = (y - location.y as f64) / fit - (popup_location.y - pop_geo_off.y) as f64;

            if let Some((found_surface, _offset)) =
                smithay::desktop::utils::under_from_surface_tree(
                    popup.wl_surface(),
                    (local_x, local_y).into(),
                    (0, 0),
                    WindowSurfaceType::ALL,
                )
            {
                return Some((found_surface, (local_x, local_y)));
            }

            if let PopupKind::Xdg(xdg) = popup {
                let geo = xdg.with_pending_state(|s| s.geometry);
                if local_x >= 0.0
                    && local_y >= 0.0
                    && local_x < geo.size.w as f64
                    && local_y < geo.size.h as f64
                {
                    return Some((popup.wl_surface().clone(), (local_x, local_y)));
                }
            }
        }

        // Check window itself against its role geometry
        let raw_x = x - location.x as f64;
        let raw_y = y - location.y as f64;

        if raw_x >= 0.0
            && raw_y >= 0.0
            && raw_x < size.0 as f64
            && raw_y < size.1 as f64
        {
            let local_x = raw_x / fit;
            let local_y = raw_y / fit;
            if let Some((found_surface, _offset)) =
                smithay::desktop::utils::under_from_surface_tree(
                    &wl_surface,
                    (local_x, local_y).into(),
                    (0, 0),
                    WindowSurfaceType::ALL,
                )
            {
                return Some((found_surface, (local_x, local_y)));
            }
            return Some((wl_surface.into_owned(), (local_x, local_y)));
        }

        None
    }

    /// Find the topmost surface at (x, y) in exact reverse render order
    /// Display scale of the app window that owns `surface` (itself, a subsurface or one of its
    /// popups); 1.0 for shell surfaces. Touch motion is divided by it like the down position.
    pub fn scale_of_surface(&self, state: &AppState, surface: &WlSurface) -> f64 {
        let mut root = surface.clone();
        while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
            root = parent;
        }
        for w in state.space.elements() {
            if window_shell_role(w) != ShellRole::App {
                continue;
            }
            let Some(ws) = w.wl_surface() else { continue };
            let owns = *ws == root
                || PopupManager::popups_for_surface(&ws).any(|(p, _)| *p.wl_surface() == root);
            if owns {
                let (_, size) = state.geometry_for_role(ShellRole::App);
                return Self::app_fit_scale_for(state, w, size.0 as f64, size.1 as f64);
            }
        }
        1.0
    }

    pub fn surface_at(
        &self,
        state: &AppState,
        x: f64,
        y: f64,
    ) -> Option<(WlSurface, (f64, f64))> {
        if let Some(w) = Self::nested_window(state) {
            return Self::hit_test_window(state, &w, x, y);
        }
        // 0. An app's BiometricPrompt takes every touch while it's up
        for w in state.space.elements() {
            if window_shell_role(w) == ShellRole::Prompt {
                if let Some(hit) = Self::hit_test_window(state, w, x, y) {
                    return Some(hit);
                }
            }
        }
        // 1. wlr Overlay + dev.enzim.MobileShell:osk / shade / drawer (only when open!)
        if let Some(hit) = Self::hit_test_layer(state, Layer::Overlay, x, y) {
            return Some(hit);
        }
        for w in state.space.elements() {
            if window_shell_role(w) == ShellRole::Banner && !state.banner_contains(x, y) { continue; }
            if matches!(window_shell_role(w), ShellRole::Hud | ShellRole::HudWide | ShellRole::Preview | ShellRole::Banner) {
                if let Some(hit) = Self::hit_test_window(state, w, x, y) {
                    return Some(hit);
                }
            }
        }
        for w in state.space.elements().rev() {
            let role = window_shell_role(w);
            if role == ShellRole::Osk {
                if let Some(hit) = Self::hit_test_window(state, w, x, y) {
                    return Some(hit);
                }
            } else if role == ShellRole::Shade
                && state.anims.shade.value >= 0.5
                && !state.anims.shade_dragging
            {
                if let Some(hit) = Self::hit_test_window(state, w, x, y) {
                    return Some(hit);
                }
            } else if role == ShellRole::Switcher
                && state.anims.switcher.value >= 0.5
                && state.anims.switcher.target >= 0.5
            {
                if let Some(hit) = Self::hit_test_window(state, w, x, y) {
                    return Some(hit);
                }
            } else if role == ShellRole::Drawer
                && state.anims.drawer.value >= 0.5
                && !state.anims.drawer_dragging
            {
                if let Some(hit) = Self::hit_test_window(state, w, x, y) {
                    return Some(hit);
                }
            }
        }

        // 2. wlr Top + dev.enzim.MobileShell:status-bar / nav-bar
        if let Some(hit) = Self::hit_test_layer(state, Layer::Top, x, y) {
            return Some(hit);
        }
        // With gesture navigation there is no bar: taps there belong to what's underneath (the
        // swipe up is the compositor's own gesture)
        let nav_passthrough = !crate::hardware_bridge::nav_reserved() && !state.has_osk_mapped();
        for w in state.space.elements().rev() {
            let role = window_shell_role(w);
            if role == ShellRole::StatusBar || (role == ShellRole::NavBar && !nav_passthrough) {
                if let Some(hit) = Self::hit_test_window(state, w, x, y) {
                    return Some(hit);
                }
            }
        }

        // 3. Active foreground Linux app
        if let Some(active_id) = state.active_app {
            if state.anims.switcher.value > 0.02 {
                return None;
            }
            for w in state.space.elements().rev() {
                if window_shell_role(w) == ShellRole::App && window_protocol_id(w) == active_id {
                    if let Some(hit) = Self::hit_test_window(state, w, x, y) {
                        return Some(hit);
                    }
                }
            }
        }

        // 4. dev.enzim.MobileShell:home
        for w in state.space.elements().rev() {
            if window_shell_role(w) == ShellRole::Home {
                if let Some(hit) = Self::hit_test_window(state, w, x, y) {
                    return Some(hit);
                }
            }
        }

        // 5. wlr Bottom & Background
        if let Some(hit) = Self::hit_test_layer(state, Layer::Bottom, x, y) {
            return Some(hit);
        }
        if let Some(hit) = Self::hit_test_layer(state, Layer::Background, x, y) {
            return Some(hit);
        }

        None
    }

    /// Send frame callbacks to all rendered surfaces (and any unbuffered popups)
    /// The surface belongs to an app window (not the shell's Home, bars or panels, nor a layer)
    pub(super) fn is_app_surface(state: &AppState, surface: &WlSurface) -> bool {
        let mut root = surface.clone();
        while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
            root = parent;
        }
        state
            .space
            .elements()
            .find(|w| w.wl_surface().is_some_and(|s| *s == root))
            .is_some_and(|w| window_shell_role(w) == ShellRole::App)
    }
}
