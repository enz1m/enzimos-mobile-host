//! Seat, selection (clipboard) and drag-and-drop handlers

use super::*;

impl SeatHandler for AppState {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let ti = seat.text_input();
        ti.leave();
        ti.set_focus(focused.cloned());
        if focused.is_some() {
            ti.enter();
        }
        // The focused client gets the current clipboard offer (without this, apps never see
        // each other's copies: paste only worked inside the app that copied)
        let client = focused.and_then(|s| self.display_handle.get_client(s.id()).ok());
        smithay::wayland::selection::data_device::set_data_device_focus(&self.display_handle, seat, client);
    }
    fn cursor_image(&mut self, seat: &Seat<Self>, image: CursorImageStatus) {
        // forwarded apps' cursors belong to the desktop (not drawn by us): a named one is
        // passed on as its shape
        if self.fwd_seat.as_ref() == Some(seat) {
            if let CursorImageStatus::Named(icon) = &image {
                crate::forward::send(crate::forward::Cmd::Cursor { name: icon.name().to_owned() });
            }
            return;
        }
        self.cursor_image = image;
        if self.cursor_pos.is_some() {
            self.needs_redraw = true;
        }
    }
}

// Selection (clipboard) handler
impl SelectionHandler for AppState {
    type SelectionUserData = std::sync::Arc<crate::clipboard::ClipData>;

    fn new_selection(
        &mut self,
        ty: smithay::wayland::selection::SelectionTarget,
        source: Option<smithay::wayland::selection::SelectionSource>,
        seat: Seat<Self>,
    ) {
        if ty != smithay::wayland::selection::SelectionTarget::Clipboard {
            return;
        }
        self.clipboard.from_forward = self.fwd_seat.as_ref() == Some(&seat);
        // Text gets captured right after this request is applied (see capture_clipboard);
        // anything else stays owned by the app
        self.clipboard.pending = source.and_then(|s| crate::clipboard::pick_mimes(&s.mime_types()));
    }

    fn send_selection(
        &mut self,
        _ty: smithay::wayland::selection::SelectionTarget,
        mime_type: String,
        fd: std::os::fd::OwnedFd,
        _seat: Seat<Self>,
        user_data: &Self::SelectionUserData,
    ) {
        crate::clipboard::serve(user_data.clone(), mime_type, fd);
    }
}

impl AppState {
    /// Offer `text` (from Android) as the clipboard to Linux apps (and the desktop)
    pub fn set_clipboard_text(&mut self, text: String) {
        self.clipboard.invalidate();
        log::info!("clipboard: {} bytes from Android", text.len());
        self.offer_clipboard(std::sync::Arc::new(crate::clipboard::ClipData::text(text.into_bytes())), true);
    }

    /// Text copied on the nested desktop (window forwarding): the clipboard of the phone's apps
    pub fn set_clipboard_from_desktop(&mut self, text: Vec<u8>) {
        if self.clipboard.current.as_ref().is_some_and(|c| c.text == text) {
            return;
        }
        self.clipboard.invalidate();
        log::info!("clipboard: {} bytes from the desktop", text.len());
        self.offer_clipboard(std::sync::Arc::new(crate::clipboard::ClipData::text(text)), false);
    }

    /// Offer `data` on both seats (phone apps and the ones forwarded to the desktop); with
    /// `to_desktop`, the nested desktop gets it too
    fn offer_clipboard(&mut self, data: std::sync::Arc<crate::clipboard::ClipData>, to_desktop: bool) {
        use smithay::wayland::selection::data_device::set_data_device_selection;
        set_data_device_selection(&self.display_handle, &self.seat, data.mimes(), data.clone());
        if let Some(fwd) = self.fwd_seat.clone() {
            set_data_device_selection(&self.display_handle, &fwd, data.mimes(), data.clone());
        }
        if to_desktop {
            crate::forward::send(crate::forward::Cmd::Clipboard(data.clone()));
        }
        // the keyboard offers a fresh copy for pasting (its suggestion strip)
        crate::hardware_bridge::send_clipboard(&data.text);
        self.clipboard.current = Some(data);
    }

    /// Clipboard step of the main loop: request a freshly set text selection from its app, and
    /// take ownership once the text has been read
    pub fn capture_clipboard(&mut self) {
        use smithay::wayland::selection::data_device::request_data_device_client_selection;
        if let Some((text_mime, html_mime)) = self.clipboard.pending.take() {
            self.clipboard.start(html_mime.is_some());
            let seat = if self.clipboard.from_forward { self.fwd_seat.clone() } else { None }.unwrap_or_else(|| self.seat.clone());
            for (kind, mime) in [(0u8, Some(text_mime)), (1u8, html_mime)] {
                let Some(mime) = mime else { continue };
                if let Some(w) = self.clipboard.reader(kind) {
                    if let Err(e) = request_data_device_client_selection(&seat, mime, w) {
                        log::warn!("clipboard: capture request failed: {e}");
                    }
                }
            }
        }
        if let Some(data) = self.clipboard.take_captured() {
            log::info!(
                "clipboard: holding {} bytes of copied text{}",
                data.text.len(),
                if data.html.is_some() { " (+ HTML)" } else { "" }
            );
            self.offer_clipboard(data, true);
        }
    }
}

// Data device (drag & drop, clipboard) handler
impl DataDeviceHandler for AppState {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl ClientDndGrabHandler for AppState {}
impl ServerDndGrabHandler for AppState {}
