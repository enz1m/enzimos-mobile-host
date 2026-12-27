//! Surface management module
//!
//! Handles surface position tracking, hit testing, shell role + layer-shell
//! z-ordering, and popup management.

use smithay::desktop::{layer_map_for_output, PopupKind, PopupManager, Window, WindowSurfaceType};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::{with_surface_tree_downward, SurfaceAttributes, TraversalAction};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::wlr_layer::Layer;

use crate::compositor::{
    effective_status_bar_h, window_protocol_id, window_shell_role, AppState, ShellRole,
    SHELL_OSK_H, SWITCHER_LABEL_ROWS, SWITCHER_LABEL_ROW_H, SWITCHER_LABEL_W,
};
use crate::renderer::SurfaceToRender;

mod hit_test;
mod switcher;

pub struct SurfaceManager;

impl SurfaceManager {
    /// How long a starting desktop may take before the monitor shows the phone's UI instead
    const DESKTOP_START_GRACE: std::time::Duration = std::time::Duration::from_secs(20);

    pub fn new() -> Self {
        SurfaceManager
    }

    fn push_layer_surfaces(state: &AppState, layer_kind: Layer, out: &mut Vec<SurfaceToRender>) {
        let map = layer_map_for_output(&state.output);
        for layer in map.layers_on(layer_kind) {
            if let Some(geo) = map.layer_geometry(layer) {
                let wl_surface = layer.wl_surface();
                out.push(SurfaceToRender {
                    surface: wl_surface.clone(),
                    position: (geo.loc.x as f64, geo.loc.y as f64),
                    render_scale: 1.0,
                    alpha: 1.0,
                    corner_radius: 0.0,
                    backdrop_blur: 0.0,
                    crop: None,
                    snapshot: None,
                    edge_extend: None,
                    clip: None,
                    fill: None,
                });

                for (popup, popup_location) in PopupManager::popups_for_surface(wl_surface) {
                    let has_buffer = smithay::backend::renderer::utils::with_renderer_surface_state(
                        popup.wl_surface(),
                        |render_state| render_state.buffer().is_some(),
                    )
                    .unwrap_or(false);
                    if has_buffer {
                        // Subtract popup's xdg_surface window_geometry offset (GTK4 CSD shadow margin)
                        let pop_geo_off = popup.geometry().loc;
                        out.push(SurfaceToRender {
                            surface: popup.wl_surface().clone(),
                            position: (
                                (geo.loc.x + popup_location.x - pop_geo_off.x) as f64,
                                (geo.loc.y + popup_location.y - pop_geo_off.y) as f64,
                            ),
                            render_scale: 1.0,
                            alpha: 1.0,
                            corner_radius: 0.0,
                            backdrop_blur: 0.0,
                    crop: None,
                    snapshot: None,
                    edge_extend: None,
                    clip: None,
                    fill: None,
                        });
                    }
                }
            }
        }
    }

    /// A full-screen shell panel (App Library / Control Center) as a style draws it: in place,
    /// opaque, without glass; optionally only inside a rounded clip
    fn push_style_panel(
        state: &AppState,
        role: ShellRole,
        clip: Option<((f64, f64, f64, f64), f32)>,
        out: &mut Vec<SurfaceToRender>,
    ) {
        for w in state.space.elements() {
            if window_shell_role(w) == role {
                let first = out.len();
                Self::push_window_with_transform(state, w, (0.0, 0.0), 1.0, 1.0, 0.0, 0.0, out);
                if let Some(root) = out.get_mut(first) {
                    root.clip = clip;
                }
            }
        }
    }

    fn push_window_with_transform(
        state: &AppState,
        window: &Window,
        offset: (f64, f64),
        render_scale: f64,
        alpha: f32,
        corner_radius: f32,
        backdrop_blur: f32,
        out: &mut Vec<SurfaceToRender>,
    ) {
        if let Some(wl_surface) = window.wl_surface() {
            let location = state.space.element_location(window).unwrap_or((0, 0).into());
            let base_x = location.x as f64 + offset.0;
            let base_y = location.y as f64 + offset.1;
            out.push(SurfaceToRender {
                surface: wl_surface.clone().into_owned(),
                position: (base_x, base_y),
                render_scale,
                alpha,
                corner_radius,
                backdrop_blur,
                crop: None,
                    snapshot: None,
                    edge_extend: None,
                    clip: None,
                    fill: None,
            });

            for (popup, popup_location) in PopupManager::popups_for_surface(&wl_surface) {
                let has_buffer = smithay::backend::renderer::utils::with_renderer_surface_state(
                    popup.wl_surface(),
                    |render_state| render_state.buffer().is_some(),
                )
                .unwrap_or(false);
                if has_buffer {
                    // Subtract popup's xdg_surface window_geometry offset (GTK4 CSD shadow margin)
                    let pop_geo_off = popup.geometry().loc;
                    out.push(SurfaceToRender {
                        surface: popup.wl_surface().clone(),
                        position: (
                            base_x + (popup_location.x - pop_geo_off.x) as f64 * render_scale,
                            base_y + (popup_location.y - pop_geo_off.y) as f64 * render_scale,
                        ),
                        render_scale,
                        alpha,
                        corner_radius: 0.0,
                        backdrop_blur: 0.0,
                    crop: None,
                    snapshot: None,
                    edge_extend: None,
                    clip: None,
                    fill: None,
                    });
                }
            }
        }
    }

    fn push_window_with_popups(state: &AppState, window: &Window, out: &mut Vec<SurfaceToRender>) {
        Self::push_window_with_transform(state, window, (0.0, 0.0), 1.0, 1.0, 0.0, 0.0, out);
    }

    /// The nested compositor's window, once it has drawn
    pub fn nested_window(state: &AppState) -> Option<Window> {
        if !state.desktop_active {
            return None;
        }
        state
            .space
            .elements()
            .find(|w| {
                window_shell_role(w) == ShellRole::Nested
                    && w.wl_surface().is_some_and(|s| {
                        smithay::backend::renderer::utils::with_renderer_surface_state(&s, |st| st.buffer().is_some())
                            .unwrap_or(false)
                    })
            })
            .cloned()
    }

    /// Fit an app window's committed size into (max_w, max_h). Windows configured at a
    /// virtual scale < 1 (user asked for a larger UI) may be scaled *up* by 1/scale.
    fn app_fit_scale_for(state: &AppState, window: &Window, max_w: f64, max_h: f64) -> f64 {
        let s = state.window_scale(window_protocol_id(window)) as f64;
        let up = if s < 1.0 { 1.0 / s } else { 1.0 };
        let base = Self::app_fit_scale_raw(window, max_w, max_h);
        base.min(up)
    }

    fn app_fit_scale_raw(window: &Window, max_w: f64, max_h: f64) -> f64 {
        // Check BOTH xdg window geometry AND actual committed surface logical size
        // (catches apps like Firefox that commit a buffer_scale=1 buffer on a 3x output!)
        let geo = window.geometry();
        let surf_size = window.wl_surface().and_then(|wl| {
            smithay::backend::renderer::utils::with_renderer_surface_state(&wl, |st| {
                st.surface_size()
            })
            .flatten()
        });
        let w = geo
            .size
            .w
            .max(surf_size.map(|s| s.w).unwrap_or(0));
        let h = geo
            .size
            .h
            .max(surf_size.map(|s| s.h).unwrap_or(0));
        if w > 0 && h > 0 {
            let sx = max_w / w as f64;
            let sy = max_h / h as f64;
            sx.min(sy).max(0.25)
        } else {
            1.0
        }
    }

    /// Get all surfaces to render, in proper z-order (back to front):
    /// 1. wlr Background & Bottom
    /// 2. dev.enzim.MobileShell:home (always behind apps)
    /// 3. Active foreground Linux app (+ popups)
    /// 4. dev.enzim.MobileShell:status-bar & dev.enzim.MobileShell:nav-bar + wlr Top
    /// 5. dev.enzim.MobileShell:shade + wlr Overlay
    pub fn get_surfaces_to_render(&self, state: &AppState) -> Vec<SurfaceToRender> {
        let mut surfaces = Vec::new();
        // a nested compositor (desktop mode) is the whole screen: nothing of the phone shell
        if let Some(w) = Self::nested_window(state) {
            Self::push_window_with_popups(state, &w, &mut surfaces);
            return surfaces;
        }
        // desktop mode starting (the nested desktop hasn't drawn yet): a dark monitor, not the phone's
        // UI stretched onto it for a second; a desktop that never comes falls back to the phone's UI
        if state.desktop_active && state.desktop_since.is_some_and(|t| t.elapsed() < Self::DESKTOP_START_GRACE) {
            return surfaces;
        }
        let (screen_w, screen_h) = (state.screen_size.0 as f64, state.screen_size.1 as f64);
        let status_h = effective_status_bar_h() as f64;
        let content_h = (screen_h - status_h - crate::compositor::app_bottom_inset() as f64).max(200.0);

        let shade_p = state.anims.shade.value.clamp(0.0, 1.0) as f64;
        let drawer_p = state.anims.drawer.value.clamp(0.0, 1.0) as f64;
        let drawer_sliding = state.anims.drawer_slide_close;
        let home_swipe_p = state.anims.home_swipe.value.clamp(0.0, 1.0) as f64;
        let app_open_p = state.anims.app_open.value.clamp(0.0, 1.0) as f64;
        let osk_p = state.anims.osk.value.clamp(0.0, 1.0) as f64;

        // 1. wlr Background & Bottom
        Self::push_layer_surfaces(state, Layer::Background, &mut surfaces);
        Self::push_layer_surfaces(state, Layer::Bottom, &mut surfaces);

        // 2. Shell Home (scales up behind a shrinking app, stays full-bleed behind frosted Shade/Drawer
        // so the GPU backdrop blur fills all 4 corners edge-to-edge with zero dark border bleed!)
        let home_scale = if home_swipe_p > 0.002 {
            0.93 + 0.07 * home_swipe_p
        } else {
            1.0
        };
        let home_radius = if home_scale < 0.996 {
            ((1.0 - home_scale) / 0.05 * 24.0).min(24.0) as f32
        } else {
            0.0
        };
        let home_offset = (
            (1.0 - home_scale) * screen_w * 0.5,
            (1.0 - home_scale) * content_h * 0.5,
        );
        // The shell style: Frame with Home in front opens the App Library / Control Center by
        // shrinking Home's window away from their band (the panels lie behind Home)
        let (style, frame) = crate::shell_style::current();
        let framed = style == crate::shell_style::ShellStyle::Frame;
        let reveal = if framed && state.active_app.is_none() {
            let drawer_reveal = if drawer_sliding { 0.0 } else { drawer_p };
            crate::shell_style::frame_reveal(frame, (screen_w, screen_h), drawer_reveal, shade_p)
        } else {
            None
        };
        let panels_under_home = reveal.as_ref().is_some_and(|r| r.panels_under_home);
        if panels_under_home {
            if !drawer_sliding && drawer_p > 0.002 {
                Self::push_style_panel(state, ShellRole::Drawer, None, &mut surfaces);
            }
            if shade_p > 0.002 {
                Self::push_style_panel(state, ShellRole::Shade, None, &mut surfaces);
            }
        }
        let (home_alpha, home_clip, home_shift) = match &reveal {
            Some(r) => (r.home_alpha, r.home_clip, r.home_offset_y),
            None => (1.0, None, 0.0),
        };
        for w in state.space.elements() {
            if window_shell_role(w) == ShellRole::Home && home_alpha > 0.005 {
                let first = surfaces.len();
                Self::push_window_with_transform(
                    state,
                    w,
                    (home_offset.0, home_offset.1 + home_shift),
                    home_scale,
                    home_alpha,
                    home_radius,
                    0.0,
                    &mut surfaces,
                );
                if let Some(root) = surfaces.get_mut(first) {
                    root.clip = home_clip;
                }
            }
        }

        // 2b. Android app inside the shell's frame (moves and scales with Home)
        if let Some((ax, ay, aw, ah)) = state.android_screen_rect() {
            let carrier = state
                .space
                .elements()
                .find(|w| window_shell_role(w) == ShellRole::Home)
                .and_then(|w| w.wl_surface().map(|s| s.into_owned()));
            if let Some(carrier) = carrier {
                surfaces.push(SurfaceToRender {
                    surface: carrier,
                    position: {
                        // Home's origin + the frame's Home-local offset, scaled like Home
                        let (lx, ly, _, _) = state.android_rect;
                        (ax - lx + home_offset.0 + lx * home_scale, ay - ly + home_offset.1 + home_shift + ly * home_scale)
                    },
                    render_scale: home_scale,
                    alpha: home_alpha,
                    corner_radius: 14.0 * home_scale as f32,
                    backdrop_blur: 0.0,
                    crop: None,
                    snapshot: Some((state.android.as_ref().map_or(crate::android_apps::ANDROID_GID, |s| s.gid()), (aw, ah))),
                    edge_extend: None,
                    clip: None,
                    fill: None,
                });
            }
        }

        // 2c. Cold-start launch card growing out of the tapped icon (over Home, under the app)
        if let Some(c) = state.launch_card.as_ref() {
            let carrier = state
                .space
                .elements()
                .find(|w| window_shell_role(w) == ShellRole::Home)
                .and_then(|w| w.wl_surface().map(|s| s.into_owned()));
            if let Some(carrier) = carrier {
                let (rect, radius) = c.rect((screen_w, screen_h));
                surfaces.push(SurfaceToRender {
                    surface: carrier,
                    position: (rect.0, rect.1),
                    render_scale: 1.0,
                    // fades in over the first quarter, covering the icon it grows out of
                    alpha: (c.grow.value * 4.0).clamp(0.0, 1.0),
                    corner_radius: radius,
                    backdrop_blur: 0.0,
                    crop: None,
                    snapshot: None,
                    edge_extend: None,
                    clip: Some((rect, radius)),
                    fill: Some(c.color),
                });
            }
        }

        // 3a. App switcher: blurred scrim + iOS-style card deck (also neighbour cards while armed)
        let sw_p = state.anims.switcher.value.clamp(0.0, 1.2) as f64;
        let armed_p = state.anims.switcher_armed.value.clamp(0.0, 1.0) as f64;
        let pull = if crate::hardware_bridge::reduce_motion() {
            0.0
        } else {
            (home_swipe_p * crate::compositor::HOME_SWIPE_DIST / 180.0).min(1.0)
        };
        let pull = if state.anims.home_swipe_committing {
            if state.anims.close_icon_from.is_some() {
                pull * (1.0 - state.anims.close_icon.value.clamp(0.0, 1.0) as f64)
            } else {
                pull * (1.0 - home_swipe_p)
            }
        } else { pull };
        if sw_p > 0.004 || armed_p > 0.004 || pull > 0.004 {
            Self::push_switcher(state, sw_p, armed_p, pull, &mut surfaces);
        }

        // 3b. Relaunch splash: hibernated app's last frame until the relaunched app maps
        if let Some((gid, _)) = state.splash {
            if let Some(g) = state.find_ghost(gid).cloned() {
                Self::push_snapshot(state, &g, (0.0, status_h), 1.0, 1.0, 0.0, &mut surfaces);
            }
        }

        // 3c. Active foreground Linux app (GPU rounded corners whenever non-fullscreen / animating!)
        if let Some(active_id) = state.active_app {
            let (rx, ry, app_scale) = state.active_swipe_rect();
            let from_icon = state.launch_origin.is_some()
                && state.launch_origin_active
                && app_open_p < 0.999
                && !crate::hardware_bridge::reduce_motion();
            let launch_alpha = if from_icon {
                (app_open_p * 5.0).min(1.0) as f32
            } else if state.open_over_splash {
                app_open_p as f32
            } else {
                app_open_p.powf(0.55) as f32
            };
            let closing = state.anims.close_icon_from.is_some() && state.anims.close_icon_id == Some(active_id);
            let close_p = state.anims.close_icon.value.clamp(0.0, 1.0) as f64;
            let swipe_alpha = if closing {
                (1.0 - ((close_p - 0.55).max(0.0) / 0.40)).clamp(0.0, 1.0) as f32
            } else if !state.anims.home_swipe_committing {
                1.0
            } else {
                (1.0 - ((home_swipe_p - 0.60).max(0.0) / 0.40)).clamp(0.0, 1.0) as f32
            };
            let app_alpha = launch_alpha * swipe_alpha;

            let swipe_radius = (home_swipe_p * 36.0).min(28.0) as f32;
            let launch_radius = if from_icon {
                // icon squircle radius in screen dp, shrinking to flush corners
                let icon_r = state.launch_origin.map(|o| o.2 * 0.26).unwrap_or(16.0);
                (icon_r + (28.0 - icon_r) * app_open_p) as f32 * (1.0 - app_open_p.powf(4.0)) as f32
            } else if state.open_over_splash {
                0.0
            } else {
                ((1.0 - app_open_p) * 28.0) as f32
            };
            let shade_radius = (shade_p * 24.0) as f32;
            let close_radius = state
                .anims
                .close_icon_from
                .filter(|_| closing)
                .map(|(_, r)| (28.0 + (r.2 * 0.26 - 28.0) * close_p) as f32);
            let app_radius = close_radius.unwrap_or(swipe_radius.max(launch_radius).max(shade_radius));

            // Home-bar quick switch: the other app slides alongside the active one
            let a = &state.anims;
            let qs = a.qs_other.filter(|_| a.qs_dragging || !a.qs_off.is_settled());
            let qs_x = if qs.is_some() { a.qs_off.value as f64 } else { 0.0 };
            let qs_radius = if qs.is_some() { 22.0f32 } else { 0.0 };
            let qs_scale = if qs.is_some() {
                1.0 - (qs_x.abs() / screen_w).min(1.0) * 0.06
            } else {
                1.0
            };
            if let Some(other) = qs {
                if let Some(ow) = state.find_app_window(other) {
                    let fit = Self::app_fit_scale_for(state, &ow, screen_w, content_h);
                    let ox = qs_x + a.qs_side as f64 * (screen_w + 12.0);
                    Self::push_window_with_transform(
                        state,
                        &ow,
                        (ox + (1.0 - qs_scale) * screen_w * 0.5, (1.0 - qs_scale) * content_h * 0.5),
                        qs_scale * fit,
                        1.0,
                        qs_radius,
                        0.0,
                        &mut surfaces,
                    );
                }
            }
            if let Some(w) = state.find_app_window(active_id) {
                let fit = Self::app_fit_scale_for(state, &w, screen_w, content_h);
                let first = surfaces.len();
                Self::push_window_with_transform(
                    state,
                    &w,
                    (
                        rx + qs_x + (1.0 - qs_scale) * screen_w * 0.5,
                        ry - status_h + (1.0 - qs_scale) * content_h * 0.5,
                    ),
                    app_scale * fit * qs_scale,
                    app_alpha,
                    app_radius.max(qs_radius),
                    0.0,
                    &mut surfaces,
                );
                // Edge to edge: the app's top / bottom rows continue under the status / nav bars,
                // drawn as part of the app (same transform and rounded shape), so they arrive and
                // leave with it: opening from the icon, the go-home swipe, the flight back
                let render_scale = app_scale * fit * qs_scale;
                if qs.is_none() && sw_p < 0.01 && app_alpha > 0.01 {
                    if let Some(root) = surfaces.get_mut(first) {
                        let geo = w.geometry();
                        // A fully open app's extension reaches the screen's bottom edge: with the
                        // keyboard up (or sliding) the app is shorter, and between its new bottom
                        // and the keyboard's top, or until a resized buffer arrives, Home showed
                        let unit = app_scale * qs_scale;
                        let mut bottom_h = crate::compositor::app_bottom_inset() as f64;
                        if (unit - 1.0).abs() < 0.001 && home_swipe_p < 0.002 && !closing && armed_p < 0.01 {
                            let app_bottom = root.position.1 + (geo.loc.y + geo.size.h) as f64 * render_scale;
                            let gap = screen_h - app_bottom;
                            // only the keyboard's band (a window that is simply small keeps its
                            // nav-bar strip)
                            if gap <= bottom_h + crate::compositor::SHELL_NAV_BAR_H as f64 + SHELL_OSK_H as f64 + 4.0 {
                                bottom_h = bottom_h.max(gap);
                            }
                        }
                        root.edge_extend = Some(crate::renderer::EdgeExtend {
                            app: (
                                root.position.0 + geo.loc.x as f64 * render_scale,
                                root.position.1 + geo.loc.y as f64 * render_scale,
                                geo.size.w as f64 * render_scale,
                                geo.size.h as f64 * render_scale,
                            ),
                            top_h: status_h,
                            bottom_h,
                            scale: app_scale * qs_scale,
                            radius: app_radius.max(qs_radius),
                            alpha: app_alpha,
                            settled: app_open_p > 0.999
                                && home_swipe_p < 0.002
                                && !closing
                                && armed_p < 0.01
                                && (app_scale - 1.0).abs() < 0.001,
                            cover: app_open_p > 0.6 && home_swipe_p < 0.3 && !closing,
                        });
                    }
                }
            }
        }

        // 4. Shell App Drawer (slides up cleanly from below with real live GPU frosted glass!)
        // (Frame: already behind Home, or over an app a curtain rising from the bottom band)
        if drawer_sliding && drawer_p > 0.002 {
            let offset = (1.0 - drawer_p) * screen_h.max(200.0);
            let alpha = if framed { 1.0 } else { drawer_p.powf(0.65) as f32 };
            let blur = if framed { 0.0 } else { drawer_p as f32 * crate::hardware_bridge::glass_blur() };
            for w in state.space.elements() {
                if window_shell_role(w) == ShellRole::Drawer {
                    Self::push_window_with_transform(
                        state, w, (0.0, offset), 1.0, alpha, 0.0, blur, &mut surfaces,
                    );
                }
            }
        } else if panels_under_home {
        } else if framed && drawer_p > 0.002 {
            let clip = crate::shell_style::frame_curtain(frame, (screen_w, screen_h), drawer_p, false);
            Self::push_style_panel(state, ShellRole::Drawer, Some(clip), &mut surfaces);
        } else if drawer_p > 0.005 {
            let p = drawer_p.clamp(0.0, 1.0);
            let drawer_scale = 0.96 + 0.04 * p;
            let drawer_offset_x = (1.0 - drawer_scale) * screen_w * 0.5;
            let drawer_offset_y = (1.0 - p) * content_h * 0.42;
            let drawer_alpha = p.powf(0.65) as f32;
            // Keep 28dp rounded corners through the slide, then settle flush into physical display corners at p=1
            let drawer_radius = (28.0 * (1.0 - p.powf(6.0))) as f32;
            for w in state.space.elements() {
                if window_shell_role(w) == ShellRole::Drawer {
                    Self::push_window_with_transform(
                        state,
                        w,
                        (drawer_offset_x, drawer_offset_y),
                        drawer_scale,
                        drawer_alpha,
                        drawer_radius,
                        p as f32 * crate::hardware_bridge::glass_blur(),
                        &mut surfaces,
                    );
                }
            }
        }

        // 5. Shell Shade (slides cleanly from top with real live GPU frosted glass!)
        // (Frame: already behind Home, or over an app a curtain coming down from the top band)
        if panels_under_home {
        } else if framed && shade_p > 0.002 {
            let clip = crate::shell_style::frame_curtain(frame, (screen_w, screen_h), shade_p, true);
            Self::push_style_panel(state, ShellRole::Shade, Some(clip), &mut surfaces);
        } else if shade_p > 0.005 {
            let p = shade_p.clamp(0.0, 1.0);
            let shade_scale = 0.96 + 0.04 * p;
            let shade_offset_x = (1.0 - shade_scale) * screen_w * 0.5;
            // (its whole height: dragged, its lower edge follows the finger)
            let shade_offset_y = -(1.0 - p) * screen_h;
            let shade_alpha = p.powf(0.70) as f32;
            // Keep 28dp rounded corners through the slide, then settle flush into physical display corners at p=1
            let shade_radius = (28.0 * (1.0 - p.powf(6.0))) as f32;
            for w in state.space.elements() {
                if window_shell_role(w) == ShellRole::Shade {
                    Self::push_window_with_transform(
                        state,
                        w,
                        (shade_offset_x, shade_offset_y),
                        shade_scale,
                        shade_alpha,
                        shade_radius,
                        p as f32 * crate::hardware_bridge::glass_blur(),
                        &mut surfaces,
                    );
                }
            }
        }

        // 6. Shell Status Bar & Nav Bar + wlr Top (always crisp above sliding overlays)
        for w in state.space.elements() {
            let role = window_shell_role(w);
            if role == ShellRole::StatusBar || role == ShellRole::NavBar {
                Self::push_window_with_popups(state, w, &mut surfaces);
            }
        }
        Self::push_layer_surfaces(state, Layer::Top, &mut surfaces);

        // 7. Shell OSK (slide up) & wlr Overlay
        for w in state.space.elements() {
            if window_shell_role(w) == ShellRole::Osk {
                let osk_offset_y = (1.0 - osk_p) * SHELL_OSK_H as f64;
                Self::push_window_with_transform(
                    state,
                    w,
                    (0.0, osk_offset_y),
                    1.0,
                    osk_p.powf(0.5) as f32,
                    0.0,
                    0.0,
                    &mut surfaces,
                );
            }
        }
        Self::push_layer_surfaces(state, Layer::Overlay, &mut surfaces);

        // 8. Volume HUD above everything (apps, shade, keyboard)
        for w in state.space.elements() {
            if matches!(window_shell_role(w), ShellRole::Hud | ShellRole::HudWide | ShellRole::Preview | ShellRole::Banner | ShellRole::Toast) {
                Self::push_window_with_popups(state, w, &mut surfaces);
            }
        }
        // 8b. An app's BiometricPrompt over all of it
        for w in state.space.elements() {
            if window_shell_role(w) == ShellRole::Prompt {
                Self::push_window_with_popups(state, w, &mut surfaces);
            }
        }

        // 9. The Back swipe's bubble, at the finger, over everything
        if let Some(b) = state.back_ind {
            let role = if b.left { ShellRole::BackLeft } else { ShellRole::BackRight };
            let (x, y, scale, alpha) = b.frame(screen_w);
            if alpha > 0.01 {
                let size = crate::compositor::SHELL_BACK_SIZE as f64;
                let off = (x + size * (1.0 - scale) / 2.0, y + size * (1.0 - scale) / 2.0);
                for w in state.space.elements() {
                    if window_shell_role(w) == role {
                        Self::push_window_with_transform(state, w, off, scale, alpha as f32, 0.0, 0.0, &mut surfaces);
                    }
                }
            }
        }

        surfaces
    }

    pub fn send_frame_callbacks(&self, state: &AppState, surfaces: &[SurfaceToRender]) {
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u32;

        // While a finger drives a home swipe, the shell gets no frame callbacks (it waits, then
        // catches up on lift): any update made it redraw all its windows (Home, bars, the hidden
        // panels kept warm below), ~25 ms of GPU work that held the card's frame up mid-gesture.
        // The app itself stays live.
        let hold_shell = state.anims.home_swipe_dragging;
        for surf in surfaces {
            if hold_shell && !Self::is_app_surface(state, &surf.surface) {
                continue;
            }
            send_frames_surface_tree(&surf.surface, time);
        }
        if hold_shell {
            return;
        }

        for window in state.space.elements() {
            if let Some(wl_surface) = window.wl_surface() {
                // Keep hidden Shade & Drawer shell panels warmed with frame callbacks so
                // their very first pixel of slide-in animation is always live and up-to-date!
                let role = window_shell_role(window);
                if matches!(
                    role,
                    ShellRole::Shade
                        | ShellRole::Drawer
                        | ShellRole::Switcher
                        | ShellRole::SwitcherLabels
                        | ShellRole::BackLeft
                        | ShellRole::BackRight
                )
                    && !surfaces.iter().any(|s| s.surface == *wl_surface)
                {
                    send_frames_surface_tree(&wl_surface, time);
                }
                for (popup, _) in PopupManager::popups_for_surface(&wl_surface) {
                    let already_included =
                        surfaces.iter().any(|s| s.surface == *popup.wl_surface());
                    if !already_included {
                        send_frames_surface_tree(popup.wl_surface(), time);
                    }
                }
            }
        }
    }
}

impl Default for SurfaceManager {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn send_frames_surface_tree(surface: &WlSurface, time: u32) {
    with_surface_tree_downward(
        surface,
        (),
        |_, _, &()| TraversalAction::DoChildren(()),
        |_surf, states, &()| {
            for callback in states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .frame_callbacks
                .drain(..)
            {
                callback.done(time);
            }
        },
        |_, _, &()| true,
    );
}
