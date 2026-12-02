//! Shell styles: how Home and the full-screen shell panels (App Library, Control Center) are
//! presented. The phone shell picks the style (Settings → Appearance) and tells the compositor
//! with `set_shell_style`; the compositor asks here how to draw a panel at a given progress.
//!
//! - `Classic`: panels slide in over Home (glass, scale, fade): the code in `surface_manager`.
//! - `Frame`: Home is a rounded window inside a dark frame (narrow top band for the status bar,
//!   slim sides, a tall bottom band holding the dock). The App Library grows out of the bottom
//!   band and the Control Center out of the top band: the panel lies behind Home and Home's
//!   window shrinks away from that edge (clipped, fading), uncovering it.
//!
//! A new style adds a variant, its geometry and its presentation here; the renderer only needs the
//! generic `PanelReveal` (a rounded clip for Home, panels under or over it).

use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ShellStyle {
    #[default]
    Classic,
    Frame,
}

impl ShellStyle {
    pub fn from_name(name: &str) -> Self {
        match name {
            "frame" => Self::Frame,
            _ => Self::Classic,
        }
    }
}

/// The Frame style's bands round Home's window (logical px)
#[derive(Clone, Copy, Debug)]
pub struct FrameGeometry {
    pub top: f64,
    pub side: f64,
    pub bottom: f64,
    /// Corner radius of Home's window
    pub radius: f64,
}

impl Default for FrameGeometry {
    fn default() -> Self {
        Self { top: 30.0, side: 8.0, bottom: 120.0, radius: 28.0 }
    }
}

static CURRENT: Mutex<(ShellStyle, FrameGeometry)> =
    Mutex::new((ShellStyle::Classic, FrameGeometry { top: 30.0, side: 8.0, bottom: 120.0, radius: 28.0 }));

pub fn set(style: ShellStyle, geometry: FrameGeometry) {
    if let Ok(mut c) = CURRENT.lock() {
        *c = (style, geometry);
    }
}

pub fn current() -> (ShellStyle, FrameGeometry) {
    CURRENT.lock().map(|c| *c).unwrap_or_default()
}

/// How a style presents Home with the App Library / Control Center partly open
pub struct PanelReveal {
    /// Draw the panels behind Home (Home is clipped to `home_clip`) instead of over it
    pub panels_under_home: bool,
    /// Home drawn only inside this rounded rect (logical x, y, w, h) + radius
    pub home_clip: Option<((f64, f64, f64, f64), f32)>,
    pub home_alpha: f32,
    /// Home moved along with the shrinking window (logical)
    pub home_offset_y: f64,
}

/// Smooth ease for the reveal (the springs already overshoot a little)
fn ease(p: f64) -> f64 {
    let p = p.clamp(0.0, 1.0);
    1.0 - (1.0 - p).powi(3)
}

/// Frame style, Home in front: the App Library (`drawer_p`) / Control Center (`shade_p`) open
/// by Home's window giving way from the bottom / top edge. `None` when neither is open.
pub fn frame_reveal(geo: FrameGeometry, screen: (f64, f64), drawer_p: f64, shade_p: f64) -> Option<PanelReveal> {
    let (w, h) = screen;
    if drawer_p <= 0.002 && shade_p <= 0.002 {
        return None;
    }
    let (x, top, ww, bottom) = (geo.side, geo.top, w - 2.0 * geo.side, h - geo.bottom);
    let r = geo.radius;
    let (mut y0, mut y1) = (top, bottom);
    let mut offset = 0.0;
    let mut p = 0.0f64;
    if drawer_p > 0.002 {
        // the bottom band rises: the window's bottom edge goes up to its top
        let e = ease(drawer_p);
        y1 = bottom - (bottom - top - 2.0 * r) * e;
        offset -= 48.0 * e;
        p = p.max(drawer_p);
    }
    if shade_p > 0.002 {
        // the top band comes down: the window's top edge goes down to its bottom
        let e = ease(shade_p);
        y0 = top + (y1 - top - 2.0 * r) * e;
        offset += 48.0 * e;
        p = p.max(shade_p);
    }
    // Home fades in the second half (the window is small by then)
    let t = ((p - 0.35) / 0.65).clamp(0.0, 1.0);
    let alpha = 1.0 - t * t * (3.0 - 2.0 * t);
    Some(PanelReveal {
        panels_under_home: true,
        home_clip: Some(((x, y0, ww, (y1 - y0).max(0.0)), r as f32)),
        home_alpha: alpha as f32,
        home_offset_y: offset,
    })
}

/// Frame style over an app (full screen, no frame round it): a panel grows from its band's edge
/// as a curtain with a rounded leading edge. `from_top`: the Control Center.
pub fn frame_curtain(geo: FrameGeometry, screen: (f64, f64), p: f64, from_top: bool) -> ((f64, f64, f64, f64), f32) {
    let (w, h) = screen;
    let r = geo.radius;
    let e = ease(p);
    if from_top {
        let band = geo.top;
        let reach = band + (h - band) * e;
        // the rect starts above the screen: only its lower corners are seen
        ((0.0, -r, w, reach + r), r as f32)
    } else {
        let band = geo.bottom;
        let reach = band + (h - band) * e;
        ((0.0, h - reach, w, reach + r), r as f32)
    }
}
