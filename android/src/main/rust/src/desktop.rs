//! Desktop mode: a DisplayLink dock's monitor as the shell's screen.
//!
//! The phone has no DisplayPort over USB, so the dock's own driver does the work:
//! DisplayLinkManager (DisplayLink's closed aarch64 userspace driver) runs in the Arch chroot
//! with `desktop/displaylink/evdi_shim.c` in place of libevdi (the evdi kernel module can't load on
//! this kernel). The shim takes its frames from a file we share with it,
//! `<cache>/desktop-fb` (`/androidcache/desktop-fb` in the chroot):
//!
//! ```text
//!  0 u32 width   4 u32 height   8 u32 serial   12 u32 flags      ← written by us (each frame)
//! 16 u32 mode_w 20 u32 mode_h  24 u32 mode_seq 28 u32 connected  ← written by the shim
//! 32 … pixels, width × height × 4 (RGBA bytes; FLAG_BOTTOM_UP: GL row order)
//! ```
//!
//! While the dock is plugged in a watcher keeps DisplayLinkManager running; once the shim says
//! a monitor is connected (and its mode), the compositor switches to that size and renders
//! offscreen into the file, and the phone panel shows a quiet "Desktop mode" card.
//!
//! Phones with DisplayPort over USB-C drive a monitor themselves. Android keeps a new one off and
//! asks on the phone what to do with it; `EnzMonitorRoot` (root, running while desktop mode is on)
//! switches it on instead and tells Android not to ask again, and the app puts a full-screen window
//! of ours on it (`EnzMonitor.java`). The compositor draws the desktop straight into that window
//! (no copy, at the monitor's refresh), the same session and input as with a dock.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

pub const FB_FILE: &str = "/data/user_de/0/dev.enzim.mobile/files/shared/desktop-fb";
const HEADER: usize = 32;
/// Room for up to 4K
const MAX_PIXELS: usize = 3840 * 2160;
#[allow(dead_code)] // part of the frame header the shim reads (our frames are top-down)
pub const FLAG_BOTTOM_UP: u32 = 1;
pub const FLAG_RGBA: u32 = 2;

/// The monitor the compositor should render for (pixels), None = phone only
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Monitor {
    pub w: i32,
    pub h: i32,
}

struct Map {
    ptr: *mut u8,
    len: usize,
}
// SAFETY: the mapping lives for the process; access goes through the mutex
unsafe impl Send for Map {}

static MAP: Mutex<Option<Map>> = Mutex::new(None);
static WANTED: Mutex<Option<Monitor>> = Mutex::new(None);
static CHANGED: AtomicBool = AtomicBool::new(false);
/// Off switch (Settings → Connected devices); remembered across restarts by a marker file
pub static ENABLED: AtomicBool = AtomicBool::new(true);
const OFF_MARKER: &str = "/data/user_de/0/dev.enzim.mobile/files/shared/desktop-mode-off";

static WATCHER: std::sync::OnceLock<std::thread::Thread> = std::sync::OnceLock::new();

pub(crate) fn wake_watcher() {
    if let Some(thread) = WATCHER.get() {
        thread.unpark();
    }
}

#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_CompositorActivity_onUsbChanged(
    _env: jni::JNIEnv,
    _class: jni::objects::JClass,
) {
    wake_watcher();
}

/// Turn desktop mode on / off (and remember it)
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
    wake_watcher();
    if on {
        let _ = std::fs::remove_file(OFF_MARKER);
    } else {
        let _ = std::fs::write(OFF_MARKER, b"off\n");
    }
}

fn map() -> Option<std::sync::MutexGuard<'static, Option<Map>>> {
    let mut g = MAP.lock().ok()?;
    if g.is_none() {
        use std::os::unix::fs::OpenOptionsExt;
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o644)
            .open(FB_FILE)
            .ok()?;
        let len = HEADER + MAX_PIXELS * 4;
        // sparse: only the pages written take space
        if f.metadata().ok()?.len() as usize != len {
            f.set_len(len as u64).ok()?;
        }
        use std::os::fd::AsRawFd;
        // SAFETY: a shared mapping of our own file, kept for the process lifetime
        let p = unsafe {
            libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, f.as_raw_fd(), 0)
        };
        if p == libc::MAP_FAILED {
            return None;
        }
        *g = Some(Map { ptr: p as *mut u8, len });
    }
    Some(g)
}

fn read_u32(m: &Map, off: usize) -> u32 {
    // SAFETY: inside the header of the mapping; another process writes it, hence volatile
    unsafe { std::ptr::read_volatile(m.ptr.add(off) as *const u32) }
}

fn write_u32(m: &Map, off: usize, v: u32) {
    // SAFETY: as above
    unsafe { std::ptr::write_volatile(m.ptr.add(off) as *mut u32, v) }
}

/// The window on a monitor the phone drives itself: an acquired `ANativeWindow*` and its size
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorWindow {
    pub ptr: usize,
    pub w: i32,
    pub h: i32,
}

/// The current monitor window (None: no monitor) and a serial bumped on each change
static MON_WIN: Mutex<(Option<MonitorWindow>, u64)> = Mutex::new((None, 0));
/// The serial the render thread has applied (Java waits for it before a window goes away)
static MON_APPLIED: (Mutex<u64>, std::sync::Condvar) = (Mutex::new(0), std::sync::Condvar::new());

/// The monitor window and its serial, for the render thread
pub fn monitor_window() -> (Option<MonitorWindow>, u64) {
    MON_WIN.lock().map(|g| *g).unwrap_or((None, 0))
}

/// The render thread has applied the window of `serial` (attached it or let go of the old one)
pub fn monitor_window_applied(serial: u64) {
    let (lock, cv) = &MON_APPLIED;
    if let Ok(mut g) = lock.lock() {
        if *g != serial {
            *g = serial;
            cv.notify_all();
        }
    }
}

type WindowFromSurface = unsafe extern "C" fn(*mut jni::sys::JNIEnv, jni::sys::jobject) -> *mut libc::c_void;
type WindowRelease = unsafe extern "C" fn(*mut libc::c_void);

fn libandroid(name: &std::ffi::CStr) -> Option<*mut libc::c_void> {
    // SAFETY: dlopen / dlsym of the system library by name
    unsafe {
        let lib = libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW);
        if lib.is_null() {
            return None;
        }
        let f = libc::dlsym(lib, name.as_ptr());
        (!f.is_null()).then_some(f)
    }
}

/// From `EnzMonitor`'s window on the monitor: its surface (null: gone) and size. Returns once the
/// render thread has taken the new window / let go of the old one (a window must not go while
/// it's drawn to), or after a second.
#[no_mangle]
pub extern "C" fn Java_dev_enzim_mobile_EnzMonitor_onMonitorSurface(
    env: jni::JNIEnv,
    _class: jni::objects::JClass,
    surface: jni::objects::JObject,
    w: jni::sys::jint,
    h: jni::sys::jint,
) {
    let win = if surface.is_null() || w <= 0 || h <= 0 {
        None
    } else {
        let Some(f) = libandroid(c"ANativeWindow_fromSurface") else { return };
        // SAFETY: the documented signature; the window comes acquired (released below when it goes)
        let ptr = unsafe { std::mem::transmute::<*mut libc::c_void, WindowFromSurface>(f)(env.get_raw(), surface.as_raw()) };
        (!ptr.is_null()).then_some(MonitorWindow { ptr: ptr as usize, w, h })
    };
    let (old, serial) = {
        let Ok(mut g) = MON_WIN.lock() else { return };
        let old = g.0;
        g.0 = win;
        g.1 += 1;
        (old, g.1)
    };
    wake_watcher();
    log::info!("Desktop: monitor window {:?}", win.map(|m| (m.w, m.h)));
    CHANGED.store(true, Ordering::Release);
    // (no compositor loop running: nothing draws into the window, nothing to wait for)
    if crate::hardware_bridge::main_running() {
        crate::hardware_bridge::wake_main();
        let (lock, cv) = &MON_APPLIED;
        if let Ok(g) = lock.lock() {
            let _ = cv.wait_timeout_while(g, Duration::from_secs(1), |a| *a < serial);
        }
    }
    // each fromSurface took a reference of its own: the old one's goes (also for the same window
    // at a new size, which holds the new reference)
    if let Some(o) = old {
        if let Some(f) = libandroid(c"ANativeWindow_release") {
            // SAFETY: the reference ANativeWindow_fromSurface took for the old window
            unsafe { std::mem::transmute::<*mut libc::c_void, WindowRelease>(f)(o.ptr as *mut libc::c_void) };
        }
    }
}

/// Monitors the phone drives itself, while desktop mode is on: a small root loop reports the
/// DisplayPort connectors' state each second (sysfs, which only root can read); when one becomes
/// connected, `EnzMonitorRoot` runs once to switch the monitor on before Android asks about it.
/// Phones without a DisplayPort connector stop the loop at once.
struct MonitorHelper {
    child: Option<crate::su::Child>,
    /// The connectors' state lines, from the loop's reader thread
    rx: Option<std::sync::mpsc::Receiver<String>>,
    connected: bool,
    /// No connector on this phone: nothing to watch
    none: bool,
    retry_at: Option<std::time::Instant>,
}

const CONNECTOR_LOOP: &str = "while :; do echo \"$(cat /sys/class/drm/card*-DP-*/status 2>/dev/null | tr '\\n' ' ')\"; sleep 1; done";

impl MonitorHelper {
    fn new() -> Self {
        MonitorHelper { child: None, rx: None, connected: false, none: false, retry_at: None }
    }

    fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            c.kill();
            c.wait();
        }
        self.rx = None;
        self.connected = false;
    }

    fn keep(&mut self, on: bool) {
        if !on || self.none {
            self.stop();
            return;
        }
        if self.child.as_mut().is_some_and(|c| c.try_wait()) {
            self.child = None;
            self.rx = None;
            self.retry_at = Some(std::time::Instant::now() + Duration::from_secs(10));
        }
        if self.child.is_none() {
            if self.retry_at.is_some_and(|t| std::time::Instant::now() < t) {
                return;
            }
            let Some(mut child) = crate::su::spawn_piped(CONNECTOR_LOOP) else {
                self.retry_at = Some(std::time::Instant::now() + Duration::from_secs(10));
                return;
            };
            let (tx, rx) = std::sync::mpsc::channel();
            if let Some(out) = child.stdout.take() {
                let _ = std::thread::Builder::new().name("monitor-connector".into()).spawn(move || {
                    use std::io::BufRead;
                    for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                        if tx.send(line).is_err() {
                            break;
                        }
                        wake_watcher();
                    }
                });
            }
            self.retry_at = None;
            self.child = Some(child);
            self.rx = Some(rx);
        }
        let mut latest = None;
        if let Some(rx) = self.rx.as_ref() {
            while let Ok(l) = rx.try_recv() {
                latest = Some(l);
            }
        }
        let Some(state) = latest else { return };
        let state = state.trim();
        if state.is_empty() {
            log::info!("Desktop: no DisplayPort connector on this phone");
            self.none = true;
            self.stop();
            return;
        }
        let now = state.split_whitespace().any(|s| s == "connected");
        if now && !self.connected {
            log::info!("Desktop: a monitor is connected to the phone");
            take_monitor();
        }
        self.connected = now;
    }
}

/// Switch a newly connected monitor on before Android asks about it (`EnzMonitorRoot`, once)
fn take_monitor() {
    let Some(apk) = crate::hardware_bridge::apk_path() else { return };
    if !apk.chars().all(|ch| ch.is_ascii_alphanumeric() || "/._-=~".contains(ch)) {
        return;
    }
    let _ = std::thread::Builder::new().name("monitor-take".into()).spawn(move || {
        let out = run_su(&format!("CLASSPATH={apk} app_process /system/bin dev.enzim.mobile.EnzMonitorRoot"));
        log::info!("Desktop: monitor helper: {:?}", out.map(|o| o.trim().to_owned()));
    });
}

/// A monitor change is waiting for the main loop
pub fn pending() -> bool {
    CHANGED.load(Ordering::Acquire)
}

/// A new monitor state for the main loop to apply (once)
pub fn take_change() -> Option<Option<Monitor>> {
    if CHANGED.swap(false, Ordering::AcqRel) {
        if CALL_PAUSE.load(Ordering::Acquire) {
            return Some(None);
        }
        WANTED.lock().ok().map(|g| *g)
    } else {
        None
    }
}

/// A call rings or is live: the phone's own screen (the call screen) is back on the panel while it
/// lasts. The desktop session keeps running behind it, apps go back to the phone and return after.
static CALL_PAUSE: AtomicBool = AtomicBool::new(false);

pub fn set_call_paused(paused: bool) {
    if CALL_PAUSE.swap(paused, Ordering::AcqRel) != paused {
        log::info!("Desktop: {} for a call", if paused { "paused" } else { "resumed" });
        CHANGED.store(true, Ordering::Release);
    }
}

pub fn call_paused() -> bool {
    CALL_PAUSE.load(Ordering::Acquire)
}

/// Copy the frame being drawn into the shared file: `read(dst, w, h)` fills `w*h*4` bytes
pub fn publish_frame(w: i32, h: i32, flags: u32, read: impl FnOnce(*mut u8)) {
    let Some(g) = map() else { return };
    let Some(m) = g.as_ref() else { return };
    if w <= 0 || h <= 0 || (w as usize * h as usize) > MAX_PIXELS || HEADER + w as usize * h as usize * 4 > m.len {
        return;
    }
    // SAFETY: bounds checked above
    read(unsafe { m.ptr.add(HEADER) });
    write_u32(m, 0, w as u32);
    write_u32(m, 4, h as u32);
    write_u32(m, 12, flags);
    let serial = read_u32(m, 8).wrapping_add(1);
    write_u32(m, 8, serial);
}

/// The monitor's "on a call" notice (`tools/dev/make_call_notice.py`): coverage, one byte a pixel
const NOTICE: &[u8] = include_bytes!("../assets/call_notice.gray");
const NOTICE_W: usize = 960;
const NOTICE_H: usize = 300;

/// A call paused desktop mode: the monitor keeps the desktop's last frame, dimmed, with "On a call"
/// over it (it would otherwise look frozen). The next desktop frame replaces it.
pub fn show_call_notice() {
    let Some(g) = map() else { return };
    let Some(m) = g.as_ref() else { return };
    let (w, h) = (read_u32(m, 0) as usize, read_u32(m, 4) as usize);
    if w == 0 || h == 0 || w * h > MAX_PIXELS || HEADER + w * h * 4 > m.len {
        return;
    }
    // SAFETY: bounds checked above; the shim only reads the pixels
    let px = unsafe { std::slice::from_raw_parts_mut(m.ptr.add(HEADER), w * h * 4) };
    for p in px.chunks_exact_mut(4) {
        for c in &mut p[..3] {
            *c = (u32::from(*c) * 72 / 255) as u8;
        }
    }
    if w >= NOTICE_W && h >= NOTICE_H && NOTICE.len() == NOTICE_W * NOTICE_H {
        let (x0, y0) = ((w - NOTICE_W) / 2, (h - NOTICE_H) / 2);
        for (y, line) in NOTICE.chunks_exact(NOTICE_W).enumerate() {
            let row = ((y0 + y) * w + x0) * 4;
            for (x, &a) in line.iter().enumerate().filter(|(_, a)| **a > 0) {
                let a = u32::from(a);
                for c in &mut px[row + x * 4..row + x * 4 + 3] {
                    *c = ((u32::from(*c) * (255 - a) + 255 * a) / 255) as u8;
                }
            }
        }
    }
    write_u32(m, 8, read_u32(m, 8).wrapping_add(1));
}

/// A DisplayLink device (vendor 0x17e9) is plugged in
fn dock_present() -> bool {
    crate::hardware_bridge::usb_vendor_present(0x17e9)
}

fn run_su(cmd: &str) -> Option<String> {
    crate::su::output(cmd)
}

fn manager_running() -> bool {
    run_su("ps -A -o ARGS")
        .map(|o| {
            o.lines().any(|l| l.split_whitespace().next().is_some_and(|c| c.ends_with("DisplayLinkManager")))
        })
        .unwrap_or(false)
}

const CHROOT: &str = "/data/local/tmp/chrootarch";

fn start_manager() {
    // the chroot's /androidcache is our cache dir (mounted by the shell launcher)
    let cmd = format!(
        "[ -x {CHROOT}/opt/displaylink/DisplayLinkManager ] || exit 1; \
         grep -q ' {CHROOT}/androidcache ' /proc/mounts || exit 1; \
         rm -f {CHROOT}/tmp/PmMessagesPort_* {CHROOT}/tmp/dlm_message_server_*; \
         nohup /system/bin/chroot {CHROOT} /usr/bin/env -i PATH=/usr/bin LD_LIBRARY_PATH=/opt/displaylink \
         HOME=/root ENZ_EVDI_FB=/androidcache/desktop-fb \
         sh -c 'cd /opt/displaylink && exec ./DisplayLinkManager' > /data/local/tmp/displaylink.log 2>&1 &"
    );
    log::info!("Desktop: starting DisplayLinkManager: {:?}", run_su(&cmd).map(|_| ()));
}

fn stop_manager() {
    let _ = run_su("pkill -f '[D]isplayLinkManager'");
}

const SESSION: &str = "/data/local/tmp/chrootarch/opt/displaylink/desktop-session.sh";

/// The desktop session (Hyprland, and the enzimOS desktop shell when installed) on / off:
/// started when the monitor comes, stopped when it goes (desktop-session.sh, in the background)
pub fn session(on: bool) {
    let _ = std::thread::Builder::new().name("desktop-session".into()).spawn(move || {
        // (the app can't see /data/local/tmp: the check runs as root)
        let cmd = if on { "auto" } else { "stop" };
        let r = run_su(&format!("[ -f {SESSION} ] && sh {SESSION} {cmd} > /data/local/tmp/desktop-session.out 2>&1"));
        log::info!("Desktop: session {cmd}: {:?}", r.map(|_| ()));
    });
}

/// Watch for the dock, run its driver while it's there and follow the monitor the shim reports
pub fn spawn_watcher() {
    // Activity recreation starts another compositor in the same process. Reapply
    // the existing monitor there without leaving another polling thread behind.
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::AcqRel) {
        CHANGED.store(true, Ordering::Release);
        return;
    }
    ENABLED.store(!std::path::Path::new(OFF_MARKER).exists(), Ordering::Relaxed);
    let _ = std::thread::Builder::new().name("desktop-watch".into()).spawn(|| {
        let _ = WATCHER.set(std::thread::current());
        let mut dock = false;
        let mut last: Option<Monitor> = None;
        // when DisplayLinkManager was last seen running: checking costs a root process (and
        // bionic's posix_spawn makes ART log a stack trace for each), so only every 30 s
        let mut manager_seen: Option<std::time::Instant> = None;
        let mut helper = MonitorHelper::new();
        let mut last_check = None;
        loop {
            // USB broadcasts, connector reports and surface changes unpark us.
            // Only a live DisplayLink framebuffer needs polling for mode changes.
            let delay = if dock {
                Duration::from_millis(500)
            } else if helper.retry_at.is_some() || !crate::hardware_bridge::is_screen_asleep() {
                Duration::from_secs(2)
            } else {
                Duration::from_secs(30)
            };
            if last_check.is_some() {
                std::thread::park_timeout(delay);
            }
            let enabled = ENABLED.load(Ordering::Relaxed);
            helper.keep(enabled);
            if !dock || !enabled || last_check.is_none_or(|t: std::time::Instant| t.elapsed() >= Duration::from_secs(2)) {
                last_check = Some(std::time::Instant::now());
                let now = enabled && dock_present();
                let fresh = manager_seen.is_some_and(|t| t.elapsed() < Duration::from_secs(30));
                if !now {
                    manager_seen = None;
                } else if !fresh {
                    let running = manager_running();
                    manager_seen = Some(std::time::Instant::now());
                    if !running {
                        if let Some(g) = map() {
                            if let Some(m) = g.as_ref() {
                                write_u32(m, 28, 0);
                            }
                        }
                        start_manager();
                    }
                }
                if !now && dock {
                    stop_manager();
                }
                if now != dock {
                    log::info!("Desktop: dock {}", if now { "plugged in" } else { "gone" });
                }
                dock = now;
            }
            // a monitor the phone drives itself comes first (its window is there), else the dock's
            let own = monitor_window().0.filter(|_| enabled).map(|m| Monitor { w: m.w, h: m.h });
            let monitor = if own.is_some() {
                own
            } else if dock {
                map().and_then(|g| {
                    let m = g.as_ref()?;
                    let (w, h, on) = (read_u32(m, 16), read_u32(m, 20), read_u32(m, 28));
                    (on == 1 && w >= 320 && h >= 200 && (w as usize * h as usize) <= MAX_PIXELS)
                        .then_some(Monitor { w: w as i32, h: h as i32 })
                })
            } else {
                None
            };
            if monitor != last {
                log::info!("Desktop: monitor {:?} -> {:?}", last, monitor);
                last = monitor;
                if let Ok(mut g) = WANTED.lock() {
                    *g = monitor;
                }
                CHANGED.store(true, Ordering::Release);
                crate::hardware_bridge::wake_main();
            }
        }
    });
}

/// Touch coordinates (panel pixels) → logical coordinates: the phone panel maps onto the
/// monitor while in desktop mode
static INPUT_MAP: Mutex<Option<(f64, f64)>> = Mutex::new(None);

pub fn set_input_map(m: Option<(f64, f64)>) {
    if let Ok(mut g) = INPUT_MAP.lock() {
        *g = m;
    }
}

/// Desktop mode is on (the input map is set while it is)
pub fn active() -> bool {
    INPUT_MAP.lock().map(|g| g.is_some()).unwrap_or(false)
}

pub fn input_map(default_scale: f64) -> (f64, f64) {
    INPUT_MAP
        .lock()
        .ok()
        .and_then(|g| *g)
        .unwrap_or((1.0 / default_scale, 1.0 / default_scale))
}

/// The output scale for a monitor: desktop density (1×) up to 1440p, 2× above
pub fn scale_for(m: Monitor) -> i32 {
    if m.w > 2560 { 2 } else { 1 }
}
