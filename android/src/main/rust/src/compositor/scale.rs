//! Per-window scale: what each app is drawn at and the preferred scale it is told

use super::*;

impl AppState {
    /// Current virtual-size factor of an app window (1.0 = native)
    pub fn window_scale(&self, id: u32) -> f32 {
        self.window_scales.get(&id).copied().unwrap_or(1.0)
    }

    /// Scale an app window should get: the user's per-app choice, else auto-detected from
    /// the app's minimum size and from commits larger than we asked for (apps that cannot
    /// shrink to a phone width) — so the app gets a virtual canvas with the screen's aspect
    /// ratio and is scaled down to fill the screen instead of being cut off or letterboxed.
    pub fn desired_window_scale(&self, window: &Window) -> (f32, bool) {
        let app_id = Self::window_app_id(window);
        if let Some(s) = self.user_app_scales.get(&app_id) {
            return (*s, false);
        }
        let (_, (bw, bh)) = self.geometry_for_role(ShellRole::App);
        let (bw, bh) = (bw.max(1) as f32, bh.max(1) as f32);
        let id = window_protocol_id(window);
        let cur = self.window_scale(id);
        let mut auto = 1.0f32;
        if let Some(surface) = window.wl_surface() {
            let min = with_states(&surface, |states| {
                states
                    .cached_state
                    .get::<smithay::wayland::shell::xdg::SurfaceCachedState>()
                    .current()
                    .min_size
            });
            if min.w > 0 {
                auto = auto.max(min.w as f32 / bw);
            }
            if min.h > 0 {
                auto = auto.max(min.h as f32 / bh);
            }
        }
        // Committed geometry wider than configured: the app refused our width. Only trust it
        // once the client acked a configure at that width (after a reset to Auto the old,
        // larger geometry is still current until the app re-commits).
        let geo = window.geometry();
        let conf_w = bw * cur;
        let acked_w = window
            .toplevel()
            .and_then(|t| t.current_state().size)
            .map(|s| s.w as f32);
        let acked_current = acked_w.map(|w| (w - conf_w).abs() <= 4.0).unwrap_or(true);
        if acked_current && geo.size.w as f32 > conf_w + 4.0 {
            auto = auto.max(geo.size.w as f32 / bw);
        }
        let auto = ((auto * 20.0).ceil() / 20.0).clamp(1.0, 2.5);
        (auto.max(if cur > 1.0 { cur } else { 1.0 }).min(2.5), true)
    }

    /// Configure size for an app window at scale `s`
    pub fn app_size_at(&self, s: f32) -> (i32, i32) {
        let (_, (w, h)) = self.geometry_for_role(ShellRole::App);
        (((w as f32) * s).round() as i32, ((h as f32) * s).round() as i32)
    }

    /// Configure size for an app window at scale `s` with no keyboard open (a background app)
    pub fn app_full_size_at(&self, s: f32) -> (i32, i32) {
        let (w, h) = self.screen_size;
        let app_h = (h - super::effective_status_bar_h() - super::app_bottom_inset()).max(160);
        (((w as f32) * s).round() as i32, ((app_h as f32) * s).round() as i32)
    }

    /// Re-check an app window's scale after a commit; reconfigure when it changed
    pub fn update_window_scale(&mut self, window: &Window) {
        if window_shell_role(window) != ShellRole::App || self.forwarded.contains_key(&window_protocol_id(window)) {
            return;
        }
        let id = window_protocol_id(window);
        let (want, auto) = self.desired_window_scale(window);
        let cur = self.window_scale(id);
        if (want - cur).abs() < 0.02 {
            return;
        }
        log::info!(
            "App window {} ({}) scale {:.2} -> {:.2} ({})",
            id,
            Self::window_app_id(window),
            cur,
            want,
            if auto { "auto" } else { "user" }
        );
        self.window_scales.insert(id, want);
        let size = self.app_size_at(want);
        if let Some(toplevel) = window.toplevel() {
            toplevel.with_pending_state(|state| {
                state.size = Some(size.into());
                state.bounds = Some(size.into());
            });
            toplevel.send_configure();
        }
        self.needs_redraw = true;
    }

    /// Scale of the app window that owns a popup (popup coords are in its virtual space)
    pub fn popup_parent_scale(&self, popup: &PopupSurface) -> f32 {
        let Some(parent) = popup.get_parent_surface() else { return 1.0 };
        let mut root = parent;
        while let Some(p) = smithay::wayland::compositor::get_parent(&root) {
            root = p;
        }
        self.space
            .elements()
            .find(|w| w.wl_surface().map(|s| *s == root).unwrap_or(false))
            .map(|w| self.window_scale(window_protocol_id(w)))
            .unwrap_or(1.0)
    }
}
