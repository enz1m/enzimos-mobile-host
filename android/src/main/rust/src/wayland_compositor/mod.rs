//! Wayland compositor module
//!
//! This module handles the Wayland compositor functionality, coordinating
//! the renderer, surface manager, and input handling.

use smithay::reexports::wayland_server::{Display, ListeningSocket};

use crate::compositor::{window_protocol_id, window_shell_role, AppState, ShellRole};
use crate::hardware_bridge::{self, WmCommand};
use crate::input::InputHandler;
use crate::renderer::SurfaceToRender;
use crate::surface_manager::SurfaceManager;
mod switcher;
mod gestures;
mod snapshots;
mod keyboard;
mod animations;

/// Wayland compositor state and event processing
pub struct WaylandCompositor {
    pub display: Display<AppState>,
    pub state: AppState,
    pub listening_socket: Option<ListeningSocket>,
    /// `wayland-nested`: for nested compositors (see ClientState::nested)
    pub nested_socket: Option<ListeningSocket>,
    pub start_time: std::time::Instant,
    pub surface_manager: SurfaceManager,
}

impl WaylandCompositor {
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        // Socket setup in the app's shared dir (writable under SELinux Enforcing; the chroot's
        // /androidcache). Not the cache dir: Android empties that when storage runs low (installd
        // "Purging …"), and the sockets went with it: no shell could connect any more
        let socket_dir = "/data/user_de/0/dev.enzim.mobile/files/shared";
        let socket_path = format!("{}/wayland-0", socket_dir);

        log::info!("Setting up Wayland socket at {}", socket_path);

        if let Err(e) = std::fs::create_dir_all(socket_dir) {
            log::warn!("Failed to create socket directory {}: {}", socket_dir, e);
        }

        // Remove stale socket/lock if left over from a previous run
        let _ = std::fs::remove_file(&socket_path);
        let _ = std::fs::remove_file(format!("{}.lock", socket_path));

        std::env::set_var("XDG_RUNTIME_DIR", socket_dir);

        // Create Wayland display
        let display: Display<AppState> = Display::new()?;
        let display_handle = display.handle();
        let state = AppState::new(&display_handle);

        // Create socket
        let listening_socket = match ListeningSocket::bind(&socket_path) {
            Ok(socket) => {
                log::info!("Wayland socket created at {}", socket_path);

                // Make socket accessible
                let _ = crate::su::output(&format!("chmod 666 {}", socket_path));

                Some(socket)
            }
            Err(e) => {
                log::error!("Failed to create Wayland socket: {}", e);
                None
            }
        };

        // window buffers lent to clients as AHardwareBuffers (Qualcomm's drivers import no Linux
        // dma-buf; Mesa's WSI, patched, asks here): sampled without a copy
        let lender_path = format!("{}/enzim-buffers", socket_dir);
        match smithay::backend::renderer::gles::android_buffers::serve(std::path::Path::new(&lender_path)) {
            Ok(()) => {
                let _ = crate::su::output(&format!("chmod 666 {}", lender_path));
            }
            Err(e) => log::warn!("No window buffer lending: {e}"),
        }

        let nested_path = format!("{}/wayland-nested", socket_dir);
        let _ = std::fs::remove_file(&nested_path);
        let _ = std::fs::remove_file(format!("{}.lock", nested_path));
        let nested_socket = ListeningSocket::bind(&nested_path).ok();
        if nested_socket.is_some() {
            let _ = crate::su::output(&format!("chmod 666 {}", nested_path));
        }

        Ok(WaylandCompositor {
            display,
            state,
            listening_socket,
            nested_socket,
            start_time: std::time::Instant::now(),
            surface_manager: SurfaceManager::new(),
        })
    }

    /// Process Wayland events (accept clients, dispatch)
    pub fn process_events(&mut self) {
        // Accept new clients
        if let Some(listening_socket) = &self.listening_socket {
            match listening_socket.accept() {
                Ok(Some(stream)) => {
                    log::info!("New Wayland client connected");
                    let _ = self.display.handle().insert_client(
                        stream,
                        std::sync::Arc::new(crate::compositor::ClientState::default()),
                    );
                }
                Ok(None) => {}
                Err(e) => {
                    log::error!("Failed to accept client: {}", e);
                }
            }
        }
        if let Some(sock) = &self.nested_socket {
            if let Ok(Some(stream)) = sock.accept() {
                log::info!("Nested compositor connected");
                let _ = self.display.handle().insert_client(
                    stream,
                    std::sync::Arc::new(crate::compositor::ClientState { nested: true, ..Default::default() }),
                );
            }
        }

        // Process window-manager commands from enzimos-mobile via android-bridge.sock
        for cmd in hardware_bridge::pop_wm_commands() {
            self.state.needs_redraw = true;
            match cmd {
                WmCommand::SetClipboardText(text) => {
                    self.state.set_clipboard_text(text);
                }
                WmCommand::Home => {
                    log::info!("WM: returning to Home");
                    self.state.active_app = None;
                    self.switcher_close_home();
                }
                WmCommand::Back => {
                    if self.is_switcher_open() {
                        self.switcher_close_home();
                    } else if self.state.has_grabbed_popups() {
                        self.state.dismiss_grabbed_popups();
                    } else if let Some(id) = self.state.active_app {
                        // Android / Pixel order: the keyboard closes first; then apps that have a
                        // history go back inside (Alt+Left is their "Back" shortcut); apps without
                        // one are left (Home), like Android at an app's root. Alt+Left only goes to
                        // known navigating apps: elsewhere it can change state (Calculator recalls
                        // history, terminals read it as input).
                        let app_id = self
                            .state
                            .find_app_window(id)
                            .map(|w| crate::compositor::AppState::window_app_id(&w).to_lowercase())
                            .unwrap_or_default();
                        let navigates = [
                            "firefox", "chromium", "chrome", "epiphany", "dolphin", "okular", "evince",
                            "nautilus", "org.gnome.software", "yelp", "gnome-control-center",
                            // enzim apps (Files, Music, Photos, Task Manager, the Browser, …) and the
                            // built-in Settings and Clock: their phone layout has pages, and Alt+Left
                            // is its Back
                            "dev.enzim.", "enzim-",
                        ]
                        .iter()
                        .any(|t| app_id.contains(t))
                            // Phone, Passwords and Reminders own sheets and drafts too.
                            && app_id != "dev.enzim.recorder"
                            // a terminal takes Alt+Left as a key (word left in the shell), and its
                            // cursor redraws: Back would never leave it. It has no pages: Back
                            // goes Home (after the keyboard)
                            && !app_id.contains("dev.enzim.terminal");
                        // A closing keyboard stays mapped until the slide finishes.
                        if self.state.has_osk_mapped() && self.state.anims.osk.target > 0.5 {
                            log::info!("WM: Back -> close keyboard");
                            hardware_bridge::send_gesture("osk_hide");
                        } else if self.state.is_dialog_window(id) {
                            // Window buttons are hidden (no ✕ in GTK / Qt title bars): Back is a
                            // dialog's way out, the same close request its ✕ would send
                            log::info!("WM: Back -> close dialog {id}");
                            if let Some(t) = self.state.find_app_window(id).and_then(|w| w.toplevel().cloned()) {
                                t.send_close();
                            }
                        } else if navigates {
                            log::info!("WM: Back -> Alt+Left to {app_id}");
                            const KEY_LEFTALT: u32 = 56;
                            const KEY_LEFT: u32 = 105;
                            self.inject_key(KEY_LEFT, Some(KEY_LEFTALT));
                            // Nothing to go back to (no redraw within 400 ms) → leave the app
                            // (checked in `check_back_probe`)
                            self.state.back_probe = Some((id, std::time::Instant::now()));
                            std::thread::spawn(|| {
                                std::thread::sleep(std::time::Duration::from_millis(450));
                                hardware_bridge::wake_main();
                            });
                        } else {
                            log::info!("WM: Back -> Home ({app_id})");
                            self.state.active_app = None;
                        }
                    } else {
                        // No app: the shell's own views (Settings pages, Phone, sheets) handle Back.
                        // Android's edge-swipe back arrives here as KEYCODE_BACK. (Not "swipe_back": the shell
                        // hands that one back here when it has nothing to close.)
                        hardware_bridge::send_gesture("shell_back");
                    }
                }
                WmCommand::Focus(id) => {
                    let id = self.state.open_dialog_of(id).unwrap_or(id);
                    let exists = self
                        .state
                        .space
                        .elements()
                        .any(|w| window_shell_role(w) == ShellRole::App && window_protocol_id(w) == id);
                    if exists && self.is_switcher_open() {
                        self.switcher_close_to(id);
                    } else if exists {
                        log::info!("WM: focusing app {}", id);
                        self.state.active_app = Some(id);
                        self.state.anims.app_open = crate::compositor::Spring {
                            value: 0.0,
                            velocity: 0.0,
                            target: 1.0,
                        };
                        self.state.launch_origin_active = self.state.launch_origin.is_some();
                        self.state.open_over_splash = false;
                        if let Some(o) = self.state.launch_origin {
                            self.state.icon_rects.insert(id, o);
                        }
                    }
                }
                WmCommand::Close(id) if crate::compositor::is_ghost_id(id) => {
                    self.state.remove_ghost(id);
                }
                WmCommand::Close(id) => {
                    if let Some(w) = self
                        .state
                        .space
                        .elements()
                        .find(|w| window_shell_role(w) == ShellRole::App && window_protocol_id(w) == id)
                        .cloned()
                    {
                        log::info!("WM: closing app {}", id);
                        if let Some(toplevel) = w.toplevel() {
                            toplevel.send_close();
                        }
                    }
                }
                WmCommand::CloseActive => {
                    if let Some(id) = self.state.active_app {
                        if let Some(w) = self
                            .state
                            .space
                            .elements()
                            .find(|w| window_shell_role(w) == ShellRole::App && window_protocol_id(w) == id)
                            .cloned()
                        {
                            log::info!("WM: closing active app {}", id);
                            if let Some(toplevel) = w.toplevel() {
                                toplevel.send_close();
                            }
                        }
                    }
                }
                WmCommand::Key { keycode, shift } => {
                    self.inject_key(keycode, shift.then_some(42));
                }
                WmCommand::CommitText(text) => {
                    use smithay::wayland::text_input::TextInputSeat;
                    let ti = self.state.seat.text_input();
                    let mut sent = false;
                    ti.with_active_text_input(|input, _| {
                        input.commit_string(Some(text.clone()));
                        sent = true;
                    });
                    if sent {
                        ti.done(false);
                    } else {
                        log::info!("WM: text for a field without text-input dropped");
                    }
                }
                WmCommand::ReplaceText { delete, text } => {
                    use smithay::wayland::text_input::TextInputSeat;
                    for _ in 0..delete {
                        self.inject_key(14, None);
                    }
                    if !text.is_empty() {
                        let ti = self.state.seat.text_input();
                        let mut sent = false;
                        ti.with_active_text_input(|input, _| {
                            input.commit_string(Some(text.clone()));
                            sent = true;
                        });
                        if sent {
                            ti.done(false);
                        }
                    }
                }
                WmCommand::ShadeOpen => {
                    self.state.anims.shade_dragging = false;
                    self.state.anims.shade.target = 1.0;
                    self.state.anims.drawer.target = 0.0;
                }
                WmCommand::ShadeClose => {
                    self.state.anims.shade_dragging = false;
                    self.state.anims.shade.target = 0.0;
                }
                WmCommand::DrawerOpen => {
                    self.state.anims.drawer_dragging = false;
                    self.state.anims.drawer.target = 1.0;
                    self.state.anims.shade.target = 0.0;
                }
                WmCommand::OskSlide(up) => {
                    self.state.anims.osk.target = if up { 1.0 } else { 0.0 };
                    // apps take the keyboard's room back as it slides away (and give it up again)
                    self.state.relayout_app_windows();
                }
                WmCommand::DrawerClose => {
                    self.state.anims.drawer_dragging = false;
                    self.state.anims.drawer.target = 0.0;
                }
                WmCommand::SetHomeExclusions(rects) => {
                    self.state.home_exclusions = rects;
                }
                WmCommand::SetHomeGestures(enabled) => {
                    self.state.home_gestures_enabled = enabled;
                }
                WmCommand::BannerGeometry(x, y, height) => self.state.place_banner(x, y, height),
                WmCommand::SetShadeDismissFrom(y, tabs) => {
                    self.state.shade_dismiss_from = y as f64;
                    self.state.shade_tabs = tabs;
                }
                WmCommand::AndroidOpen { component, x, y, w, h } => {
                    // (desktop mode: the monitor's scale, 1× up to 1440p; the phone's: display_scale.rs)
                    let k = if self.state.desktop_active {
                        self.state.output.current_scale().integer_scale() as f32
                    } else {
                        crate::display_scale::scale() as f32
                    };
                    // even pixel sizes (video encoders and some apps dislike odd ones)
                    let px = (((w * k) as i32) & !1, ((h * k) as i32) & !1);
                    let same = self
                        .state
                        .android
                        .as_mut()
                        .map(|s| s.component == component && s.size_px == px && s.alive())
                        .unwrap_or(false);
                    if !same && px.0 >= 64 && px.1 >= 64 {
                        let dpi = if self.state.desktop_active { crate::android_apps::DESKTOP_DPI } else { crate::display_scale::density() };
                        // desktop mode: the app open now stays, as a desktop window of its own
                        let keep = self.state.desktop_active
                            && crate::forward::active()
                            && self.state.android.as_mut().is_some_and(|s| s.component != component && s.alive());
                        let reopened = keep
                            && self.state.android_bg.iter().position(|s| s.component == component).is_some_and(|i| {
                                // (open already, in a window of its own: it is the shell's app again)
                                let back = self.state.android_bg.remove(i);
                                self.state.android_fwd.raise(back.slot);
                                if let Some(current) = self.state.android.replace(back) {
                                    self.state.android_bg.push(current);
                                }
                                true
                            });
                        if !reopened {
                            match self.state.android_free_slot().filter(|_| keep) {
                                Some(slot) => {
                                    if let Some(new) = crate::android_apps::Session::start(&component, px.0, px.1, dpi, slot) {
                                        if let Some(current) = self.state.android.replace(new) {
                                            self.state.android_bg.push(current);
                                        }
                                    }
                                }
                                // (on the phone, or every slot taken: the app open now makes room)
                                None => {
                                    self.android_stop();
                                    let slot = self.state.android_free_slot().unwrap_or(0);
                                    self.state.android = crate::android_apps::Session::start(&component, px.0, px.1, dpi, slot);
                                }
                            }
                        }
                    }
                    self.state.android_rect = (x as f64, y as f64, w as f64, h as f64);
                    self.state.android_visible = self.state.android.is_some();
                    self.state.android_hide_pending = false;
                    self.state.android_stop_pending = false;
                    self.state.active_app = None;
                }
                WmCommand::AndroidNotifOpen { key } => {
                    crate::android_apps::open_notification(&key, self.state.android.as_ref());
                }
                WmCommand::AndroidOpenUri { package, uri } => {
                    crate::android_apps::open_uri(&package, &uri, self.state.android.as_ref());
                }
                WmCommand::AndroidShare { package, request } => {
                    crate::android_apps::share(&package, &request, self.state.android.as_ref());
                }
                WmCommand::AndroidHide => {
                    self.state.android_hide_pending = self.state.android_visible;
                    self.android_release_touch();
                }
                WmCommand::AndroidEmpty { display } => {
                    // A late event from a replaced helper must not close the new app.
                    if self.state.android.as_ref().is_some_and(|s| s.on_display(display)) {
                        self.android_stop();
                        hardware_bridge::send_gesture("android_closed");
                    } else if let Some(slot) = self.state.android_bg.iter().find(|s| s.on_display(display)).map(|s| s.slot) {
                        self.state.android_stop_bg(slot);
                    }
                }
                WmCommand::AndroidStop => {
                    // (desktop mode: no phone Home is drawn to wait for)
                    if self.state.android_visible() && !self.state.desktop_active {
                        // close once the shell's Home has redrawn without the frame
                        self.android_release_touch();
                        self.state.android_hide_pending = true;
                        self.state.android_stop_pending = true;
                    } else {
                        self.android_stop();
                    }
                }
                WmCommand::AndroidKey(code) => {
                    if let Some(s) = self.state.android.as_mut() {
                        s.send(&format!("k {code}"));
                    }
                }
                WmCommand::LaunchOrigin { x, y, w, h } => {
                    self.state.launch_origin = Some((x as f64, y as f64, w as f64, h as f64));
                    self.state.launch_origin_at = Some(std::time::Instant::now());
                    self.state.launch_origin_active = false;
                }
                WmCommand::LaunchCard { x, y, w, h, r, g, b } => {
                    if !crate::hardware_bridge::reduce_motion() {
                        self.state.launch_card = Some(crate::compositor::LaunchCard {
                            origin: (x as f64, y as f64, w as f64, h as f64),
                            color: [r, g, b],
                            grow: crate::compositor::Spring { value: 0.0, velocity: 0.0, target: 1.0 },
                            born: std::time::Instant::now(),
                            shell_drawn: None,
                            home_frame: None,
                            app_before: self.state.active_app,
                        });
                        self.state.needs_redraw = true;
                    }
                }
                WmCommand::LaunchCardShown => {
                    if let Some(c) = self.state.launch_card.as_mut() {
                        c.shell_drawn.get_or_insert_with(std::time::Instant::now);
                        log::info!(
                            "Launch card: shell's launch screen drawn at {} ms (Home drew {:?} ms ago)",
                            c.born.elapsed().as_millis(),
                            c.home_frame.map(|h| h.elapsed().as_millis())
                        );
                    }
                    self.state.needs_redraw = true;
                }
                WmCommand::SetDisplayScale(choice) => {
                    // switched by the main loop, which owns the renderer
                    crate::display_scale::request(choice);
                    self.state.needs_redraw = true;
                }
                WmCommand::SetAppScale { app_id, scale } => {
                    let had_user = if scale > 0.0 {
                        self.state.user_app_scales.insert(app_id.clone(), scale.clamp(0.5, 3.0));
                        true
                    } else {
                        self.state.user_app_scales.remove(&app_id).is_some()
                    };
                    // Back to Auto from a size the person chose: re-derived from scratch. "Auto" for
                    // an app already on Auto (the shell sends every app's setting when it starts)
                    // keeps the scale it has: resetting it flipped a running browser from 83 % to
                    // 100 % at every shell restart.
                    let wins: Vec<smithay::desktop::Window> = self
                        .state
                        .space
                        .elements()
                        .filter(|w| crate::compositor::AppState::window_app_id(w) == app_id)
                        .cloned()
                        .collect();
                    for w in wins {
                        if scale <= 0.0 && had_user {
                            self.state.window_scales.insert(window_protocol_id(&w), 1.0);
                        }
                        self.state.update_window_scale(&w);
                    }
                }
                WmCommand::PersistSnapshot { id, key } => {
                    if self.state.find_app_window(id).is_some() {
                        self.state.snapshot_requests.push((id, key, true));
                        self.state.needs_redraw = true;
                    }
                }
                WmCommand::Hibernate { id, key } => {
                    if self.state.find_app_window(id).is_some() {
                        self.state.snapshot_requests.push((id, key, false));
                    }
                }
                WmCommand::SwitcherOpen => {
                    self.switcher_open(false);
                }
                WmCommand::SwitcherClose => {
                    self.switcher_close_home();
                }
                WmCommand::SwitcherToggle => {
                    if self.is_switcher_open() {
                        self.switcher_close_home();
                    } else {
                        self.switcher_open(self.state.active_app.is_some());
                    }
                }
                // the redraw it causes reads the frame back (renderer.rs)
                WmCommand::Screenshot => {}
                WmCommand::Relayout => {
                    self.state.relayout_all_windows();
                }
            }
        }

        // The focused field's text and kind, for the keyboard's suggestions and capitals
        {
            use std::sync::atomic::{AtomicU64, Ordering};
            static SEEN: AtomicU64 = AtomicU64::new(0);
            let changes = smithay::wayland::text_input::TEXT_CONTEXT_CHANGES.load(Ordering::Relaxed);
            if SEEN.swap(changes, Ordering::Relaxed) != changes {
                let ctx = smithay::wayland::text_input::TEXT_CONTEXT.lock().map(|c| c.clone()).unwrap_or_default();
                hardware_bridge::send_text_context(&ctx);
            }
        }

        // Sync Wayland text-input-v3 active state -> auto-show/hide OSK!
        // Debounce osk_hide by 350ms so brief GTK4 disable->enable flickers during popup
        // resize/reposition never randomly close the keyboard mid-typing.
        {
            use smithay::wayland::text_input::TextInputSeat;
            let mut active = false;
            self.state.seat.text_input().with_active_text_input(|_, _| {
                active = true;
            });
            // A fresh `enable` (a field focused, or a focused field tapped again) also brings the
            // keyboard back if the shell closed it meanwhile (Return in search, swipe Home, hide key)
            let enables = smithay::wayland::text_input::ENABLE_COMMITS.load(std::sync::atomic::Ordering::Relaxed);
            let fresh = enables != self.state.text_input_enables_seen;
            self.state.text_input_enables_seen = enables;
            // Guards: never pop the keyboard while apps open / close / switch (a field that keeps its
            // focus through the transition re-enables text input), nor for an app not on screen
            // Focus can change between two fields of the same kind without a hide.
            if fresh && self.state.has_osk_mapped() {
                hardware_bridge::send_gesture("osk_focus");
            }
            if self.state.active_app != self.state.osk_last_app {
                self.state.osk_last_app = self.state.active_app;
                self.state.osk_app_changed_at = std::time::Instant::now();
                // The app in front has the keyboard focus from the start, not from its first touch:
                // apps refresh on it (new photos, changed files). The guard below keeps the
                // on-screen keyboard down for a field that wakes up with it.
                if self.state.anims.drawer.target <= 0.5 && self.state.anims.shade.target <= 0.5 {
                    self.ensure_key_focus();
                }
            }
            let guard = self.osk_transition_guard();
            // a pinch (two fingers) is no tap on a field: an app that (re)focuses its text input on
            // the lifts must not pop the keyboard (the next real tap brings it), nor close a shown one
            let pinch = self
                .state
                .osk_multi_touch_at
                .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(700));
            if guard {
                self.state.osk_pinch_held = false;
            }
            if pinch {
                if active && !self.state.has_osk_mapped() {
                    // what would have shown now waits for a plain tap
                    if fresh || self.state.osk_need_fresh || !self.state.text_input_active {
                        self.state.osk_pinch_held = true;
                    }
                    self.state.osk_need_fresh = true;
                }
                self.state.osk_tap_pending = false;
            } else if guard {
                self.state.osk_need_fresh = true;
                if self.state.has_osk_mapped() && self.state.anims.close_icon_from.is_some() {
                    hardware_bridge::send_gesture("osk_hide");
                }
            }
            let tapped = std::mem::take(&mut self.state.osk_tap_pending);
            // a tap that moved the caret: the user tapped into the text (the keyboard comes back)
            let cursor = smithay::wayland::text_input::TEXT_CONTEXT.lock().ok().and_then(|c| c.cursor);
            let caret_moved = cursor.is_some() && cursor != self.state.osk_cursor_seen;
            self.state.osk_cursor_seen = cursor;
            let tapped_in_text = caret_moved
                && self.state.last_tap_at.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(700));
            if tapped_in_text {
                self.state.last_tap_at = None;
            }
            if pinch {
            } else if active && !guard {
                self.state.text_input_deactivated_at = None;
                let show = if self.state.osk_pinch_held && tapped && !self.state.has_osk_mapped() {
                    self.state.osk_pinch_held = false;
                    true
                } else if self.state.osk_need_fresh {
                    fresh || (tapped_in_text && !self.state.has_osk_mapped())
                } else {
                    !self.state.text_input_active || ((fresh || tapped_in_text) && !self.state.has_osk_mapped())
                };
                if show && self.text_input_focus_visible() {
                    self.state.text_input_active = true;
                    self.state.osk_need_fresh = false;
                    hardware_bridge::send_gesture("osk_show");
                    // (the keyboard starts from the field as it is now: unchanged text isn't resent)
                    let ctx = smithay::wayland::text_input::TEXT_CONTEXT.lock().map(|c| c.clone()).unwrap_or_default();
                    hardware_bridge::send_text_context(&ctx);
                }
            } else if self.state.text_input_active {
                let since = *self
                    .state
                    .text_input_deactivated_at
                    .get_or_insert_with(std::time::Instant::now);
                if since.elapsed() >= std::time::Duration::from_millis(350) {
                    self.state.text_input_active = false;
                    self.state.text_input_deactivated_at = None;
                    hardware_bridge::send_gesture("osk_hide");
                }
            }
        }

        // Refresh Space so newly mapped surfaces receive wl_surface.enter(wl_output) and HiDPI scale
        self.state.space.refresh();

        // Dispatch events to clients
        if let Err(e) = self.display.dispatch_clients(&mut self.state) {
            log::error!("Failed to dispatch clients: {}", e);
        }
        self.state.capture_clipboard();
        self.check_back_probe();
        let _ = self.display.flush_clients();

        // Sync open Linux app list (MRU order) to enzimos-mobile
        self.state.sync_mru();
        hardware_bridge::update_windows(self.state.app_window_list());

        // Cleanup popup manager internal resources
        self.state.popup_manager.cleanup();
    }

    // ───────────────────────── App switcher ─────────────────────────

    /// True while the switcher is open or opening (touches belong to it)
    pub fn is_switcher_open(&self) -> bool {
        self.state.anims.switcher.target > 0.5
    }

    pub fn home_swipe_progress(&self) -> f32 {
        self.state.anims.home_swipe.value
    }

    pub fn is_switcher_armed(&self) -> bool {
        self.state.anims.switcher_armed.target > 0.5
    }

    pub fn switcher_card_at(&self, x: f64, y: f64) -> Option<u32> {
        self.state.switcher_card_at(x, y)
    }

    pub fn switcher_scroll_begin(&mut self) -> f32 {
        let a = &mut self.state.anims;
        a.switcher_scroll_dragging = true;
        a.switcher_scroll.velocity = 0.0;
        a.switcher_scroll.value
    }

    // ───────────────────────── Home-bar quick app switch ─────────────────────────

    pub fn can_quick_switch(&self) -> bool {
        self.quick_switch_target().is_some()
    }

    pub fn is_shade_open(&self) -> bool {
        self.state.anims.shade.value >= 0.5
    }

    pub fn is_drawer_open(&self) -> bool {
        self.state.anims.drawer.value >= 0.5
    }

    /// A touch starting here belongs to a shell widget (Smart Stack), not the Home swipes
    pub fn in_home_exclusion(&self, x: f64, y: f64) -> bool {
        self.state.home_exclusions.iter().any(|&(rx, ry, rw, rh)| {
            let (x, y) = (x as f32, y as f32);
            x >= rx && x <= rx + rw && y >= ry && y <= ry + rh
        })
    }

    /// The volume HUD (either size) is on screen
    pub fn volume_hud_shown(&self) -> bool {
        self.state.volume_hud_shown()
    }

    /// A touch starting here goes to the volume HUD (no system gesture)
    pub fn hud_contains(&self, x: f64, y: f64) -> bool {
        self.state.hud_contains(x, y)
    }

    /// A drag up closing the shade must start below this y
    pub fn shade_dismiss_from(&self) -> f64 {
        self.state.shade_dismiss_from
    }

    /// The shade shows Control / Notifications as two tabs (not one page)
    pub fn shade_tabs(&self) -> bool {
        self.state.shade_tabs
    }

    pub fn home_gestures_enabled(&self) -> bool {
        self.state.home_gestures_enabled
    }

    /// True while Shade or Drawer is actively animating closed — prevents stray touches
    /// from leaking through onto the Homescreen during panel dismissal.
    pub fn is_overlay_closing(&self) -> bool {
        let a = &self.state.anims;
        (!a.shade_dragging && a.shade.value > 0.02 && a.shade.target < 0.5)
            || (!a.drawer_dragging && a.drawer.value > 0.02 && a.drawer.target < 0.5)
    }

    pub fn drawer_drag_update(&mut self, progress: f32, velocity: f32) {
        self.state.anims.drawer_dragging = true;
        self.state.anims.drawer.value = progress.clamp(0.0, 1.0);
        self.state.anims.drawer.velocity = velocity;
    }

    pub fn has_active_app(&self) -> bool {
        self.state.active_app.is_some() || self.state.splash.is_some()
    }

    /// No usable last screen: let the shell finish hibernating the app without a card
    pub fn snapshot_skipped(&mut self, id: u32) {
        hardware_bridge::send_gesture(&format!("snapshot_ready:{id}"));
    }

    pub fn take_dropped_snapshots(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.state.dropped_snapshots)
    }

    pub fn has_osk(&self) -> bool {
        self.state
            .space
            .elements()
            .any(|w| window_shell_role(w) == ShellRole::Osk)
    }

    /// Top edge (logical y) of the on-screen keyboard while it's mapped
    pub fn osk_top(&self) -> Option<f64> {
        let w = self.state.space.elements().find(|w| window_shell_role(w) == ShellRole::Osk)?;
        self.state.space.element_location(w).map(|p| p.y as f64)
    }

    pub fn shade_drag_update(&mut self, progress: f32, velocity: f32) {
        self.state.anims.shade_dragging = true;
        self.state.anims.shade.value = progress.clamp(0.0, 1.0);
        self.state.anims.shade.velocity = velocity;
    }

    /// Raw fds whose readability means there is Wayland work (client requests / new clients)
    pub fn poll_fds(&mut self) -> Vec<std::os::unix::io::RawFd> {
        use std::os::unix::io::{AsFd, AsRawFd};
        let mut fds = vec![self.display.backend().poll_fd().as_fd().as_raw_fd()];
        if let Some(sock) = &self.listening_socket {
            fds.push(sock.as_raw_fd());
        }
        if let Some(sock) = &self.nested_socket {
            fds.push(sock.as_raw_fd());
        }
        fds
    }

    pub fn needs_redraw(&self) -> bool {
        self.state.needs_redraw
            || self.state.last_commit.elapsed() < std::time::Duration::from_millis(120)
    }

    /// Time since the last client commit (drives the slower "settle" re-renders)
    pub fn since_last_commit(&self) -> std::time::Duration {
        self.state.last_commit.elapsed()
    }

    pub fn mark_drawn(&mut self) {
        self.state.needs_redraw = false;
    }

    pub fn request_redraw(&mut self) {
        self.state.needs_redraw = true;
    }

    /// Get surfaces to render (and remember which roots are on screen)
    pub fn get_surfaces_to_render(&mut self) -> Vec<SurfaceToRender> {
        let surfaces = self.surface_manager.get_surfaces_to_render(&self.state);
        self.state.visible_roots = surfaces
            .iter()
            .filter(|s| s.snapshot.is_none())
            .map(|s| smithay::reexports::wayland_server::Resource::id(&s.surface))
            .collect();
        surfaces
    }

    /// Send frame callbacks to surfaces
    pub fn send_frame_callbacks(&mut self, surfaces: &[SurfaceToRender]) {
        self.surface_manager
            .send_frame_callbacks(&self.state, surfaces);
        // Deliver them now: the only other flush is at the start of the next loop pass, which
        // without input (a fling, an app animating on its own) came ~130 ms later → clients
        // waiting for frame callbacks animated at ~7 fps
        let _ = self.display.flush_clients();
    }

    /// Get elapsed time in milliseconds
    pub fn elapsed_ms(&self) -> u32 {
        self.start_time.elapsed().as_millis() as u32
    }

    /// Update screen size in the compositor state
    /// width/height are logical, scale is the HiDPI factor
    pub fn set_screen_size(&mut self, width: i32, height: i32, scale: i32) {
        self.state.screen_size = (width, height);

        // Output Mode size is in physical pixels; Smithay divides by scale for logical geometry
        let mode = smithay::output::Mode {
            size: (width * scale, height * scale).into(),
            refresh: 60_000,
        };
        self.state.output.change_current_state(
            Some(mode),
            Some(smithay::utils::Transform::Normal),
            Some(smithay::output::Scale::Integer(scale)),
            Some((0, 0).into()),
        );
        self.state.output.set_preferred(mode);
        smithay::desktop::layer_map_for_output(&self.state.output).arrange();
        self.state.relayout_all_windows();
        log::info!("Screen size set to {}x{} @ {}x scale", width, height, scale);
    }

    /// A one-finger tap lifted (it went down at `down`): see `osk_pinch_held`
    pub fn note_single_tap(&mut self, down: std::time::Instant, x: f64, y: f64) {
        let multi = self.state.osk_multi_touch_at.is_some_and(|at| at >= down);
        // (only a tap in the app's area: one on the keyboard, the status bar or the nav bar
        // isn't a tap into the text, and the caret often moves as the app resizes)
        let _ = x;
        let (pos, size) = self.state.geometry_for_role(crate::compositor::ShellRole::App);
        let in_app = y >= pos.1 as f64 && y < (pos.1 + size.1) as f64;
        if !multi && in_app {
            self.state.last_tap_at = Some(std::time::Instant::now());
        }
        if !multi && self.state.osk_pinch_held {
            self.state.osk_tap_pending = true;
        }
    }

    /// Two or more fingers are down (a pinch): see `osk_multi_touch_at`
    pub fn note_multi_touch(&mut self) {
        self.state.osk_multi_touch_at = Some(std::time::Instant::now());
    }

    pub fn android_stop(&mut self) {
        self.state.android_stop_now();
    }

    pub fn android_screen_rect(&self) -> Option<(f64, f64, f64, f64)> {
        self.state.android_screen_rect()
    }

    /// Android session waiting for its surface / frames (render-thread pump in lib.rs)
    pub fn android_session(&mut self) -> Option<&mut crate::android_apps::Session> {
        self.state.android.as_mut()
    }

    pub fn android_visible(&self) -> bool {
        self.state.android_visible()
    }

}

/// Tell enzimos-mobile an app is about to come to the foreground so it can SIGCONT it early
fn thaw_hint(id: u32) {
    hardware_bridge::send_gesture(&format!("app_will_focus:{id}"));
}

/// CLOCK_MONOTONIC in ns: the clock Android stamps input events with (`AMotionEvent_getEventTime`)
pub fn mono_ns() -> i64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe {
        libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts);
    }
    ts.tv_sec as i64 * 1_000_000_000 + ts.tv_nsec as i64
}
