//! Window forwarding: phone app windows shown as ordinary windows of the nested desktop
//! compositor (Hyprland in desktop mode).
//!
//! The apps stay connected to this compositor; for each one we are a *client* of the nested
//! compositor: an `xdg_toplevel` there whose frames are the app's committed SHM frames (copied
//! into our own pool), whose size requests (configure) and close requests go to the app, and
//! whose pointer / keyboard input goes to the app through our seat. So an app opened on the phone
//! appears on the desktop (taskbar, overview, tiling) without reconnecting, and returns to the
//! phone when desktop mode ends.
//!
//! The client runs on its own thread (`desktop-forward`) with a blocking Wayland queue; the main
//! loop talks to it through `Cmd` / `Event` channels (`send`, `poll`).

use std::collections::HashMap;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::Mutex;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source,
    wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool,
    wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum};
use wayland_protocols::wp::cursor_shape::v1::client::{wp_cursor_shape_device_v1, wp_cursor_shape_manager_v1};
use wayland_protocols::xdg::shell::client::{xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base};

mod dispatch;

/// Main loop → forwarder
#[derive(Debug)]
pub enum Cmd {
    /// Show window `id` (the app's protocol id) on the desktop
    Open { id: u32, app_id: String, title: String },
    /// Its title changed
    Title { id: u32, title: String },
    /// Its window geometry (the part of the surface that is the window, without shadows)
    Geometry { id: u32, x: i32, y: i32, w: i32, h: i32 },
    /// A popup (menu) of window or popup `parent`, placed by the desktop from the app's positioner
    Popup { id: u32, parent: u32, pos: Positioner },
    /// A new frame: `w`×`h` pixels, rows of `stride` bytes, `format` a wl_shm format code.
    /// `rows`: `data` holds only rows y0 .. y0 + n (what changed) of a frame as big as the last one;
    /// None: `data` is the whole frame
    Frame { id: u32, w: i32, h: i32, stride: i32, format: u32, rows: Option<(i32, i32)>, data: Vec<u8> },
    /// The window is gone (closed, or back on the phone)
    Close { id: u32 },
    /// The app under the pointer asked for this cursor (a CSS cursor name, e.g. `text`)
    Cursor { name: String },
    /// The phone's clipboard changed (an app copied, or Android): the desktop's selection
    Clipboard(std::sync::Arc<crate::clipboard::ClipData>),
    /// The app's maximize button (or double click): the desktop's window maximizes / restores
    Maximize { id: u32, on: bool },
    /// The app's minimize button
    Minimize { id: u32 },
}

/// The desktop's states for a window (xdg_toplevel), as the app should see them there
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DesktopStates {
    pub maximized: bool,
    pub fullscreen: bool,
    pub activated: bool,
    pub tiled: bool,
}

/// An app popup's xdg_positioner, as protocol values
#[derive(Debug, Clone, Copy)]
pub struct Positioner {
    pub size: (i32, i32),
    pub anchor_rect: (i32, i32, i32, i32),
    pub anchor: u32,
    pub gravity: u32,
    pub constraint: u32,
    pub offset: (i32, i32),
}

/// Forwarder → main loop
#[derive(Debug)]
pub enum Event {
    /// The desktop placed popup `id` at (x, y) relative to its parent, `w`×`h`
    PopupConfigure { id: u32, x: i32, y: i32, w: i32, h: i32 },
    /// The desktop dismissed popup `id` (a click outside, a key)
    PopupDone { id: u32 },
    /// The desktop asks window `id` to be `w`×`h` (0 = the app's choice), in `states`
    Configure { id: u32, w: i32, h: i32, states: DesktopStates },
    /// The desktop asks window `id` to close
    CloseRequested { id: u32 },
    PointerEnter { id: u32, x: f64, y: f64 },
    PointerMotion { id: u32, x: f64, y: f64 },
    PointerLeave { id: u32 },
    /// Linux button code (BTN_LEFT 0x110 …)
    Button { id: u32, button: u32, pressed: bool },
    /// Scroll: pixels (Wayland's direction: positive = down / right)
    Axis { id: u32, h: f64, v: f64 },
    KeyboardEnter { id: u32 },
    KeyboardLeave { id: u32 },
    /// evdev key code
    Key { key: u32, pressed: bool },
    Modifiers { depressed: u32, locked: u32 },
    /// Text copied on the desktop (by one of its own apps)
    Clipboard { text: Vec<u8> },
    /// The desktop showed the last frame of window `id`: the app may draw the next one
    FrameDone { id: u32 },
    /// The connection ended (the nested compositor quit)
    Disconnected,
}

struct Channel {
    tx: Sender<Cmd>,
    rx: Receiver<Event>,
    wake: OwnedFd,
}

static CHANNEL: Mutex<Option<Channel>> = Mutex::new(None);

/// Connect to the nested compositor at `socket` (a path) and start forwarding
pub fn start(socket: &str) -> bool {
    stop();
    let stream = match UnixStream::connect(socket) {
        Ok(s) => s,
        Err(e) => {
            log::warn!("Forward: can't connect to {socket}: {e}");
            return false;
        }
    };
    let conn = match Connection::from_socket(stream) {
        Ok(c) => c,
        Err(e) => {
            log::warn!("Forward: {e}");
            return false;
        }
    };
    let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<Cmd>();
    let (ev_tx, ev_rx) = crossbeam_channel::unbounded::<Event>();
    let mut fds = [0i32; 2];
    // SAFETY: a pipe for waking the forwarder's poll; both ends owned below
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
        return false;
    }
    // SAFETY: fresh descriptors from pipe2
    let (wake_r, wake_w) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    let spawned = std::thread::Builder::new().name("desktop-forward".into()).spawn(move || {
        run(conn, cmd_rx, ev_tx.clone(), wake_r);
        let _ = ev_tx.send(Event::Disconnected);
        crate::hardware_bridge::wake_main();
    });
    if spawned.is_err() {
        return false;
    }
    if let Ok(mut g) = CHANNEL.lock() {
        *g = Some(Channel { tx: cmd_tx, rx: ev_rx, wake: wake_w });
    }
    log::info!("Forward: connected to {socket}");
    true
}

/// Stop forwarding (the thread ends when its command channel closes)
pub fn stop() {
    if let Ok(mut g) = CHANNEL.lock() {
        if let Some(ch) = g.take() {
            drop(ch.tx);
            let _ = rustix_write(&ch.wake);
        }
    }
}

pub fn active() -> bool {
    CHANNEL.lock().map(|g| g.is_some()).unwrap_or(false)
}

fn rustix_write(fd: &OwnedFd) -> bool {
    // SAFETY: one byte into our own non-blocking pipe
    unsafe { libc::write(fd.as_raw_fd(), [1u8].as_ptr() as *const _, 1) == 1 }
}

/// Queue a command for the forwarder
pub fn send(cmd: Cmd) {
    if let Ok(g) = CHANNEL.lock() {
        if let Some(ch) = g.as_ref() {
            if ch.tx.send(cmd).is_ok() {
                let _ = rustix_write(&ch.wake);
            }
        }
    }
}

/// Events waiting for the main loop
pub fn poll() -> Vec<Event> {
    let mut out = Vec::new();
    if let Ok(g) = CHANNEL.lock() {
        if let Some(ch) = g.as_ref() {
            while let Ok(e) = ch.rx.try_recv() {
                out.push(e);
            }
        }
    }
    if out.iter().any(|e| matches!(e, Event::Disconnected)) {
        if let Ok(mut g) = CHANNEL.lock() {
            *g = None;
        }
    }
    out
}

// ── The client thread ───────────────────────────────────────────────────────────────────────

struct Buf {
    buffer: wl_buffer::WlBuffer,
    _pool: wl_shm_pool::WlShmPool,
    _fd: OwnedFd,
    ptr: *mut u8,
    len: usize,
    w: i32,
    h: i32,
    stride: i32,
    format: u32,
    busy: bool,
}

impl Drop for Buf {
    fn drop(&mut self) {
        self.buffer.destroy();
        // SAFETY: our own mapping of `len` bytes
        unsafe { libc::munmap(self.ptr as *mut _, self.len) };
    }
}

enum Role {
    Toplevel(xdg_toplevel::XdgToplevel),
    Popup(xdg_popup::XdgPopup),
}

struct Shadow {
    w: i32,
    h: i32,
    stride: i32,
    format: u32,
    data: Vec<u8>,
}

struct Proxy {
    surface: wl_surface::WlSurface,
    xdg: xdg_surface::XdgSurface,
    role: Role,
    configured: bool,
    /// The app's whole current frame (changed rows are written into it as they come) and the
    /// rows changed since it was last shown; `dirty`: not shown yet
    shadow: Option<Shadow>,
    damage: Option<(i32, i32)>,
    dirty: bool,
    bufs: Vec<Buf>,
    frame_cb: bool,
}

struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    cursor_shape: Option<wp_cursor_shape_manager_v1::WpCursorShapeManagerV1>,
    cursor_device: Option<wp_cursor_shape_device_v1::WpCursorShapeDeviceV1>,
    proxies: HashMap<u32, Proxy>,
    /// Which window the pointer is over
    pointer_on: Option<u32>,
    /// Scroll accumulated until the pointer frame
    axis: (f64, f64),
    /// The latest input serial (a popup's grab needs one)
    serial: u32,
    /// The pointer's last enter serial (set_shape needs it) and the shape asked for last
    enter_serial: u32,
    shape: wp_cursor_shape_device_v1::Shape,
    data_manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    data_device: Option<wl_data_device::WlDataDevice>,
    /// Our selection on the desktop (the phone's clipboard) and the desktop's current offer
    own_source: Option<wl_data_source::WlDataSource>,
    offer: Option<wl_data_offer::WlDataOffer>,
    events: Sender<Event>,
}

/// Marks our own selection, so the desktop handing it back isn't taken for a new copy
const OWN_MIME: &str = "application/x-enzimos-mobile-clipboard";

impl Client {
    fn id_of(&self, surface: &wl_surface::WlSurface) -> Option<u32> {
        self.proxies.iter().find(|(_, p)| p.surface == *surface).map(|(id, _)| *id)
    }

    fn handle(&mut self, cmd: Cmd, qh: &QueueHandle<Self>) {
        match cmd {
            Cmd::Open { id, app_id, title } => {
                if self.proxies.contains_key(&id) {
                    return;
                }
                let (Some(comp), Some(wm)) = (self.compositor.as_ref(), self.wm.as_ref()) else { return };
                let surface = comp.create_surface(qh, ());
                let xdg = wm.get_xdg_surface(&surface, qh, id);
                let toplevel = xdg.get_toplevel(qh, id);
                toplevel.set_app_id(app_id);
                toplevel.set_title(title);
                surface.commit();
                self.proxies.insert(
                    id,
                    Proxy { surface, xdg, role: Role::Toplevel(toplevel), configured: false, shadow: None, damage: None, dirty: false, bufs: Vec::new(), frame_cb: false },
                );
            }
            Cmd::Maximize { id, on } => {
                if let Some(Proxy { role: Role::Toplevel(t), .. }) = self.proxies.get(&id) {
                    if on {
                        t.set_maximized();
                    } else {
                        t.unset_maximized();
                    }
                }
            }
            Cmd::Minimize { id } => {
                if let Some(Proxy { role: Role::Toplevel(t), .. }) = self.proxies.get(&id) {
                    t.set_minimized();
                }
            }
            Cmd::Title { id, title } => {
                if let Some(Proxy { role: Role::Toplevel(t), .. }) = self.proxies.get(&id) {
                    t.set_title(title);
                }
            }
            Cmd::Geometry { id, x, y, w, h } => {
                if let Some(p) = self.proxies.get(&id) {
                    if w > 0 && h > 0 {
                        p.xdg.set_window_geometry(x, y, w, h);
                    }
                }
            }
            Cmd::Popup { id, parent, pos } => {
                if self.proxies.contains_key(&id) {
                    return;
                }
                let (Some(comp), Some(wm)) = (self.compositor.as_ref(), self.wm.as_ref()) else { return };
                let Some(parent_xdg) = self.proxies.get(&parent).map(|p| p.xdg.clone()) else { return };
                let positioner = wm.create_positioner(qh, ());
                positioner.set_size(pos.size.0.max(1), pos.size.1.max(1));
                let (ax, ay, aw, ah) = pos.anchor_rect;
                positioner.set_anchor_rect(ax, ay, aw.max(1), ah.max(1));
                if let Ok(a) = xdg_positioner::Anchor::try_from(pos.anchor) {
                    positioner.set_anchor(a);
                }
                if let Ok(g) = xdg_positioner::Gravity::try_from(pos.gravity) {
                    positioner.set_gravity(g);
                }
                positioner.set_constraint_adjustment(xdg_positioner::ConstraintAdjustment::from_bits_truncate(pos.constraint));
                positioner.set_offset(pos.offset.0, pos.offset.1);
                let surface = comp.create_surface(qh, ());
                let xdg = wm.get_xdg_surface(&surface, qh, id);
                let popup = xdg.get_popup(Some(&parent_xdg), &positioner, qh, id);
                positioner.destroy();
                // menus take the desktop's grab: a click outside dismisses them (PopupDone)
                if let Some(seat) = self.seat.as_ref() {
                    popup.grab(seat, self.serial);
                }
                surface.commit();
                self.proxies.insert(
                    id,
                    Proxy { surface, xdg, role: Role::Popup(popup), configured: false, shadow: None, damage: None, dirty: false, bufs: Vec::new(), frame_cb: false },
                );
            }
            Cmd::Frame { id, w, h, stride, format, rows, data } => {
                if let Some(p) = self.proxies.get_mut(&id) {
                    p.take_frame(w, h, stride, format, rows, data);
                }
                self.present(id, qh);
            }
            Cmd::Clipboard(data) => self.set_selection(data, qh),
            Cmd::Cursor { name } => {
                if let Some(shape) = shape_of(&name) {
                    self.shape = shape;
                    if let (Some(d), Some(_)) = (self.cursor_device.as_ref(), self.pointer_on) {
                        d.set_shape(self.enter_serial, shape);
                    }
                }
            }
            Cmd::Close { id } => {
                if let Some(p) = self.proxies.remove(&id) {
                    match p.role {
                        Role::Toplevel(t) => t.destroy(),
                        Role::Popup(pp) => pp.destroy(),
                    }
                    p.xdg.destroy();
                    p.surface.destroy();
                }
            }
        }
    }

    /// Show the current frame of `id` if it can be shown now
    fn present(&mut self, id: u32, qh: &QueueHandle<Self>) {
        let Some(shm) = self.shm.clone() else { return };
        let Some(p) = self.proxies.get_mut(&id) else { return };
        if !p.configured || p.frame_cb || !p.dirty {
            return;
        }
        let Some(f) = p.shadow.as_ref() else { return };
        let (w, h, stride, format) = (f.w, f.h, f.stride, f.format);
        // a free buffer of this size, else a new one (at most three per window)
        let idx = match p.bufs.iter().position(|b| !b.busy && b.w == w && b.h == h && b.stride == stride && b.format == format) {
            Some(i) => i,
            None => {
                p.bufs.retain(|b| b.busy || (b.w == w && b.h == h && b.stride == stride && b.format == format));
                if p.bufs.len() >= 3 {
                    // all busy: shown at the next release
                    return;
                }
                let Some(buf) = new_buffer(&shm, w, h, stride, format, id, p.bufs.len(), qh) else { return };
                p.bufs.push(buf);
                p.bufs.len() - 1
            }
        };
        let b = &mut p.bufs[idx];
        let n = f.data.len().min(b.len);
        // (the whole frame: a buffer may hold one from frames ago; only the changed rows are damaged,
        // so the desktop uploads just those)
        // SAFETY: `n` bytes into our own mapping
        unsafe { std::ptr::copy_nonoverlapping(f.data.as_ptr(), b.ptr, n) };
        b.busy = true;
        let (y0, y1) = p.damage.take().unwrap_or((0, h));
        p.surface.attach(Some(&b.buffer), 0, 0);
        p.surface.damage_buffer(0, y0, w, (y1 - y0).max(1));
        p.surface.frame(qh, id);
        p.frame_cb = true;
        p.dirty = false;
        p.surface.commit();
    }
}

impl Proxy {
    /// A frame from the app (whole, or its changed rows) into the shadow frame
    fn take_frame(&mut self, w: i32, h: i32, stride: i32, format: u32, rows: Option<(i32, i32)>, data: Vec<u8>) {
        let same = self.shadow.as_ref().is_some_and(|f| f.w == w && f.h == h && f.stride == stride && f.format == format);
        let (y0, n) = match rows {
            Some(r) if same => r,
            Some(_) => return, // rows of a frame we don't have (the next whole one comes)
            None => {
                self.shadow = Some(Shadow { w, h, stride, format, data });
                self.damage = Some((0, h));
                self.dirty = true;
                return;
            }
        };
        let Some(f) = self.shadow.as_mut() else { return };
        let off = (y0.max(0) as usize) * stride as usize;
        let len = data.len().min(f.data.len().saturating_sub(off));
        f.data[off..off + len].copy_from_slice(&data[..len]);
        let (a, b) = (y0.clamp(0, h), (y0 + n).clamp(0, h));
        self.damage = Some(match self.damage {
            Some((d0, d1)) => (d0.min(a), d1.max(b)),
            None => (a, b),
        });
        self.dirty = true;
    }

}

#[allow(clippy::too_many_arguments)]
fn new_buffer(
    shm: &wl_shm::WlShm,
    w: i32,
    h: i32,
    stride: i32,
    format: u32,
    id: u32,
    slot: usize,
    qh: &QueueHandle<Client>,
) -> Option<Buf> {
    let len = (stride as usize) * (h as usize);
    // SAFETY: an anonymous memory file of `len` bytes, mapped shared
    let fd = unsafe { libc::memfd_create(c"enz-forward".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    // SAFETY: fresh descriptor
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: plain calls on our own descriptor
    unsafe {
        if libc::ftruncate(fd.as_raw_fd(), len as libc::off_t) != 0 {
            return None;
        }
    }
    let ptr = unsafe {
        libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd.as_raw_fd(), 0)
    };
    if ptr == libc::MAP_FAILED {
        return None;
    }
    let pool = shm.create_pool(fd.as_fd(), len as i32, qh, ());
    let fmt = wl_shm::Format::try_from(format).unwrap_or(wl_shm::Format::Argb8888);
    let key = ((id as u64) << 8) | slot as u64;
    let buffer = pool.create_buffer(0, w, h, stride, fmt, qh, key);
    Some(Buf { buffer, _pool: pool, _fd: fd, ptr: ptr as *mut u8, len, w, h, stride, format, busy: false })
}

fn run(conn: Connection, cmds: Receiver<Cmd>, events: Sender<Event>, wake: OwnedFd) {
    let mut queue: EventQueue<Client> = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut client = Client {
        compositor: None,
        shm: None,
        wm: None,
        seat: None,
        pointer: None,
        keyboard: None,
        cursor_shape: None,
        cursor_device: None,
        proxies: HashMap::new(),
        pointer_on: None,
        axis: (0.0, 0.0),
        serial: 0,
        enter_serial: 0,
        shape: wp_cursor_shape_device_v1::Shape::Default,
        data_manager: None,
        data_device: None,
        own_source: None,
        offer: None,
        events,
    };
    if queue.roundtrip(&mut client).is_err() || client.compositor.is_none() || client.wm.is_none() || client.shm.is_none() {
        log::warn!("Forward: the nested compositor lacks wl_compositor / xdg_wm_base / wl_shm");
        return;
    }
    let _ = queue.roundtrip(&mut client);
    if let (Some(m), Some(seat)) = (client.data_manager.as_ref(), client.seat.as_ref()) {
        client.data_device = Some(m.get_data_device(seat, &qh, ()));
    }
    loop {
        // commands first (a closed channel ends the thread)
        loop {
            match cmds.try_recv() {
                Ok(cmd) => client.handle(cmd, &qh),
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => return,
            }
        }
        if conn.flush().is_err() {
            return;
        }
        if queue.dispatch_pending(&mut client).is_err() {
            return;
        }
        let Some(guard) = queue.prepare_read() else { continue };
        let mut pfd = [
            libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: wake.as_raw_fd(), events: libc::POLLIN, revents: 0 },
        ];
        // SAFETY: two valid pollfds
        let r = unsafe { libc::poll(pfd.as_mut_ptr(), 2, 1000) };
        if r > 0 && pfd[0].revents & libc::POLLIN != 0 {
            if guard.read().is_err() {
                return;
            }
        } else {
            drop(guard);
        }
        if pfd[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
            return;
        }
        if pfd[1].revents & libc::POLLIN != 0 {
            let mut b = [0u8; 64];
            // SAFETY: draining our own non-blocking pipe
            while unsafe { libc::read(wake.as_raw_fd(), b.as_mut_ptr() as *mut _, b.len()) } > 0 {}
        }
        if queue.dispatch_pending(&mut client).is_err() {
            return;
        }
        let _ = Duration::ZERO;
    }
}

/// A CSS cursor name as a wp_cursor_shape_v1 shape (the protocol numbers them in this order)
fn shape_of(name: &str) -> Option<wp_cursor_shape_device_v1::Shape> {
    const NAMES: [&str; 34] = [
        "default", "context-menu", "help", "pointer", "progress", "wait", "cell", "crosshair", "text",
        "vertical-text", "alias", "copy", "move", "no-drop", "not-allowed", "grab", "grabbing", "e-resize",
        "n-resize", "ne-resize", "nw-resize", "s-resize", "se-resize", "sw-resize", "w-resize", "ew-resize",
        "ns-resize", "nesw-resize", "nwse-resize", "col-resize", "row-resize", "all-scroll", "zoom-in",
        "zoom-out",
    ];
    let i = NAMES.iter().position(|n| *n == name)?;
    wp_cursor_shape_device_v1::Shape::try_from(i as u32 + 1).ok()
}

// ── Protocol handlers ───────────────────────────────────────────────────────────────────────
