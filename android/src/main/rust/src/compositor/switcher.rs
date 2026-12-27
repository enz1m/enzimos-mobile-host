//! The app switcher's geometry, the recents (MRU) order, closed apps' ghost cards and dialogs

use super::*;

impl AppState {
    pub fn content_h(&self) -> f64 {
        let (_, h) = self.screen_size;
        (h as f64 - effective_status_bar_h() as f64 - app_bottom_inset() as f64).max(200.0)
    }

    /// Horizontal distance (dp) between adjacent cards for one unit of scroll
    pub fn switcher_unit(&self) -> f64 {
        self.screen_size.0 as f64 * SWITCHER_CARD_SCALE * 0.74
    }

    /// Top-left (x, y) and scale of switcher card slot `i` of `n` at carousel `scroll`.
    /// iOS-style overlapping deck: older apps stack to the LEFT underneath newer ones,
    /// newer cards slide out to the right faster (parallax).
    pub fn switcher_slot(&self, i: usize, n: usize, scroll: f64) -> (f64, f64, f64) {
        let sw = self.screen_size.0 as f64;
        let sh = self.screen_size.1 as f64;
        let cs = SWITCHER_CARD_SCALE;
        let cw = sw * cs;
        let ch = self.content_h() * cs;
        let d = i as f64 - scroll;
        let base_cx = if n > 1 { sw * 0.5 + 30.0 } else { sw * 0.5 };
        let cx = if d >= 0.0 {
            base_cx - d * self.switcher_unit()
        } else {
            base_cx - d * (cw + 44.0)
        };
        let cy = sh * 0.465;
        (cx - cw * 0.5, cy - ch * 0.5, cs)
    }

    /// Card size in dp at switcher scale
    pub fn switcher_card_size(&self) -> (f64, f64) {
        let cs = SWITCHER_CARD_SCALE;
        (self.screen_size.0 as f64 * cs, self.content_h() * cs)
    }

    /// Topmost switcher card under (x, y) (card 0 is drawn on top)
    pub fn switcher_card_at(&self, x: f64, y: f64) -> Option<u32> {
        let cards = self.switcher_cards();
        let n = cards.len();
        let (cw, ch) = self.switcher_card_size();
        let scroll = self.anims.switcher_scroll.value as f64;
        for (i, id) in cards.iter().enumerate() {
            let (cx, cy, _) = self.switcher_slot(i, n, scroll);
            if x >= cx && x <= cx + cw && y >= cy - 34.0 && y <= cy + ch {
                return Some(*id);
            }
        }
        None
    }

    /// Current on-screen (x, y, scale) of the foreground app during a bottom home-swipe.
    pub fn active_swipe_rect(&self) -> (f64, f64, f64) {
        let sw = self.screen_size.0 as f64;
        let content_h = self.content_h();
        let status_h = effective_status_bar_h() as f64;
        let a = &self.anims;
        let home_swipe_p = a.home_swipe.value.max(0.0) as f64;
        let app_open_p = a.app_open.value.clamp(0.0, 1.0) as f64;
        let shade_p = a.shade.value.clamp(0.0, 1.0) as f64;
        if let Some(((fx, fy, fs), (ox, oy, ow, oh))) =
            a.close_icon_from.filter(|_| a.close_icon_id.is_some() && a.close_icon_id == self.active_app)
        {
            // Shrink into the home-screen icon (reverse of the launch zoom)
            let t = a.close_icon.value.clamp(0.0, 1.2) as f64;
            let s1 = (ow / sw).max(0.05);
            let x1 = ox;
            let y1 = oy + (oh - content_h * s1) * 0.5;
            return (fx + (x1 - fx) * t, fy + (y1 - fy) * t, fs + (s1 - fs) * t);
        }
        if let Some((ox, oy, ow, oh)) = self
            .launch_origin
            .filter(|_| app_open_p < 0.999 && self.launch_origin_active && !crate::hardware_bridge::reduce_motion())
        {
            // Zoom out of the tapped icon: icon rect → full app area
            let t = app_open_p;
            let s0 = (ow / sw).max(0.05);
            let y0 = oy + (oh - content_h * s0) * 0.5;
            let scale = s0 + (1.0 - s0) * t;
            let x = ox * (1.0 - t);
            let y = y0 + (status_h - y0) * t;
            return (x, y, scale);
        }
        // Reduce Motion / replacing the launch screen: apps fade in at full size (no zoom)
        let launch_scale = if crate::hardware_bridge::reduce_motion() || self.open_over_splash {
            1.0
        } else {
            0.90 + 0.10 * app_open_p
        };
        // Keep the touched point fixed as the window shrinks. Resist travel past card size.
        let swipe_scale = 1.0 - (1.0 - SWITCHER_CARD_SCALE) * (home_swipe_p / 0.85).min(1.0);
        let shade_depth_scale = 1.0 - 0.045 * shade_p;
        let app_scale = launch_scale * swipe_scale * shade_depth_scale;
        if home_swipe_p > 0.0 {
            let (gx, gy) = a.home_grab;
            let travel = home_swipe_p.min(0.85) + (home_swipe_p - 0.85).max(0.0) * 0.35;
            let x = gx * (1.0 - app_scale) + a.home_swipe_dx as f64 * travel / home_swipe_p;
            let y = status_h + (gy - status_h) * (1.0 - app_scale) - travel * HOME_SWIPE_DIST;
            return (x, y, app_scale);
        }
        let x = (1.0 - app_scale) * sw * 0.5 + a.home_swipe_dx as f64;
        let y = status_h + (1.0 - app_scale) * content_h * 0.38;
        (x, y, app_scale)
    }

    /// The open Android app has a switcher card for as long as it runs. (On a desktop session it
    /// is a desktop window instead.)
    fn sync_android_card(&mut self) {
        let want = self
            .android
            .as_ref()
            .filter(|_| !self.desktop_active && !self.android_stop_pending)
            .map(|s| format!("{}{}", crate::android_apps::CARD_PREFIX, s.component));
        let have = self.ghosts.iter().find(|g| g.is_android()).map(|g| (g.id, g.key.clone()));
        if have.as_ref().map(|(_, key)| key) != want.as_ref() {
            if let Some((id, _)) = have {
                self.remove_ghost(id);
            }
            if let Some(key) = want {
                let id = self.next_ghost_id;
                self.next_ghost_id += 1;
                self.ghosts.push(Ghost { id, app_id: key.clone(), title: String::new(), key, size: (0.0, 0.0) });
                self.app_mru.insert(0, id);
            }
        }
        let size = (self.android_rect.2, self.android_rect.3);
        let front = self.android_visible() && !self.android_hide_pending;
        if let Some(g) = self.ghosts.iter_mut().find(|g| g.is_android()) {
            g.size = size;
            let id = g.id;
            if front && self.app_mru.first() != Some(&id) {
                self.app_mru.retain(|m| *m != id);
                self.app_mru.insert(0, id);
            }
        }
    }

    /// Keep `app_mru` in sync with mapped app windows and the focused app.
    pub fn sync_mru(&mut self) {
        self.sync_android_card();
        let live: Vec<u32> = self
            .space
            .elements()
            .filter(|w| window_shell_role(w) == ShellRole::App)
            .map(window_protocol_id)
            .filter(|id| !self.unmapped_apps.contains(id))
            .collect();
        let ghost_ids: Vec<u32> = self.ghosts.iter().map(|g| g.id).collect();
        self.app_mru
            .retain(|id| live.contains(id) || ghost_ids.contains(id));
        for id in &live {
            if !self.app_mru.contains(id) {
                if self.splash.is_some() {
                    self.splash_candidate.get_or_insert(*id);
                }
                self.app_mru.insert(0, *id);
            }
        }
        // A relaunched app has drawn its first frame: hand the splash over seamlessly
        if let (Some((gid, _)), Some(cid)) = (self.splash, self.splash_candidate) {
            let has_buffer = self
                .find_app_window(cid)
                .and_then(|w| w.wl_surface().map(|s| s.into_owned()))
                .and_then(|s| {
                    smithay::backend::renderer::utils::with_renderer_surface_state(&s, |st| {
                        st.buffer().is_some()
                    })
                })
                .unwrap_or(false);
            if has_buffer {
                log::info!("Relaunch: app window {} replaces snapshot {}", cid, gid);
                self.splash = None;
                self.splash_candidate = None;
                self.remove_ghost(gid);
                self.active_app = Some(cid);
                self.anims.app_open = Spring::new(1.0);
                if let Some(pos) = self.app_mru.iter().position(|m| *m == cid) {
                    let id = self.app_mru.remove(pos);
                    self.app_mru.insert(0, id);
                }
            } else if self.find_app_window(cid).is_none() {
                self.splash_candidate = None;
            }
        }
        if let Some((gid, t)) = self.splash {
            if t.elapsed() > std::time::Duration::from_secs(12) {
                log::warn!("Relaunch of snapshot {} timed out", gid);
                self.splash = None;
                self.splash_candidate = None;
                self.needs_redraw = true;
            }
        }
        if let Some(active) = self.active_app {
            if self.app_mru.first() != Some(&active) {
                if let Some(pos) = self.app_mru.iter().position(|i| *i == active) {
                    let id = self.app_mru.remove(pos);
                    self.app_mru.insert(0, id);
                }
            }
        }
        self.closing_apps
            .retain(|id, t| live.contains(id) && t.elapsed() < std::time::Duration::from_secs(4));
    }

    /// App windows shown as switcher cards (MRU order, minus cards being flicked away)
    pub fn switcher_cards(&self) -> Vec<u32> {
        self.app_mru
            .iter()
            .copied()
            .filter(|id| !self.closing_apps.contains_key(id))
            .collect()
    }

    pub fn find_ghost(&self, id: u32) -> Option<&Ghost> {
        self.ghosts.iter().find(|g| g.id == id)
    }

    pub fn remove_ghost(&mut self, id: u32) {
        if let Some(pos) = self.ghosts.iter().position(|g| g.id == id) {
            let g = self.ghosts.remove(pos);
            // Dismissed or superseded by a relaunch: its saved last screen goes too
            if !g.is_android() {
                crate::snapshot_store::delete(&g.key);
            }
            self.dropped_snapshots.push(id);
        }
        self.app_mru.retain(|m| *m != id);
        self.needs_redraw = true;
    }

    /// The dialog / child window open on top of app window `id` (deepest one), if any.
    /// A modal dialog blocks its parent: showing the parent instead would look frozen.
    pub fn open_dialog_of(&self, id: u32) -> Option<u32> {
        let mut cur = self.find_app_window(id)?;
        for _ in 0..8 {
            let surf = cur.toplevel()?.wl_surface().clone();
            let child = self
                .space
                .elements()
                .find(|w| {
                    window_shell_role(w) == ShellRole::App
                        && w.toplevel().and_then(|t| t.parent()).as_ref() == Some(&surf)
                })
                .cloned();
            match child {
                Some(c) => cur = c,
                None => break,
            }
        }
        let cid = window_protocol_id(&cur);
        (cid != id).then_some(cid)
    }

    /// App window `id` is a dialog / child window of another one (xdg_toplevel parent)
    /// Portal windows (file pickers, …) count too: they belong to another process, so they
    /// have no parent link to the app that asked for them.
    pub fn is_dialog_window(&self, id: u32) -> bool {
        let Some(w) = self.find_app_window(id) else { return false };
        w.toplevel().and_then(|t| t.parent()).is_some()
            || Self::window_app_id(&w).to_lowercase().contains("xdg-desktop-portal")
    }
}
