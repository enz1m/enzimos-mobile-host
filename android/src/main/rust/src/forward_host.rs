//! The compositor side of window forwarding (see forward.rs): which app windows are on the
//! desktop, their frames, and the desktop's input and size requests applied to them.
//!
//! Forwarded apps get input through a second seat (`forward`): the main seat's pointer and
//! keyboard belong to the nested compositor's own window (the dock's mouse drives it), so
//! sharing one seat would flip focus between the two on every event.

use smithay::backend::input::{ButtonState, KeyState};
use smithay::input::keyboard::{FilterResult, Keycode};
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent};
use smithay::desktop::{PopupKind, PopupManager};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::shell::xdg::PopupSurface;
use smithay::utils::{IsAlive, SERIAL_COUNTER};
use smithay::wayland::seat::WaylandFocus;

use crate::compositor::{window_protocol_id, window_shell_role, AppState, ShellRole};
use crate::forward::{self, Cmd, Event};
use crate::wayland_compositor::WaylandCompositor;

/// Where the nested compositor's socket appears (its XDG_RUNTIME_DIR is in our cache)
pub const NESTED_SOCKET: &str = "/data/user_de/0/dev.enzim.mobile/files/shared/hypr-run/wayland-1";

/// The surface of a forwarded window or popup
fn app_surface(state: &AppState, id: u32) -> Option<WlSurface> {
    if let Some((_, p)) = state.forwarded_popups.iter().find(|(pid, _)| *pid == id) {
        return Some(p.wl_surface().clone());
    }
    state
        .space
        .elements()
        .find(|w| window_shell_role(w) == ShellRole::App && window_protocol_id(w) == id)
        .and_then(|w| w.wl_surface().map(|s| s.into_owned()))
}

fn popup_of(state: &AppState, id: u32) -> Option<PopupSurface> {
    state.forwarded_popups.iter().find(|(pid, _)| *pid == id).map(|(_, p)| p.clone())
}

fn positioner(p: &PopupSurface) -> forward::Positioner {
    let pos = p.with_pending_state(|s| s.positioner);
    forward::Positioner {
        size: (pos.rect_size.w, pos.rect_size.h),
        anchor_rect: (pos.anchor_rect.loc.x, pos.anchor_rect.loc.y, pos.anchor_rect.size.w, pos.anchor_rect.size.h),
        anchor: pos.anchor_edges as u32,
        gravity: pos.gravity as u32,
        constraint: pos.constraint_adjustment.bits(),
        offset: (pos.offset.x, pos.offset.y),
    }
}

fn title_of(surface: &WlSurface) -> (String, String) {
    smithay::wayland::compositor::with_states(surface, |states| {
        states
            .data_map
            .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
            .map(|d| {
                let d = d.lock().unwrap();
                (d.app_id.clone().unwrap_or_default(), d.title.clone().unwrap_or_default())
            })
            .unwrap_or_default()
    })
}

/// A committed buffer of a forwarded window goes to the desktop
pub fn on_commit(state: &AppState, surface: &WlSurface) {
    let id = if let Some((pid, _)) = state.forwarded_popups.iter().find(|(_, p)| p.wl_surface() == surface) {
        *pid
    } else {
        let Some(window) = state.space.elements().find(|w| w.wl_surface().is_some_and(|s| *s == *surface)) else {
            return;
        };
        let id = window_protocol_id(window);
        if !state.forwarded.contains_key(&id) {
            return;
        }
        id
    };
    // the buffer, what changed since the frame we sent last (buffer coordinates) and this commit
    let sent = SENT.lock().ok().and_then(|g| g.get(&id).copied());
    let Some(Some((buffer, damage, commit))) = smithay::backend::renderer::utils::with_renderer_surface_state(surface, |st| {
        st.buffer().cloned().map(|b| (b, st.damage_since(sent.map(|(c, _)| c)), st.current_commit()))
    }) else {
        return;
    };
    let frame = smithay::wayland::shm::with_buffer_contents(&buffer, |ptr, len, d| {
        let size = (d.stride as usize) * (d.height as usize);
        let off = d.offset.max(0) as usize;
        if off + size > len {
            return None;
        }
        let shape = (d.width, d.height, d.stride, d.format as u32);
        // only the changed rows of a frame as big as the last one: a blinking caret was a whole
        // window (~7.6 MB maximized) copied here, on the main thread, and uploaded by the desktop
        let rows = (sent.is_some_and(|(_, s)| s == shape) && !damage.is_empty()).then(|| {
            let y0 = damage.iter().map(|r| r.loc.y).min().unwrap_or(0).clamp(0, d.height);
            let y1 = damage.iter().map(|r| r.loc.y + r.size.h).max().unwrap_or(d.height).clamp(y0, d.height);
            (y0, (y1 - y0).max(1).min(d.height - y0))
        });
        let (start, bytes) = match rows {
            Some((y0, n)) => (y0 as usize * d.stride as usize, n as usize * d.stride as usize),
            None => (0, size),
        };
        let mut data = vec![0u8; bytes];
        // SAFETY: `bytes` bytes inside the buffer's `size` (checked above)
        unsafe { std::ptr::copy_nonoverlapping(ptr.add(off + start), data.as_mut_ptr(), bytes) };
        Some((shape, rows, data))
    });
    // (apps drawing into buffers the compositor lends them: linear dma-bufs, read the same way)
    let frame = match frame {
        Ok(f) => Ok(f),
        Err(_) => lent_frame(&buffer, sent.map(|(_, s)| s), &damage).ok_or(()),
    };
    if let Ok(Some((shape, rows, data))) = frame {
        let (w, h, stride, format) = shape;
        if let Ok(mut g) = SENT.lock() {
            g.insert(id, (commit, shape));
        }
        forward::send(Cmd::Frame { id, w, h, stride, format, rows, data });
    }
}

/// A frame of a buffer the compositor lent the app (`android_buffers`): a linear dma-buf the app's
/// GPU drew into, read through a mapping of it. Only the changed rows of a frame shaped as the last
/// one, as for shared memory. Returns ((width, height, stride, wl_shm format), rows, pixels).
#[allow(clippy::type_complexity)]
fn lent_frame(
    buffer: &smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer,
    last: Option<(i32, i32, i32, u32)>,
    damage: &[smithay::utils::Rectangle<i32, smithay::utils::Buffer>],
) -> Option<Option<((i32, i32, i32, u32), Option<(i32, i32)>, Vec<u8>)>> {
    use smithay::backend::allocator::Buffer;
    use std::os::fd::AsRawFd;
    let dmabuf = smithay::wayland::dmabuf::get_dmabuf(buffer).ok()?;
    if !smithay::backend::renderer::gles::android_buffers::is_lent(dmabuf) || dmabuf.num_planes() != 1 {
        return None;
    }
    let (w, h) = (dmabuf.width() as i32, dmabuf.height() as i32);
    let stride = dmabuf.strides().next()? as i32;
    let offset = dmabuf.offsets().next()? as usize;
    // wl_shm's codes: ARGB / XRGB 8888 are 0 and 1, every other format its DRM fourcc
    use smithay::backend::allocator::Fourcc;
    let format = match dmabuf.format().code {
        Fourcc::Argb8888 => 0,
        Fourcc::Xrgb8888 => 1,
        f => f as u32,
    };
    let shape = (w, h, stride, format);
    let size = stride as usize * h as usize;
    // the app's GPU may still be drawing this commit: wait for its fence (a frame read early came
    // out partly blank, and later frames carry only the changed rows)
    if let Some(fence) = smithay::backend::renderer::gles::android_buffers::pending_fence(dmabuf) {
        let mut pfd = libc::pollfd { fd: fence.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one pollfd for our own descriptor
        unsafe { libc::poll(&mut pfd, 1, 200) };
    }
    let fd = dmabuf.handles().next()?.as_raw_fd();
    let len = offset + size;
    // SAFETY: a read-only shared mapping of the dma-buf, unmapped below
    let ptr = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, libc::MAP_SHARED, fd, 0) };
    if ptr == libc::MAP_FAILED {
        return Some(None);
    }
    // DMA_BUF_IOCTL_SYNC around the read (the CPU sees what the GPU wrote)
    const DMA_BUF_IOCTL_SYNC: libc::c_ulong = 0x4008_6200;
    const SYNC_READ: u64 = 1;
    const SYNC_END: u64 = 4;
    let sync = |flags: u64| {
        // SAFETY: the ioctl takes a struct of one u64
        unsafe { libc::ioctl(fd, DMA_BUF_IOCTL_SYNC as _, &flags as *const u64) };
    };
    sync(SYNC_READ);
    let rows = (last == Some(shape) && !damage.is_empty()).then(|| {
        let y0 = damage.iter().map(|r| r.loc.y).min().unwrap_or(0).clamp(0, h);
        let y1 = damage.iter().map(|r| r.loc.y + r.size.h).max().unwrap_or(h).clamp(y0, h);
        (y0, (y1 - y0).max(1).min(h - y0))
    });
    let (start, bytes) = match rows {
        Some((y0, n)) => (y0 as usize * stride as usize, n as usize * stride as usize),
        None => (0, size),
    };
    let mut data = vec![0u8; bytes];
    // SAFETY: `bytes` bytes inside the mapping (start + bytes <= size)
    unsafe { std::ptr::copy_nonoverlapping((ptr as *const u8).add(offset + start), data.as_mut_ptr(), bytes) };
    sync(SYNC_READ | SYNC_END);
    // SAFETY: the mapping made above
    unsafe { libc::munmap(ptr, len) };
    Some(Some((shape, rows, data)))
}

/// The last frame sent of each forwarded window: its commit and (width, height, stride, format)
type Sent = std::collections::HashMap<u32, (smithay::backend::renderer::utils::CommitCounter, (i32, i32, i32, u32))>;
static SENT: std::sync::LazyLock<std::sync::Mutex<Sent>> = std::sync::LazyLock::new(Default::default);

/// A window or popup is no longer forwarded: its id may come back (protocol ids are reused) with
/// a new first frame, which must go whole
fn forget_window(id: u32) {
    if let Ok(mut g) = SENT.lock() {
        g.remove(&id);
    }
}

/// Forget what was sent (forwarding ended or restarted: the next frames go whole)
pub fn forget_sent() {
    if let Ok(mut g) = SENT.lock() {
        g.clear();
    }
}

impl WaylandCompositor {
    /// Desktop mode with a nested compositor: keep the forwarding connection up and the set of
    /// forwarded windows in step with the app windows; apply what the desktop sent back
    pub fn forward_tick(&mut self, desktop: bool) {
        let nested = crate::surface_manager::SurfaceManager::nested_window(&self.state).is_some();
        let want = desktop && nested;
        {
            static LAST: std::sync::Mutex<Option<(bool, bool, bool)>> = std::sync::Mutex::new(None);
            let now = (desktop, self.state.desktop_active, nested);
            if let Ok(mut g) = LAST.lock() {
                if *g != Some(now) {
                    log::info!("Forward: desktop {} (active {}), nested window {}", now.0, now.1, now.2);
                    *g = Some(now);
                }
            }
        }
        if !want {
            if forward::active() || !self.state.forwarded.is_empty() {
                self.forward_end();
            }
            return;
        }
        if !forward::active() {
            // (re)connect at most every 2 s; the socket appears once Hyprland is up
            if self.state.forward_retry.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(2)) {
                return;
            }
            self.state.forward_retry = Some(std::time::Instant::now());
            match std::fs::metadata(NESTED_SOCKET) {
                Ok(_) => {}
                Err(e) => {
                    log::info!("Forward: waiting for {NESTED_SOCKET}: {e}");
                    return;
                }
            }
            forget_sent();
            if !forward::start(NESTED_SOCKET) {
                return;
            }
            self.state.ensure_forward_seat();
            // the desktop starts with the phone's clipboard
            if let Some(clip) = self.state.clipboard.current.clone() {
                forward::send(Cmd::Clipboard(clip));
            }
        }
        // windows to show / drop
        let apps: Vec<(u32, WlSurface)> = self
            .state
            .space
            .elements()
            // (a dead client's window can linger in the space for its card: not on the desktop)
            .filter(|w| window_shell_role(w) == ShellRole::App && w.alive())
            .filter_map(|w| w.wl_surface().map(|s| (window_protocol_id(w), s.into_owned())))
            .collect();
        for (id, surface) in &apps {
            let (app_id, title) = title_of(surface);
            match self.state.forwarded.get(id) {
                None => {
                    forward::send(Cmd::Open { id: *id, app_id, title: title.clone() });
                    self.state.forwarded.insert(*id, title);
                    // its current frame, and a frame callback so it draws the next one
                    on_commit(&self.state, surface);
                    self.send_app_frame(*id);
                }
                Some(t) if *t != title => {
                    forward::send(Cmd::Title { id: *id, title: title.clone() });
                    self.state.forwarded.insert(*id, title);
                }
                _ => {}
            }
        }
        let gone: Vec<u32> = self.state.forwarded.keys().copied().filter(|id| !apps.iter().any(|(a, _)| a == id)).collect();
        for id in gone {
            forward::send(Cmd::Close { id });
            forget_window(id);
            self.state.forwarded.remove(&id);
            self.state.forwarded_geom.remove(&id);
        }
        // window geometry (popups are placed relative to it)
        for (id, _) in &apps {
            let g = self
                .state
                .space
                .elements()
                .find(|w| window_protocol_id(w) == *id)
                .map(|w| w.geometry())
                .map(|g| (g.loc.x, g.loc.y, g.size.w, g.size.h));
            if let Some(g) = g {
                if self.state.forwarded_geom.get(id) != Some(&g) {
                    self.state.forwarded_geom.insert(*id, g);
                    forward::send(Cmd::Geometry { id: *id, x: g.0, y: g.1, w: g.2, h: g.3 });
                }
            }
        }
        self.forward_popups(&apps);
        for ev in forward::poll() {
            self.forward_apply(ev);
        }
    }

    /// The forwarded windows' popups: new ones opened on the desktop (parents first), gone
    /// ones closed
    fn forward_popups(&mut self, apps: &[(u32, WlSurface)]) {
        self.state.forwarded_popups.retain(|(id, p)| {
            let alive = p.alive();
            if !alive {
                forward::send(Cmd::Close { id: *id });
                forget_window(*id);
            }
            alive
        });
        let mut found: Vec<(PopupSurface, WlSurface, u32)> = Vec::new();
        for (wid, root) in apps {
            for (kind, _) in PopupManager::popups_for_surface(root) {
                if let PopupKind::Xdg(p) = kind {
                    if let Some(parent) = p.get_parent_surface() {
                        found.push((p.clone(), parent, *wid));
                    }
                }
            }
        }
        // a few passes: a child is opened once its parent is
        for _ in 0..4 {
            let mut opened = false;
            for (p, parent, wid) in &found {
                if self.state.forwarded_popups.iter().any(|(_, q)| q == p) || !p.alive() {
                    continue;
                }
                let parent_id = if apps.iter().any(|(id, s)| id == wid && s == parent) {
                    Some(*wid)
                } else {
                    self.state.forwarded_popups.iter().find(|(_, q)| q.wl_surface() == parent).map(|(id, _)| *id)
                };
                let Some(parent_id) = parent_id else { continue };
                let id = self.state.next_popup_id;
                self.state.next_popup_id = self.state.next_popup_id.wrapping_add(1).max(0x8000_0000);
                forward::send(Cmd::Popup { id, parent: parent_id, pos: positioner(p) });
                self.state.forwarded_popups.push((id, p.clone()));
                on_commit(&self.state, p.wl_surface());
                opened = true;
            }
            if !opened {
                break;
            }
        }
    }

    /// Back from the desktop, the apps that were on it are hidden behind Home and get no frame
    /// callbacks: one still waiting for its last desktop frame's never drew at its phone size, and
    /// was suspended (and its switcher card snapshotted) desktop-sized. Their callbacks go now, so
    /// each draws once at the size just configured.
    fn release_app_frames(&self) {
        let time = self.elapsed_ms();
        for window in self.state.space.elements() {
            if window_shell_role(window) != ShellRole::App {
                continue;
            }
            if let Some(surface) = window.wl_surface() {
                crate::surface_manager::send_frames_surface_tree(&surface, time);
            }
        }
    }

    fn forward_end(&mut self) {
        forward::stop();
        forget_sent();
        let had = !self.state.forwarded.is_empty();
        self.state.forwarded.clear();
        self.state.forwarded_popups.clear();
        self.state.forwarded_geom.clear();
        if let Some(seat) = self.state.fwd_seat.as_ref() {
            let (kb, ptr) = (seat.get_keyboard(), seat.get_pointer());
            if let Some(kb) = kb {
                kb.set_focus(&mut self.state, None, SERIAL_COUNTER.next_serial());
            }
            if let Some(ptr) = ptr {
                let t = self.elapsed_ms();
                ptr.motion(&mut self.state, None, &MotionEvent { location: (0.0, 0.0).into(), serial: SERIAL_COUNTER.next_serial(), time: t });
                ptr.frame(&mut self.state);
            }
        }
        if had {
            // back to phone sizes
            self.state.relayout_all_windows();
            self.release_app_frames();
        }
        log::info!("Forward: ended");
    }

    fn send_app_frame(&mut self, id: u32) {
        let time = std::time::Duration::from_millis(self.elapsed_ms() as u64);
        let output = self.state.output.clone();
        if let Some(p) = popup_of(&self.state, id) {
            smithay::desktop::utils::send_frames_surface_tree(p.wl_surface(), &output, time, None, |_, _| Some(output.clone()));
            let _ = self.display.flush_clients();
            return;
        }
        if let Some(w) = self
            .state
            .space
            .elements()
            .find(|w| window_shell_role(w) == ShellRole::App && window_protocol_id(w) == id)
        {
            w.send_frame(&output, time, None, |_, _| Some(output.clone()));
        }
        let _ = self.display.flush_clients();
    }

    fn forward_apply(&mut self, ev: Event) {
        // the Android app's window takes its own input (forward_android.rs)
        if self.forward_android_event(&ev) {
            return;
        }

        let time = self.elapsed_ms();
        let pointer = self.state.fwd_seat.as_ref().and_then(|s| s.get_pointer());
        let keyboard = self.state.fwd_seat.as_ref().and_then(|s| s.get_keyboard());
        match ev {
            Event::Configure { id, w, h, states } => {
                if let Some(t) = self
                    .state
                    .space
                    .elements()
                    .find(|win| window_protocol_id(win) == id)
                    .and_then(|win| win.toplevel().cloned())
                {
                    t.with_pending_state(|s| {
                        use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode;
                        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
                        s.size = (w > 0 && h > 0).then(|| (w, h).into());
                        s.bounds = None;
                        // on the desktop the app draws its own frame (title bar, window buttons):
                        // nobody else does there. The desktop's states, not the phone's.
                        s.decoration_mode = Some(Mode::ClientSide);
                        for st in [State::Maximized, State::Fullscreen, State::TiledLeft, State::TiledRight, State::TiledTop, State::TiledBottom] {
                            s.states.unset(st);
                        }
                        if states.maximized {
                            s.states.set(State::Maximized);
                        }
                        if states.fullscreen {
                            s.states.set(State::Fullscreen);
                        }
                        if states.tiled {
                            for st in [State::TiledLeft, State::TiledRight, State::TiledTop, State::TiledBottom] {
                                s.states.set(st);
                            }
                        }
                        s.states.set(State::Activated);
                    });
                    t.send_configure();
                }
            }
            Event::CloseRequested { id } => {
                if let Some(t) = self.state.space.elements().find(|win| window_protocol_id(win) == id).and_then(|w| w.toplevel().cloned()) {
                    t.send_close();
                }
            }
            Event::FrameDone { id } => self.send_app_frame(id),
            Event::PopupConfigure { id, x, y, w, h } => {
                if let Some(p) = popup_of(&self.state, id) {
                    p.with_pending_state(|s| {
                        s.geometry = smithay::utils::Rectangle::new((x, y).into(), (w.max(1), h.max(1)).into());
                    });
                    let _ = p.send_configure();
                }
            }
            Event::PopupDone { id } => {
                if let Some(p) = popup_of(&self.state, id) {
                    p.send_popup_done();
                }
            }
            Event::PointerEnter { id, x, y } | Event::PointerMotion { id, x, y } => {
                if let (Some(p), Some(s)) = (pointer, app_surface(&self.state, id)) {
                    p.motion(
                        &mut self.state,
                        Some((s, (0.0, 0.0).into())),
                        &MotionEvent { location: (x, y).into(), serial: SERIAL_COUNTER.next_serial(), time },
                    );
                    p.frame(&mut self.state);
                }
            }
            Event::PointerLeave { .. } => {
                if let Some(p) = pointer {
                    p.motion(&mut self.state, None, &MotionEvent { location: (0.0, 0.0).into(), serial: SERIAL_COUNTER.next_serial(), time });
                    p.frame(&mut self.state);
                }
            }
            Event::Button { button, pressed, .. } => {
                if let Some(p) = pointer {
                    p.button(
                        &mut self.state,
                        &ButtonEvent {
                            serial: SERIAL_COUNTER.next_serial(),
                            time,
                            button,
                            state: if pressed { ButtonState::Pressed } else { ButtonState::Released },
                        },
                    );
                    p.frame(&mut self.state);
                }
            }
            Event::Axis { h, v, .. } => {
                if let Some(p) = pointer {
                    use smithay::backend::input::{Axis, AxisSource};
                    let mut f = AxisFrame::new(time).source(AxisSource::Wheel);
                    if v != 0.0 {
                        f = f.value(Axis::Vertical, v).v120(Axis::Vertical, (v / 15.0 * 120.0) as i32);
                    }
                    if h != 0.0 {
                        f = f.value(Axis::Horizontal, h).v120(Axis::Horizontal, (h / 15.0 * 120.0) as i32);
                    }
                    p.axis(&mut self.state, f);
                    p.frame(&mut self.state);
                }
            }
            Event::KeyboardEnter { id } => {
                if let (Some(k), Some(s)) = (keyboard, app_surface(&self.state, id)) {
                    k.set_focus(&mut self.state, Some(s), SERIAL_COUNTER.next_serial());
                }
            }
            Event::KeyboardLeave { .. } => {
                if let Some(k) = keyboard {
                    k.set_focus(&mut self.state, None, SERIAL_COUNTER.next_serial());
                }
            }
            Event::Key { key, pressed } => {
                if let Some(k) = keyboard {
                    k.input::<(), _>(
                        &mut self.state,
                        Keycode::new(key + 8),
                        if pressed { KeyState::Pressed } else { KeyState::Released },
                        SERIAL_COUNTER.next_serial(),
                        time,
                        |_, _, _| FilterResult::Forward,
                    );
                }
            }
            // (our keyboard tracks its modifiers from the keys themselves)
            Event::Modifiers { .. } => {}
            Event::Clipboard { text } => self.state.set_clipboard_from_desktop(text),
            Event::Disconnected => {
                forget_sent();
                log::info!("Forward: the desktop compositor went away");
                self.state.forwarded.clear();
                self.state.forwarded_popups.clear();
                self.state.forwarded_geom.clear();
                self.state.relayout_all_windows();
                self.release_app_frames();
            }
        }
        let _ = self.display.flush_clients();
    }
}
