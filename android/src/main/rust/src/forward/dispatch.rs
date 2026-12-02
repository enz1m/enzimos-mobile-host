//! The forwarding client's Wayland events: the nested compositor's registry, toplevels, popups, frame
//! callbacks, buffers, seat (pointer, keyboard) and clipboard

use super::*;

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global { name, interface, version } = event else { return };
        match interface.as_str() {
            "wl_compositor" => state.compositor = Some(registry.bind(name, version.min(4), qh, ())),
            "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
            "xdg_wm_base" => state.wm = Some(registry.bind(name, version.min(5), qh, ())),
            "wl_seat" if state.seat.is_none() => state.seat = Some(registry.bind(name, version.min(7), qh, ())),
            "wp_cursor_shape_manager_v1" => state.cursor_shape = Some(registry.bind(name, 1, qh, ())),
            "wl_data_device_manager" => state.data_manager = Some(registry.bind(name, version.min(3), qh, ())),
            _ => {}
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Client {
    fn event(_: &mut Self, wm: &xdg_wm_base::XdgWmBase, event: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, u32> for Client {
    fn event(
        state: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        id: &u32,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            if let Some(p) = state.proxies.get_mut(id) {
                p.configured = true;
            }
            state.present(*id, qh);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, u32> for Client {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        id: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, states } => {
                // xdg_toplevel.state: 1 maximized, 2 fullscreen, 4 activated, 5..=8 tiled
                let mut s = super::DesktopStates::default();
                for v in states.chunks_exact(4).map(|b| u32::from_ne_bytes([b[0], b[1], b[2], b[3]])) {
                    match v {
                        1 => s.maximized = true,
                        2 => s.fullscreen = true,
                        4 => s.activated = true,
                        5..=8 => s.tiled = true,
                        _ => {}
                    }
                }
                let _ = state.events.send(Event::Configure { id: *id, w: width, h: height, states: s });
                crate::hardware_bridge::wake_main();
            }
            xdg_toplevel::Event::Close => {
                let _ = state.events.send(Event::CloseRequested { id: *id });
                crate::hardware_bridge::wake_main();
            }
            _ => {}
        }
    }
}

impl Dispatch<xdg_popup::XdgPopup, u32> for Client {
    fn event(
        state: &mut Self,
        _: &xdg_popup::XdgPopup,
        event: xdg_popup::Event,
        id: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let ev = match event {
            xdg_popup::Event::Configure { x, y, width, height } => Some(Event::PopupConfigure { id: *id, x, y, w: width, h: height }),
            xdg_popup::Event::PopupDone => Some(Event::PopupDone { id: *id }),
            _ => None,
        };
        if let Some(ev) = ev {
            let _ = state.events.send(ev);
            crate::hardware_bridge::wake_main();
        }
    }
}

impl Dispatch<wl_callback::WlCallback, u32> for Client {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        id: &u32,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            if let Some(p) = state.proxies.get_mut(id) {
                p.frame_cb = false;
            }
            let _ = state.events.send(Event::FrameDone { id: *id });
            crate::hardware_bridge::wake_main();
            state.present(*id, qh);
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, u64> for Client {
    fn event(
        state: &mut Self,
        buffer: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        key: &u64,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            let id = (*key >> 8) as u32;
            if let Some(p) = state.proxies.get_mut(&id) {
                if let Some(b) = p.bufs.iter_mut().find(|b| b.buffer == *buffer) {
                    b.busy = false;
                }
            }
            state.present(id, qh);
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Client {
    fn event(state: &mut Self, seat: &wl_seat::WlSeat, event: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(caps) } = event {
            if caps.contains(wl_seat::Capability::Pointer) && state.pointer.is_none() {
                let pointer = seat.get_pointer(qh, ());
                if let Some(m) = state.cursor_shape.as_ref() {
                    state.cursor_device = Some(m.get_pointer(&pointer, qh, ()));
                }
                state.pointer = Some(pointer);
            }
            if caps.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Client {
    fn event(state: &mut Self, _: &wl_pointer::WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let ev = match event {
            wl_pointer::Event::Enter { serial, surface, surface_x, surface_y } => {
                state.serial = serial;
                let Some(id) = state.id_of(&surface) else { return };
                state.pointer_on = Some(id);
                state.enter_serial = serial;
                // the app's last cursor (it names one when the pointer moves on it)
                if let Some(d) = state.cursor_device.as_ref() {
                    d.set_shape(serial, state.shape);
                }
                Some(Event::PointerEnter { id, x: surface_x, y: surface_y })
            }
            wl_pointer::Event::Leave { .. } => state.pointer_on.take().map(|id| Event::PointerLeave { id }),
            wl_pointer::Event::Motion { surface_x, surface_y, .. } => {
                state.pointer_on.map(|id| Event::PointerMotion { id, x: surface_x, y: surface_y })
            }
            wl_pointer::Event::Button { serial, button, state: WEnum::Value(s), .. } => {
                state.serial = serial;
                state.pointer_on.map(|id| Event::Button { id, button, pressed: s == wl_pointer::ButtonState::Pressed })
            }
            wl_pointer::Event::Axis { axis: WEnum::Value(a), value, .. } => {
                if a == wl_pointer::Axis::VerticalScroll {
                    state.axis.1 += value;
                } else {
                    state.axis.0 += value;
                }
                None
            }
            wl_pointer::Event::Frame => {
                let (h, v) = std::mem::take(&mut state.axis);
                if h != 0.0 || v != 0.0 { state.pointer_on.map(|id| Event::Axis { id, h, v }) } else { None }
            }
            _ => None,
        };
        if let Some(ev) = ev {
            let _ = state.events.send(ev);
            crate::hardware_bridge::wake_main();
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Client {
    fn event(state: &mut Self, _: &wl_keyboard::WlKeyboard, event: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let ev = match event {
            wl_keyboard::Event::Enter { serial, surface, .. } => {
                state.serial = serial;
                state.id_of(&surface).map(|id| Event::KeyboardEnter { id })
            }
            wl_keyboard::Event::Leave { surface, .. } => state.id_of(&surface).map(|id| Event::KeyboardLeave { id }),
            wl_keyboard::Event::Key { serial, key, state: WEnum::Value(s), .. } => {
                state.serial = serial;
                Some(Event::Key { key, pressed: s == wl_keyboard::KeyState::Pressed })
            }
            wl_keyboard::Event::Modifiers { mods_depressed, mods_locked, .. } => {
                Some(Event::Modifiers { depressed: mods_depressed, locked: mods_locked })
            }
            _ => None,
        };
        if let Some(ev) = ev {
            let _ = state.events.send(ev);
            crate::hardware_bridge::wake_main();
        }
    }
}

// ── Clipboard ───────────────────────────────────────────────────────────────────────────────

impl Client {
    /// Make the phone's clipboard the desktop's selection
    pub(super) fn set_selection(&mut self, data: std::sync::Arc<crate::clipboard::ClipData>, qh: &QueueHandle<Self>) {
        let (Some(m), Some(dev)) = (self.data_manager.as_ref(), self.data_device.as_ref()) else { return };
        let source = m.create_data_source(qh, data.clone());
        for mime in data.mimes() {
            source.offer(mime);
        }
        source.offer(OWN_MIME.to_owned());
        dev.set_selection(Some(&source), self.serial);
        if let Some(old) = self.own_source.replace(source) {
            old.destroy();
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, std::sync::Arc<crate::clipboard::ClipData>> for Client {
    fn event(
        state: &mut Self,
        source: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        data: &std::sync::Arc<crate::clipboard::ClipData>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } => crate::clipboard::serve(data.clone(), mime_type, fd),
            wl_data_source::Event::Cancelled => {
                if state.own_source.as_ref() == Some(source) {
                    state.own_source = None;
                }
                source.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for Client {
    fn event(
        state: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wl_data_device::Event::Selection { id } = event else { return };
        if let Some(old) = state.offer.take() {
            if Some(&old) != id.as_ref() {
                old.destroy();
            }
        }
        let Some(offer) = id else { return };
        use wayland_client::Proxy as _;
        let mimes = offer.data::<Mutex<Vec<String>>>().map(|m| m.lock().map(|v| v.clone()).unwrap_or_default()).unwrap_or_default();
        state.offer = Some(offer.clone());
        if mimes.iter().any(|m| m == OWN_MIME) {
            return;
        }
        let Some(mime) = crate::clipboard::pick_text_mime(&mimes) else { return };
        let Some((r, w)) = crate::clipboard::pipe() else { return };
        offer.receive(mime, w.as_fd());
        let _ = conn.flush();
        drop(w);
        let events = state.events.clone();
        let _ = std::thread::Builder::new().name("desktop-clip-read".into()).spawn(move || {
            if let Some(text) = crate::clipboard::read_all(r) {
                let _ = events.send(Event::Clipboard { text });
                crate::hardware_bridge::wake_main();
            }
        });
    }

    wayland_client::event_created_child!(Client, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, Mutex::new(Vec::new()))
    ]);
}

impl Dispatch<wl_data_offer::WlDataOffer, Mutex<Vec<String>>> for Client {
    fn event(
        _: &mut Self,
        _: &wl_data_offer::WlDataOffer,
        event: wl_data_offer::Event,
        mimes: &Mutex<Vec<String>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            if let Ok(mut m) = mimes.lock() {
                m.push(mime_type);
            }
        }
    }
}

wayland_client::delegate_noop!(Client: ignore wl_compositor::WlCompositor);
wayland_client::delegate_noop!(Client: ignore wl_data_device_manager::WlDataDeviceManager);
wayland_client::delegate_noop!(Client: ignore wl_surface::WlSurface);
wayland_client::delegate_noop!(Client: ignore wl_shm::WlShm);
wayland_client::delegate_noop!(Client: ignore wl_shm_pool::WlShmPool);
wayland_client::delegate_noop!(Client: ignore xdg_positioner::XdgPositioner);
wayland_client::delegate_noop!(Client: ignore wp_cursor_shape_manager_v1::WpCursorShapeManagerV1);
wayland_client::delegate_noop!(Client: ignore wp_cursor_shape_device_v1::WpCursorShapeDeviceV1);
