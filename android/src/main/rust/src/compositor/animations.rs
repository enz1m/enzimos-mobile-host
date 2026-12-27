//! Animation state: the launch card, springs, and the shell's animations


/// See `AppState::launch_card`
#[derive(Clone, Debug)]
pub struct LaunchCard {
    /// Tapped icon rect (logical, screen coordinates)
    pub origin: (f64, f64, f64, f64),
    /// The launch screen's background (straight RGB)
    pub color: [f32; 3],
    /// 0 = the icon's rect, 1 = full screen
    pub grow: Spring,
    pub born: std::time::Instant,
    /// The shell says its full-size launch screen is drawn (it sends this ~0.1 s after the
    /// frame, the bridge and Wayland being separate channels)…
    pub shell_drawn: Option<std::time::Instant>,
    /// …and Home's last commit (the frame with it): the card goes shortly after both
    pub home_frame: Option<std::time::Instant>,
    /// The app in front when the launch began (an app opened over the card replaces it)
    pub app_before: Option<u32>,
}

impl LaunchCard {
    /// Card rect (logical x, y, w, h) and corner radius at its current size: the rounding of an
    /// app window zooming out of its icon (`surface_manager`, 28 dp while it grows), ending full
    /// screen like the shell's launch screen it hands over to (the display rounds the corners)
    pub fn rect(&self, screen: (f64, f64)) -> ((f64, f64, f64, f64), f32) {
        let t = self.grow.value.clamp(0.0, 1.0) as f64;
        let (ox, oy, ow, oh) = self.origin;
        let lerp = |a: f64, b: f64| a + (b - a) * t;
        let icon_r = ow * 0.26;
        let r = (icon_r + (28.0 - icon_r) * t) * (1.0 - t.powi(4));
        // a little past the screen's edges: the ease's last sliver of wallpaper at the far edge
        // is covered before the end
        const M: f64 = 6.0;
        ((lerp(ox, -M), lerp(oy, -M), lerp(ow, screen.0 + 2.0 * M), lerp(oh, screen.1 + 2.0 * M)), r as f32)
    }

    /// The shell's own launch screen has replaced the card on screen (or it waited too long)
    pub fn handed_over(&self) -> bool {
        use std::time::Duration;
        if self.born.elapsed() > Duration::from_secs(4) {
            return true;
        }
        match (self.shell_drawn, self.home_frame) {
            // Home drew since shortly before the shell's word (that frame has the launch screen;
            // later ones only fade its label in)
            (Some(s), Some(h)) if h + Duration::from_millis(150) >= s => s.elapsed() >= Duration::from_millis(50),
            _ => false,
        }
    }
}

/// Critically-damped spring for 60-120fps native compositor gesture animations
#[derive(Debug, Clone, Copy)]
pub struct Spring {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
}

impl Spring {
    pub fn is_settled(&self) -> bool {
        self.value == self.target && self.velocity == 0.0
    }

    pub const fn new(initial: f32) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
        }
    }

    pub fn step(&mut self, dt: f32, stiffness: f32, damping: f32) {
        let dt = dt.clamp(0.001, 0.033);
        let force = -stiffness * (self.value - self.target) - damping * self.velocity;
        self.velocity += force * dt;
        self.value += self.velocity * dt;
        if (self.value - self.target).abs() < 0.002 && self.velocity.abs() < 0.01 {
            self.value = self.target;
            self.velocity = 0.0;
        }
    }
}

/// Interactive finger-tracking + spring animation state owned by the GPU compositor
#[derive(Debug, Clone)]
pub struct ShellAnimations {
    /// Control Center / Shade reveal progress: 0.0 = closed, 1.0 = open
    pub shade: Spring,
    pub shade_dragging: bool,
    /// App Drawer reveal progress: 0.0 = closed, 1.0 = open
    pub drawer: Spring,
    pub drawer_dragging: bool,
    /// A closing drag slides the drawer over Home through the release spring.
    pub drawer_slide_close: bool,
    /// Bottom-edge swipe-up-to-home progress: 0.0 = app full screen, 1.0 = dismissed to home
    pub home_swipe: Spring,
    pub home_swipe_dragging: bool,
    pub home_swipe_dx: f32,
    pub home_grab: (f64, f64),
    /// The finger's recent (event time ns, progress, dx) during a home swipe: each frame shows
    /// it resampled to the frame's time (`resample_home_swipe`), not the last event that happened
    /// to arrive (events come in uneven batches: the card stalled a frame, then jumped two)
    pub home_swipe_samples: std::collections::VecDeque<(i64, f32, f32)>,
    pub home_swipe_committing: bool,
    /// App launch / focus zoom-in progress: 0.0 -> 1.0
    pub app_open: Spring,
    /// On-Screen Keyboard slide-up progress: 0.0 -> 1.0
    pub osk: Spring,
    /// App switcher open progress: 0.0 = closed, 1.0 = card carousel fully shown
    pub switcher: Spring,
    /// Neighbour-card reveal while the user pauses mid home-swipe ("arming" the switcher)
    pub switcher_armed: Spring,
    /// Carousel scroll position in card units (0 = most recent app in focus)
    pub switcher_scroll: Spring,
    pub switcher_scroll_dragging: bool,
    /// Settle the live card independently of the neighbour preview.
    pub switcher_arrival: Spring,
    /// Transform the entering card started from (x, y, scale) when opened from a live home-swipe
    pub switcher_from: Option<(u32, (f64, f64, f64))>,
    /// Card the switcher is collapsing into (None = closing to Home)
    pub switcher_closing_to: Option<u32>,
    /// Card being flicked away: (window id, vertical offset spring in dp, dragging)
    pub card_dismiss: Option<(u32, Spring, bool)>,
    /// Home-bar quick switch: active app x-offset (dp), the other app and its side (±1)
    pub qs_off: Spring,
    pub qs_dragging: bool,
    pub qs_other: Option<u32>,
    pub qs_side: f32,
    /// Go-home "shrink into the icon": progress, start transform (x, y, scale), icon rect
    pub close_icon: Spring,
    pub close_icon_from: Option<((f64, f64, f64), (f64, f64, f64, f64))>,
    /// Window the close-to-icon flight belongs to (aborted if another app takes focus)
    pub close_icon_id: Option<u32>,
    pub last_tick: std::time::Instant,
}

impl Default for ShellAnimations {
    fn default() -> Self {
        Self {
            shade: Spring::new(0.0),
            shade_dragging: false,
            drawer: Spring::new(0.0),
            drawer_dragging: false,
            drawer_slide_close: false,
            home_swipe: Spring::new(0.0),
            home_swipe_dragging: false,
            home_swipe_dx: 0.0,
            home_grab: (0.0, 0.0),
            home_swipe_samples: std::collections::VecDeque::new(),
            home_swipe_committing: false,
            app_open: Spring::new(1.0),
            close_icon: Spring::new(0.0),
            close_icon_from: None,
            close_icon_id: None,
            osk: Spring::new(0.0),
            switcher: Spring::new(0.0),
            switcher_armed: Spring::new(0.0),
            switcher_scroll: Spring::new(0.0),
            switcher_scroll_dragging: false,
            switcher_arrival: Spring::new(1.0),
            switcher_from: None,
            switcher_closing_to: None,
            card_dismiss: None,
            qs_off: Spring::new(0.0),
            qs_dragging: false,
            qs_other: None,
            qs_side: -1.0,
            last_tick: std::time::Instant::now(),
        }
    }
}
