//! Android Hardware, Settings, Telephony & Window Manager Bridge (Unix Domain Socket IPC)
//!
//! Exposes Android hardware state/controls, full system settings, non-destructive
//! telephony/SMS/notifications, display cutout geometry, AND compositor window management
//! over a newline-delimited JSON Unix socket at
//! `/data/user_de/0/dev.enzim.mobile/files/shared/android-bridge.sock`
//! (visible inside the Linux chroot at `/androidcache/android-bridge.sock`).

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use jni::JNIEnv;
use jni::objects::{GlobalRef, JClass, JString, JValue};
use jni::sys::{jboolean, jint};
use once_cell::sync::OnceCell;

use crate::battery;
use crate::system_services::{airplane, bluetooth, brightness, flashlight, rotation, wifi};

mod android_settings;
mod client;
mod demo;
mod fingerprint;
mod jni_exports;
mod jni_glue;
mod protocol;
pub(crate) mod statusbar;
mod system_settings;
mod telephony;
mod wifi_info;
pub(crate) use android_settings::*;
pub(crate) use client::*;
pub(crate) use jni_glue::*;
pub use protocol::*;
pub(crate) use telephony::*;
pub(crate) use wifi_info::*;

pub const BRIDGE_SOCKET_PATH: &str = "/data/user_de/0/dev.enzim.mobile/files/shared/android-bridge.sock";

/// Cached safe top cutout inset in logical dp at the scale in use (0 if none)
static CUTOUT_TOP_DP: AtomicI32 = AtomicI32::new(0);
/// Android's DisplayCutout in panel pixels, as it reported it: safe top inset, then the camera's
/// rect (left, top, right, bottom; zeros: none)
static CUTOUT_PX: std::sync::Mutex<[i32; 5]> = std::sync::Mutex::new([0; 5]);

/// Android's cutout in dp at the scale in use (display_scale.rs), to the compositor and the shell:
/// when Android reports it and again whenever the scale changes
pub fn apply_cutout() {
    let [safe_top_px, left_px, top_px, right_px, bottom_px] = CUTOUT_PX.lock().map(|c| *c).unwrap_or([0; 5]);
    let scale = crate::display_scale::scale().max(1);
    let safe_top_dp = (safe_top_px + scale - 1) / scale;
    let rect_dp = [
        left_px / scale,
        top_px / scale,
        (right_px + scale - 1) / scale,
        (bottom_px + scale - 1) / scale,
    ];
    log::info!("DisplayCutout at {scale}×: safe_top={safe_top_dp} dp rect={rect_dp:?}");
    CUTOUT_TOP_DP.store(safe_top_dp, Ordering::Relaxed);
    let _ = wm_send(WmCommand::Relayout);
    if let (Some(state), Some(clients)) = (BRIDGE_STATE.get(), BRIDGE_CLIENTS.get()) {
        if let Ok(mut st) = state.lock() {
            if st.cutout_top != safe_top_dp || st.cutout_rect != rect_dp {
                st.cutout_top = safe_top_dp;
                st.cutout_rect = rect_dp;
                broadcast_state(&st, clients);
            }
        }
    }
}
/// True while Android screen is OFF -> pauses compositor render loop & background dumpsys polling!
static SCREEN_ASLEEP: AtomicBool = AtomicBool::new(false);
/// EnzInCallService reports a call: its state is the truth, the telephony poll mustn't overwrite it
/// (a withheld number left `call_number` empty, which let the poll's "offhook" through)
static INCALL_LIVE: AtomicBool = AtomicBool::new(false);
// Coalesce bursts of JNI updates. A queued signal survives a race with the drain.
static POLL_WAKE: std::sync::OnceLock<std::sync::mpsc::SyncSender<()>> = std::sync::OnceLock::new();

pub(crate) fn wake_poll() {
    if let Some(tx) = POLL_WAKE.get() {
        let _ = tx.try_send(());
    }
}

/// Set on screen wake to trigger an immediate state refresh
static FORCE_REFRESH: AtomicBool = AtomicBool::new(false);
/// True once event-driven EnzNotificationListener is delivering live notifications (skips dumpsys!)
static LIVE_NOTIF_LISTENER: AtomicBool = AtomicBool::new(false);
/// Android settings arrive event-driven from AndroidSettingsMonitor (no su/settings polling)
static LIVE_SETTINGS: AtomicBool = AtomicBool::new(false);

pub fn is_screen_asleep() -> bool {
    SCREEN_ASLEEP.load(Ordering::Relaxed)
}

/// When the screen went off
static ASLEEP_AT: Mutex<Option<std::time::Instant>> = Mutex::new(None);
/// Compositing keeps going this long after screen off: the shell answers `screen_locked` by
/// drawing its lock screen, and that frame must reach the display before rendering pauses,
/// otherwise the next wake shows the stale Home / app frame until the lock screen catches up
const SLEEP_GRACE: std::time::Duration = std::time::Duration::from_millis(800);

/// Set at screen off, cleared when the shell reports its lock screen drawn: until then the
/// compositor shows black, so a quick off/on never flashes the Home / app frame from before
static LOCK_VEIL: AtomicBool = AtomicBool::new(false);
/// A shell (re)subscribed: send it the current light/dark of the app's bar edges again (it's only
/// sent on change, and a restarted shell would otherwise keep the wallpaper's ink over an app)
pub static RESEND_EDGE_TINT: AtomicBool = AtomicBool::new(false);

/// Black instead of the scene: the shell's lock screen isn't drawn yet. Gives up 600 ms after
/// a wake (a shell that never answers must not leave the screen black)
pub fn lock_veil() -> bool {
    if !LOCK_VEIL.load(Ordering::Relaxed) {
        return false;
    }
    if !is_screen_asleep() {
        let since_wake = WOKE_AT.lock().ok().and_then(|t| *t).map(|t| t.elapsed());
        if since_wake.is_none_or(|d| d >= std::time::Duration::from_millis(600)) {
            LOCK_VEIL.store(false, Ordering::Relaxed);
            return false;
        }
    }
    true
}

/// Screen on / off iris (black closing in from the edges at power-off, the picture opening from
/// the middle at wake)
#[derive(Clone, Copy)]
enum Iris {
    Open,
    /// Power key went down: closing (`down`, and when the key came back up)
    Closing { down: std::time::Instant, up: Option<std::time::Instant> },
    /// Screen went off: black until awake and the shell's lock screen is drawn, then open
    OpenPending,
    Opening(std::time::Instant),
}
static IRIS: Mutex<Iris> = Mutex::new(Iris::Open);
/// Settings → Lock Screen: Screen Off Animation (experimental, off by default) / Screen On Animation
static IRIS_OFF_ON: AtomicBool = AtomicBool::new(false);
static IRIS_ON_ON: AtomicBool = AtomicBool::new(true);
/// The power-key watcher is running (started the first time the off animation is enabled)
static POWER_WATCHER: AtomicBool = AtomicBool::new(false);
/// Short and front-loaded: Android freezes the panel into a screenshot for its own fade the
/// moment the key comes up (~80–150 ms), so the close must be nearly done by then
const IRIS_CLOSE: std::time::Duration = std::time::Duration::from_millis(180);
const IRIS_OPEN: std::time::Duration = std::time::Duration::from_millis(300);

/// The iris needs frames (animating, or waiting to open)
pub fn iris_active() -> bool {
    IRIS.lock().is_ok_and(|i| !matches!(*i, Iris::Open))
}

/// The iris for the next frame: (openness 0 = black … 1 = clear, still animating)
pub fn iris_value() -> (f32, bool) {
    let Ok(mut iris) = IRIS.lock() else { return (1.0, false) };
    let now = std::time::Instant::now();
    match *iris {
        Iris::Open => (1.0, false),
        Iris::OpenPending => {
            if is_screen_asleep() || lock_veil() {
                (0.0, false)
            } else if !IRIS_ON_ON.load(Ordering::Relaxed) {
                *iris = Iris::Open;
                (1.0, false)
            } else {
                *iris = Iris::Opening(now);
                (0.0, true)
            }
        }
        Iris::Opening(t) => {
            let p = (t.elapsed().as_secs_f32() / IRIS_OPEN.as_secs_f32()).min(1.0);
            if p >= 1.0 {
                *iris = Iris::Open;
                return (1.0, false);
            }
            // ease-out: most of the picture is there quickly
            (1.0 - (1.0 - p).powi(3), true)
        }
        Iris::Closing { down, up } => {
            // No screen off after all (long press → power menu, a key chord, a wake gesture):
            // open again
            let held = up.map_or(down.elapsed(), |u| u.duration_since(down));
            let stale = up.is_some_and(|u| u.elapsed() > std::time::Duration::from_millis(700));
            if held > std::time::Duration::from_millis(450) || stale {
                *iris = Iris::Opening(now);
                return (0.0, true);
            }
            let p = (down.elapsed().as_secs_f32() / IRIS_CLOSE.as_secs_f32()).min(1.0);
            // ease-out: ~90 % closed after 80 ms, so the frame Android freezes is nearly black
            ((1.0 - p).powi(3), true)
        }
    }
}

/// Root watcher on the power key's input device (read-only, never grabbed: Android still gets
/// every key). Power down while the screen is on starts the closing iris, so it is on screen
/// before Android takes over the panel for its screen-off fade.
pub fn spawn_power_key_watcher() {
    if POWER_WATCHER.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        // The PMIC power-on key ("qpnp_pon" on Qualcomm) or gpio-keys / a "power" device. An
        // earlier copy (app restarted) would only exit at its next key press: end it first.
        let script = r#"for p in $(pidof getevent); do grep -q 'enzpower' /proc/$p/environ 2>/dev/null && kill $p; done
for e in /sys/class/input/event*; do
  case "$(cat $e/device/name 2>/dev/null)" in
    *pon*|*power*|*Power*) ENZ=enzpower exec getevent -q /dev/input/${e##*/};;
  esac
done"#;
        let mut backoff = 2u64;
        loop {
            let child = Command::new("su")
                .arg("-c")
                .arg(script)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn();
            let Ok(mut child) = child else { return };
            if let Some(out) = child.stdout.take() {
                use std::io::BufRead;
                for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                    let f: Vec<&str> = line.split_whitespace().collect();
                    let [.., ty, code, val] = f.as_slice() else { continue };
                    if *ty != "0001" {
                        continue;
                    }
                    let down = u32::from_str_radix(val, 16).unwrap_or(0) != 0;
                    let Ok(mut iris) = IRIS.lock() else { continue };
                    match (*code, down) {
                        // KEY_POWER
                        ("0074", true) if !is_screen_asleep() && IRIS_OFF_ON.load(Ordering::Relaxed) => {
                            *iris = Iris::Closing { down: std::time::Instant::now(), up: None };
                            wake_main();
                        }
                        ("0074", false) => {
                            if let Iris::Closing { down, up: None } = *iris {
                                *iris = Iris::Closing { down, up: Some(std::time::Instant::now()) };
                            }
                        }
                        // Volume with power: the screenshot chord, not a screen off
                        ("0072" | "0073", true) => {
                            if matches!(*iris, Iris::Closing { .. }) {
                                *iris = Iris::Open;
                                wake_main();
                            }
                        }
                        _ => {}
                    }
                }
            }
            let _ = child.wait();
            // No power device found / su refused: try a few more times, then give up
            std::thread::sleep(std::time::Duration::from_secs(backoff));
            backoff *= 2;
            if backoff > 64 {
                log::warn!("Power key watcher stopped");
                POWER_WATCHER.store(false, Ordering::Relaxed);
                return;
            }
        }
    });
}

/// Asleep and past the grace period: rendering and frame callbacks can stop
/// A call rings or is live (the InCallService's state, or a simulated call)
pub fn call_live() -> bool {
    INCALL_LIVE.load(Ordering::Relaxed)
        || BRIDGE_STATE
            .get()
            .and_then(|s| s.lock().ok().map(|st| st.call_state == "ringing" || st.call_state == "active"))
            .unwrap_or(false)
}

pub fn render_paused() -> bool {
    is_screen_asleep()
        && ASLEEP_AT
            .lock()
            .ok()
            .and_then(|t| *t)
            .is_none_or(|t| t.elapsed() >= SLEEP_GRACE)
}

/// After a pull from the top edge: Android's transient (empty) status bar goes at once
/// (CompositorActivity.dropTransientBars), instead of holding the top edge's touches for ~2 s
pub fn drop_transient_bars() -> Result<(), String> {
    call_activity_static_void("dropTransientBars")
}

pub fn cutout_top_dp() -> i32 {
    CUTOUT_TOP_DP.load(Ordering::Relaxed)
}


static WM_CMD_CHANNEL: OnceCell<(Sender<WmCommand>, Mutex<Receiver<WmCommand>>)> = OnceCell::new();
pub(crate) static BRIDGE_STATE: OnceCell<Arc<Mutex<HardwareState>>> = OnceCell::new();
static BRIDGE_CLIENTS: OnceCell<Arc<Mutex<Vec<BridgeClient>>>> = OnceCell::new();
static ACTIVITY_JVM: OnceCell<jni::JavaVM> = OnceCell::new();
static ACTIVITY_CLASS: OnceCell<GlobalRef> = OnceCell::new();

fn wm_channel() -> &'static (Sender<WmCommand>, Mutex<Receiver<WmCommand>>) {
    WM_CMD_CHANNEL.get_or_init(|| {
        let (tx, rx) = unbounded();
        (tx, Mutex::new(rx))
    })
}

/// The running compositor loop's waker (None between loops: an activity restarted keeps the process,
/// and waking a finished loop's looper aborts the app)
static MAIN_WAKER: Mutex<Option<android_activity::AndroidAppWaker>> = Mutex::new(None);

/// Register the main-loop waker so bridge threads can wake the event-driven compositor loop.
pub fn set_main_waker(w: android_activity::AndroidAppWaker) {
    if let Ok(mut g) = MAIN_WAKER.lock() {
        *g = Some(w);
    }
}

/// The compositor loop ended: nothing to wake until the next one starts
pub fn clear_main_waker() {
    if let Ok(mut g) = MAIN_WAKER.lock() {
        *g = None;
    }
}

/// A compositor loop is running (its waker is registered)
pub fn main_running() -> bool {
    MAIN_WAKER.lock().map(|g| g.is_some()).unwrap_or(false)
}

pub fn wake_main() {
    if let Ok(g) = MAIN_WAKER.lock() {
        if let Some(w) = g.as_ref() {
            w.wake();
        }
    }
}

pub(crate) fn wm_send(cmd: WmCommand) -> Result<(), crossbeam_channel::SendError<WmCommand>> {
    let r = wm_channel().0.send(cmd);
    wake_main();
    r
}

/// Drain all pending window-manager commands sent by the Linux phone shell.
pub fn pop_wm_commands() -> Vec<WmCommand> {
    let mut cmds = Vec::new();
    if let Ok(rx) = wm_channel().1.try_lock() {
        while let Ok(cmd) = rx.try_recv() {
            cmds.push(cmd);
        }
    }
    cmds
}

/// Broadcast a compositor-detected edge gesture or event to all connected shell clients.
pub fn send_gesture(gesture: &str) {
    let Some(clients) = BRIDGE_CLIENTS.get() else {
        return;
    };
    let msg = format!("{{\"type\":\"gesture\",\"gesture\":\"{}\"}}\n", gesture);
    broadcast(clients, msg.as_bytes());
    if gesture == "sms_received" {
        broadcast_phone_event(clients, b"{\"type\":\"phone_event\",\"event\":\"messages_changed\"}\n");
    }
}

/// The focused text field for the on-screen keyboard (suggestions, capitals): the text around the
/// cursor, trimmed, and never a password / PIN / sensitive field's text
pub fn send_text_context(ctx: &smithay::wayland::text_input::TextFieldContext) {
    let Some(clients) = BRIDGE_CLIENTS.get() else {
        return;
    };
    let sensitive = matches!(ctx.purpose, 8 | 9) || ctx.hint & (0x80 | 0x40) != 0;
    let (mut before, mut after, mut selection, mut has_text) = (String::new(), String::new(), false, false);
    if let (false, Some((text, cursor, anchor))) = (sensitive, ctx.surrounding.as_ref()) {
        let floor = |mut at: usize| {
            at = at.min(text.len());
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            at
        };
        let cur = floor(*cursor as usize);
        let start = floor(cur.saturating_sub(240));
        let end = floor(cur + 80);
        before = text[start..cur].to_owned();
        after = text[cur..end].to_owned();
        selection = anchor != cursor;
        has_text = true;
    }
    let msg = serde_json::json!({
        "type": "text_context",
        "active": ctx.active,
        "before": before,
        "after": after,
        "selection": selection,
        "has_text": has_text,
        "purpose": ctx.purpose,
        "hint": ctx.hint,
    });
    let mut line = msg.to_string();
    line.push('\n');
    broadcast(clients, line.as_bytes());
}

/// Text just copied (any app, Linux or Android): the keyboard offers it for pasting a little while.
/// Only text short enough to be sent whole (a chip must never paste part of a copy).
pub fn send_clipboard(text: &[u8]) {
    const MAX: usize = 4096;
    let Some(clients) = BRIDGE_CLIENTS.get() else {
        return;
    };
    let Ok(text) = std::str::from_utf8(text) else {
        return;
    };
    if text.trim().is_empty() || text.len() > MAX {
        return;
    }
    let mut line = serde_json::json!({ "type": "clipboard", "text": text }).to_string();
    line.push('\n');
    broadcast(clients, line.as_bytes());
}

/// Update the open Linux app window list and broadcast to connected shell clients if changed.
pub fn update_windows(windows: Vec<WindowInfo>) {
    let Some(state) = BRIDGE_STATE.get() else {
        return;
    };
    let Some(clients) = BRIDGE_CLIENTS.get() else {
        return;
    };
    if let Ok(mut st) = state.lock() {
        if st.windows != windows {
            st.windows = windows;
            broadcast_state(&st, clients);
        }
    }
}

/// The last touch-down: (x as a fraction of the width, y in logical px, when)
static LAST_DOWN: Mutex<Option<(f64, f64, std::time::Instant)>> = Mutex::new(None);

pub fn note_touch_down(x_frac: f64, y: f64) {
    if let Ok(mut d) = LAST_DOWN.lock() {
        *d = Some((x_frac, y, std::time::Instant::now()));
    }
}

/// When the screen last turned on (see `onTopEdgePull`)
static WOKE_AT: Mutex<Option<std::time::Instant>> = Mutex::new(None);

// Network type families (TelephonyManager NETWORK_TYPE_BITMASK_*, bit = type - 1)
const NT_NR: u64 = 1 << 19;
const NT_LTE: u64 = (1 << 12) | (1 << 18);
const NT_3G: u64 = (1 << 2) | (1 << 7) | (1 << 8) | (1 << 9) | (1 << 14) | (1 << 16)
    | (1 << 3) | (1 << 4) | (1 << 5) | (1 << 6) | (1 << 11) | (1 << 13);
// GSM, GPRS, EDGE (not iDEN: Android's own default leaves it out)
const NT_2G: u64 = (1 << 15) | (1 << 0) | (1 << 1);

/// New set of camera / mic / location users → shell
pub fn set_privacy(list: Vec<PrivacyUse>) {
    if let (Some(state), Some(clients)) = (BRIDGE_STATE.get(), BRIDGE_CLIENTS.get()) {
        if let Ok(mut st) = state.lock() {
            if st.privacy != list {
                st.privacy = list;
                broadcast_state(&st, clients);
            }
        }
    }
}

/// Live backdrop blur strength for shell glass panels (f32 bits), set by enzimos-mobile's
/// material setting (0 = Solid: no blur)
static GLASS_BLUR_BITS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3f80_0000);

/// Accessibility: Reduce Motion (no zooms / flights, fades instead)
pub static REDUCE_MOTION: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The App Library list is scrolled to its very top (only then does a pull down close it)
pub static DRAWER_AT_TOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// The nav bar keeps its own strip (3-button navigation); with gestures apps reach the bottom
pub static NAV_RESERVED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn nav_reserved() -> bool {
    NAV_RESERVED.load(Ordering::Relaxed)
}

pub fn drawer_at_top() -> bool {
    DRAWER_AT_TOP.load(Ordering::Relaxed)
}

pub fn reduce_motion() -> bool {
    REDUCE_MOTION.load(Ordering::Relaxed)
}

pub fn glass_blur() -> f32 {
    f32::from_bits(GLASS_BLUR_BITS.load(Ordering::Relaxed))
}

/// Panel glass lens (refraction 0..2, edge width dp, dispersion 0..0.5, whole-surface depth dp),
/// set with SetGlass
static GLASS_LENS: std::sync::Mutex<(f32, f32, f32, f32)> = std::sync::Mutex::new((0.0, 0.0, 0.0, 0.0));

pub fn glass_lens() -> (f32, f32, f32, f32) {
    GLASS_LENS.lock().map(|g| *g).unwrap_or((0.0, 0.0, 0.0, 0.0))
}

/// Android app surfaces with a new frame queued, a bit per slot (VdBridge's frame listener)
pub static VD_FRAME: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// JNI callback from CompositorActivity when physical Volume Up/Down key is pressed
/// Short haptic tick from compositor gestures (Vibrator via JNI, off the render thread)
pub fn haptic(ms: i32) {
    std::thread::spawn(move || {
        let _ = call_activity_static_int("triggerHaptic", ms.clamp(5, 80));
    });
}

/// A screenshot is wanted: the next frame drawn is read back (see `renderer.rs`) and written
/// to `SCREENSHOT_PATH`, then `screenshot_ready` is broadcast for the shell to save it.
pub static SCREENSHOT_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// The last screenshot, raw: width and height (u32 LE), then RGBA rows top to bottom
/// (`/androidcache/screenshot.rgba` inside the chroot).
pub const SCREENSHOT_PATH: &str = "/data/user_de/0/dev.enzim.mobile/files/shared/screenshot.rgba";

pub fn request_screenshot() {
    SCREENSHOT_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
    // any WM command wakes the loop and forces a redraw
    let _ = wm_send(WmCommand::Screenshot);
}

/// Hardware volume key: step the media volume, show the shell's volume HUD
/// A volume key: one step of the stream it belongs to now (CompositorActivity.volumeKey: the call,
/// the media playing, else the ringer; a ringing phone goes quiet), shown on the HUD
pub fn volume_key(delta_percent: i32) {
    // (off the key dispatch: AudioManager can take a moment)
    std::thread::spawn(move || {
        let method = if delta_percent > 0 { "volumeKeyUp" } else { "volumeKeyDown" };
        let Ok(res) = call_activity_static_string(method) else { return };
        let Some((stream, pct)) = res.split_once(':') else { return };
        let pct: i32 = pct.parse().unwrap_or(0);
        if let (Some(state), Some(clients)) = (BRIDGE_STATE.get(), BRIDGE_CLIENTS.get()) {
            if let Ok(mut st) = state.lock() {
                match stream {
                    "media" => st.media_volume = pct,
                    "ring" => st.ring_volume = pct,
                    "call" => st.call_volume = pct,
                    _ => {}
                }
                st.volume_stream = stream.to_owned();
                broadcast_state(&st, clients);
            }
        }
        if stream != "silenced" {
            send_gesture("volume_hud");
        }
    });
}


fn broadcast_state(st: &HardwareState, clients: &Arc<Mutex<Vec<BridgeClient>>>) {
    if let Ok(mut json) = serde_json::to_string(st) {
        json.push('\n');
        broadcast(clients, json.as_bytes());
    }
    broadcast_phone_state(st, clients);
}

/// App Link's server (a root `app_process` of our APK, like VdHelper) started or stopped, off the
/// bridge thread; the Wi-Fi multicast lock lets the PC's discovery broadcasts reach it
fn set_app_link(enabled: bool, reset: bool) {
    std::thread::spawn(move || {
        const CLASS: &str = "dev.enzim.mobile.AppStream";
        // (a bracket pattern: matches the server, not the shell running this very command)
        const PAT: &str = "[d]ev.enzim.mobile.AppStream";
        if reset || !enabled {
            let _ = run_su(&format!("pkill -f '{PAT}'"));
        }
        if reset {
            let _ = run_su("rm -f /data/user_de/0/dev.enzim.mobile/files/shared/applink.token");
        }
        let _ = call_activity_static_bool("setAppLinkMulticast", enabled);
        if enabled {
            let Some(apk) = apk_path() else {
                log::warn!("App Link: no APK path");
                return;
            };
            // already running? (an `app_process … AppStream` line; a pgrep pattern also matched
            // the very `su -c` starting it, which names the class too)
            let running = run_su("ps -A -o ARGS")
                .map(|out| out.lines().any(|l| l.trim_start().starts_with("app_process") && l.contains(CLASS)))
                .unwrap_or(false);
            if running {
                log::info!("App Link: already running");
                return;
            }
            let r = run_su(&format!(
                "CLASSPATH={apk} nohup app_process /system/bin {CLASS} > /data/local/tmp/applink.log 2>&1 &"
            ));
            log::info!("App Link on: {:?}", r.map(|_| ()));
        } else {
            log::info!("App Link off");
        }
    });
}

/// An Android system property ("" if unset)
fn system_property(name: &str) -> String {
    let Ok(name) = std::ffi::CString::new(name) else { return String::new() };
    let mut buf = [0u8; 92]; // PROP_VALUE_MAX
    let len = unsafe { libc::__system_property_get(name.as_ptr(), buf.as_mut_ptr().cast()) };
    String::from_utf8_lossy(&buf[..len.clamp(0, 92) as usize]).trim().to_owned()
}

fn run_su(cmd: &str) -> Result<String, String> {
    crate::su::output(cmd).ok_or_else(|| "su exec failed".to_owned())
}

/// Start the hardware bridge Unix socket server and state broadcaster in background threads.
pub fn start() {
    let state = BRIDGE_STATE
        .get_or_init(|| Arc::new(Mutex::new(HardwareState::default())))
        .clone();
    let clients = BRIDGE_CLIENTS
        .get_or_init(|| Arc::new(Mutex::new(Vec::<BridgeClient>::new())))
        .clone();

    // Seed static device info once
    {
        let st_init = state.clone();
        let cl_init = clients.clone();
        std::thread::Builder::new()
            .name("hw-bridge-init".into())
            .spawn(move || {
                // (read directly: any app may, and a su call this early can fail, leaving them unset)
                let model = system_property("ro.product.model");
                let ver = system_property("ro.build.version.release");
                if let Ok(mut st) = st_init.lock() {
                    if !model.is_empty() {
                        st.device_model = model;
                    }
                    if !ver.is_empty() {
                        st.android_version = ver;
                    }
                    poll_android_settings(&mut st);
                    broadcast_state(&st, &cl_init);
                }
            })
            .ok();
    }

    // Thread 1: Drain JNI system service channels & poll battery/Android settings
    let state_poll = state.clone();
    let clients_poll = clients.clone();
    std::thread::Builder::new()
        .name("hw-bridge-poll".into())
        .spawn(move || {
            let (tx, wake) = std::sync::mpsc::sync_channel(1);
            let _ = POLL_WAKE.set(tx);
            let mut last_battery_check = Instant::now();
            let mut last_extras_check = Instant::now();
            let mut last_time_check = Instant::now() - Duration::from_secs(60);
            loop {
                let mut changed = false;

                if let Ok(mut st) = state_poll.lock() {
                    if let Ok(rx) = wifi::get_receiver().try_lock() {
                        while let Ok(u) = rx.try_recv() {
                            st.wifi_enabled = u.status.enabled;
                            st.wifi_connected = u.status.connected;
                            st.wifi_ssid = u.status.ssid;
                            st.wifi_rssi = u.status.rssi;
                            changed = true;
                        }
                    }
                    if let Ok(rx) = bluetooth::get_receiver().try_lock() {
                        while let Ok(u) = rx.try_recv() {
                            st.bluetooth_enabled = u.status.enabled;
                            st.bluetooth_connected = u.status.connected;
                            st.bluetooth_device = u.status.device_name;
                            changed = true;
                        }
                    }
                    if let Ok(rx) = flashlight::get_receiver().try_lock() {
                        while let Ok(u) = rx.try_recv() {
                            st.flashlight_on = u.status.enabled;
                            st.flashlight_available = u.status.available;
                            changed = true;
                        }
                    }
                    if let Ok(rx) = rotation::get_receiver().try_lock() {
                        while let Ok(u) = rx.try_recv() {
                            st.auto_rotate = u.status.auto_rotate;
                            changed = true;
                        }
                    }
                    if let Ok(rx) = airplane::get_receiver().try_lock() {
                        while let Ok(u) = rx.try_recv() {
                            st.airplane_mode = u.status.enabled;
                            changed = true;
                        }
                    }
                    if let Ok(rx) = brightness::get_receiver().try_lock() {
                        while let Ok(u) = rx.try_recv() {
                            st.brightness = u.status.level;
                            st.auto_brightness = u.status.auto;
                            changed = true;
                        }
                    }
                    if last_battery_check.elapsed() >= Duration::from_secs(12) {
                        last_battery_check = Instant::now();
                        let bat = battery::read_battery_status();
                        if st.battery_level != bat.level || st.battery_charging != bat.charging {
                            st.battery_level = bat.level;
                            st.battery_charging = bat.charging;
                            changed = true;
                        }
                    }
                    if last_time_check.elapsed() >= Duration::from_secs(30) {
                        last_time_check = Instant::now();
                        if poll_time_info(&mut st) {
                            changed = true;
                        }
                    }
                    if changed {
                        broadcast_state(&st, &clients_poll);
                    }
                }

                // Pause background dumpsys/su polling completely while screen is asleep!
                if is_screen_asleep() {
                    let _ = wake.recv_timeout(Duration::from_secs(30));
                    continue;
                }

                // Poll non-destructive Android settings, notifications & call state every 6s (or on wake)
                let force = FORCE_REFRESH.swap(false, Ordering::Relaxed);
                // With the event-driven settings + notification feeds live, the su/dumpsys
                // fallback only runs every 60s (call-state safety net) instead of every 6s.
                let live = LIVE_SETTINGS.load(Ordering::Relaxed)
                    && LIVE_NOTIF_LISTENER.load(Ordering::Relaxed);
                let interval = if live { 60 } else { 6 };
                if force || last_extras_check.elapsed() >= Duration::from_secs(interval) {
                    last_extras_check = Instant::now();
                    let mut snapshot = state_poll.lock().map(|s| s.clone()).ok();
                    if let Some(ref mut snap) = snapshot {
                        let prev = snap.clone();
                        poll_android_settings(snap);
                        if *snap != prev {
                            if let Ok(mut st) = state_poll.lock() {
                                st.media_volume = snap.media_volume;
                                st.ring_volume = snap.ring_volume;
                                st.alarm_volume = snap.alarm_volume;
                                st.notification_volume = snap.notification_volume;
                                st.call_volume = snap.call_volume;
                                st.ringer_mode = snap.ringer_mode.clone();
                                st.dnd_enabled = snap.dnd_enabled;
                                st.mobile_data_enabled = snap.mobile_data_enabled;
                                st.screen_timeout_sec = snap.screen_timeout_sec;
                                // Preserve active simulated/InCallService call state if non-idle
                                if st.call_number.is_empty() && !INCALL_LIVE.load(Ordering::Relaxed) {
                                    st.call_state = snap.call_state.clone();
                                }
                                st.notifications = snap.notifications.clone();
                                broadcast_state(&st, &clients_poll);
                            }
                        }
                    }
                }

                let _ = wake.recv_timeout(Duration::from_secs(1));
            }
        })
        .expect("Failed to spawn hw-bridge-poll thread");

    // Thread 2: Accept Unix socket connections from Linux clients
    std::thread::Builder::new()
        .name("hw-bridge-accept".into())
        .spawn(move || {
            let _ = std::fs::remove_file(BRIDGE_SOCKET_PATH);
            let listener = match UnixListener::bind(BRIDGE_SOCKET_PATH) {
                Ok(l) => l,
                Err(e) => {
                    log::error!(
                        "Failed to bind hardware bridge socket at {}: {}",
                        BRIDGE_SOCKET_PATH,
                        e
                    );
                    return;
                }
            };
            let _ = std::fs::set_permissions(
                BRIDGE_SOCKET_PATH,
                std::fs::Permissions::from_mode(0o666),
            );
            log::info!("Hardware bridge listening on {}", BRIDGE_SOCKET_PATH);

            for stream_res in listener.incoming() {
                match stream_res {
                    Ok(stream) => {
                        // Only root (the shell and phoned) and this app itself may drive the bridge
                        // (Android settings, input injection, texts, calls, app installs). The
                        // chroot's ordinary users are refused: the apps' `enzimos` (uid 5900; their
                        // namespace hides the socket too, enzimos-app-launch) and the browser's
                        // `enzimweb` (docs/SECURITY.md).
                        let uid = peer_uid(&stream);
                        if !matches!(uid, Some(u) if u == 0 || u == unsafe { libc::getuid() }) {
                            log::warn!("Hardware bridge: refused a client with uid {uid:?}");
                            continue;
                        }
                        // Protocol v2: a connection only receives state/gesture broadcasts after
                        // `{"cmd":"subscribe"}`; command connections just get acks. A client
                        // that stops reading can never wedge the broadcaster (write timeout).
                        log::debug!("Hardware bridge client connected");
                        let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
                        let st_client = state.clone();
                        let cl_client = clients.clone();
                        std::thread::spawn(move || {
                            handle_client(stream, st_client, cl_client);
                        });
                    }
                    Err(e) => {
                        log::warn!("Hardware bridge accept error: {}", e);
                    }
                }
            }
        })
        .expect("Failed to spawn hw-bridge-accept thread");
}

/// A subscribed shell process. Broadcasts go through its own writer thread, so the compositor
/// never blocks on a client that stopped reading (a backgrounded or suspended app's event loop
/// doesn't drain its socket: a blocking write here froze the compositor mid-animation).
pub(crate) struct BridgeClient {
    tx: std::sync::mpsc::SyncSender<Arc<[u8]>>,
    stream: UnixStream,
    /// Subscribed to the "phone" topic only: the last line of each kind it was sent
    /// (call state, device state, notifications), so it gets only real changes
    phone: Option<Mutex<[String; 3]>>,
}

/// Messages a client may fall behind by before it is disconnected (it reconnects and
/// re-subscribes by itself, getting the full state again)
const CLIENT_QUEUE: usize = 512;

impl BridgeClient {
    fn new(stream: UnixStream) -> Option<Self> {
        let mut writer = stream.try_clone().ok()?;
        let (tx, rx) = std::sync::mpsc::sync_channel::<Arc<[u8]>>(CLIENT_QUEUE);
        std::thread::Builder::new()
            .name("bridge-writer".into())
            .spawn(move || {
                while let Ok(msg) = rx.recv() {
                    if writer.write_all(&msg).is_err() {
                        break;
                    }
                }
                let _ = writer.shutdown(std::net::Shutdown::Both);
            })
            .ok()?;
        Some(Self { tx, stream, phone: None })
    }

    /// Queue a message; false when the client is gone or hopelessly behind
    fn send(&self, msg: &Arc<[u8]>) -> bool {
        match self.tx.try_send(msg.clone()) {
            Ok(()) => true,
            Err(std::sync::mpsc::TrySendError::Full(_)) => {
                log::warn!("Hardware bridge: client stopped reading, disconnecting it");
                // also unblocks the writer thread if it is stuck in write()
                let _ = self.stream.shutdown(std::net::Shutdown::Both);
                false
            }
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => false,
        }
    }
}

/// To every full subscriber (shell, apps); "phone" topic clients don't get these
fn broadcast(clients: &Arc<Mutex<Vec<BridgeClient>>>, bytes: &[u8]) {
    let msg: Arc<[u8]> = Arc::from(bytes);
    if let Ok(mut list) = clients.lock() {
        list.retain(|c| c.phone.is_some() || c.send(&msg));
    }
}

/// WRITE_SETTINGS has been granted to us this run (Settings → Sound)
static SOUND_WRITE_GRANTED: AtomicBool = AtomicBool::new(false);

/// The notification volume has been unlinked from the ring volume this run
static NOTIF_UNLINKED: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
mod wifi_parse_tests {
    use super::*;
    #[test]
    fn parses_scan_rows() {
        let out = "  aa:bb:cc:dd:ee:01       5200    -86(0:-96/1:-86)   >1000.0                                      [WPA2-PSK-CCMP][ESS]\n  aa:bb:cc:dd:ee:02       5200    -91(0:-95/1:-94)   >1000.0    Home w                            [WPA2-PSK-CCMP][RSN-PSK-CCMP][ESS]\n  aa:bb:cc:dd:ee:03       2462    -60(0:-90/1:-88)   12.0    Home w                            [WPA2-PSK-CCMP][ESS]\n  aa:bb:cc:dd:ee:04       2462    -70   3.0    Cafe                            [ESS]\n";
        let r = parse_wifi_scan(out);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].ssid, "Home w");
        assert_eq!(r[0].rssi, -60);
        assert!(r[0].secured);
        assert_eq!(r[1].ssid, "Cafe");
        assert!(!r[1].secured);
    }
}
