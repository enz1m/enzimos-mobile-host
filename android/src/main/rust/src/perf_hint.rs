//! Android's performance hints (ADPF, `APerformanceHint_*`, API 33+) for the render loop: the
//! system is told each frame's budget and how long the work took, and keeps the thread on a core
//! and clock that make it (as games and Android's own renderers do). At normal scheduling a
//! gesture frame's CPU work (scene build + GL calls, ~6 ms) now and then took 15-30 ms on a slow
//! core and missed its refresh. Loaded at run time: older Androids (minSdk 26) just go without.

use std::ffi::c_void;

type GetManager = unsafe extern "C" fn() -> *mut c_void;
type CreateSession = unsafe extern "C" fn(*mut c_void, *const i32, usize, i64) -> *mut c_void;
type ReportActual = unsafe extern "C" fn(*mut c_void, i64) -> i32;
type UpdateTarget = unsafe extern "C" fn(*mut c_void, i64) -> i32;

pub struct PerfHint {
    session: *mut c_void,
    report: ReportActual,
    update: UpdateTarget,
    target_ns: i64,
}

impl PerfHint {
    /// A session for the calling thread with a frame budget of `target_ns`
    pub fn new(target_ns: i64) -> Option<Self> {
        unsafe {
            let lib = libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW);
            if lib.is_null() {
                return None;
            }
            let sym = |name: &std::ffi::CStr| {
                let p = libc::dlsym(lib, name.as_ptr());
                (!p.is_null()).then_some(p)
            };
            let get: GetManager = std::mem::transmute(sym(c"APerformanceHint_getManager")?);
            let create: CreateSession = std::mem::transmute(sym(c"APerformanceHint_createSession")?);
            let report: ReportActual = std::mem::transmute(sym(c"APerformanceHint_reportActualWorkDuration")?);
            let update: UpdateTarget = std::mem::transmute(sym(c"APerformanceHint_updateTargetWorkDuration")?);
            let mgr = get();
            if mgr.is_null() {
                return None;
            }
            let tid = libc::gettid();
            let session = create(mgr, &tid, 1, target_ns);
            if session.is_null() {
                return None;
            }
            Some(Self { session, report, update, target_ns })
        }
    }

    /// How long this frame's work took
    pub fn report(&self, actual_ns: i64) {
        if actual_ns > 0 {
            unsafe {
                (self.report)(self.session, actual_ns);
            }
        }
    }

    /// A new frame budget (the display's refresh changed); not called yet: the budget is fixed
    #[allow(dead_code)]
    pub fn set_target(&mut self, target_ns: i64) {
        if target_ns > 0 && target_ns != self.target_ns {
            self.target_ns = target_ns;
            unsafe {
                (self.update)(self.session, target_ns);
            }
        }
    }
}

/// `ANativeWindow_setFrameRate` (API 30): our window asks for `fps` (0 = no preference). While
/// something moves, the panel then stays at its top rate instead of Android switching it
/// 144 / 60 Hz under a gesture (each switch cost a frame)
pub fn set_window_frame_rate(window: *mut c_void, fps: f32) -> bool {
    type SetFrameRate = unsafe extern "C" fn(*mut c_void, f32, i8) -> i32;
    static F: once_cell::sync::Lazy<Option<SetFrameRate>> = once_cell::sync::Lazy::new(|| unsafe {
        let lib = libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW);
        if lib.is_null() {
            return None;
        }
        let p = libc::dlsym(lib, c"ANativeWindow_setFrameRate".as_ptr());
        (!p.is_null()).then(|| std::mem::transmute::<*mut c_void, SetFrameRate>(p))
    });
    match *F {
        // compatibility 0 = DEFAULT
        Some(f) if !window.is_null() => unsafe { f(window, fps, 0) == 0 },
        _ => false,
    }
}
