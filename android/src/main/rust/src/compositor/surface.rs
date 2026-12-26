//! wl_surface commits, SHM / dmabuf buffers and outputs

use super::*;

impl CompositorHandler for AppState {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().compositor_state
    }

    /// wl_compositor v6 (nested compositors such as Hyprland's backend bind exactly 6): v6
    /// clients take their buffer scale from `preferred_buffer_scale`, not the output's
    fn new_surface(&mut self, surface: &WlSurface) {
        self.send_preferred_scale(surface);
    }

    fn commit(&mut self, surface: &WlSurface) {
        log::trace!("Surface commit: {:?}", surface.id());
        // (cheap: only sent when it differs; picks up an output scale change on the next commit)
        self.send_preferred_scale(surface);
        // Only commits that can change what is on screen cost a frame: hidden shell panels
        // (Control Center, App Library, switcher) and background apps redraw for nothing.
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        let is_popup = self.popup_manager.find_popup(surface).is_some();
        // (an overlay drawn above everything, the toast's first frame too: it isn't among the last
        // frame's surfaces yet, and waited for an unrelated redraw to appear)
        let overlay = self.space.elements().any(|w| {
            matches!(window_shell_role(w), ShellRole::Toast | ShellRole::Prompt | ShellRole::Hud | ShellRole::HudWide | ShellRole::Preview | ShellRole::Banner)
                && w.wl_surface().is_some_and(|s| *s == root)
        });
        let visible = is_popup
            || overlay
            || self.visible_roots.is_empty()
            || self.visible_roots.contains(&root.id());
        let now = std::time::Instant::now();
        if visible {
            self.needs_redraw = true;
        }
        if crate::frame_probe::enabled()
            && root == *surface
            && self.space.elements().any(|w| {
                window_shell_role(w) == ShellRole::Home && w.wl_surface().is_some_and(|s| *s == *surface)
            })
        {
            crate::frame_probe::home_commit();
        }

        
        let prev_surface_state = smithay::backend::renderer::utils::with_renderer_surface_state(surface, |st| {
            (st.buffer_size().map(|s| (s.w, s.h)), st.current_commit())
        });
        // First, call the buffer handler
        smithay::backend::renderer::utils::on_commit_buffer_handler::<Self>(surface);
        let cur_surface_state = smithay::backend::renderer::utils::with_renderer_surface_state(surface, |st| {
            (st.buffer_size().map(|s| (s.w, s.h)), st.current_commit())
        });
        let back_reaction = match (prev_surface_state, cur_surface_state) {
            (Some((prev_size, prev_commit)), Some((cur_size, cur_commit))) => {
                commit_counts_as_back_reaction(prev_size, cur_size, cur_commit != prev_commit)
            }
            _ => false,
        };
        // a window on the nested desktop: its frame goes there
        if !self.forwarded.is_empty() {
            crate::forward_host::on_commit(self, surface);
        }
        // Schedule follow-up re-imports of this surface's (unfenced) dma-buf copy — also for
        // hidden panels (switcher labels, shade, drawer), so the first frame that shows them
        // isn't a stale/partial copy. Hidden ones don't request redraws (refresh_recent_imports).
        // SHM buffers are complete at commit: re-importing them only re-uploads the same pixels.
        // (a dma-buf sampled in place, as the driver imports it or as a buffer we lent: nothing to
        // re-import)
        let is_dmabuf = smithay::backend::renderer::utils::with_renderer_surface_state(surface, |st| {
            st.buffer().map(|b| {
                smithay::wayland::dmabuf::get_dmabuf(b)
                    .is_ok_and(|d| !smithay::backend::renderer::gles::dmabuf_sampled_in_place(d))
            })
        })
        .flatten()
        .unwrap_or(false);
        // The ~0.9 s settle re-render tail (lib.rs) is only needed for dma-buf copies too: an
        // SHM client committing a few times a second kept it running forever (~10 % CPU)
        if is_dmabuf && visible {
            self.last_commit = now;
        }
        if is_dmabuf {
            self.surface_born.entry(surface.id()).or_insert(now);
            if let Some(entry) = self.recent_commits.iter_mut().find(|(s, _, _)| s == surface) {
                entry.1 = now;
                entry.2 = 0;
            } else {
                self.recent_commits.push((surface.clone(), now, 0));
            }
        }
        {
            use std::sync::Mutex;
            static SEEN: once_cell::sync::Lazy<Mutex<std::collections::HashSet<u32>>> =
                once_cell::sync::Lazy::new(|| Mutex::new(std::collections::HashSet::new()));
            let key = surface.id().protocol_id();
            if let Ok(mut seen) = SEEN.lock() {
                if !seen.contains(&key) {
                    let sub = get_parent(surface).is_some();
                    let bscale = with_states(surface, |states| {
                        states.cached_state.get::<smithay::wayland::compositor::SurfaceAttributes>().current().buffer_scale
                    });
                    let info = smithay::backend::renderer::utils::with_renderer_surface_state(surface, |st| {
                        st.buffer().map(|b| {
                            format!(
                                "{:?} size={:?} buffer_scale={} subsurface={}",
                                smithay::backend::renderer::buffer_type(b),
                                st.buffer_size(),
                                bscale,
                                sub
                            )
                        })
                    })
                    .flatten();
                    if let Some(info) = info {
                        seen.insert(key);
                        log::info!("Surface {} first buffer: {}", key, info);
                    }
                }
            }
        }
        
        // Handle subsurface sync - walk up to root and refresh
        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            // Refresh the window if it exists
            if let Some(window) = self.space.elements()
                .find(|w| w.wl_surface().map(|s| *s == root).unwrap_or(false))
                .cloned()
            {
                window.on_commit();
                // The shell's Home redrew without the Android frame: stop drawing the app now
                // (hiding earlier would flash the empty frame for a frame)
                // The shell's full-size launch screen is in this Home frame: the card can go
                if window_shell_role(&window) == ShellRole::Home {
                    if let Some(c) = self.launch_card.as_mut() {
                        c.home_frame = Some(now);
                    }
                }
                if self.android_hide_pending && window_shell_role(&window) == ShellRole::Home {
                    self.android_hide_pending = false;
                    self.android_visible = false;
                    // (fields, not android_stop_now: `self.space` is borrowed here)
                    if std::mem::take(&mut self.android_stop_pending) {
                        if let Some(s) = self.android.take() {
                            self.android_touch = None;
                            self.android_touch2 = None;
                            self.dropped_snapshots.push(s.gid());
                        }
                    }
                }
                if back_reaction && self.active_app == Some(window_protocol_id(&window)) {
                    self.active_app_commit = now;
                }
            }
        }
        
        // Handle toplevel role sync & initial configure
        self.sync_window_role(surface);
        if !self.unmapped_apps.is_empty() {
            let id = self.space.elements()
                .find(|w| w.wl_surface().is_some_and(|s| &*s == surface))
                .map(window_protocol_id);
            if let Some(id) = id.filter(|id| self.unmapped_apps.contains(id)) {
                if smithay::backend::renderer::utils::with_renderer_surface_state(surface, |st| st.buffer().is_some())
                    .unwrap_or(false)
                {
                    self.unmapped_apps.remove(&id);
                    self.map_app(id);
                }
            }
        }
        let found = self.space.elements()
            .find(|w| w.wl_surface().map(|s| &*s == surface).unwrap_or(false))
            .cloned();
        if let Some(window) = found {
            let initial_configure_sent = with_states(surface, |states| {
                states.data_map.get::<XdgToplevelSurfaceData>()
                    .map(|d| d.lock().unwrap().initial_configure_sent)
                    .unwrap_or(true)
            });
            
            if !initial_configure_sent {
                window.toplevel().unwrap().send_configure();
            } else {
                self.update_window_scale(&window);
            }
        }

        // Handle layer surface commits
        {
            let mut layer_map = layer_map_for_output(&self.output);
            if let Some(layer) = layer_map
                .layer_for_surface(surface, smithay::desktop::WindowSurfaceType::TOPLEVEL)
                .cloned()
            {
                let initial_configure_sent = with_states(surface, |states| {
                    states
                        .data_map
                        .get::<LayerSurfaceData>()
                        .map(|d| d.lock().unwrap().initial_configure_sent)
                        .unwrap_or(true)
                });
                layer_map.arrange();
                if !initial_configure_sent {
                    layer.layer_surface().send_configure();
                }
            }
        }

        // Handle popup commits
        self.popup_manager.commit(surface);
        if let Some(popup) = self.popup_manager.find_popup(surface) {
            match popup {
                PopupKind::Xdg(ref xdg) => {
                    if !xdg.is_initial_configure_sent() {
                        log::info!("Sending initial configure for popup in commit");
                        xdg.send_configure().expect("initial configure failed");
                    }
                    
                    // Log popup state
                    let has_buffer = smithay::backend::renderer::utils::with_renderer_surface_state(
                        surface,
                        |state| state.buffer().is_some()
                    ).unwrap_or(false);
                    log::info!("Popup committed, has_buffer={}", has_buffer);
                }
                PopupKind::InputMethod(_) => {}
            }
        }
    }
}

impl ShmHandler for AppState {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl OutputHandler for AppState {}

impl BufferHandler for AppState {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

impl DmabufHandler for AppState {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        dmabuf: Dmabuf,
        notifier: ImportNotifier,
    ) {
        log::trace!(
            "Dmabuf imported: {:?} format={:?}",
            dmabuf.size(),
            dmabuf.format()
        );
        let _ = notifier.successful::<AppState>();
    }
}

impl AppState {
    // A configure-only helper must never take focus or reset the visible app's opacity.
    fn map_app(&mut self, id: u32) {
        self.needs_redraw = true;
        if self.splash.is_some() {
            self.splash_candidate = Some(id);
            return;
        }
        let replacing = self.active_app.replace(id).is_some();
        self.launch_origin_active = self.launch_origin.is_some();
        self.open_over_splash = false;
        if let Some(o) = self.launch_origin {
            self.icon_rects.insert(id, o);
        }
        // In-app windows replace their parent in place, without exposing Home.
        self.anims.app_open = Spring::new(if replacing && self.launch_card.is_none() { 1.0 } else { 0.0 });
        // A launch card still growing: the app takes over its zoom where it is (same
        // spring, same pace); a full-size card is replaced in place
        if let Some(c) = self.launch_card.as_ref() {
            if c.grow.value < 0.97 && !crate::hardware_bridge::reduce_motion() {
                self.launch_origin = Some(c.origin);
                self.launch_origin_active = true;
                self.open_over_splash = false;
                self.anims.app_open = Spring { value: c.grow.value, velocity: c.grow.velocity, target: 1.0 };
            } else {
                self.launch_origin_active = false;
                self.open_over_splash = true;
            }
        }
        // The launch card grows out of the icon in 0.24 s: an app slower than
        // that replaces the (full-screen) launch screen in place instead of zooming again
        else if self.launch_origin_active
            && self
                .launch_origin_at
                .map(|t| t.elapsed() > std::time::Duration::from_millis(250))
                .unwrap_or(false)
        {
            self.launch_origin_active = false;
            self.open_over_splash = true;
        }
        // Blending the first frame with the splash puts its icon over app content.
        if self.open_over_splash { self.anims.app_open = Spring::new(1.0); }
        self.anims.app_open.target = 1.0;
        self.needs_redraw = true;
    }
}

/// Whether an active-app surface commit counts as a reaction to Back (`Alt+Left`):
/// bufferless commits (configure acks, frame requests) and size-changing resize commits
/// (such as the app expanding back after the keyboard closes) do not.
pub(crate) fn commit_counts_as_back_reaction(
    prev_size: Option<(i32, i32)>,
    cur_size: Option<(i32, i32)>,
    commit_changed: bool,
) -> bool {
    commit_changed && cur_size.is_some() && prev_size == cur_size
}

#[cfg(test)]
mod tests {
    use super::commit_counts_as_back_reaction;

    #[test]
    fn back_reaction_ignores_resize_and_bufferless_commits() {
        // Same-size redraw after Alt+Left counts as handling Back.
        assert!(commit_counts_as_back_reaction(
            Some((1080, 2244)),
            Some((1080, 2244)),
            true,
        ));
        // Resize commit right after keyboard hides does not cancel Back fallback.
        assert!(!commit_counts_as_back_reaction(
            Some((1080, 1440)),
            Some((1080, 2244)),
            true,
        ));
        // Initial buffer attach (no previous size) does not count.
        assert!(!commit_counts_as_back_reaction(
            None,
            Some((1080, 2244)),
            true,
        ));
        // Bufferless configure ack / frame callback commit does not count.
        assert!(!commit_counts_as_back_reaction(
            Some((1080, 2244)),
            Some((1080, 2244)),
            false,
        ));
    }
}
