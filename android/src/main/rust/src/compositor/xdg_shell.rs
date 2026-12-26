//! xdg-shell (toplevels, popups), xdg-decoration and wlr-layer-shell handlers

use super::*;

impl XdgShellHandler for AppState {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        log::info!("New toplevel surface created: {:?}", surface);

        let window = Window::new_wayland_window(surface.clone());
        let role = window_shell_role(&window);
        let id = window_protocol_id(&window);
        let (position, size) = self.geometry_for_role(role);

        log::info!(
            "Toplevel {} role={:?} pos={:?} size={:?}",
            id,
            role,
            position,
            size
        );

        surface.with_pending_state(|state| {
            use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
            state.states.set(State::Activated);
            state.states.set(State::Maximized);
            state.states.set(State::TiledLeft);
            state.states.set(State::TiledRight);
            state.states.set(State::TiledTop);
            state.states.set(State::TiledBottom);
            state.size = Some(size.into());
            state.bounds = Some(size.into());
        });

        // activate=false: smithay would *deactivate every other window* (incl. the app below when
        // the shell maps its keyboard window → GTK drew the app as a backdrop while typing).
        // Activated is set explicitly in the pending state above.
        self.space.map_element(window, position, false);
        self.output.enter(surface.wl_surface());
        // Only mark configured if we already know it's a shell role; otherwise wait for title on commit
        if role != ShellRole::App {
            self.configured_roles.insert(id, role);
        }
        surface.send_configure();
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        log::info!("New popup surface created: {:?}", surface);

        // Configure popup constrained within usable app viewport (above OSK when keyboard is open)
        let geometry = self.constrain_popup_geometry(&positioner, self.popup_parent_scale(&surface));
        log::info!("Popup constrained geometry: {:?}", geometry);

        surface.with_pending_state(|state| {
            state.geometry = geometry;
            state.positioner = positioner;
        });

        // Log parent info
        if let Some(ref parent) = surface.get_parent_surface() {
            log::info!("Popup parent surface: {:?}", parent.id());
        } else {
            log::warn!("Popup has NO PARENT!");
        }

        // Track the popup with PopupManager
        match self.popup_manager.track_popup(PopupKind::Xdg(surface.clone())) {
            Ok(_) => log::info!("Popup tracked successfully"),
            Err(err) => log::error!("Failed to track popup: {:?}", err),
        }
        
        // Send configure - GTK needs this before it will attach a buffer
        if !surface.is_initial_configure_sent() {
            log::info!("Sending initial configure for popup");
            match surface.send_configure() {
                Ok(_) => log::info!("Popup configure sent successfully"),
                Err(e) => log::error!("Popup configure failed: {:?}", e),
            }
        }
    }

    fn grab(&mut self, surface: PopupSurface, _seat: WlSeat, _serial: Serial) {
        log::info!("Popup grab requested for {:?}", surface);
        self.grabbed_popups.push(surface);
        log::info!("Grabbed popups count: {}", self.grabbed_popups.len());
    }

    fn ack_configure(&mut self, surface: WlSurface, configure: smithay::wayland::shell::xdg::Configure) {
        log::trace!("ack_configure received for surface {:?}", surface.id());
        
        // For popups, refresh the parent window to trigger output_enter for the popup
        if let smithay::wayland::shell::xdg::Configure::Popup(_) = configure {
            log::info!("Popup acked configure");
            
            // Find the parent window and refresh it - this triggers output_update for popups
            if let Some(popup) = self.popup_manager.find_popup(&surface) {
                // Walk up to find the toplevel parent
                if let Some(parent_surface) = get_parent(popup.wl_surface()) {
                    // Find the toplevel window that owns this popup
                    if let Some(window) = self.space.elements()
                        .find(|w| {
                            w.wl_surface().map(|s| *s == parent_surface).unwrap_or(false)
                        })
                        .cloned()
                    {
                        // Refresh triggers output_enter for all popups
                        window.on_commit();
                        log::info!("Refreshed parent window for popup output enter");
                    }
                }
            }
        }
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        let geom = self.constrain_popup_geometry(&positioner, self.popup_parent_scale(&surface));
        surface.with_pending_state(|state| {
            state.geometry = geom;
            state.positioner = positioner;
        });
        surface.send_repositioned(token);
        let _ = surface.send_configure();
    }

    /// An app minimizing its own window (the enzim Browser on phone Back with nothing left to
    /// go back to) goes Home, as the Back probe does: on a phone, minimize is leaving the app.
    fn minimize_request(&mut self, surface: ToplevelSurface) {
        // on the desktop: its window there minimizes
        if let Some(id) = self.forwarded_id(&surface) {
            crate::forward::send(crate::forward::Cmd::Minimize { id });
            return;
        }
        let id = self
            .space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t == &surface))
            .map(window_protocol_id);
        if id.is_some() && self.active_app == id {
            log::info!("WM: app {} minimized -> Home", id.unwrap_or(0));
            self.back_probe = None;
            self.active_app = None;
            self.needs_redraw = true;
        }
    }

    /// The app's maximize button: on the desktop its window there maximizes (the desktop's
    /// configure brings the state back); on the phone every app window is maximized already
    fn maximize_request(&mut self, surface: ToplevelSurface) {
        match self.forwarded_id(&surface) {
            Some(id) => crate::forward::send(crate::forward::Cmd::Maximize { id, on: true }),
            None => {
                let _ = surface.send_configure();
            }
        }
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        match self.forwarded_id(&surface) {
            Some(id) => crate::forward::send(crate::forward::Cmd::Maximize { id, on: false }),
            None => {
                let _ = surface.send_configure();
            }
        }
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.needs_redraw = true;
        log::info!("Toplevel destroyed: {:?}", surface);

        let window_to_remove = self
            .space
            .elements()
            .find(|w| w.toplevel().map(|t| t == &surface).unwrap_or(false))
            .cloned();

        if let Some(window) = window_to_remove {
            let id = window_protocol_id(&window);
            self.icon_rects.remove(&id);
            self.unmapped_apps.remove(&id);
            if self.active_app == Some(id) {
                self.anims.close_icon_from = None;
                self.anims.close_icon = Spring::new(0.0);
            }
            let was_osk = self.configured_roles.remove(&id) == Some(ShellRole::Osk)
                || window_shell_role(&window) == ShellRole::Osk;
            self.space.unmap_elem(&window);
            self.window_scales.remove(&id);
            if self.active_app == Some(id) {
                self.anims.app_open = Spring::new(1.0);
                // Fall back to the most recently used remaining app (e.g. a dialog's parent)
                self.active_app = self
                    .app_mru
                    .iter()
                    .copied()
                    .find(|m| *m != id && self.find_app_window(*m).is_some());
            }
            let hibernating = self.pending_ghosts.contains_key(&id);
            if !hibernating && window_shell_role(&window) == ShellRole::App {
                // Closed for real: its saved last screen must not come back after a restart
                crate::snapshot_store::delete_by_app_id(&Self::window_app_id(&window));
            }
            if let Some(ghost) = self.pending_ghosts.remove(&id) {
                log::info!("Hibernated window {} -> snapshot card {}", id, ghost.id);
                if let Some(pos) = self.app_mru.iter().position(|m| *m == id) {
                    self.app_mru[pos] = ghost.id;
                } else {
                    self.app_mru.push(ghost.id);
                }
                self.ghosts.push(ghost);
            } else {
                self.app_mru.retain(|m| *m != id);
            }
            if was_osk {
                self.relayout_app_windows();
            }
            log::info!("Window {} unmapped from space, active_app={:?}", id, self.active_app);
        }
    }

    fn popup_destroyed(&mut self, surface: PopupSurface) {
        self.needs_redraw = true;
        log::info!("Popup destroyed: {:?}", surface);
        
        // Remove from grabbed popups if present
        self.remove_grabbed_popup(surface.wl_surface());
    }
}

// XDG Decoration handler - tell clients we handle decorations (so they don't draw any)
impl XdgDecorationHandler for AppState {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode;
        // Request server-side decorations - this tells GTK apps we'll handle decorations
        // Combined with Maximized/Fullscreen state, GTK apps won't draw any decorations
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(Mode::ServerSide);
        });
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode) {
        use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode;
        // Server-side on the phone (no app draws a frame there); on the desktop the app draws its
        // own (nobody else does)
        let mode = if self.forwarded_id(&toplevel).is_some() { Mode::ClientSide } else { Mode::ServerSide };
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(mode);
        });
    }

    fn unset_mode(&mut self, _toplevel: ToplevelSurface) {}
}

impl WlrLayerShellHandler for AppState {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        _output: Option<WlOutput>,
        layer: Layer,
        namespace: String,
    ) {
        log::info!("New layer surface: namespace='{}', layer={:?}", namespace, layer);
        let desktop_layer = DesktopLayerSurface::new(surface, namespace);
        let mut map = layer_map_for_output(&self.output);
        if let Err(e) = map.map_layer(&desktop_layer) {
            log::error!("Failed to map layer surface: {:?}", e);
            return;
        }
        map.arrange();
    }

    fn new_popup(&mut self, _parent: WlrLayerSurface, popup: PopupSurface) {
        if let Err(e) = self.popup_manager.track_popup(PopupKind::Xdg(popup)) {
            log::error!("Failed to track layer popup: {:?}", e);
        }
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        log::info!("Layer surface destroyed: {:?}", surface.wl_surface().id());
        let mut map = layer_map_for_output(&self.output);
        let layer = map
            .layers()
            .find(|l| l.layer_surface() == &surface)
            .cloned();
        if let Some(layer) = layer {
            map.unmap_layer(&layer);
            map.arrange();
        }
    }
}
