use smithay::{
    backend::allocator::{
        dmabuf::Dmabuf, Buffer, Format, Fourcc, Modifier,
    },
    desktop::{layer_map_for_output, LayerSurface as DesktopLayerSurface, PopupKind, PopupManager, Space, Window},
    input::{pointer::CursorImageStatus, Seat, SeatHandler, SeatState},
    output::{Output, PhysicalProperties, Subpixel},
    reexports::wayland_server::{
        backend::ClientData,
        protocol::{wl_buffer, wl_output::WlOutput, wl_seat::WlSeat, wl_surface::WlSurface},
        Client, DisplayHandle, Resource,
    },
    utils::Serial,
    wayland::buffer::BufferHandler,
    wayland::compositor::{CompositorClientState, CompositorHandler, CompositorState, get_parent, is_sync_subsurface},
    wayland::dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
    wayland::output::{OutputHandler, OutputManagerState},
    wayland::seat::WaylandFocus,
    wayland::selection::data_device::{
        ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
    },
    wayland::selection::SelectionHandler,
    wayland::shell::wlr_layer::{
        Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData, WlrLayerShellHandler,
        WlrLayerShellState,
    },
    wayland::shell::xdg::{
        PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
        XdgToplevelSurfaceData,
        decoration::{XdgDecorationHandler, XdgDecorationState},
    },
    wayland::shm::{ShmHandler, ShmState},
    wayland::text_input::{TextInputManagerState, TextInputSeat},
};

#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
    /// Connected through `wayland-nested`: a nested compositor (Hyprland in desktop mode), which
    /// gets linux-dmabuf v4 with feedback
    pub nested: bool,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: smithay::reexports::wayland_server::backend::ClientId) {
        log::info!("Client initialized");
    }
    fn disconnected(
        &self,
        _client_id: smithay::reexports::wayland_server::backend::ClientId,
        reason: smithay::reexports::wayland_server::backend::DisconnectReason,
    ) {
        log::info!("Client disconnected: {:?}", reason);
    }
}

use smithay::input::keyboard::KeyboardHandle;
use smithay::input::pointer::PointerHandle;
use smithay::input::touch::TouchHandle;
use smithay::wayland::compositor::with_states;

use crate::hardware_bridge::WindowInfo;

pub const SHELL_STATUS_BAR_H: i32 = 34;
pub const SHELL_NAV_BAR_H: i32 = 36;
pub const SHELL_OSK_H: i32 = 214;
/// Volume HUD (right edge, above everything; must match enzimos-mobile's hud window)
pub const SHELL_HUD_W: i32 = 84;
pub const SHELL_HUD_H: i32 = 236;
/// The Back swipe's bubble window (must match enzimos-mobile's BACK_BUBBLE)
pub const SHELL_BACK_SIZE: i32 = 56;
/// Its top, below the status bar
pub const SHELL_HUD_TOP: i32 = 96;
/// The opened-out HUD's width (must match enzimos-mobile's HUD_WIDE_W)
pub const SHELL_HUD_WIDE_W: i32 = 290;
/// Screenshot preview (bottom left above the nav bar, above everything; must match enzimos-mobile's
/// preview window)
pub const SHELL_PREVIEW_W: i32 = 88;
pub const SHELL_PREVIEW_H: i32 = 196;
pub const SHELL_PREVIEW_MARGIN: i32 = 12;
/// An Android app's toast (`Toast`): a pill above the bottom, never touched (Android's own)
pub const SHELL_TOAST_W: i32 = 340;
pub const SHELL_TOAST_H: i32 = 72;
pub const SHELL_TOAST_BOTTOM: i32 = 40;
/// Notification banner (heads-up) over apps, under the status bar; must match enzimos-mobile's
pub const SHELL_BANNER_H: i32 = 100;
/// Switcher label atlas geometry (must match enzimos-mobile's labels window)
pub const SWITCHER_LABEL_W: i32 = 240;
pub const SWITCHER_LABEL_ROW_H: i32 = 36;
pub const SWITCHER_LABEL_ROWS: i32 = 12;
pub const SWITCHER_CARD_SCALE: f64 = 0.64;

/// Space kept free under apps: nothing with gesture navigation (no bar: apps run to the bottom
/// edge), the nav bar's strip with 3-button navigation
pub fn app_bottom_inset() -> i32 {
    if crate::hardware_bridge::nav_reserved() {
        SHELL_NAV_BAR_H
    } else {
        0
    }
}

/// Effective top status bar height in logical dp, expanding automatically to clear
/// any physical display cutout / punch-hole camera reported by Android.
pub fn effective_status_bar_h() -> i32 {
    SHELL_STATUS_BAR_H.max(crate::hardware_bridge::cutout_top_dp())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellRole {
    StatusBar,
    NavBar,
    Home,
    Shade,
    Drawer,
    Osk,
    /// Full-screen transparent app-switcher overlay (scrim, "Clear all", empty state)
    Switcher,
    /// Off-screen label atlas: one 36dp row per app (icon + name) in MRU order, cropped per card
    SwitcherLabels,
    /// Volume HUD: small, right edge, drawn and hit-tested above everything
    Hud,
    /// The volume HUD opened out (every stream's slider side by side), like the HUD
    HudWide,
    /// Screenshot preview: a thumbnail at the bottom left, drawn and hit-tested like the HUD
    Preview,
    /// Notification banner (heads-up) under the status bar, drawn and hit-tested like the HUD
    Banner,
    /// An Android app's toast, bottom centre: drawn above everything, never hit-tested (touches
    /// go through it, as Android's do)
    Toast,
    /// An Android app's BiometricPrompt (the shell draws it): the whole screen, over everything,
    /// taking every touch while it's up
    Prompt,
    /// The Back swipe's bubble (left / right edge): never drawn or hit-tested as a window, only
    /// by the Back swipe at the finger (`BackIndicator`)
    BackLeft,
    BackRight,
    App,
    /// A nested compositor's output window (Hyprland in desktop mode, `wayland-nested`): the
    /// whole screen, drawn alone over everything and given all input
    Nested,
    /// A shell-surface title from a client that isn't the main shell (an app process of the same
    /// binary, e.g. Settings): never drawn, laid out or hit-tested. Its keyboard once stayed on
    /// screen over Home after Settings went to the background
    Stray,
}

/// The client owning Home: the main shell (its keyboard is the only one)
static MAIN_SHELL_CLIENT: std::sync::Mutex<Option<smithay::reexports::wayland_server::backend::ClientId>> =
    std::sync::Mutex::new(None);

pub fn window_shell_role(window: &Window) -> ShellRole {
    let Some(wl_surface) = window.wl_surface() else {
        return ShellRole::App;
    };
    use smithay::reexports::wayland_server::Resource;
    if wl_surface.client().and_then(|c| c.get_data::<ClientState>().map(|d| d.nested)) == Some(true) {
        return ShellRole::Nested;
    }
    let role = window_title_role(&wl_surface);
    match role {
        ShellRole::Home => {
            if let (Some(c), Ok(mut main)) = (wl_surface.client(), MAIN_SHELL_CLIENT.lock()) {
                if main.as_ref() != Some(&c.id()) {
                    *main = Some(c.id());
                }
            }
            role
        }
        ShellRole::Osk => {
            let main = MAIN_SHELL_CLIENT.lock().ok().and_then(|m| m.clone());
            match (main, wl_surface.client()) {
                (Some(main), Some(c)) if c.id() != main => ShellRole::Stray,
                _ => role,
            }
        }
        _ => role,
    }
}

fn window_title_role(wl_surface: &WlSurface) -> ShellRole {
    with_states(wl_surface, |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .map(|d| {
                let guard = d.lock().unwrap();
                let title = guard.title.as_deref().unwrap_or("");
                let app_id = guard.app_id.as_deref().unwrap_or("");
                // the shell's windows: `dev.enzim.MobileShell:<part>` in the title or app id (and
                // `phone-shell:<part>`, a shell from before that name, during the update that brings it)
                let part = [title, app_id].into_iter().find_map(|name| {
                    name.strip_prefix("dev.enzim.MobileShell:").or_else(|| name.strip_prefix("phone-shell:"))
                });
                match part.unwrap_or("") {
                    "status-bar" => ShellRole::StatusBar,
                    "nav-bar" => ShellRole::NavBar,
                    "home" => ShellRole::Home,
                    "shade" => ShellRole::Shade,
                    "drawer" => ShellRole::Drawer,
                    "osk" => ShellRole::Osk,
                    "hud" => ShellRole::Hud,
                    "hud-wide" => ShellRole::HudWide,
                    "preview" => ShellRole::Preview,
                    "banner" => ShellRole::Banner,
                    "toast" => ShellRole::Toast,
                    "prompt" => ShellRole::Prompt,
                    "switcher" => ShellRole::Switcher,
                    "back-l" => ShellRole::BackLeft,
                    "back-r" => ShellRole::BackRight,
                    "switcher-labels" => ShellRole::SwitcherLabels,
                    _ => ShellRole::App,
                }
            })
            .unwrap_or(ShellRole::App)
    })
}

use std::sync::atomic::{AtomicU32, Ordering};

mod animations;
mod seat;
mod scale;
mod surface;
mod switcher;
mod xdg_shell;
pub use animations::*;

static NEXT_WINDOW_ID: AtomicU32 = AtomicU32::new(1);

struct UniqueWindowId(u32);

pub fn window_protocol_id(window: &Window) -> u32 {
    let Some(wl_surface) = window.wl_surface() else {
        return 0;
    };
    with_states(&wl_surface, |states| {
        states
            .data_map
            .insert_if_missing(|| UniqueWindowId(NEXT_WINDOW_ID.fetch_add(1, Ordering::Relaxed)));
        states.data_map.get::<UniqueWindowId>().unwrap().0
    })
}

/// A hibernated (killed) app kept in the switcher as its last-frame snapshot (iOS-style).
#[derive(Debug, Clone)]
pub struct Ghost {
    /// Switcher card id (>= GHOST_ID_BASE, never collides with live window ids)
    pub id: u32,
    pub app_id: String,
    pub title: String,
    /// Launch key the shell uses to relaunch the app (e.g. desktop file id)
    pub key: String,
    /// Logical size of the snapshot
    pub size: (f64, f64),
}

impl Ghost {
    /// The card of the open Android app, which still runs (its picture is the live texture)
    pub fn is_android(&self) -> bool {
        self.key.starts_with(crate::android_apps::CARD_PREFIX)
    }
}

pub const GHOST_ID_BASE: u32 = 0x4000_0000;

/// A home swipe's finger travel (dp) for progress 0 → 1 (lib.rs reads the finger with it)
pub const HOME_SWIPE_DIST: f64 = 380.0;

pub fn is_ghost_id(id: u32) -> bool {
    id >= GHOST_ID_BASE
}

pub struct AppState {
    pub compositor_state: CompositorState,
    pub shm_state: ShmState,
    pub dmabuf_state: DmabufState,
    #[allow(dead_code)]
    pub dmabuf_global: DmabufGlobal,
    /// linux-dmabuf v4 (default feedback) for nested compositors only (see ClientState::nested)
    #[allow(dead_code)] // held: dropping it would remove the global
    pub dmabuf_global_nested: Option<DmabufGlobal>,
    #[allow(dead_code)]
    pub output_manager_state: OutputManagerState,
    pub xdg_shell_state: XdgShellState,
    #[allow(dead_code)]
    pub xdg_decoration_state: XdgDecorationState,
    /// zxdg_foreign_v2: apps export their window so a dialog (a portal's file chooser) can be
    /// parented to it; without it enzUI apps refused to open any file chooser
    pub xdg_foreign_state: smithay::wayland::xdg_foreign::XdgForeignState,
    pub layer_shell_state: WlrLayerShellState,
    pub data_device_state: DataDeviceState,
    /// Compositor-owned clipboard (text copied by apps outlives the app)
    pub clipboard: crate::clipboard::Clipboard,
    pub seat_state: SeatState<Self>,
    pub seat: Seat<Self>,
    pub text_input_active: bool,
    pub text_input_deactivated_at: Option<std::time::Instant>,
    /// After an app opened / closed / switched the keyboard only shows for a fresh tap on a field
    /// (not for a field that merely still has focus)
    pub osk_need_fresh: bool,
    /// Foreground app last seen by the keyboard logic, and when it changed
    pub osk_last_app: Option<u32>,
    pub osk_app_changed_at: std::time::Instant,
    /// `text_input::ENABLE_COMMITS` already acted on
    pub text_input_enables_seen: u64,
    /// Last time two or more fingers were down: a pinch never pops the keyboard
    pub osk_multi_touch_at: Option<std::time::Instant>,
    /// A pinch kept the keyboard from showing for a focused field: the next plain tap shows it (the
    /// app's field keeps its focus, so that tap brings no fresh `enable`)
    pub osk_pinch_held: bool,
    /// The last one-finger tap (no second finger during it) to wait for
    pub osk_tap_pending: bool,
    /// The last one-finger tap's lift, and the text caret as last seen: a caret moving just after
    /// a tap is a tap into the text, which brings a put-away keyboard back (toolkits that don't
    /// enable the field again when it's tapped)
    pub last_tap_at: Option<std::time::Instant>,
    pub osk_cursor_seen: Option<(i32, i32, i32, i32)>,
    pub popup_manager: PopupManager,
    pub space: Space<Window>,
    pub output: Output,
    pub touch: TouchHandle<Self>,
    pub keyboard: KeyboardHandle<Self>,
    #[allow(dead_code)]
    pub pointer: PointerHandle<Self>,
    pub screen_size: (i32, i32),
    /// Stack of grabbed popups (most recent at end)
    pub grabbed_popups: Vec<PopupSurface>,
    /// Protocol ID of the currently visible foreground Linux app (None = Home screen)
    pub active_app: Option<u32>,
    /// Last configured role per window protocol ID to avoid redundant configures
    pub configured_roles: std::collections::HashMap<u32, ShellRole>,
    /// Active touch slots locked to their initial target surface + surface origin in logical coords
    /// touch slot → (surface, screen origin, scale): local = (pos - origin) / scale
    pub active_touches: std::collections::HashMap<i32, (WlSurface, (f64, f64), f64)>,
    /// Desktop mode's mouse: the cursor's logical position, the image clients asked for, and
    /// whether it's in use (None until the mouse first moves)
    pub cursor_pos: Option<(f64, f64)>,
    pub cursor_image: CursorImageStatus,
    /// App windows shown on the nested desktop (forward_host.rs): protocol id → last title sent
    pub forwarded: std::collections::HashMap<u32, String>,
    /// Their popups on the desktop: (id, popup), ids from 0x8000_0000 up
    pub forwarded_popups: Vec<(u32, PopupSurface)>,
    pub next_popup_id: u32,
    /// Window geometry last sent per forwarded window
    pub forwarded_geom: std::collections::HashMap<u32, (i32, i32, i32, i32)>,
    pub forward_retry: Option<std::time::Instant>,
    /// The seat forwarded apps get the desktop's input through (created on first use)
    pub fwd_seat: Option<Seat<Self>>,
    /// Desktop mode is on (the nested desktop is drawn and gets input only then)
    pub desktop_active: bool,
    /// When desktop mode came on: until the nested desktop's first frame the monitor stays dark
    /// rather than showing the phone's UI (`SurfaceManager::DESKTOP_START_GRACE`)
    pub desktop_since: Option<std::time::Instant>,
    /// The Android app's window on the nested desktop (forward_android.rs)
    pub android_fwd: crate::forward_android::AndroidFwd,
    /// wp_cursor_shape_v1: apps name their cursor (forwarded apps' shapes go to the desktop)
    #[allow(dead_code)] // held: dropping it would remove the global
    pub cursor_shape_state: smithay::wayland::cursor_shape::CursorShapeManagerState,
    /// Whether bare-homescreen swipe up/down gestures are enabled (false while Settings/Phone/Messages or drag is active)
    pub home_gestures_enabled: bool,
    pub banner_geometry: (i32, i32, i32),
    /// A drag up that closes the open shade must start below this y (logical px); the shell
    /// moves it down to the bottom strip while the shade's content scrolls
    pub shade_dismiss_from: f64,
    /// The shade has Control / Notifications tabs (a sideways flick along its bottom switches)
    pub shade_tabs: bool,
    pub home_exclusions: Vec<(f32, f32, f32, f32)>,
    /// Native 120fps GPU gesture & spring animations
    pub anims: ShellAnimations,
    /// Linux app windows in most-recently-used order (front = most recent)
    pub app_mru: Vec<u32>,
    /// Windows the user flicked away in the switcher (hidden until they actually unmap)
    pub closing_apps: std::collections::HashMap<u32, std::time::Instant>,
    pub display_handle: DisplayHandle,
    /// Something changed (client commit, input, WM command) -> render next loop iteration
    pub needs_redraw: bool,
    /// Per-app UI scale chosen by the user (app_id → virtual-size factor; >1 = smaller UI,
    /// <1 = larger UI). Absent = automatic.
    pub user_app_scales: std::collections::HashMap<String, f32>,
    /// Scale each app window is currently configured with (window id → factor)
    pub window_scales: std::collections::HashMap<u32, f32>,
    /// Last client commit: we keep re-rendering briefly afterwards because client dmabufs
    /// (Turnip) carry no fence the Adreno EGL import waits on — a frame sampled mid-write
    /// would otherwise stay on screen until the next commit.
    pub last_commit: std::time::Instant,
    /// Icon rect (x, y, w, h in dp) the next app launch / focus zooms out of (iOS)
    pub launch_origin: Option<(f64, f64, f64, f64)>,
    pub launch_origin_at: Option<std::time::Instant>,
    /// The origin is being used by a running open animation
    pub launch_origin_active: bool,
    /// Configured toplevels waiting for their first buffer. Decoder probes may never map.
    pub unmapped_apps: std::collections::HashSet<u32>,
    /// A cold start's launch screen growing out of the tapped icon (drawn here, on the GPU: the
    /// shell's own growth ran at ~20 fps while the app started); the shell draws the full-size
    /// launch screen once and this card is dropped as soon as that frame is on screen
    pub launch_card: Option<LaunchCard>,
    /// The Back swipe in progress (or its bubble leaving)
    pub back_ind: Option<BackIndicator>,
    /// The opening app arrived after the shell's launch screen had filled the screen: it fades in
    /// at full size over it (one screen turning into the app), no second zoom out of the icon
    pub open_over_splash: bool,
    /// Home-screen icon rect each app window was launched from (for the go-home zoom)
    pub icon_rects: std::collections::HashMap<u32, (f64, f64, f64, f64)>,
    /// Root surfaces (protocol ids) drawn in the last frame — commits elsewhere don't redraw
    pub visible_roots: std::collections::HashSet<smithay::reexports::wayland_server::backend::ObjectId>,
    /// Surfaces committed recently: (surface, commit time, re-import stage done)
    pub recent_commits: Vec<(WlSurface, std::time::Instant, u8)>,
    /// When each surface first committed (late re-import stages only matter for cold starts)
    /// Last commit of the active app's window (Back: "did Alt+Left change anything?")
    pub active_app_commit: std::time::Instant,
    /// Back sent Alt+Left to this app at this time; if it doesn't redraw, Back leaves the app
    pub back_probe: Option<(u32, std::time::Instant)>,
    /// Android app running on a virtual display, shown in the shell's Android frame
    pub android: Option<crate::android_apps::Session>,
    /// Desktop mode: the Android apps opened before it, still running as desktop windows (each on
    /// its own display and surface slot); the shell's frame and its commands are `android`'s
    pub android_bg: Vec<crate::android_apps::Session>,
    /// Content rect of the shell's Android frame, Home-surface-local logical (x, y, w, h)
    pub android_rect: (f64, f64, f64, f64),
    /// The shell shows its Android frame (the app is drawn into it)
    pub android_visible: bool,
    /// Hide the Android app with the shell's next Home commit
    pub android_hide_pending: bool,
    /// …and close it then (the frame's ✕)
    pub android_stop_pending: bool,
    /// Touch slot currently going to the Android app, and its last position (display px)
    pub android_touch: Option<(i32, (f64, f64))>,
    /// A second finger on the Android app (a pinch): pointer 1 of VdHelper's `pd` / `pm` / `pu`
    pub android_touch2: Option<(i32, (f64, f64))>,
    pub surface_born: std::collections::HashMap<smithay::reexports::wayland_server::backend::ObjectId, std::time::Instant>,
    /// Hibernated apps shown as snapshot cards
    pub ghosts: Vec<Ghost>,
    /// Pending snapshot captures requested by the shell: (window id, launch key)
    /// (window id, launch key, persist only — don't turn the window into a ghost)
    pub snapshot_requests: Vec<(u32, String, bool)>,
    /// Live window id -> ghost that replaces it once the window unmaps
    pub pending_ghosts: std::collections::HashMap<u32, Ghost>,
    /// Ghost snapshot textures the renderer can free
    pub dropped_snapshots: Vec<u32>,
    /// Relaunch splash: show this ghost's snapshot full-screen until the app maps again
    pub splash: Option<(u32, std::time::Instant)>,
    /// New app window that will take over from the splash once it has a buffer
    pub splash_candidate: Option<u32>,
    pub next_ghost_id: u32,
}

impl AppState {
    pub fn new(display: &DisplayHandle) -> Self {
        let compositor_state = CompositorState::new_v6::<Self>(display);
        let shm_state = ShmState::new::<Self>(
            display,
            vec![
                smithay::reexports::wayland_server::protocol::wl_shm::Format::Argb8888,
                smithay::reexports::wayland_server::protocol::wl_shm::Format::Xrgb8888,
            ],
        );
        let mut dmabuf_state = DmabufState::new();
        let dmabuf_formats = vec![
            Format { code: Fourcc::Argb8888, modifier: Modifier::Linear },
            Format { code: Fourcc::Xrgb8888, modifier: Modifier::Linear },
            Format { code: Fourcc::Abgr8888, modifier: Modifier::Linear },
            Format { code: Fourcc::Xbgr8888, modifier: Modifier::Linear },
        ];
        // v3 for ordinary clients (no feedback: Mesa's EGL would follow a main device to the
        // display controller's DRM node and fail); v4 only for nested compositors, whose Wayland
        // backends (aquamarine) bind exactly v4 and pick their render node from the feedback
        let is_nested = |c: &smithay::reexports::wayland_server::Client| {
            c.get_data::<ClientState>().map(|d| d.nested).unwrap_or(false)
        };
        let dmabuf_global_nested = {
            // /dev/dri/renderD128 (msm_drm: the display controller, the only DRM device)
            let dev = libc::makedev(226, 128);
            smithay::wayland::dmabuf::DmabufFeedbackBuilder::new(dev, dmabuf_formats.clone())
                .build()
                .ok()
                .map(|fb| {
                    dmabuf_state.create_global_with_filter_and_default_feedback::<Self, _>(
                        display,
                        &fb,
                        move |c| is_nested(c),
                    )
                })
        };
        let dmabuf_global = dmabuf_state.create_global_with_filter::<Self, _>(display, dmabuf_formats, move |c| !is_nested(c));
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(display);
        let xdg_shell_state = XdgShellState::new::<Self>(display);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(display);
        let layer_shell_state = WlrLayerShellState::new::<Self>(display);
        let data_device_state = DataDeviceState::new::<Self>(display);
        let clipboard = crate::clipboard::Clipboard::default();
        let _text_input_manager = TextInputManagerState::new::<Self>(display);
        // wp_viewporter: Firefox (and other GTK/Chromium clients) attach full-resolution buffers to
        // sub-surfaces at buffer_scale 1 and size them with a viewport. Without it their web
        // content was drawn 3x too large and cropped. Smithay's surface view honours it.
        let _viewporter = smithay::wayland::viewporter::ViewporterState::new::<Self>(display);
        let xdg_foreign_state = smithay::wayland::xdg_foreign::XdgForeignState::new::<Self>(display);
        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(display, "winit");

        let touch = seat.add_touch();
        let keyboard = seat.add_keyboard(Default::default(), 1000, 500).unwrap();
        let pointer = seat.add_pointer();
        // the seat apps on the nested desktop get its input through (forward_host.rs): created
        // with the compositor, as clients bind seats when they start
        // (hidden from nested compositors: theirs is the main seat)
        let _ = smithay::wayland::seat::SEAT_VISIBILITY.set(|client, name| {
            name != "forward" || !client.get_data::<ClientState>().is_some_and(|d| d.nested)
        });
        let mut fwd_seat = seat_state.new_wl_seat(display, "forward");
        let _ = fwd_seat.add_keyboard(Default::default(), 600, 30);
        let _ = fwd_seat.add_pointer();

        let output = Output::new(
            "android".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Android".into(),
                model: "Phone".into(),
            },
        );
        output.create_global::<AppState>(display);

        // Create Space for managing windows and their output associations
        let mut space = Space::default();
        // Map the output to the space at (0, 0)
        space.map_output(&output, (0, 0));

        AppState {
            compositor_state,
            shm_state,
            dmabuf_state,
            dmabuf_global,
            dmabuf_global_nested,
            output_manager_state,
            xdg_shell_state,
            xdg_decoration_state,
            xdg_foreign_state,
            layer_shell_state,
            data_device_state,
            clipboard,
            seat_state,
            seat,
            text_input_active: false,
            text_input_deactivated_at: None,
            osk_need_fresh: false,
            osk_last_app: None,
            osk_app_changed_at: std::time::Instant::now(),
            text_input_enables_seen: 0,
            osk_multi_touch_at: None,
            osk_pinch_held: false,
            osk_tap_pending: false,
            last_tap_at: None,
            osk_cursor_seen: None,
            popup_manager: PopupManager::default(),
            space,
            output,
            touch,
            keyboard,
            pointer,
            screen_size: (360, 800), // Default, updated on InitWindow
            grabbed_popups: Vec::new(),
            active_app: None,
            configured_roles: std::collections::HashMap::new(),
            active_touches: std::collections::HashMap::new(),
            cursor_pos: None,
            cursor_image: CursorImageStatus::default_named(),
            forwarded: std::collections::HashMap::new(),
            forwarded_popups: Vec::new(),
            next_popup_id: 0x8000_0000,
            forwarded_geom: std::collections::HashMap::new(),
            forward_retry: None,
            fwd_seat: Some(fwd_seat),
            desktop_active: false,
            desktop_since: None,
            android_fwd: Default::default(),
            cursor_shape_state: smithay::wayland::cursor_shape::CursorShapeManagerState::new::<Self>(display),
            home_gestures_enabled: true,
            banner_geometry: (0, 0, SHELL_BANNER_H),
            shade_dismiss_from: 440.0,
            shade_tabs: true,
            home_exclusions: Vec::new(),
            anims: ShellAnimations::default(),
            app_mru: Vec::new(),
            closing_apps: std::collections::HashMap::new(),
            display_handle: display.clone(),
            needs_redraw: true,
            user_app_scales: std::collections::HashMap::new(),
            window_scales: std::collections::HashMap::new(),
            last_commit: std::time::Instant::now(),
            recent_commits: Vec::new(),
            surface_born: std::collections::HashMap::new(),
            active_app_commit: std::time::Instant::now(),
            back_probe: None,
            android: None,
            android_rect: (0.0, 0.0, 0.0, 0.0),
            android_visible: false,
            android_hide_pending: false,
            android_stop_pending: false,
            android_touch: None,
            android_touch2: None,
            android_bg: Vec::new(),
            visible_roots: std::collections::HashSet::new(),
            launch_origin: None,
            launch_card: None,
            back_ind: None,
            launch_origin_at: None,
            launch_origin_active: false,
            unmapped_apps: Default::default(),
            open_over_splash: false,
            icon_rects: Default::default(),
            ghosts: Vec::new(),
            snapshot_requests: Vec::new(),
            pending_ghosts: std::collections::HashMap::new(),
            dropped_snapshots: Vec::new(),
            splash: None,
            splash_candidate: None,
            next_ghost_id: GHOST_ID_BASE,
        }
    }

    /// Compute (position, size) in logical pixels for a given ShellRole.
    /// Home, Shade, and Drawer span full screen (0..h) so wallpaper & overlays flow
    /// The volume HUD (either size) is on screen
    pub fn volume_hud_shown(&self) -> bool {
        self.space.elements().any(|w| matches!(window_shell_role(w), ShellRole::Hud | ShellRole::HudWide))
    }

    pub fn banner_contains(&self, x: f64, y: f64) -> bool {
        let ((left, top), (width, height)) = self.geometry_for_role(ShellRole::Banner);
        let shift = self.banner_geometry.1.min(0);
        x >= (left + 12) as f64 && x < (left + width - 12) as f64
            && y >= (top + (8 + shift).max(0)) as f64 && y < (top + height + shift) as f64
    }

    // Only the banner needs a configure, and only for a change of height.
    pub fn place_banner(&mut self, x: i32, y: i32, height: i32) {
        let ((_, _), (w, h)) = self.geometry_for_role(ShellRole::Home);
        let old = self.banner_geometry;
        self.banner_geometry = (x.clamp(-w, w), y.clamp(-h, h), height.clamp(1, h.max(1)));
        let (pos, size) = self.geometry_for_role(ShellRole::Banner);
        let windows: Vec<_> = self.space.elements()
            .filter(|w| window_shell_role(w) == ShellRole::Banner).cloned().collect();
        for window in windows {
            self.space.map_element(window.clone(), pos, false);
            if old.2 != size.1 {
                if let Some(toplevel) = window.toplevel() {
                    toplevel.with_pending_state(|state| {
                        state.size = Some(size.into());
                        state.bounds = Some(size.into());
                    });
                    toplevel.send_configure();
                }
            }
        }
        self.needs_redraw = true;
    }

    /// A touch at (x, y) lands on the volume HUD (no system gestures start there)
    pub fn hud_contains(&self, x: f64, y: f64) -> bool {
        let on = |role| self.space.elements().any(|w| window_shell_role(w) == role);
        let inside = |((rx, ry), (rw, rh)): ((i32, i32), (i32, i32))| {
            x >= rx as f64 && x < (rx + rw) as f64 && y >= ry as f64 && y < (ry + rh) as f64
        };
        (on(ShellRole::Hud) && inside(self.geometry_for_role(ShellRole::Hud)))
            || (on(ShellRole::HudWide) && inside(self.geometry_for_role(ShellRole::HudWide)))
            || (on(ShellRole::Preview) && inside(self.geometry_for_role(ShellRole::Preview)))
            || (on(ShellRole::Banner) && self.banner_contains(x, y))
            || on(ShellRole::Prompt)
    }

    /// The keyboard window has drawn something (its slide waits for that: started at map,
    /// it was spent before the first frame arrived and the keyboard popped in)
    pub fn osk_has_buffer(&self) -> bool {
        self.space
            .elements()
            .filter(|w| window_shell_role(w) == ShellRole::Osk)
            .filter_map(|w| w.wl_surface().map(|s| s.into_owned()))
            .any(|s| {
                smithay::backend::renderer::utils::with_renderer_surface_state(&s, |st| st.buffer().is_some())
                    .unwrap_or(false)
            })
    }

    pub fn has_osk_mapped(&self) -> bool {
        self.space
            .elements()
            .any(|w| window_shell_role(w) == ShellRole::Osk)
    }

    pub fn keyboard_inset(&self) -> i32 {
        let base = app_bottom_inset();
        if !self.has_osk_mapped() { return base; }
        let travel = SHELL_NAV_BAR_H + SHELL_OSK_H - base;
        base + (travel as f32 * self.anims.osk.value.clamp(0., 1.)).round() as i32
    }

    // Only the foreground client resizes during the slide. Avoid remapping the
    // stack and reconfiguring every background window each animation frame.
    pub fn resize_for_keyboard(&self) {
        let Some(id) = self.active_app else { return };
        if self.forwarded.contains_key(&id) { return; }
        if let Some(top) = self.find_app_window(id).and_then(|w| w.toplevel().cloned()) {
            let size = self.app_size_at(self.window_scale(id)).into();
            top.with_pending_state(|state| {
                state.size = Some(size);
                state.bounds = Some(size);
            });
            top.send_pending_configure();
        }
    }

    /// Compute the logical (position, size) for each mobile shell role.
    /// Home, Shade, and Drawer are full-screen (0,0 -> w,h) so wallpaper & frosted glass extend
    /// seamlessly behind the transparent StatusBar and NavBar!
    /// When the On-Screen Keyboard (OSK) is open, app windows shrink to the space above the OSK
    /// (just like Phosh/Squeekboard and Plasma Mobile/Maliit) so input fields are never covered!
    pub fn geometry_for_role(&self, role: ShellRole) -> ((i32, i32), (i32, i32)) {
        let (w, h) = self.screen_size;
        let status_h = effective_status_bar_h();
        let bottom = self.keyboard_inset();
        let app_h = (h - status_h - bottom).max(160);
        match role {
            ShellRole::StatusBar => ((0, 0), (w, status_h)),
            ShellRole::NavBar => ((0, h - SHELL_NAV_BAR_H), (w, SHELL_NAV_BAR_H)),
            ShellRole::Home => ((0, 0), (w, h)),
            ShellRole::Nested => ((0, 0), (w, h)),
            ShellRole::Shade => ((0, 0), (w, h)),
            ShellRole::Drawer => ((0, 0), (w, h)),
            ShellRole::Osk => ((0, h - SHELL_NAV_BAR_H - SHELL_OSK_H), (w, SHELL_OSK_H)),
            ShellRole::Switcher => ((0, 0), (w, h)),
            ShellRole::SwitcherLabels => ((0, 0), (SWITCHER_LABEL_W, SWITCHER_LABEL_ROW_H * SWITCHER_LABEL_ROWS)),
            ShellRole::Hud => ((w - SHELL_HUD_W, SHELL_HUD_TOP), (SHELL_HUD_W, SHELL_HUD_H)),
            ShellRole::HudWide => ((w - SHELL_HUD_WIDE_W, SHELL_HUD_TOP), (SHELL_HUD_WIDE_W, SHELL_HUD_H)),
            ShellRole::Banner => {
                let (x, y, height) = self.banner_geometry;
                ((x, status_h + y.max(0)), (w, height))
            }
            ShellRole::Preview => (
                (SHELL_PREVIEW_MARGIN, h - SHELL_NAV_BAR_H - SHELL_PREVIEW_MARGIN - SHELL_PREVIEW_H),
                (SHELL_PREVIEW_W, SHELL_PREVIEW_H),
            ),
            ShellRole::Prompt => ((0, 0), (w, h)),
            ShellRole::Toast => (
                ((w - SHELL_TOAST_W.min(w)) / 2, h - SHELL_NAV_BAR_H - SHELL_TOAST_BOTTOM - SHELL_TOAST_H),
                (SHELL_TOAST_W.min(w), SHELL_TOAST_H),
            ),
            ShellRole::App => ((0, status_h), (w, app_h)),
            ShellRole::Stray => ((0, h), (1, 1)),
            ShellRole::BackLeft | ShellRole::BackRight => ((0, 0), (SHELL_BACK_SIZE, SHELL_BACK_SIZE)),
        }
    }

    /// Re-apply layout & configure if a window's title/app_id changed its ShellRole
    pub fn sync_window_role(&mut self, surface: &WlSurface) {
        let Some(window) = self
            .space
            .elements()
            .find(|w| w.wl_surface().map(|s| &*s == surface).unwrap_or(false))
            .cloned()
        else {
            return;
        };

        let id = window_protocol_id(&window);
        let role = window_shell_role(&window);
        let prev = self.configured_roles.get(&id).copied();

        if prev == Some(role) {
            return;
        }

        self.configured_roles.insert(id, role);
        let (pos, mut size) = self.geometry_for_role(role);
        if role == ShellRole::App {
            let (s, _) = self.desired_window_scale(&window);
            self.window_scales.insert(id, s);
            size = self.app_size_at(s);
        }
        log::info!(
            "Assigned window {} role={:?} pos={:?} size={:?}",
            id,
            role,
            pos,
            size
        );

        self.space.map_element(window.clone(), pos, false);
        self.output.enter(surface);
        if let Some(toplevel) = window.toplevel() {
            toplevel.with_pending_state(|state| {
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
            toplevel.send_configure();
        }

        if role == ShellRole::App && prev.is_none() {
            self.unmapped_apps.insert(id);
        } else if role != ShellRole::App {
            self.unmapped_apps.remove(&id);
        }
        if role != ShellRole::App && self.active_app == Some(id) {
            self.active_app = self.app_mru.iter().copied().find(|m| self.find_app_window(*m).is_some());
        } else if role == ShellRole::Osk {
            self.anims.osk = Spring {
                value: 0.0,
                velocity: 0.0,
                target: 1.0,
            };
            self.relayout_app_windows();
        }
    }

    /// Constrain an xdg_popup geometry inside the current usable App viewport
    /// (automatically shrunk above the On-Screen Keyboard when OSK is visible).
    pub fn constrain_popup_geometry(
        &self,
        positioner: &PositionerState,
        parent_scale: f32,
    ) -> smithay::utils::Rectangle<i32, smithay::utils::Logical> {
        let (app_w, app_h) = self.app_size_at(parent_scale);
        let mut geom = positioner.get_geometry();

        // Ensure popup stays horizontally within [0, app_w] without needlessly shrinking width
        // (GTK4 popovers destroy themselves if configured narrower than their minimum width!)
        if geom.size.w > app_w {
            geom.size.w = app_w;
        }
        if geom.loc.x + geom.size.w > app_w {
            geom.loc.x = (app_w - geom.size.w).max(0);
        }
        if geom.loc.x < 0 {
            geom.loc.x = 0;
        }

        // Ensure popup stays vertically within [0, app_h] (never covered by OSK!)
        let anchor = positioner.anchor_rect;
        let space_above = anchor.loc.y.max(0);
        let space_below = (app_h - (anchor.loc.y + anchor.size.h)).max(0);
        let overflows_bottom = geom.loc.y + geom.size.h > app_h;
        let cramped_below_for_osk = self.has_osk_mapped() && space_below < 140 && space_above > space_below + 40;

        if overflows_bottom || cramped_below_for_osk {
            if space_above > space_below && space_above >= 80 {
                // Flip cleanly above the anchor so search input + results stay visible above OSK!
                geom.size.h = geom.size.h.min(space_above);
                geom.loc.y = (anchor.loc.y - geom.size.h).max(0);
            } else {
                // Keep below anchor (or shift up) and clamp height strictly above OSK
                if geom.loc.y > app_h - 80 {
                    geom.loc.y = (app_h - geom.size.h.min(app_h)).max(0);
                }
                geom.size.h = geom.size.h.min((app_h - geom.loc.y).max(60));
            }
        }
        if geom.loc.y < 0 {
            geom.loc.y = 0;
            geom.size.h = geom.size.h.min(app_h.max(60));
        }
        log::info!(
            "constrain_popup_geometry: app={}x{} osk={} anchor={:?} raw={:?} -> constrained={:?}",
            app_w,
            app_h,
            self.has_osk_mapped(),
            anchor,
            positioner.get_geometry(),
            geom
        );
        geom
    }

    /// The protocol id of `toplevel`'s window if it is shown on the desktop (window forwarding)
    pub fn forwarded_id(&self, toplevel: &ToplevelSurface) -> Option<u32> {
        self.space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t == toplevel))
            .map(window_protocol_id)
            .filter(|id| self.forwarded.contains_key(id))
    }

    /// Re-layout only running App windows & active popups (e.g. when the On-Screen Keyboard opens or closes)
    pub fn relayout_app_windows(&mut self) {
        let (pos, size) = self.geometry_for_role(ShellRole::App);
        let windows: Vec<Window> = self
            .space
            .elements()
            .filter(|w| window_shell_role(w) == ShellRole::App)
            .cloned()
            .collect();
        let _ = size;
        for window in windows {
            // on the nested desktop: its size is the desktop's
            if self.forwarded.contains_key(&window_protocol_id(&window)) {
                continue;
            }
            self.space.map_element(window.clone(), pos, false);
            let id = window_protocol_id(&window);
            let s = self.window_scale(id);
            // only the app being typed in makes room for the keyboard: a background app shrunk
            // with it and put to sleep before the keyboard closes would keep the short frame (a
            // half-height card in the app switcher until it wakes)
            let size = if self.active_app == Some(id) { self.app_size_at(s) } else { self.app_full_size_at(s) };
            if let Some(toplevel) = window.toplevel() {
                let changed = toplevel.with_pending_state(|state| {
                    let target = Some(size.into());
                    let changed = state.size != target || state.bounds != target;
                    state.size = target;
                    state.bounds = target;
                    changed
                });
                if changed {
                    toplevel.send_configure();
                }
            }
        }
        // Also re-constrain any currently open grabbed xdg_popups so dropdowns (like Weather Search)
        // immediately resize/reposition above the OSK when the keyboard appears!
        let popups: Vec<PopupSurface> = self.grabbed_popups.clone();
        for popup in popups {
            let positioner = popup.with_pending_state(|s| s.positioner);
            let scale = self.popup_parent_scale(&popup);
            let geom = self.constrain_popup_geometry(&positioner, scale);
            popup.with_pending_state(|state| {
                state.geometry = geom;
            });
            let _ = popup.send_configure();
        }
    }

    /// Re-layout all mapped windows when screen size changes
    pub fn relayout_all_windows(&mut self) {
        let windows: Vec<Window> = self.space.elements().cloned().collect();
        for window in windows {
            let role = window_shell_role(&window);
            if role == ShellRole::App && self.forwarded.contains_key(&window_protocol_id(&window)) {
                continue;
            }
            // the nested desktop keeps the monitor's size while a call has the panel back
            if role == ShellRole::Nested && !self.desktop_active {
                continue;
            }
            let (pos, mut size) = self.geometry_for_role(role);
            // an app keeps its own scale (a 1.2× window is configured 1.2× as wide, as everywhere
            // else): configured at the plain size it laid out at 360 dp while still drawn as 1.2×
            // — the browser showed enlarged until restarted, after every Android resume (Home key)
            if role == ShellRole::App {
                size = self.app_size_at(self.window_scale(window_protocol_id(&window)));
            }
            self.space.map_element(window.clone(), pos, false);
            if let Some(toplevel) = window.toplevel() {
                toplevel.with_pending_state(|state| {
                    state.size = Some(size.into());
                    state.bounds = Some(size.into());
                    // (back from the desktop: the phone's frame and states again)
                    if role == ShellRole::App {
                        use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode;
                        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
                        state.decoration_mode = Some(Mode::ServerSide);
                        state.states.unset(State::Fullscreen);
                        for st in [State::Activated, State::Maximized, State::TiledLeft, State::TiledRight, State::TiledTop, State::TiledBottom] {
                            state.states.set(st);
                        }
                    }
                });
                toplevel.send_configure();
            }
        }
    }

    pub fn window_app_id(window: &Window) -> String {
        window
            .wl_surface()
            .and_then(|s| {
                with_states(&s, |states| {
                    states
                        .data_map
                        .get::<XdgToplevelSurfaceData>()
                        .and_then(|d| d.lock().unwrap().app_id.clone())
                })
            })
            .unwrap_or_default()
    }

    /// Close the Android app now; the renderer frees its texture (`dropped_snapshots`)
    pub fn android_stop_now(&mut self) {
        if let Some((_, (px, py))) = self.android_touch2.take() {
            if let Some(s) = self.android.as_mut() {
                s.send(&format!("pu 1 {px:.1} {py:.1}"));
            }
        }
        if let Some((_, (px, py))) = self.android_touch.take() {
            if let Some(s) = self.android.as_mut() {
                s.send(&format!("u {px:.1} {py:.1}"));
            }
        }
        if let Some(s) = self.android.take() {
            self.dropped_snapshots.push(s.gid());
        }
        self.android_visible = false;
        self.android_hide_pending = false;
        self.android_stop_pending = false;
    }

    /// A surface slot no running Android app uses
    pub fn android_free_slot(&self) -> Option<u32> {
        let used = |slot| self.android.iter().chain(self.android_bg.iter()).any(|s| s.slot == slot);
        (0..crate::android_apps::SLOTS).find(|slot| !used(*slot))
    }

    /// Close a background Android app (desktop mode: its desktop window was closed)
    pub fn android_stop_bg(&mut self, slot: u32) {
        if let Some(i) = self.android_bg.iter().position(|s| s.slot == slot) {
            let s = self.android_bg.remove(i);
            self.dropped_snapshots.push(s.gid());
        }
    }

    /// The Android app is on screen (the shell's frame shows and no Linux app covers it)
    pub fn android_visible(&self) -> bool {
        self.android_visible && self.active_app.is_none() && self.android.is_some()
    }

    /// Screen rect (logical) of the Android app's content, if it is on screen
    pub fn android_screen_rect(&self) -> Option<(f64, f64, f64, f64)> {
        if !self.android_visible() {
            return None;
        }
        let home = self.space.elements().find(|w| window_shell_role(w) == ShellRole::Home)?;
        let loc = self.space.element_location(home)?;
        let (x, y, w, h) = self.android_rect;
        Some((loc.x as f64 + x, loc.y as f64 + y, w, h))
    }

    pub fn find_app_window(&self, id: u32) -> Option<Window> {
        self.space
            .elements()
            .find(|w| window_shell_role(w) == ShellRole::App && window_protocol_id(w) == id)
            .cloned()
    }

    /// Build the list of running non-shell Linux apps (MRU order) for the phone shell
    pub fn app_window_list(&self) -> Vec<WindowInfo> {
        let mut wins: Vec<&Window> = self
            .space
            .elements()
            .filter(|w| window_shell_role(w) == ShellRole::App)
            .collect();
        wins.sort_by_key(|w| {
            let id = window_protocol_id(w);
            self.app_mru.iter().position(|m| *m == id).unwrap_or(usize::MAX)
        });
        let mut out: Vec<WindowInfo> = wins
            .into_iter()
            .map(|w| {
                let id = window_protocol_id(w);
                let (title, app_id) = w
                    .wl_surface()
                    .map(|s| {
                        with_states(&s, |states| {
                            states
                                .data_map
                                .get::<XdgToplevelSurfaceData>()
                                .map(|d| {
                                    let g = d.lock().unwrap();
                                    (
                                        g.title.clone().unwrap_or_else(|| format!("App #{id}")),
                                        g.app_id.clone().unwrap_or_default(),
                                    )
                                })
                                .unwrap_or_else(|| (format!("App #{id}"), String::new()))
                        })
                    })
                    .unwrap_or_else(|| (format!("App #{id}"), String::new()));
                let pid = w
                    .wl_surface()
                    .and_then(|s| s.client())
                    .and_then(|c| c.get_credentials(&self.display_handle).ok())
                    .map(|cr| cr.pid)
                    .unwrap_or(0);
                WindowInfo {
                    id,
                    title,
                    app_id,
                    active: self.active_app == Some(id) || self.forwarded.contains_key(&id),
                    pid,
                    on_desktop: self.forwarded.contains_key(&id),
                    ghost: false,
                    scale: self.window_scale(id),
                    scale_auto: !self.user_app_scales.contains_key(&Self::window_app_id(w)),
                    drawn: w
                        .wl_surface()
                        .and_then(|s| {
                            smithay::backend::renderer::utils::with_renderer_surface_state(&s, |st| {
                                st.buffer().is_some()
                            })
                        })
                        .unwrap_or(false),
                }
            })
            .collect();
        for g in &self.ghosts {
            out.push(WindowInfo {
                id: g.id,
                title: g.title.clone(),
                app_id: g.app_id.clone(),
                active: false,
                pid: 0,
                on_desktop: false,
                ghost: true,
                scale: 1.0,
                scale_auto: true,
                drawn: true,
            });
        }
        out.sort_by_key(|w| self.app_mru.iter().position(|m| *m == w.id).unwrap_or(usize::MAX));
        out
    }
    
    /// Dismiss all grabbed popups (called when clicking outside popups)
    pub fn dismiss_grabbed_popups(&mut self) {
        log::info!("Dismissing {} grabbed popups", self.grabbed_popups.len());
        for popup in self.grabbed_popups.drain(..) {
            popup.send_popup_done();
        }
    }
    
    /// Check if there are any grabbed popups
    pub fn has_grabbed_popups(&self) -> bool {
        !self.grabbed_popups.is_empty()
    }
    
    /// Remove a specific popup from the grabbed list (called when popup is destroyed)
    pub fn remove_grabbed_popup(&mut self, surface: &WlSurface) {
        self.grabbed_popups.retain(|p| p.wl_surface() != surface);
    }
}

impl AppState {
    /// The `forward` seat (see forward_host.rs)
    pub fn ensure_forward_seat(&mut self) {
        if self.fwd_seat.is_none() {
            let dh = self.display_handle.clone();
            let mut seat = self.seat_state.new_wl_seat(&dh, "forward");
            let _ = seat.add_keyboard(Default::default(), 600, 30);
            let _ = seat.add_pointer();
            self.fwd_seat = Some(seat);
        }
    }

    fn send_preferred_scale(&self, surface: &WlSurface) {
        let scale = self.output.current_scale().integer_scale();
        smithay::wayland::compositor::with_states(surface, |data| {
            smithay::wayland::compositor::send_surface_state(surface, data, scale, smithay::utils::Transform::Normal)
        });
    }
}

smithay::delegate_compositor!(AppState);
smithay::delegate_shm!(AppState);
smithay::delegate_dmabuf!(AppState);
smithay::delegate_cursor_shape!(AppState);
// (cursor-shape's tablet tools: none here, the default does)
impl smithay::wayland::tablet_manager::TabletSeatHandler for AppState {}
smithay::delegate_output!(AppState);
smithay::delegate_xdg_shell!(AppState);
smithay::delegate_xdg_decoration!(AppState);
smithay::delegate_layer_shell!(AppState);
smithay::delegate_seat!(AppState);
smithay::delegate_text_input_manager!(AppState);
smithay::delegate_data_device!(AppState);
smithay::delegate_viewporter!(AppState);
smithay::delegate_xdg_foreign!(AppState);

impl smithay::wayland::xdg_foreign::XdgForeignHandler for AppState {
    fn xdg_foreign_state(&mut self) -> &mut smithay::wayland::xdg_foreign::XdgForeignState {
        &mut self.xdg_foreign_state
    }
}

/// The Back swipe from a side edge: the bubble (the shell's back-l / back-r window) slides out of
/// the edge at the finger and grows as the swipe nears Back; past `BACK_COMMIT` it is armed (a
/// tick of vibration) and Back happens on release. After the finger lifts it leaves: shrinking
/// back into the edge (cancelled) or swelling and fading (Back)
#[derive(Debug, Clone, Copy)]
pub struct BackIndicator {
    pub left: bool,
    /// The finger's height (logical)
    pub y: f64,
    /// How far the swipe has come: 0 at the edge, 1 at `BACK_COMMIT` (more beyond)
    pub pull: f64,
    pub armed: bool,
    /// When the finger lifted, and whether that was Back
    pub released: Option<(std::time::Instant, bool)>,
}

/// How far above the finger the bubble sits (logical px)
pub const BACK_LIFT: f64 = 64.0;
/// How far (logical px) a Back swipe goes before it counts
pub const BACK_COMMIT: f64 = 80.0;
/// How long the bubble takes to leave after the finger lifts
pub const BACK_EXIT: std::time::Duration = std::time::Duration::from_millis(200);

impl BackIndicator {
    /// (x, y, scale, alpha) of the bubble's window now, on a screen `screen_w` wide
    pub fn frame(&self, screen_w: f64) -> (f64, f64, f64, f64) {
        let size = SHELL_BACK_SIZE as f64;
        let ease = |t: f64| 1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3);
        // visible share: follows the finger (with a little give past the commit point)
        let mut t = ease(self.pull.min(1.0)) + (self.pull - 1.0).max(0.0) * 0.08;
        let mut scale = 0.62 + 0.38 * ease(self.pull.min(1.0)) + if self.armed { 0.10 } else { 0.0 };
        let mut alpha = (self.pull * 1.6).min(1.0);
        if let Some((at, back)) = self.released {
            let k = (at.elapsed().as_secs_f64() / BACK_EXIT.as_secs_f64()).clamp(0.0, 1.0);
            if back {
                // Back: it swells a little and fades where it is
                scale *= 1.0 + 0.25 * k;
                alpha *= 1.0 - k;
            } else {
                // cancelled: it slides back into the edge
                t *= 1.0 - ease(k);
                alpha *= 1.0 - k;
            }
        }
        // from just outside the edge to 14 px in
        let inset = -size + (size + 14.0) * t;
        let x = if self.left { inset } else { screen_w - size - inset };
        // above the finger, where it can be seen (not under the thumb); kept off the status bar
        let y = (self.y - BACK_LIFT - size / 2.0).max(SHELL_STATUS_BAR_H as f64 + 8.0);
        (x, y, scale, alpha)
    }

    pub fn done(&self) -> bool {
        self.released.is_some_and(|(at, _)| at.elapsed() >= BACK_EXIT)
    }
}
