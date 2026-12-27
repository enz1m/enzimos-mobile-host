//! Android Wayland Compositor — Main Entry Point
//!
//! Pure Smithay Wayland compositor rendering directly to Android's ANativeWindow
//! via EGL/OpenGL ES (zero CPU readback). Linux UI shells (e.g. enzUI) and apps
//! connect as Wayland clients over `/data/user_de/0/dev.enzim.mobile/files/shared/wayland-0`.

mod android_apps;
mod battery;
mod camera_stream;
mod clipboard;
mod compositor;
mod desktop;
mod display_scale;
mod forward;
mod forward_host;
mod forward_android;
mod su;

/// The folder shared with the Linux side (bind-mounted there as /androidcache)
pub const SHARED_DIR: &str = "/data/user_de/0/dev.enzim.mobile/files/shared";
mod perf_hint;
mod hardware_bridge;
mod input;
mod privacy;
mod renderer;
mod shell_style;
mod snapshot_store;
mod surface_manager;
mod system_services;
mod wayland_compositor;
mod android_input;
mod touchpad;
mod frame_probe;
mod shell_launch;

use std::time::Duration;

/// Desktop mode's frame interval (the monitor's 60 Hz)
const DESKTOP_FRAME: Duration = Duration::from_micros(16_400);

use android_activity::input::{Axis, InputEvent, KeyAction, Keycode, MotionAction, Source};
use android_activity::{AndroidApp, InputStatus, MainEvent, PollEvent};
use renderer::CompositorRenderer;
use wayland_compositor::WaylandCompositor;
use android_input::*;
use shell_launch::*;


#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("CompositorShell"),
    );

    log::info!("Starting pure Android Wayland Compositor (direct EGL/GLES)");
    // Java calls (UsbManager, the desktop card, …) work from the start, not only after Java's
    // first callback into us
    hardware_bridge::init_activity_jni(app.vm_as_ptr(), app.activity_as_ptr());

    // Set XKB_CONFIG_ROOT for keyboard layout from the Linux chroot
    std::env::set_var(
        "XKB_CONFIG_ROOT",
        "/data/local/tmp/chrootarch/usr/share/xkeyboard-config-2",
    );

    // The folder shared with the Linux side (its /androidcache): the bridge's, compositor's and
    // camera's sockets go there, so it's made first, by us (our SELinux label). Not the cache dir:
    // Android empties that when storage runs low
    if let Err(e) = std::fs::create_dir_all(SHARED_DIR) {
        log::warn!("Failed to create {SHARED_DIR}: {e}");
    }
    // the output scale: Android's density, or what Settings → Display picked (display_scale.rs)
    display_scale::init(app.config().density());

    // Initialize JNI callback channels and start Unix socket hardware bridge for Linux shell.
    // Once per process: Android recreates the activity in the same process (after a package update,
    // for one), and android_main runs again for the new one; these servers and watchers (and their
    // root helpers) are the process's, so a second start would leave duplicates running beside them
    static SERVICES: std::sync::Once = std::sync::Once::new();
    SERVICES.call_once(|| {
        system_services::init_all_channels();
        hardware_bridge::start();
        camera_stream::start();
    });

    let mut compositor = WaylandCompositor::new().expect("Failed to create Wayland compositor");

    // Auto-mount Arch chroot (idempotent) and launch enzimos-mobile on startup
    auto_launch_phone_shell();
    let mut renderer: Option<CompositorRenderer> = None;
    let mut running = true;
    let mut has_window = false;
    let mut screen_logical: (f64, f64) = (360.0, 800.0);
    let mut gesture_tracker = EdgeGestureTracker::default();
    // The panel's pixel size (desktop mode maps touches from it onto the monitor)
    let mut panel_px: (i32, i32) = (1080, 2400);
    // Desktop mode: the monitor the scene goes to (see desktop.rs)
    let mut desktop_on: Option<desktop::Monitor> = None;
    // desktop mode left for a call: its session still runs (not restarted when the call ends)
    let mut desktop_paused_for_call = false;
    // the Android app drew a frame the desktop hasn't been sent yet
    // (a bit per Android surface slot with a frame not yet sent to the desktop)
    let mut android_dirty = 0u32;
    // a monitor the phone drives itself: the window the renderer draws into (pointer, size) and
    // the last window change it has applied (desktop.rs)
    let mut monitor_attached: Option<(usize, i32, i32)> = None;
    let mut monitor_applied = 0u64;
    desktop::spawn_watcher();
    // Android's status bar (toasts…) while SystemUI is left out
    hardware_bridge::statusbar::spawn();

    // Event-driven loop: a watcher thread wakes ALooper when Wayland fds become readable,
    // the bridge wakes it for WM commands, and Android wakes it for input. We only render
    // when something changed or an animation is running (no more 120Hz idle redraws).
    hardware_bridge::set_main_waker(app.create_waker());
    let fd_ack = spawn_wayland_fd_watcher(compositor.poll_fds());
    // The render loop runs at Android's urgent-display priority (as HWUI's RenderThread and
    // SurfaceFlinger do): at normal priority background work took the CPU from it now and then
    // and a gesture frame missed its refresh
    let pri = unsafe { libc::setpriority(libc::PRIO_PROCESS, libc::gettid() as libc::id_t, -8) };
    log::info!(
        "Render loop priority: {}",
        if pri == 0 { "urgent display (-8)".to_owned() } else { format!("unchanged ({})", std::io::Error::last_os_error()) }
    );
    // ADPF: a 5 ms CPU budget per frame (leaves the GPU and the swap their share of a 144 Hz
    // refresh); the system keeps the loop on cores / clocks that make it
    let perf = perf_hint::PerfHint::new(5_000_000);
    log::info!("Performance hint session: {}", if perf.is_some() { "on" } else { "unavailable" });
    // Top refresh rate while anything moves (see perf_hint::set_window_frame_rate)
    let mut rate_boost = false;
    let mut last_busy = std::time::Instant::now();
    let mut last_callbacks = std::time::Instant::now();
    let mut last_render = std::time::Instant::now();
    // when the last frame began (desktop mode paces frame starts, not ends)
    let mut frame_started = std::time::Instant::now();
    let mut import_retries: u32 = 0;
    // Our window is non-focusable while an Android app is on screen
    let mut android_focus_off = false;

    while running {
        // desktop mode with the panel off since this compositor started: no window has come yet,
        // so render without one (the panel's surface attaches when it turns on)
        if renderer.is_none() && desktop::pending() {
            match CompositorRenderer::new(std::ptr::null_mut(), panel_px.0, panel_px.1, display_scale::scale() as f64) {
                Ok(mut r) => {
                    log::info!("Desktop: renderer without a panel window");
                    restore_snapshots(&mut r, &mut compositor);
                    renderer = Some(r);
                }
                Err(e) => log::error!("Desktop: no renderer: {e}"),
            }
        }
        // a call takes the panel back from desktop mode while it lasts
        desktop::set_call_paused(hardware_bridge::call_live());
        // Settings → Display picked another scale: the panel is laid out again at it (under
        // desktop mode the phone gets it back when that ends)
        if let Some(k) = display_scale::take_change() {
            log::info!("Display scale now {k}×");
            if let Some(r) = renderer.as_mut() {
                r.set_phone_scale(k as f64, panel_px.0, panel_px.1);
            }
            if desktop_on.is_none() {
                compositor.set_screen_size(panel_px.0 / k, panel_px.1 / k, k);
                screen_logical = ((panel_px.0 / k) as f64, (panel_px.1 / k) as f64);
            }
            // the camera's cutout, in the new dp
            hardware_bridge::apply_cutout();
        }
        // the dock's monitor came or went: switch the output (only with a renderer to do it)
        if renderer.is_some() {
            if let Some(change) = desktop::take_change() {
                // (a new or no desktop target: its monitor window is attached again below)
                monitor_attached = None;
                let r = renderer.as_mut().unwrap();
                match change {
                    Some(m) => {
                        let s = desktop::scale_for(m);
                        let card = hardware_bridge::desktop_mode_card(true, panel_px.0, panel_px.1, m.w, m.h);
                        if r.enter_desktop(m.w, m.h, s as f64, card.map(|px| (px, panel_px))) {
                            compositor.set_screen_size(m.w / s, m.h / s, s);
                            screen_logical = ((m.w / s) as f64, (m.h / s) as f64);
                            // the panel as a stand-in touch surface for the whole monitor
                            desktop::set_input_map(Some((
                                screen_logical.0 / panel_px.0 as f64,
                                screen_logical.1 / panel_px.1 as f64,
                            )));
                            desktop_on = Some(m);
                            compositor.set_desktop_active(true);
                            if std::mem::take(&mut desktop_paused_for_call) {
                                log::info!("Desktop: back after the call");
                            } else {
                                desktop::session(true);
                            }
                        }
                    }
                    None => {
                        if desktop_on.take().is_some() {
                            compositor.set_desktop_active(false);
                            if desktop::call_paused() {
                                desktop_paused_for_call = true;
                                desktop::show_call_notice();
                            } else {
                                desktop_paused_for_call = false;
                                desktop::session(false);
                            }
                            r.exit_desktop();
                            let _ = hardware_bridge::desktop_mode_card(false, 0, 0, 0, 0);
                            desktop::set_input_map(None);
                            compositor.mouse_reset();
                            let k = display_scale::scale();
                            compositor.set_screen_size(panel_px.0 / k, panel_px.1 / k, k);
                            screen_logical = ((panel_px.0 / k) as f64, (panel_px.1 / k) as f64);
                        } else if desktop_paused_for_call && !desktop::call_paused() {
                            // the call ended without the monitor (unplugged meanwhile): its session goes
                            desktop_paused_for_call = false;
                            desktop::session(false);
                        }
                    }
                }
                compositor.request_redraw();
            }
        }
        // a monitor the phone drives itself: draw into our window on it while in desktop mode,
        // let go of it when it goes (Java waits for that before the window is destroyed)
        {
            let (win, serial) = desktop::monitor_window();
            let want = win.filter(|_| desktop_on.is_some());
            let key = want.map(|m| (m.ptr, m.w, m.h));
            if key != monitor_attached {
                if let Some(r) = renderer.as_mut() {
                    r.set_monitor_window(want.map(|m| m.ptr as *mut std::ffi::c_void));
                    monitor_attached = key;
                    compositor.request_redraw();
                } else {
                    monitor_attached = None;
                }
            }
            if serial != monitor_applied && key == monitor_attached {
                monitor_applied = serial;
                desktop::monitor_window_applied(serial);
            }
        }
        // apps on the nested desktop: connection, windows, frames, input
        compositor.forward_tick(desktop_on.is_some());
        // (desktop mode keeps rendering for the monitor while the panel sleeps)
        let asleep = hardware_bridge::render_paused() && desktop_on.is_none();
        let busy = (has_window || desktop_on.is_some())
            && !asleep
            && (compositor.needs_redraw()
                || compositor.is_animating()
                || (hardware_bridge::iris_active() && desktop_on.is_none())
                || matches!(gesture_tracker.active, ActiveGesture::HomeSwipe | ActiveGesture::HomeEdgeSwitcher)
                || matches!(gesture_tracker.active, ActiveGesture::Switcher { card: Some(_), mode: 0, .. }));
        if has_window && !asleep {
            if busy {
                last_busy = std::time::Instant::now();
            }
            let want = busy || last_busy.elapsed() < Duration::from_millis(600);
            if want != rate_boost {
                if let Some(w) = app.native_window() {
                    let ok = perf_hint::set_window_frame_rate(
                        w.ptr().as_ptr() as *mut std::ffi::c_void,
                        if want { 144.0 } else { 0.0 },
                    );
                    log::debug!("frame rate {}: {ok}", if want { "144" } else { "free" });
                }
                rate_boost = want;
            }
        }
        // Settle tail: re-render every ~90ms for 0.9s after a commit (unfenced dmabufs)
        let settling = (has_window || desktop_on.is_some()) && !asleep && compositor.since_last_commit() < Duration::from_millis(900);
        // desktop mode: a frame waiting for the monitor's pace (see below) is due this soon
        let desktop_due = (desktop_on.is_some() && (busy || compositor.needs_redraw()))
            .then(|| DESKTOP_FRAME.saturating_sub(frame_started.elapsed()).as_millis().max(1) as u64);
        // the app's edges changed since they were last sampled for the bars' colour
        let edge_due = renderer.as_ref().filter(|_| has_window && desktop_on.is_none()).and_then(|r| r.edge_sample_due());
        let android_held = compositor.android_session().is_some_and(|s| s.holding());
        let poll_ms = if asleep {
            // Screen, call, monitor and Wayland events wake the looper directly.
            30_000
        } else if !(has_window || desktop_on.is_some()) {
            500
        } else if let Some(ms) = desktop_due {
            ms
        } else if busy {
            0
        } else if settling || android_held {
            30
        } else if let Some(due) = edge_due {
            due.as_millis().max(1) as u64
        } else if desktop_on.is_none()
            && last_render.elapsed() >= Duration::from_secs(1)
            && compositor.state.recent_commits.is_empty()
            && compositor.state.back_probe.is_none()
            && !compositor.state.text_input_active
            && !compositor.android_visible()
        {
            // Input, Wayland and bridge traffic wake the looper directly. Bound the
            // quiet wait by the next frame callback even if other wakes interrupt it.
            let remaining = Duration::from_secs(1).saturating_sub(last_callbacks.elapsed());
            remaining.as_millis().clamp(1, 500) as u64
        } else {
            // Keep the shorter timer for debounce, import retries and active displays.
            100
        };
        app.poll_events(Some(Duration::from_millis(poll_ms)), |event| match event {
            PollEvent::Main(main_event) => match main_event {
                MainEvent::InitWindow { .. } => {
                    if let Some(native_window) = app.native_window() {
                        let physical_w = native_window.width();
                        let physical_h = native_window.height();
                        let k = display_scale::scale();
                        let logical_w = physical_w / k;
                        let logical_h = physical_h / k;
                        let ptr = native_window.ptr().as_ptr() as *mut std::ffi::c_void;

                        log::info!(
                            "InitWindow: physical {}x{}, logical {}x{} @ {}x",
                            physical_w,
                            physical_h,
                            logical_w,
                            logical_h,
                            k
                        );

                        panel_px = (physical_w, physical_h);
                        display_scale::set_panel(physical_w, physical_h);
                        if desktop_on.is_none() {
                            compositor.set_screen_size(logical_w, logical_h, k);
                            screen_logical = (logical_w as f64, logical_h as f64);
                        }

                        match renderer {
                            Some(ref mut r) => {
                                if let Err(e) = r.attach_window(ptr, physical_w, physical_h) {
                                    log::error!("Failed to re-attach window: {}", e);
                                }
                            }
                            None => match CompositorRenderer::new(ptr, physical_w, physical_h, display_scale::scale() as f64) {
                                Ok(mut r) => {
                                    restore_snapshots(&mut r, &mut compositor);
                                    renderer = Some(r);
                                }
                                Err(e) => log::error!("Failed to initialize renderer: {}", e),
                            },
                        }
                        has_window = true;
                    }
                }
                MainEvent::TerminateWindow { .. } => {
                    log::info!("TermWindow: detaching EGL surface");
                    has_window = false;
                    if let Some(ref mut r) = renderer {
                        r.detach_window();
                    }
                }
                MainEvent::WindowResized { .. } => {
                    if let Some(native_window) = app.native_window() {
                        let physical_w = native_window.width();
                        let physical_h = native_window.height();
                        let k = display_scale::scale();
                        let logical_w = physical_w / k;
                        let logical_h = physical_h / k;
                        log::info!("WindowResized: physical {}x{}, logical {}x{}", physical_w, physical_h, logical_w, logical_h);
                        panel_px = (physical_w, physical_h);
                        display_scale::set_panel(physical_w, physical_h);
                        if desktop_on.is_none() {
                            compositor.set_screen_size(logical_w, logical_h, k);
                            screen_logical = (logical_w as f64, logical_h as f64);
                        }
                        if let Some(ref mut r) = renderer {
                            r.resize(physical_w, physical_h);
                        }
                    }
                }
                MainEvent::InputAvailable => {
                    handle_input_events(&app, &mut compositor, &mut gesture_tracker, screen_logical);
                }
                MainEvent::Destroy => {
                    log::info!("Activity Destroy received, exiting compositor loop");
                    running = false;
                }
                _ => {}
            },
            _ => {}
        });

        // Drain any pending input events even if InputAvailable wasn't fired separately
        handle_input_events(&app, &mut compositor, &mut gesture_tracker, screen_logical);

        // Long-press on a switcher card → App info (display size, background, force stop)
        if let ActiveGesture::Switcher { card: Some(id), mode: 0, .. } = gesture_tracker.active {
            if gesture_tracker.down_time.elapsed() >= Duration::from_millis(520) {
                gesture_tracker.active = ActiveGesture::Consumed;
                hardware_bridge::send_gesture(&format!("switcher_card_info:{id}"));
            }
        }

        // iOS-style: a finger resting mid home-swipe (no move events at all) arms the switcher
        if gesture_tracker.active == ActiveGesture::HomeSwipe
            && gesture_tracker.last_time.elapsed() >= Duration::from_millis(140)
        {
            let p = compositor.home_swipe_progress();
            if p > 0.08 {
                compositor.switcher_arm(true);
            }
        }
        // …and so does one resting after a pull up from Home's bottom edge
        if gesture_tracker.active == ActiveGesture::HomeEdgeSwitcher
            && gesture_tracker.last_time.elapsed() >= Duration::from_millis(140)
            && gesture_tracker.pointer.is_some_and(|(_, _, sy)| sy - gesture_tracker.last_y >= 24.0)
        {
            compositor.switcher_arm(true);
        }

        // Process Wayland protocol events (accept clients, dispatch requests)
        compositor.process_events();
        let _ = fd_ack.try_send(());

        // Suspend hidden Android activities even when the phone skips all rendering.
        // On the desktop, the Android app has its own window on the monitor.
        let panel_asleep = hardware_bridge::render_paused() && desktop_on.is_none();
        // (the lock screen covers it before Home's slide away has hidden it)
        let android_on = compositor.android_visible() && desktop_on.is_none() && !panel_asleep && !hardware_bridge::statusbar::locked();
        if let Some(s) = compositor.android_session() {
            s.set_visible(android_on || desktop_on.is_some());
        }
        if android_on != android_focus_off {
            android_focus_off = android_on;
            hardware_bridge::set_window_focusable(!android_on);
            if !android_on {
                if let Some(s) = compositor.android_session() {
                    s.send("f");
                }
            }
        }

        // While display is asleep, skip animations, GPU rendering, and wl_surface.frame
        // callbacks so Wayland clients (enzimos-mobile, Firefox, GTK4) drop to 0% CPU/GPU!
        // Not in desktop mode: the monitor goes on while the panel sleeps (it froze on the last
        // frame once the phone's screen timed out)
        if panel_asleep {
            continue;
        }

        // Advance native 120fps GPU spring animations before rendering
        let frame_t0 = std::time::Instant::now();
        compositor.tick_animations();

        compositor.refresh_recent_imports();

        // Hibernation snapshots requested by enzimos-mobile + freeing removed ones
        if let Some(ref mut r) = renderer {
            for gid in compositor.take_dropped_snapshots() {
                r.drop_snapshot(gid);
            }
            for (id, key, surf, size, persist_only) in compositor.take_snapshot_requests() {
                // A window that never drew at a real size (e.g. started in the background and
                // never shown) would give a blank 16 px card: keep the previous last screen
                if size.0 < 48.0 || size.1 < 48.0 {
                    log::info!("Snapshot skipped for {key}: window is {:.0}x{:.0}", size.0, size.1);
                    if !persist_only {
                        // Hibernation still goes ahead (the app just gets no card)
                        compositor.snapshot_skipped(id);
                    }
                    continue;
                }
                if let Some((tex, px)) = r.capture_snapshot(&surf, size) {
                    // Persist the last screen so the switcher card survives a restart
                    if let Some((rgba, flipped)) = r.export_snapshot(&tex, px) {
                        let (title, app_id) = compositor.window_title_app_id(id);
                        snapshot_store::save(
                            &snapshot_store::SnapshotMeta {
                                key: key.clone(),
                                app_id,
                                title,
                                w: size.0,
                                h: size.1,
                                px_w: px.0,
                                px_h: px.1,
                                flipped,
                                ts: snapshot_store::now_secs(),
                            },
                            &rgba,
                        );
                    }
                    if !persist_only {
                        let gid = compositor.snapshot_captured(id, key, size);
                        r.store_snapshot(gid, tex, px);
                    }
                }
            }
        }

        // Attach the Android app displays to GL and latch their newest frames.
        if let Some(ref mut r) = renderer {
            // every running Android app's surface (the shell's, and desktop mode's others)
            let fresh = hardware_bridge::VD_FRAME.swap(0, std::sync::atomic::Ordering::AcqRel);
            let shown = compositor.android_session().map(|s| s.slot);
            let held = compositor.android_session().filter(|s| s.holding()).map(|s| s.slot);
            for (slot, size) in compositor.android_slots() {
                let bit = 1u32 << slot;
                let attached = compositor.android_attached_gen(slot).unwrap_or(0);
                if fresh & bit != 0 || attached == 0 {
                    let gen = hardware_bridge::vd_generation(slot);
                    if gen != 0 && gen != attached && r.android_attach(slot, size) {
                        compositor.set_android_attached_gen(slot, gen);
                    }
                }
                if fresh & bit != 0 && held == Some(slot) {
                    hardware_bridge::VD_FRAME.fetch_or(bit, std::sync::atomic::Ordering::AcqRel);
                } else if fresh & bit != 0 && r.android_update(slot) {
                    android_dirty |= bit;
                    if shown == Some(slot) && compositor.android_visible() {
                        compositor.request_redraw();
                    }
                }
            }
            // desktop mode: the Android apps as desktop windows (their newest frames, ≤ 30 a second)
            if desktop_on.is_some() {
                for (slot, size) in compositor.android_take_resizes() {
                    r.android_resized(slot, size);
                }
                let mut frames = Vec::new();
                for (slot, _) in compositor.android_slots() {
                    let bit = 1u32 << slot;
                    if (android_dirty & bit != 0 || compositor.android_window_missing(slot)) && compositor.android_frame_due(slot) {
                        android_dirty &= !bit;
                        if let Some(frame) = r.android_pixels(slot) {
                            frames.push((slot, frame));
                        }
                    }
                }
                compositor.forward_android(frames);
            }
        }

        // Keep frame callbacks flowing even when the displayed pixels are unchanged.
        let animating = compositor.is_animating();
        let settle_due = compositor.since_last_commit() < Duration::from_millis(900)
            && last_render.elapsed() >= Duration::from_millis(90);
        // desktop mode: nothing paces our frames (the panel shows its card, no vsync) and each one
        // is read back for the dock: at most one per 60 Hz refresh, the rate DisplayLink sends
        // (unpaced, a cursor sweep drew ~104 a second)
        let desktop_paced = desktop_on.is_some() && frame_started.elapsed() < DESKTOP_FRAME;
        let draw = compositor.needs_redraw()
            || animating
            || (hardware_bridge::iris_active() && desktop_on.is_none())
            || settle_due
            || (desktop_on.is_none() && renderer.as_ref().and_then(|r| r.edge_sample_due()).is_some_and(|d| d.is_zero()));
        if (has_window || desktop_on.is_some())
            && !desktop_paced
            && (draw || last_callbacks.elapsed() >= Duration::from_secs(1))
        {
            last_callbacks = std::time::Instant::now();
            let surfaces = compositor.get_surfaces_to_render();
            // The starvation watchdog only owes clients their callbacks. Keep retrying
            // incomplete imports and keep the external display's existing refresh policy.
            if !draw && import_retries == 0 && desktop_on.is_none() {
                compositor.send_frame_callbacks(&surfaces);
                continue;
            }
            frame_started = std::time::Instant::now();
            compositor.mark_drawn();
            if let Some(ref mut r) = renderer {
                // (the phone panel's screen off / on: the monitor of desktop mode keeps its picture,
                // the desktop's own lock screen included, while the phone's screen is off)
                let (iris, iris_moving) = hardware_bridge::iris_value();
                r.iris = if desktop_on.is_some() { 1.0 } else { iris };
                r.cursor = if desktop_on.is_some() { compositor.cursor() } else { None };
                if iris_moving && desktop_on.is_none() {
                    compositor.request_redraw();
                }
                // Frame callbacks go out as this frame starts, not after it: the clients draw
                // their next frame while we upload / compose / swap this one. Sent after the
                // render, the two ran one after the other (app ~11 ms + our upload ~11 ms of a
                // scrolled window = ~22 ms → ~45 fps); overlapped, each fits a 60 Hz frame. Safe
                // for SHM: the buffers being read now are released only after the upload.
                compositor.send_frame_callbacks(&surfaces);
                if hardware_bridge::lock_veil() && desktop_on.is_none() {
                    // Screen-off veil: black on the panel, but the shell keeps getting frame
                    // callbacks so it can draw the lock screen that lifts it
                    if let Err(e) = r.render_black() {
                        log::error!("Render failed: {}", e);
                    }
                    compositor.request_redraw();
                } else {
                    if let Err(e) = r.render(&surfaces) {
                        log::error!("Render failed: {}", e);
                    }
                }
                if r.edge_animating() {
                    compositor.request_redraw();
                }
                // Light / dark backgrounds under the status & nav bars (the app's edges) → the
                // shell picks dark or light clock, icons and home pill
                if let Some(tint) = r.take_edge_tint_change() {
                    hardware_bridge::send_gesture(&match tint {
                        Some((top, bottom)) => format!(
                            "app_bars:{}{}",
                            if top { 'l' } else { 'd' },
                            if bottom { 'l' } else { 'd' }
                        ),
                        None => "app_bars:none".to_owned(),
                    });
                }
                // Retry failed dmabuf imports next frame (back off after 30 attempts)
                if r.has_missing_textures(&surfaces) {
                    import_retries += 1;
                    if import_retries <= 30 || import_retries % 15 == 0 {
                        compositor.request_redraw();
                    }
                } else {
                    import_retries = 0;
                }
            }
            if let Some(p) = perf.as_ref() {
                p.report(frame_t0.elapsed().as_nanos() as i64);
            }
            last_render = std::time::Instant::now();
        }
    }

    hardware_bridge::clear_main_waker();
    log::info!("Compositor exited cleanly");
}

/// Cards of apps from before this compositor start (iOS keeps them)
fn restore_snapshots(r: &mut CompositorRenderer, compositor: &mut WaylandCompositor) {
    for (meta, px) in snapshot_store::load_all() {
        // The read-back bytes are already top-down (verified): import unflipped
        if let Some(tex) = r.import_snapshot(&px, (meta.px_w, meta.px_h), false) {
            let gid = compositor.restore_ghost(&meta);
            r.store_snapshot(gid, tex, (meta.px_w, meta.px_h));
        }
    }
}
