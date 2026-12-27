//! Android input: touches become gestures (edge swipes, home swipe, panels, Back) or Wayland touches; desktop mode's mouse

use super::*;

/// Buttons held at the last mouse event (Android's button state bits)
pub(super) static MOUSE_BUTTONS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// A mouse event in desktop mode → cursor motion, buttons (by the change in the held buttons) and wheel
pub(super) fn handle_mouse(compositor: &mut WaylandCompositor, motion: &android_activity::input::MotionEvent) {
    let ptr = motion.pointer_at_index(0);
    if motion.source() == Source::MouseRelative {
        // captured: x / y are the motion since the last event (device counts), with a light
        // acceleration so a big monitor is crossed without lifting the mouse
        let (dx, dy) = (ptr.x() as f64, ptr.y() as f64);
        let speed = (dx * dx + dy * dy).sqrt();
        let k = 1.0 + (speed / 12.0).min(1.5);
        compositor.mouse_move(None, (dx * k, dy * k));
    } else {
        // Android's own pointer on the panel, mapped onto the monitor
        let (ix, iy) = desktop::input_map(crate::display_scale::scale() as f64);
        compositor.mouse_move(Some((ptr.x() as f64 * ix, ptr.y() as f64 * iy)), (0.0, 0.0));
    }
    if motion.action() == MotionAction::Scroll {
        let v = ptr.axis_value(Axis::Vscroll) as f64;
        let h = ptr.axis_value(Axis::Hscroll) as f64;
        if v != 0.0 || h != 0.0 {
            compositor.mouse_scroll(h, v);
        }
    }
    // Android button bits → Linux codes: primary, secondary, tertiary, back, forward
    const MAP: [(u32, u32); 5] = [(1, 0x110), (2, 0x111), (4, 0x112), (8, 0x116), (16, 0x115)];
    let mut now = motion.button_state().0;
    // a press without button bits (injected input, some touchpads): the primary button
    match motion.action() {
        MotionAction::Down if now == 0 => now = 1,
        MotionAction::Move if now == 0 && MOUSE_BUTTONS.load(std::sync::atomic::Ordering::Relaxed) == 1 => now = 1,
        _ => {}
    }
    let before = MOUSE_BUTTONS.swap(now, std::sync::atomic::Ordering::Relaxed);
    for (bit, code) in MAP {
        if (now ^ before) & bit != 0 {
            compositor.mouse_button(code, now & bit != 0);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum ActiveGesture {
    None,
    /// Continuous 1:1 finger-tracked Control Center drag (started_open = true if closing)
    ShadeDrag { started_open: bool },
    /// Continuous 1:1 finger-tracked App Drawer drag on Homescreen
    DrawerDrag { started_open: bool },
    /// Continuous 1:1 finger-tracked bottom-edge swipe-up to shrink app -> Home
    HomeSwipe,
    /// A side edge's swipe inward: the Back bubble follows the finger; Back on release once armed
    BackSwipe { left: bool },
    /// Touch inside the open app switcher. `card` = card under the finger at touch-down,
    /// `mode` 0 = undecided, 1 = horizontal carousel scroll, 2 = vertical card flick-away,
    /// `forwarded` = touch was also sent to the switcher overlay window (buttons).
    Switcher { card: Option<u32>, mode: u8, scroll_start: f32, forwarded: bool },
    /// Horizontal swipe along the home bar: quick switch to the previous app
    QuickSwitch,
    /// On Home, up from the bottom strip: drag and hold opens the app switcher (a quick flick
    /// does nothing; the App Library opens from swipes higher up). Out of an Android app's frame
    /// (part of the shell's Home) the same, and a flick goes Home.
    HomeEdgeSwitcher,
    /// One-shot gesture already fired (e.g. side-edge back or OSK dismiss)
    Consumed,
}

impl Default for ActiveGesture {
    fn default() -> Self {
        Self::None
    }
}

pub(super) struct EdgeGestureTracker {
    volume_held: u8,
    volume_pending: bool,
    pub(super) pointer: Option<(i32, f64, f64)>,
    pub(super) last_y: f64,
    pub(super) last_time: std::time::Instant,
    /// The last touch event's own time (ns, CLOCK_MONOTONIC): velocities from the touchscreen's
    /// timing, not from when batches of events happened to reach us
    pub(super) last_event_ns: i64,
    pub(super) velocity_p: f32,
    pub(super) active: ActiveGesture,
    /// Velocity estimate in dp/s (x, y) for carousel/card flicks
    pub(super) vel_xy: (f64, f64),
    pub(super) last_x: f64,
    /// When the finger started pausing during a home swipe (arms the app switcher)
    pub(super) pause_since: Option<std::time::Instant>,
    /// Touch-down time (long-press detection in the switcher)
    pub(super) down_time: std::time::Instant,
    /// Unlock can restore Home or an app before the unlocking finger lifts.
    lock_touch: bool,
    overlay_touch: bool,
    /// Relayout during a scroll must not turn it into a dismissal.
    shade_can_close: bool,
    /// The touch began on the App Library grabber, independently of the list.
    drawer_grabber: bool,
    /// The App Library list was scrolled to the very top when this touch began
    pub(super) drawer_top_at_down: bool,
    /// Android's edge hold-off: a touch that began in a side strip over an app isn't given to the
    /// app until it's clearly not the Back swipe (else the app saw a press — a menu closed by an
    /// "outside press", a row pressed — and then Back on top)
    pub(super) edge_held: bool,
    /// This pull from the top edge already had Android's transient status bar dropped
    pub(super) bars_dropped: bool,
}

impl Default for EdgeGestureTracker {
    fn default() -> Self {
        Self {
            volume_held: 0,
            volume_pending: false,
            pointer: None,
            last_y: 0.0,
            last_time: std::time::Instant::now(),
            last_event_ns: 0,
            velocity_p: 0.0,
            active: ActiveGesture::None,
            vel_xy: (0.0, 0.0),
            last_x: 0.0,
            pause_since: None,
            down_time: std::time::Instant::now(),
            edge_held: false,
            bars_dropped: false,
            lock_touch: false,
            overlay_touch: false,
            shade_can_close: false,
            drawer_grabber: false,
            drawer_top_at_down: true,
        }
    }
}

const SHADE_DRAG_DIST: f64 = 340.0;

impl EdgeGestureTracker {
    fn panel_lift_velocity(&self, y: f64, event_ns: i64) -> f64 {
        let age_ns = event_ns.saturating_sub(self.last_event_ns);
        if age_ns > 60_000_000 {
            return 0.0; // the finger rested before lifting
        }
        let dy = y - self.last_y;
        if dy.abs() > 0.5 && age_ns > 0 {
            self.vel_xy.1 * 0.5 + dy / (age_ns as f64 / 1e9).max(0.002) * 0.5
        } else {
            self.vel_xy.1
        }
    }
}

fn drawer_follow(dy: f64, closing: bool, travel: f64) -> f32 {
    let fraction = if closing { 1.0 - dy / travel } else { -dy / SHADE_DRAG_DIST };
    fraction.clamp(0.0, 1.0) as f32
}

pub(super) fn handle_input_events(
    app: &AndroidApp,
    compositor: &mut WaylandCompositor,
    gestures: &mut EdgeGestureTracker,
    screen_logical: (f64, f64),
) {
    let Ok(mut iter) = app.input_events_iter() else {
        return;
    };

    let (screen_w, screen_h) = screen_logical;
    // Android ViewConfiguration standard touch slop (8dp)
    const TOUCH_SLOP: f64 = 8.0;
    /// Pull needed before a downward drag closes the App Library (normal scrolls stay scrolls)
    const DRAWER_PULL_SLOP: f64 = 40.0;
    // The full-screen drawer slides its own height when dismissed by dragging.
    let drawer_dist = screen_h.max(200.0);
    // The Control Center's edge follows the finger: a pull of the panel's whole travel opens it
    let shade_dist = {
        let (style, geo) = crate::shell_style::current();
        if style == crate::shell_style::ShellStyle::Frame { (screen_h - geo.top).max(200.0) } else { screen_h.max(200.0) }
    };
    const HOME_SWIPE_DIST: f64 = compositor::HOME_SWIPE_DIST;
/// On Home, the bottom strip whose upward drag-and-hold opens the app switcher (logical px)
pub(super) const HOME_EDGE_STRIP: f64 = 60.0;
/// The side strips the Back swipe starts in (see gesture 6)
pub(super) const BACK_EDGE: f64 = 16.0;
/// How far inward a finger from a side strip moves before it is the Back swipe (logical px)
pub(super) const BACK_START: f64 = 14.0;

    loop {
        if !iter.next(|event| match event {
            // desktop mode: a mouse drives the pointer on the monitor (captured: relative motion)
            InputEvent::MotionEvent(motion)
                if desktop::active() && matches!(motion.source(), Source::Mouse | Source::MouseRelative) =>
            {
                handle_mouse(compositor, &motion);
                InputStatus::Handled
            }
            // ... and with the nested desktop up, the panel is its touchpad
            InputEvent::MotionEvent(motion) if desktop::active() && compositor.nested_desktop() => {
                crate::touchpad::handle(compositor, &motion);
                InputStatus::Handled
            }
            InputEvent::MotionEvent(motion) => {
                // panel pixels → logical (in desktop mode: onto the monitor)
                let (ix, iy) = desktop::input_map(crate::display_scale::scale() as f64);
                match motion.action() {
                    MotionAction::Down => {
                        let idx = motion.pointer_index();
                        let ptr = motion.pointer_at_index(idx);
                        let x = ptr.x() as f64 * ix;
                        let y = ptr.y() as f64 * iy;
                        gestures.pointer = Some((ptr.pointer_id(), x, y));
                        hardware_bridge::note_touch_down(x / screen_w, y);
                        gestures.last_y = y;
                        gestures.last_time = std::time::Instant::now();
                        gestures.last_event_ns = motion.event_time();
                        gestures.velocity_p = 0.0;
                        gestures.vel_xy = (0.0, 0.0);
                        gestures.last_x = x;
                        gestures.pause_since = None;
                        gestures.down_time = std::time::Instant::now();
                        gestures.bars_dropped = false;
                        gestures.overlay_touch = compositor.hud_contains(x, y);
                        gestures.lock_touch = hardware_bridge::statusbar::locked();
                        gestures.shade_can_close = y >= compositor.shade_dismiss_from();
                        // Match the shell's grabber padding and height.
                        let grabber_top = f64::from(compositor::effective_status_bar_h()) + 6.0;
                        gestures.drawer_grabber = (grabber_top..grabber_top + 16.0).contains(&y)
                            && (14.0..screen_w - 14.0).contains(&x);
                        gestures.drawer_top_at_down = hardware_bridge::drawer_at_top();
                        gestures.edge_held = false;
                        // a touch outside the volume HUD closes it (and goes on to what's under it,
                        // as with Android's volume panel)
                        if compositor.volume_hud_shown() && !compositor.hud_contains(x, y) {
                            hardware_bridge::send_gesture("hud_outside");
                        }
                        // Absorb touches while Shade/Drawer is animating closed so panel
                        // dismissal can never leak a stray tap/long-press onto Homescreen!
                        if compositor.is_overlay_closing() {
                            gestures.active = ActiveGesture::Consumed;
                        } else if compositor.is_switcher_open() {
                            let card = if y >= screen_h - 46.0 {
                                None
                            } else {
                                compositor.switcher_card_at(x, y)
                            };
                            let forwarded = card.is_none() && y < screen_h - 46.0;
                            if forwarded {
                                compositor.touch_down(x, y, ptr.pointer_id());
                            }
                            gestures.active = ActiveGesture::Switcher {
                                card,
                                mode: 0,
                                scroll_start: 0.0,
                                forwarded,
                            };
                        } else {
                            gestures.active = ActiveGesture::None;
                            gestures.edge_held = (compositor.has_active_app() || compositor.is_drawer_open())
                                && !compositor.is_shade_open()
                                && (x <= BACK_EDGE || x >= screen_w - BACK_EDGE)
                                // keyboard keys reach the edges: they keep their immediate presses
                                && compositor.osk_top().is_none_or(|top| y < top);
                            if !gestures.edge_held {
                                compositor.touch_down(x, y, ptr.pointer_id());
                            }
                        }
                    }
                    MotionAction::PointerDown => {
                        compositor.note_multi_touch();
                        let idx = motion.pointer_index();
                        let ptr = motion.pointer_at_index(idx);
                        let x = ptr.x() as f64 * ix;
                        let y = ptr.y() as f64 * iy;
                        if gestures.active == ActiveGesture::None {
                            if gestures.edge_held {
                                // a second finger: not a Back swipe; the held first finger goes first
                                gestures.edge_held = false;
                                if let Some((gid, sx, sy)) = gestures.pointer {
                                    compositor.touch_down(sx, sy, gid);
                                }
                            }
                            compositor.touch_down(x, y, ptr.pointer_id());
                        }
                    }
                    MotionAction::Move => {
                        if motion.pointer_count() > 1 {
                            compositor.note_multi_touch();
                        }
                        if let Some((gid, sx, sy)) = gestures.pointer {
                            for ptr in motion.pointers() {
                                if ptr.pointer_id() == gid {
                                    let x = ptr.x() as f64 * ix;
                                    let y = ptr.y() as f64 * iy;
                                    let dx = x - sx;
                                    let dy = y - sy;
                                    let now = std::time::Instant::now();
                                    let ev_ns = motion.event_time();
                                    let dt = if gestures.last_event_ns > 0 && ev_ns > gestures.last_event_ns {
                                        ((ev_ns - gestures.last_event_ns) as f64 / 1e9).max(0.002)
                                    } else {
                                        now.duration_since(gestures.last_time).as_secs_f64().max(0.002)
                                    };
                                    gestures.last_event_ns = ev_ns;
                                    let step_dy = y - gestures.last_y;
                                    let step_dx = x - gestures.last_x;
                                    gestures.last_y = y;
                                    gestures.last_x = x;
                                    gestures.last_time = now;
                                    gestures.vel_xy = (
                                        gestures.vel_xy.0 * 0.5 + (step_dx / dt) * 0.5,
                                        gestures.vel_xy.1 * 0.5 + (step_dy / dt) * 0.5,
                                    );

                                    match gestures.active {
                                        ActiveGesture::None if gestures.lock_touch && !hardware_bridge::statusbar::locked() => {
                                            compositor.touch_cancel();
                                            gestures.active = ActiveGesture::Consumed;
                                        }
                                        ActiveGesture::None => {
                                            let shade_open = compositor.is_shade_open();
                                            let drawer_open = compositor.is_drawer_open();
                                            let home_gestures = !gestures.lock_touch && compositor.home_gestures_enabled();
                                            let on_bare_home = !shade_open
                                                && !drawer_open
                                                && !compositor.has_active_app()
                                                && !compositor.has_osk()
                                                && home_gestures
                                                && !compositor.in_home_exclusion(sx, sy);
                                            // 0. The volume HUD takes its own touches (its slider)
                                            if gestures.overlay_touch {
                                            }
                                            // 1. Top-edge drag DOWN (anywhere) OR drag DOWN anywhere on bare Homescreen -> Control Center!
                                            // (from the top edge's right half: notifications)
                                            else if !shade_open
                                                && !drawer_open
                                                && (sy <= 64.0 || on_bare_home)
                                                && dy >= TOUCH_SLOP
                                                && dy > dx.abs() * 1.15
                                            {
                                                gestures.active =
                                                    ActiveGesture::ShadeDrag { started_open: false };
                                                compositor.touch_cancel();
                                                hardware_bridge::send_gesture(if sy <= 64.0 && sx >= screen_w * 0.5 {
                                                    "shade_tab_notifs"
                                                } else {
                                                    "shade_tab_controls"
                                                });
                                                let p = shade_follow(dy / shade_dist);
                                                let v = (step_dy / SHADE_DRAG_DIST / dt) as f32;
                                                gestures.velocity_p = v;
                                                compositor.shade_drag_update(p, v);
                                            }
                                            // 2a. Shade open: horizontal flick LEFT / RIGHT -> switch Control / Apps / Notifs tabs!
                                            // Only trigger from side edges, top header, or lower empty area so
                                            // horizontal swipes on Notification cards (dismiss), Recents cards (close),
                                            // and the Brightness slider work smoothly without interference!
                                            // (in the middle notifications swipe away sideways; along the bottom
                                            // strip a flick switches tabs again, when there are tabs)
                                            else if shade_open && compositor.shade_tabs()
                                                && (sx <= 24.0
                                                    || sx >= screen_w - 24.0
                                                    || sy <= 140.0
                                                    || sy >= screen_h - 120.0)
                                                && dx.abs() >= 32.0
                                                && dx.abs() > dy.abs() * 1.35
                                            {
                                                gestures.active = ActiveGesture::Consumed;
                                                compositor.touch_cancel();
                                                if dx < 0.0 {
                                                    hardware_bridge::send_gesture("shade_tab_next");
                                                } else {
                                                    hardware_bridge::send_gesture("shade_tab_prev");
                                                }
                                            }
                                            // 2b. Shade open: drag UP from lower scrim or bottom bar -> interactive dismiss
                                            else if shade_open
                                                && gestures.shade_can_close
                                                && dy <= -TOUCH_SLOP
                                                && (-dy) > dx.abs() * 1.1
                                            {
                                                gestures.active =
                                                    ActiveGesture::ShadeDrag { started_open: true };
                                                compositor.touch_cancel();
                                                let p = shade_follow(1.0 + dy / shade_dist);
                                                let v = (step_dy / SHADE_DRAG_DIST / dt) as f32;
                                                gestures.velocity_p = v;
                                                compositor.shade_drag_update(p, v);
                                            }
                                            // 3. The grabber always dismisses; the list hands a downward
                                            // pull over only if it was already at the top on touch-down.
                                            else if drawer_open
                                                && (!compositor.has_osk() || sy < screen_h - 260.0)
                                                && dy > dx.abs() * 1.4
                                                && (gestures.drawer_grabber && dy >= TOUCH_SLOP
                                                    || gestures.drawer_top_at_down
                                                        && hardware_bridge::drawer_at_top()
                                                        && dy >= DRAWER_PULL_SLOP)
                                            {
                                                gestures.active =
                                                    ActiveGesture::DrawerDrag { started_open: true };
                                                compositor.touch_cancel();
                                                compositor.state.anims.drawer_slide_close = true;
                                                // Don't jump when taking over a pull from the list.
                                                let origin = if gestures.drawer_grabber { sy } else { y - TOUCH_SLOP };
                                                gestures.pointer = Some((gid, sx, origin));
                                                let p = drawer_follow(y - origin, true, drawer_dist);
                                                compositor.drawer_drag_update(p, (-step_dy / dt / drawer_dist) as f32);
                                            }
                                            // 3b. Home-bar horizontal swipe inside an app -> quick switch (iOS)
                                            else if !shade_open
                                                && !drawer_open
                                                && sy >= screen_h - 46.0
                                                && sx > 24.0
                                                && sx < screen_w - 24.0
                                                && compositor.has_active_app()
                                                && !compositor.has_osk()
                                                && dx.abs() >= 18.0
                                                && dx.abs() > dy.abs() * 1.4
                                                && compositor.can_quick_switch()
                                            {
                                                gestures.active = ActiveGesture::QuickSwitch;
                                                compositor.touch_cancel();
                                                compositor.quick_switch_drag(dx as f32);
                                            }
                                            // 4. Bottom-edge drag UP -> interactive app shrink-to-Home (or dismiss OSK/Drawer/Builtin)
                                            // (on bare Home the strip is taller: there it opens the switcher)
                                            else if !shade_open
                                                && sy >= screen_h - if on_bare_home { HOME_EDGE_STRIP } else { 46.0 }
                                                && dy <= -TOUCH_SLOP
                                                && (-dy) > dx.abs() * 1.05
                                            {
                                                compositor.touch_cancel();
                                                if compositor.has_osk() && !compositor.has_active_app() {
                                                    gestures.active = ActiveGesture::Consumed;
                                                    hardware_bridge::send_gesture("swipe_up_home");
                                                } else if drawer_open {
                                                    gestures.active = ActiveGesture::Consumed;
                                                    compositor.drawer_drag_update(0.3, -2.0);
                                                    compositor.drawer_drag_end(true, Some(-2.2));
                                                } else if compositor.has_active_app() {
                                                    // In an app the same swipe goes Home even with the keyboard
                                                    // up (iOS / Android); the keyboard just goes away with it
                                                    if compositor.has_osk() {
                                                        hardware_bridge::send_gesture("osk_hide");
                                                    }
                                                    gestures.active = ActiveGesture::HomeSwipe;
                                                    compositor.state.anims.home_grab = (sx, sy);
                                                    let p = (-dy / HOME_SWIPE_DIST).max(0.0) as f32;
                                                    let v = (-step_dy / HOME_SWIPE_DIST / dt) as f32;
                                                    gestures.velocity_p = v;
                                                    compositor.home_swipe_update(p, dx as f32, v);
                                                    compositor.home_swipe_sample(ev_ns, p, dx as f32, true);
                                                } else if !home_gestures && (gestures.lock_touch || !compositor.android_visible()) {
                                                    // Inside Settings/Phone/Messages -> bottom swipe up returns Home
                                                    gestures.active = ActiveGesture::Consumed;
                                                    hardware_bridge::send_gesture("swipe_up_home");
                                                } else {
                                                    // On bare Home or an Android app: drag up and hold -> app switcher
                                                    gestures.active = ActiveGesture::HomeEdgeSwitcher;
                                                    gestures.pause_since = None;
                                                }
                                            }
                                            // 5. Bare Homescreen flick UP anywhere -> interactive App Drawer reveal!
                                            // Triggers at Android's 8dp touch slop so a quick flick NEVER launches an app!
                                            else if on_bare_home
                                                && sy > 60.0
                                                && dy <= -TOUCH_SLOP
                                                && (-dy) > dx.abs() * 1.1
                                            {
                                                gestures.active =
                                                    ActiveGesture::DrawerDrag { started_open: false };
                                                compositor.touch_cancel();
                                                let p = (-dy / SHADE_DRAG_DIST).clamp(0.0, 1.0) as f32;
                                                let v = (-step_dy / SHADE_DRAG_DIST / dt) as f32;
                                                gestures.velocity_p = v;
                                                compositor.drawer_drag_update(p, v);
                                            }
                                            // 6. Left/Right edge swipe inward -> Back (not when Shade is open, since
                                            // horizontal flick switches tabs): the bubble follows the finger out of the
                                            // edge and Back comes on release once it is armed (pulled past BACK_COMMIT)
                                            else if (!shade_open || !compositor.shade_tabs())
                                                && ((sx <= BACK_EDGE && dx >= BACK_START)
                                                    || (sx >= screen_w - BACK_EDGE && dx <= -BACK_START))
                                                && dx.abs() > dy.abs() * 1.25
                                            {
                                                compositor.touch_cancel();
                                                // The shell dismisses the keyboard before closing search.
                                                let left = sx <= BACK_EDGE;
                                                gestures.active = ActiveGesture::BackSwipe { left };
                                                compositor.back_swipe_update(left, y, if left { dx } else { -dx });
                                            }
                                        }
                                        ActiveGesture::BackSwipe { left } => {
                                            compositor.back_swipe_update(left, y, if left { dx } else { -dx });
                                        }
                                        ActiveGesture::ShadeDrag { started_open } => {
                                            let p = shade_follow(if started_open {
                                                1.0 + dy / shade_dist
                                            } else {
                                                dy / shade_dist
                                            });
                                            let inst_v = (step_dy / SHADE_DRAG_DIST / dt) as f32;
                                            gestures.velocity_p =
                                                gestures.velocity_p * 0.55 + inst_v * 0.45;
                                            compositor.shade_drag_update(p, gestures.velocity_p);
                                            // A quick pull from the very top is also Android's swipe for its
                                            // (hidden) bars: it shows its empty status bar, a faded band, for
                                            // ~2 s. Drop it as soon as Android has shown it (it takes a swipe
                                            // of ~24 dp within 500 ms), not when the finger lifts.
                                            if !started_open && sy <= 64.0 && !gestures.bars_dropped {
                                                let swipe = 24.0 * crate::display_scale::density() as f64
                                                    / 160.0 / crate::display_scale::scale() as f64;
                                                if dy >= swipe + 4.0 {
                                                    gestures.bars_dropped = true;
                                                    if gestures.down_time.elapsed() < std::time::Duration::from_millis(700) {
                                                        drop_transient_bars_soon(120);
                                                    }
                                                }
                                            }
                                        }
                                        ActiveGesture::DrawerDrag { started_open } => {
                                            let p = drawer_follow(dy, started_open, drawer_dist);
                                            let travel = if started_open { drawer_dist } else { SHADE_DRAG_DIST };
                                            compositor.drawer_drag_update(p, (-gestures.vel_xy.1 / travel) as f32);
                                        }
                                        ActiveGesture::Switcher { card, mode, scroll_start, forwarded } => {
                                            let mut mode = mode;
                                            let mut scroll_start = scroll_start;
                                            if mode == 0 {
                                                if dx.abs() >= 10.0 && dx.abs() > dy.abs() {
                                                    mode = 1;
                                                    scroll_start = compositor.switcher_scroll_begin();
                                                } else if card.is_some() && dy <= -10.0 && (-dy) > dx.abs() {
                                                    mode = 2;
                                                } else if sy >= screen_h - 46.0 && dy <= -24.0 {
                                                    // Bottom-edge swipe up inside switcher -> Home
                                                    mode = 3;
                                                    compositor.switcher_close_home();
                                                }
                                                if mode != 0 && forwarded {
                                                    compositor.touch_cancel();
                                                }
                                            }
                                            match mode {
                                                1 => compositor.switcher_scroll_update(scroll_start, dx),
                                                2 => {
                                                    if let Some(id) = card {
                                                        compositor.card_dismiss_update(id, dy);
                                                    }
                                                }
                                                _ => {}
                                            }
                                            gestures.active = ActiveGesture::Switcher {
                                                card,
                                                mode,
                                                scroll_start,
                                                forwarded,
                                            };
                                        }
                                        ActiveGesture::HomeSwipe => {
                                            let p = (-dy / HOME_SWIPE_DIST).max(0.0) as f32;
                                            let inst_v = (-step_dy / HOME_SWIPE_DIST / dt) as f32;
                                            gestures.velocity_p =
                                                gestures.velocity_p * 0.55 + inst_v * 0.45;
                                            // iOS: pausing mid-swipe arms the app switcher
                                            let slow = gestures.velocity_p.abs() < 0.55
                                                && (step_dy.abs() / dt) < 220.0;
                                            if p <= 0.08 {
                                                compositor.switcher_arm(false);
                                                gestures.pause_since = None;
                                            } else if p > 0.10 && slow {
                                                let since = *gestures
                                                    .pause_since
                                                    .get_or_insert_with(std::time::Instant::now);
                                                if since.elapsed() >= std::time::Duration::from_millis(110) {
                                                    compositor.switcher_arm(true);
                                                }
                                            } else {
                                                gestures.pause_since = None;
                                            }
                                            compositor.home_swipe_update(p, dx as f32, gestures.velocity_p);
                                            compositor.home_swipe_sample(ev_ns, p, dx as f32, false);
                                        }
                                        ActiveGesture::QuickSwitch => {
                                            compositor.quick_switch_drag(dx as f32);
                                        }
                                        ActiveGesture::HomeEdgeSwitcher => {
                                            // Pausing after a short drag arms the switcher (like in apps)
                                            let slow = (step_dy.abs() / dt) < 220.0;
                                            if -dy >= 24.0 && slow {
                                                let since = *gestures
                                                    .pause_since
                                                    .get_or_insert_with(std::time::Instant::now);
                                                if since.elapsed() >= std::time::Duration::from_millis(110) {
                                                    compositor.switcher_arm(true);
                                                }
                                            } else {
                                                gestures.pause_since = None;
                                            }
                                            if dy > -12.0 {
                                                // dragged back down: not a switcher pull
                                                compositor.switcher_arm(false);
                                            }
                                        }
                                        ActiveGesture::Consumed => {}
                                    }
                                    break;
                                }
                            }
                        }
                        if gestures.edge_held {
                            if gestures.active != ActiveGesture::None {
                                // it was the Back swipe (or another system gesture): the app never saw it
                                gestures.edge_held = false;
                            } else if let Some((gid, sx, sy)) = gestures.pointer {
                                let (x, y) = (gestures.last_x, gestures.last_y);
                                let (dx, dy) = (x - sx, y - sy);
                                let inward = if sx <= BACK_EDGE { dx } else { -dx };
                                // not a Back swipe after all: vertical, or away from the screen
                                if (dy.abs() > TOUCH_SLOP && dy.abs() > dx.abs()) || inward < -TOUCH_SLOP {
                                    gestures.edge_held = false;
                                    compositor.touch_down(sx, sy, gid);
                                }
                            }
                        }
                        if gestures.active == ActiveGesture::None && !gestures.edge_held {
                            for ptr in motion.pointers() {
                                let x = ptr.x() as f64 * ix;
                                let y = ptr.y() as f64 * iy;
                                compositor.touch_move(x, y, ptr.pointer_id());
                            }
                        }
                    }
                    MotionAction::Up => {
                        let idx = motion.pointer_index();
                        let ptr = motion.pointer_at_index(idx);
                        let x = ptr.x() as f64 * ix;
                        let y = ptr.y() as f64 * iy;
                        let prev = gestures.active;
                        let start = gestures.pointer.take();
                        gestures.active = ActiveGesture::None;
                        if prev == ActiveGesture::None
                            && start.is_some_and(|(_, sx, sy)| (x - sx).hypot(y - sy) <= TOUCH_SLOP)
                        {
                            compositor.note_single_tap(gestures.down_time, x, y);
                        }
                        match prev {
                            ActiveGesture::None => {
                                // Android TouchSlop guard on bare Homescreen: if finger moved > 8dp
                                // before lifting without locking a gesture, cancel instead of clicking!
                                let on_bare_home = !compositor.is_shade_open()
                                    && !compositor.is_drawer_open()
                                    && !compositor.has_active_app()
                                    && !compositor.has_osk()
                                    && compositor.home_gestures_enabled();
                                let moved_past_slop = start
                                    .map(|(_, sx, sy)| (x - sx).hypot(y - sy) > TOUCH_SLOP)
                                    .unwrap_or(false);
                                if gestures.edge_held {
                                    // a tap in the edge strip (no Back swipe): the app gets it whole
                                    gestures.edge_held = false;
                                    if let Some((_, sx, sy)) = start {
                                        compositor.touch_down(sx, sy, ptr.pointer_id());
                                        compositor.touch_up(x, y, ptr.pointer_id());
                                    }
                                } else if on_bare_home && moved_past_slop && !gestures.overlay_touch {
                                    compositor.touch_cancel();
                                } else {
                                    compositor.touch_up(x, y, ptr.pointer_id());
                                }
                            }
                            ActiveGesture::BackSwipe { .. } => {
                                if compositor.back_swipe_end(true) {
                                    hardware_bridge::send_gesture("swipe_back");
                                }
                            }
                            ActiveGesture::ShadeDrag { started_open } => {
                                let v = gestures.panel_lift_velocity(y, motion.event_time());
                                if let Some((_, _, sy)) = start {
                                    let p = shade_follow(if started_open { 1.0 + (y - sy) / shade_dist } else { (y - sy) / shade_dist });
                                    compositor.shade_drag_update(p, (v / shade_dist) as f32);
                                }
                                compositor.shade_drag_end(started_open, Some((v / SHADE_DRAG_DIST) as f32));
                                // a pull from the very top: Android showed its (empty) status bar
                                // for it, which takes the top edge's touches for ~2 s; it goes now
                                // (unless it was dropped during the pull)
                                if !started_open && !gestures.bars_dropped && start.is_some_and(|(_, _, sy)| sy <= 64.0) {
                                    drop_transient_bars_soon(0);
                                }
                            }
                            ActiveGesture::DrawerDrag { started_open } => {
                                let v = -gestures.panel_lift_velocity(y, motion.event_time());
                                if let Some((_, _, sy)) = start {
                                    let p = drawer_follow(y - sy, started_open, drawer_dist);
                                    let travel = if started_open { drawer_dist } else { SHADE_DRAG_DIST };
                                    compositor.drawer_drag_update(p, (v / travel) as f32);
                                }
                                compositor.drawer_drag_end(started_open, Some((v / SHADE_DRAG_DIST) as f32));
                            }
                            ActiveGesture::HomeSwipe => {
                                let v_up = -gestures.vel_xy.1;
                                if compositor.is_switcher_armed() && v_up < 1400.0 {
                                    compositor.switcher_open(true);
                                } else {
                                    compositor.switcher_arm(false);
                                    compositor.home_swipe_end();
                                }
                            }
                            ActiveGesture::QuickSwitch => {
                                compositor.quick_switch_end(gestures.vel_xy.0 as f32);
                            }
                            ActiveGesture::HomeEdgeSwitcher => {
                                if compositor.is_switcher_armed() {
                                    compositor.switcher_open(false);
                                } else if compositor.android_visible()
                                    && start.is_some_and(|(_, _, sy)| sy - y > TOUCH_SLOP)
                                    && gestures.vel_xy.1 < 60.0
                                {
                                    // (not when the finger came back down)
                                    hardware_bridge::send_gesture("swipe_up_home");
                                }
                            }
                            ActiveGesture::Switcher { card, mode, forwarded, .. } => match mode {
                                0 => {
                                    if let Some(id) = card {
                                        compositor.switcher_close_to(id);
                                    } else if forwarded {
                                        compositor.touch_up(x, y, ptr.pointer_id());
                                    } else {
                                        // A plain tap in the bottom strip (not a swipe): it belongs to the
                                        // nav bar's buttons (back / switcher / keyboard)
                                        compositor.touch_down(x, y, ptr.pointer_id());
                                        compositor.touch_up(x, y, ptr.pointer_id());
                                    }
                                }
                                1 => compositor.switcher_scroll_end(gestures.vel_xy.0),
                                2 => compositor.card_dismiss_end(gestures.vel_xy.1),
                                _ => {}
                            },
                            ActiveGesture::Consumed => {}
                        }
                    }
                    MotionAction::PointerUp => {
                        let idx = motion.pointer_index();
                        let ptr = motion.pointer_at_index(idx);
                        let x = ptr.x() as f64 * ix;
                        let y = ptr.y() as f64 * iy;
                        if gestures.active == ActiveGesture::None {
                            compositor.touch_up(x, y, ptr.pointer_id());
                        }
                    }
                    MotionAction::Cancel => {
                        let prev = gestures.active;
                        log::info!("touch cancelled by Android during {prev:?} (from {:?})", gestures.pointer);
                        let start = gestures.pointer.take();
                        gestures.active = ActiveGesture::None;
                        match prev {
                            ActiveGesture::ShadeDrag { started_open: false } => {
                                // Android's edge-swipe monitor can pilfer a top-edge pull mid-drag:
                                // complete opening the Control Center instead of snapping shut!
                                compositor.shade_drag_update(0.5, 2.0);
                                compositor.shade_drag_end(false, Some(2.0));
                            }
                            ActiveGesture::ShadeDrag { started_open: true } => {
                                compositor.shade_drag_end(true, None);
                            }
                            // (taken away mid-swipe: no Back)
                            ActiveGesture::BackSwipe { .. } => {
                                compositor.back_swipe_end(false);
                            }
                            ActiveGesture::DrawerDrag { started_open } => {
                                compositor.drawer_drag_end(started_open, None);
                            }
                            ActiveGesture::HomeSwipe => {
                                compositor.switcher_arm(false);
                                compositor.home_swipe_end();
                            }
                            ActiveGesture::QuickSwitch => compositor.quick_switch_end(0.0),
                            ActiveGesture::HomeEdgeSwitcher => compositor.switcher_arm(false),
                            ActiveGesture::Switcher { mode, forwarded, .. } => {
                                if forwarded {
                                    compositor.touch_cancel();
                                }
                                match mode {
                                    1 => compositor.switcher_scroll_end(0.0),
                                    2 => compositor.card_dismiss_end(0.0),
                                    _ => {}
                                }
                            }
                            ActiveGesture::None => {
                                // If Android's edge-swipe monitor pilfered a touch starting at the
                                // very top edge (even before Move/TOUCH_SLOP), open Control Center!
                                let top_pull_pilfered = start
                                    .map(|(_, _, sy)| sy <= 48.0)
                                    .unwrap_or(false);
                                let from_right = start
                                    .map(|(_, sx, _)| sx >= screen_w * 0.5)
                                    .unwrap_or(false);
                                if top_pull_pilfered
                                    && !compositor.is_shade_open()
                                    && !compositor.is_drawer_open()
                                {
                                    compositor.touch_cancel();
                                    hardware_bridge::send_gesture(if from_right {
                                        "shade_tab_notifs"
                                    } else {
                                        "shade_tab_controls"
                                    });
                                    compositor.shade_drag_update(0.5, 2.0);
                                    compositor.shade_drag_end(false, Some(2.0));
                                } else {
                                    compositor.touch_cancel();
                                }
                            }
                            ActiveGesture::Consumed => compositor.touch_cancel(),
                        }
                    }
                    _ => {}
                }
                InputStatus::Handled
            }
            // Volume keys arrive here (NativeActivity's input queue), not in Java's
            // dispatchKeyEvent: handle them ourselves (media volume + the shell's HUD) instead of
            // letting Android change the volume behind the shell's back
            InputEvent::KeyEvent(key)
                if matches!(key.key_code(), Keycode::VolumeUp | Keycode::VolumeDown) =>
            {
                // Wait for release or auto-repeat before stepping. Undoing a step after
                // the second press changes volume at the limits and can silence a call.
                let up = key.key_code() == Keycode::VolumeUp;
                let bit = if up { 1 } else { 2 };
                let delta = if up { 7 } else { -7 };
                match key.action() {
                    KeyAction::Down if key.repeat_count() == 0 => {
                        gestures.volume_held |= bit;
                        gestures.volume_pending = gestures.volume_held != 3;
                        if gestures.volume_held == 3 {
                            hardware_bridge::request_screenshot();
                        }
                    }
                    KeyAction::Down if gestures.volume_held == bit => {
                        gestures.volume_pending = false;
                        hardware_bridge::volume_key(delta);
                    }
                    KeyAction::Up => {
                        if gestures.volume_pending && gestures.volume_held == bit {
                            hardware_bridge::volume_key(delta);
                        }
                        gestures.volume_pending = false;
                        gestures.volume_held &= !bit;
                    }
                    _ => {}
                }
                InputStatus::Handled
            }
            // A hardware keyboard (a dock's, Bluetooth): its keys go to what has keyboard focus
            // (Back stays the system's: Java routes it to the compositor's Back). Only the first
            // press of a held key: Wayland clients repeat keys themselves.
            InputEvent::KeyEvent(key) if key.key_code() != Keycode::Back => {
                match evdev_of(key.scan_code(), u32::from(key.key_code())) {
                    Some(code) => {
                        match key.action() {
                            KeyAction::Down if key.repeat_count() == 0 => compositor.key_input(code, true),
                            KeyAction::Up => compositor.key_input(code, false),
                            _ => {}
                        }
                        InputStatus::Handled
                    }
                    None => InputStatus::Unhandled,
                }
            }
            _ => InputStatus::Unhandled,
        }) {
            break;
        }
    }
}

/// The Linux evdev code of a key: the device's scan code (a real keyboard reports evdev codes),
/// else from the Android keycode (synthetic events: US layout, the keys a desktop needs)
fn evdev_of(scan: i32, keycode: u32) -> Option<u32> {
    if scan > 0 && scan < 0x300 {
        return Some(scan as u32);
    }
    let code = evdev_for_keycode(keycode);
    if code.is_none() {
        static SEEN: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());
        if let Ok(mut seen) = SEEN.lock() {
            if !seen.contains(&keycode) {
                seen.push(keycode);
                log::info!("Input: Android key {keycode} (scan {scan}) has no Linux key");
            }
        }
    }
    code
}

/// The Android keycode of a Linux key (the table below, backwards): keys typed into an Android app
/// shown on the desktop
pub(crate) fn android_keycode_of(evdev: u32) -> Option<u32> {
    static TABLE: std::sync::OnceLock<std::collections::HashMap<u32, u32>> = std::sync::OnceLock::new();
    TABLE
        .get_or_init(|| (0..320).filter_map(|k| evdev_for_keycode(k).map(|e| (e, k))).collect())
        .get(&evdev)
        .copied()
}

/// The Linux key of an Android keycode (synthetic events: US layout, the keys a desktop needs)
fn evdev_for_keycode(keycode: u32) -> Option<u32> {
    const LETTERS: [u32; 26] = [
        30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44,
    ];
    Some(match keycode {
        7 => 11,                                    // 0
        8..=16 => keycode - 6,                      // 1–9 → 2–10
        29..=54 => LETTERS[(keycode - 29) as usize], // A–Z
        55 => 51, 56 => 52, 57 => 56, 58 => 100, 59 => 42, 60 => 54, 61 => 15, 62 => 57,
        66 => 28, 67 => 14, 68 => 41, 69 => 12, 70 => 13, 71 => 26, 72 => 27, 73 => 43, 74 => 39,
        75 => 40, 76 => 53, 92 => 104, 93 => 109, 111 => 1, 112 => 111, 113 => 29, 114 => 97,
        115 => 58, 117 => 125, 118 => 126, 122 => 102, 123 => 107, 124 => 110,
        19 => 103, 20 => 108, 21 => 105, 22 => 106, // arrows
        131..=140 => keycode - 72,                  // F1–F10 → 59–68
        141 => 87, 142 => 88,                       // F11, F12
        // KEYCODE_ALL_APPS → Super, in case Android hands it to us (an injected one it consumes
        // itself, turning it into an ALL_APPS intent; untested with a real keyboard's Meta)
        284 => 125,
        _ => return None,
    })
}

/// Android's transient status bar (shown for a swipe from the top edge) goes, after `delay_ms`
fn drop_transient_bars_soon(delay_ms: u64) {
    let _ = std::thread::Builder::new().name("drop-bars".into()).spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(delay_ms));
        let _ = hardware_bridge::drop_transient_bars();
    });
}

/// The Control Center's progress for the share `frac` of its travel the finger has pulled: the
/// panel's edge stays under the finger (the Frame style's curtain eases out, so its progress is
/// that ease undone)
fn shade_follow(frac: f64) -> f32 {
    let f = frac.clamp(0.0, 1.0);
    if crate::shell_style::current().0 == crate::shell_style::ShellStyle::Frame {
        (1.0 - (1.0 - f).cbrt()) as f32
    } else {
        f as f32
    }
}
