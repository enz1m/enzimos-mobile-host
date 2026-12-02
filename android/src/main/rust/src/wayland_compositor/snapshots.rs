//! App snapshots (switcher cards, hibernated apps) and re-imports of unfenced buffers

use super::*;

impl WaylandCompositor {
    /// Hand pending snapshot requests to the renderer: (window id, key, wl_surface, logical size)
    pub(crate) fn take_snapshot_requests(
        &mut self,
    ) -> Vec<(u32, String, smithay::reexports::wayland_server::protocol::wl_surface::WlSurface, (f64, f64), bool)>
    {
        let reqs: Vec<(u32, String, bool)> = self.state.snapshot_requests.drain(..).collect();
        let mut out = Vec::new();
        for (id, key, persist_only) in reqs {
            if let Some(w) = self.state.find_app_window(id) {
                if let Some(surf) = smithay::wayland::seat::WaylandFocus::wl_surface(&w) {
                    let geo = w.geometry();
                    let size = smithay::backend::renderer::utils::with_renderer_surface_state(
                        &surf,
                        |st| st.surface_size(),
                    )
                    .flatten()
                    .map(|s| (s.w as f64, s.h as f64))
                    .unwrap_or((geo.size.w as f64, geo.size.h as f64));
                    out.push((id, key, surf.into_owned(), size, persist_only));
                }
            }
        }
        out
    }

    /// Snapshot captured: register the ghost that will replace window `id` once it unmaps
    pub(crate) fn snapshot_captured(&mut self, id: u32, key: String, size: (f64, f64)) -> u32 {
        let gid = self.state.next_ghost_id;
        self.state.next_ghost_id += 1;
        let (title, app_id) = self
            .state
            .app_window_list()
            .into_iter()
            .find(|w| w.id == id)
            .map(|w| (w.title, w.app_id))
            .unwrap_or_default();
        self.state.pending_ghosts.insert(
            id,
            crate::compositor::Ghost { id: gid, app_id, title, key, size },
        );
        hardware_bridge::send_gesture(&format!("snapshot_ready:{id}"));
        gid
    }

    /// A snapshot persisted by an earlier compositor run becomes a switcher card again
    pub(crate) fn restore_ghost(&mut self, meta: &crate::snapshot_store::SnapshotMeta) -> u32 {
        let gid = self.state.next_ghost_id;
        self.state.next_ghost_id += 1;
        self.state.ghosts.push(crate::compositor::Ghost {
            id: gid,
            app_id: meta.app_id.clone(),
            title: meta.title.clone(),
            key: meta.key.clone(),
            size: (meta.w, meta.h),
        });
        self.state.app_mru.push(gid);
        log::info!("Restored snapshot card {} for {}", gid, meta.key);
        gid
    }

    /// Re-import recently committed surfaces at +40/160/450/1200/2500 ms so a dma-buf copy
    /// taken while the client GPU was still writing gets replaced by the finished frame.
    pub(crate) fn refresh_recent_imports(&mut self) {
        // Late stages catch an app's first frames on a cold start (shader compilation can make
        // the GPU finish >0.5 s after the commit; Terminal stayed on its clear colour)
        // …but only for a surface's first seconds: a long-lived surface (Home redrawing its
        // clock once a minute) paid 2 extra full-screen re-imports + renders per commit
        const STAGES: [u64; 5] = [40, 160, 450, 1200, 2500];
        const EARLY_STAGES: usize = 3;
        let mut any = false;
        let visible_roots = self.state.visible_roots.clone();
        let born = &self.state.surface_born;
        self.state.recent_commits.retain_mut(|(surface, t, stage)| {
            if !smithay::reexports::wayland_server::Resource::is_alive(surface) {
                return false;
            }
            let young = born
                .get(&smithay::reexports::wayland_server::Resource::id(surface))
                .map(|b| b.elapsed() < std::time::Duration::from_secs(5))
                .unwrap_or(true);
            let n = if young { STAGES.len() } else { EARLY_STAGES };
            let ms = t.elapsed().as_millis() as u64;
            let mut s = *stage as usize;
            let mut fire = false;
            while s < n && ms >= STAGES[s] {
                s += 1;
                fire = true;
            }
            if fire {
                smithay::backend::renderer::utils::with_renderer_surface_state(surface, |st| {
                    st.invalidate_textures();
                });
                let mut root = surface.clone();
                while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
                    root = parent;
                }
                if visible_roots.is_empty() || visible_roots.contains(&smithay::reexports::wayland_server::Resource::id(&root)) {
                    any = true;
                }
            }
            *stage = s as u8;
            s < n
        });
        // Forget dead surfaces
        self.state
            .surface_born
            .retain(|id, _| self.state.display_handle.object_info(id.clone()).is_ok());
        if any {
            self.state.needs_redraw = true;
        }
    }

    /// (title, app_id) of a window, for snapshot metadata
    pub(crate) fn window_title_app_id(&self, id: u32) -> (String, String) {
        self.state
            .app_window_list()
            .into_iter()
            .find(|w| w.id == id)
            .map(|w| (w.title, w.app_id))
            .unwrap_or_default()
    }
}
