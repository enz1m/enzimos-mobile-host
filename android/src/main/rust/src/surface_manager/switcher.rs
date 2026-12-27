//! The app switcher's cards and closed apps' snapshot cards in the frame's surface list

use super::*;

impl SurfaceManager {
    /// Render the switcher: scrim overlay (with compositor backdrop blur), then cards from
    /// oldest (left, bottom of deck) to newest (top), each with its cropped label row.
    pub(super) fn push_switcher(state: &AppState, sw_p: f64, armed_p: f64, pull: f64, out: &mut Vec<SurfaceToRender>) {
        let (screen_w, _) = (state.screen_size.0 as f64, state.screen_size.1 as f64);
        let content_h = state.content_h();
        let status_h = effective_status_bar_h() as f64;
        let a = &state.anims;
        let mut vis = sw_p.max(armed_p).clamp(0.0, 1.0);
        if a.switcher_closing_to.is_some() {
            // Keep the frosted backdrop while the chosen card grows into the app
            vis = vis.powf(0.35);
        }
        let ease = |t: f64| {
            let t = t.clamp(0.0, 1.0);
            1.0 - (1.0 - t).powi(3)
        };

        for w in state.space.elements() {
            if window_shell_role(w) == ShellRole::Switcher {
                Self::push_window_with_transform(
                    state,
                    w,
                    (0.0, 0.0),
                    1.0,
                    vis.powf(0.6).max(if pull > 0.0 { 0.01 } else { 0.0 }) as f32,
                    0.0,
                    vis.max(pull) as f32 * crate::hardware_bridge::glass_blur(),
                    out,
                );
            }
        }
        if sw_p <= 0.004 && armed_p <= 0.004 { return; }
        let labels = state
            .space
            .elements()
            .find(|w| window_shell_role(w) == ShellRole::SwitcherLabels)
            .cloned();

        let cards = state.switcher_cards();
        let n = cards.len();
        let scroll = a.switcher_scroll.value as f64;
        let (cw, _ch) = state.switcher_card_size();
        let armed_only = sw_p < 0.004 && a.switcher.target < 0.5;
        for (i, id) in cards.iter().enumerate().rev() {
            // While merely armed, the live foreground app is drawn by the normal app path
            if armed_only && state.active_app == Some(*id) {
                continue;
            }
            let win = state.find_app_window(*id);
            let ghost = state.find_ghost(*id).cloned();
            if win.is_none() && ghost.is_none() {
                continue;
            }
            let (sx, sy, ss) = state.switcher_slot(i, n, scroll);
            // An Android app is only the inside of the shell's frame: it keeps that place on a card
            // of the usual size, and grows back into it
            let inset = ghost
                .as_ref()
                .filter(|g| g.is_android())
                .map(|_| (state.android_rect.0, state.android_rect.1 - status_h));
            let (ix, iy) = inset.unwrap_or_default();
            let (sx, sy) = (sx + ix * ss, sy + iy * ss);
            let full = (ix, status_h + iy, 1.0);
            let (x, sc);
            let (mut y, mut alpha) = (sy, 1.0_f64);
            let p = sw_p.clamp(0.0, 1.0);
            if let Some((from_id, from)) = a.switcher_from.filter(|(fid, _)| fid == id) {
                let _ = from_id;
                let t = a.switcher_arrival.value.clamp(0.0, 1.0) as f64;
                x = from.0 + (sx - from.0) * t;
                y = from.1 + (sy - from.1) * t;
                sc = from.2 + (ss - from.2) * t;
            } else if a.switcher_closing_to == Some(*id) {
                let t = ease(p);
                x = full.0 + (sx - full.0) * t;
                y = full.1 + (sy - full.1) * t;
                sc = full.2 + (ss - full.2) * t;
            } else if armed_only {
                alpha = armed_p;
                let k = 0.92 + 0.08 * armed_p;
                x = sx + (1.0 - k) * cw * 0.5 + (1.0 - armed_p) * -40.0;
                sc = ss * k;
            } else {
                let k = 0.90 + 0.10 * p;
                x = sx + (1.0 - k) * cw * 0.5;
                y = sy + (1.0 - k) * 60.0;
                sc = ss * k;
                alpha = if a.switcher_closing_to.is_some() { p * p } else { p };
            }
            // Flick-to-close offset
            if let Some((did, ref spring, _)) = a.card_dismiss {
                if did == *id {
                    y += spring.value as f64;
                    alpha *= (1.0 + spring.value as f64 / 700.0).clamp(0.0, 1.0);
                }
            }
            let radius = (12.0 + 16.0 * ((1.0 - sc) / (1.0 - ss)).clamp(0.0, 1.0)) as f32;
            // The whole card's corner (the app's own, without the frame around it)
            let (card_x, card_y) = (x - ix * sc, y - iy * sc);
            if let Some(ref w) = win {
                let fit = Self::app_fit_scale_for(state, w, screen_w, content_h);
                Self::push_window_with_transform(
                    state,
                    w,
                    (x, y - status_h),
                    sc * fit,
                    alpha as f32,
                    radius,
                    0.0,
                    out,
                );
            } else if let Some(ref g) = ghost {
                if inset.is_some() {
                    let back = if a.switcher_closing_to == Some(*id) { alpha * p } else { alpha };
                    let rect = (card_x, card_y, screen_w * sc, content_h * sc);
                    Self::push_card_back(state, rect, back as f32, radius, out);
                }
                Self::push_snapshot(state, g, (x, y), sc, alpha as f32, if inset.is_some() { radius * 0.5 } else { radius }, out);
            }
            // Label row (icon + app name) above the card, cropped from the shell's atlas
            if let Some(ref lw) = labels {
                if let Some(row) = state.app_mru.iter().position(|m| m == id) {
                    if (row as i32) < SWITCHER_LABEL_ROWS {
                        let label_alpha = if a.switcher_closing_to == Some(*id) || armed_only {
                            p.max(armed_p) * p.max(armed_p)
                        } else {
                            alpha * p.max(armed_p)
                        };
                        let row_h = SWITCHER_LABEL_ROW_H as f64;
                        let lx = card_x;
                        let ly = card_y - row_h - 4.0;
                        if let Some(lsurf) = lw.wl_surface() {
                            out.push(SurfaceToRender {
                                surface: lsurf.into_owned(),
                                position: (lx, ly - row as f64 * row_h),
                                render_scale: 1.0,
                                alpha: label_alpha as f32,
                                corner_radius: 0.0,
                                backdrop_blur: 0.0,
                                crop: Some((lx, ly, SWITCHER_LABEL_W as f64, row_h)),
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
    }

    /// The black card behind an Android app's picture
    fn push_card_back(state: &AppState, rect: (f64, f64, f64, f64), alpha: f32, radius: f32, out: &mut Vec<SurfaceToRender>) {
        let Some(carrier) = state
            .space
            .elements()
            .find(|w| window_shell_role(w) == ShellRole::Home)
            .and_then(|w| w.wl_surface().map(|s| s.into_owned()))
        else {
            return;
        };
        out.push(SurfaceToRender {
            surface: carrier,
            position: (rect.0, rect.1),
            render_scale: 1.0,
            alpha,
            corner_radius: radius,
            backdrop_blur: 0.0,
            crop: None,
            snapshot: None,
            edge_extend: None,
            clip: Some((rect, radius)),
            fill: Some([0.0, 0.0, 0.0]),
        });
    }

    /// Draw a hibernated app's stored snapshot at (x, y) with switcher scale `sc`
    pub(super) fn push_snapshot(
        state: &AppState,
        g: &crate::compositor::Ghost,
        pos: (f64, f64),
        sc: f64,
        alpha: f32,
        radius: f32,
        out: &mut Vec<SurfaceToRender>,
    ) {
        // Any live surface works as the carrier; the renderer draws the snapshot texture instead
        let Some(carrier) = state
            .space
            .elements()
            .find(|w| window_shell_role(w) == ShellRole::Home)
            .and_then(|w| w.wl_surface().map(|s| s.into_owned()))
        else {
            return;
        };
        let (sw, ch) = (state.screen_size.0 as f64, state.content_h());
        let fit = if g.size.0 > 0.0 && g.size.1 > 0.0 {
            (sw / g.size.0).min(ch / g.size.1).min(1.0).max(0.25)
        } else {
            1.0
        };
        out.push(SurfaceToRender {
            surface: carrier,
            position: pos,
            render_scale: sc * fit,
            alpha,
            corner_radius: radius,
            backdrop_blur: 0.0,
            crop: None,
            snapshot: Some((if g.is_android() { state.android.as_ref().map_or(g.id, |s| s.gid()) } else { g.id }, g.size)),
            edge_extend: None,
            clip: None,
            fill: None,
        });
    }
}
