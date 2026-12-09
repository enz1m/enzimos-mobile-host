//! The render elements the compositor draws: app edges (bar extension and its sampling), rounded surfaces, the backdrop blur, snapshots, and their union

use super::*;

/// Rows sampled at each edge, in physical pixels inside the app
pub(super) const EDGE_ROW_INSETS: [i32; 3] = [2, 6, 12];

/// Edge rows read back by the probe: (top rows RGBA, bottom rows RGBA)
pub(super) static EDGE_SAMPLE: std::sync::Mutex<Option<(Vec<Vec<u8>>, Vec<Vec<u8>>)>> = std::sync::Mutex::new(None);
/// A screenshot's frame as the Capture element read it (GL rows, bottom-up)
pub(super) static SCREENSHOT_FRAME: std::sync::Mutex<Option<(u32, u32, Vec<u8>)>> = std::sync::Mutex::new(None);

/// A row's colour for a flat bar (its dominant colour: the page background rather than the
/// average of a photo) and whether the row is uniform enough to stretch
/// (several rows: a solid band stretches, a thin line or scrollbar at the edge doesn't)
pub(super) fn analyze_row(rows: &[Vec<u8>]) -> ([f32; 4], bool) {
    // 64 samples across each row, away from the very ends (rounded corners)
    let mut samples: Vec<[u8; 3]> = Vec::new();
    for px in rows {
        let n = px.len() / 4;
        if n == 0 {
            continue;
        }
        samples.extend((0..64).map(|i| {
            let x = (n as f64 * (0.02 + 0.96 * i as f64 / 63.0)) as usize;
            let o = x.min(n - 1) * 4;
            [px[o], px[o + 1], px[o + 2]]
        }));
    }
    if samples.is_empty() {
        return ([0.0, 0.0, 0.0, 1.0], true);
    }
    // dominant colour: the most common coarse (3 bits per channel) bin, averaged
    let bin = |c: &[u8; 3]| ((c[0] >> 5) as usize) << 6 | ((c[1] >> 5) as usize) << 3 | (c[2] >> 5) as usize;
    let mut counts = [0u16; 512];
    for c in &samples {
        counts[bin(c)] += 1;
    }
    let (best, best_n) = counts.iter().enumerate().max_by_key(|(_, n)| **n).map(|(i, n)| (i, *n)).unwrap_or((0, 0));
    let members: Vec<&[u8; 3]> = samples.iter().filter(|c| bin(c) == best).collect();
    let mut avg = [0f32; 3];
    for c in &members {
        for k in 0..3 {
            avg[k] += c[k] as f32;
        }
    }
    let m = members.len().max(1) as f32;
    let mut col = [avg[0] / m / 255.0, avg[1] / m / 255.0, avg[2] / m / 255.0, 1.0];
    if (best_n as usize) * 100 < samples.len() * 30 {
        // nothing dominates (a photo): a darkened version reads as a neutral frame
        for k in 0..3 {
            col[k] *= 0.45;
        }
    }
    let close = samples
        .iter()
        .filter(|s| (0..3).all(|k| (s[k] as f32 - col[k] * 255.0).abs() <= 26.0))
        .count();
    (col, close * 100 >= samples.len() * 85)
}

pub(super) fn luminance(c: [f32; 4]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// One bar's fill: the app's edge row stretched while it opens, then one steady flat colour.
/// The colour follows the app's own chrome (a solid edge row, two samples in a row agreeing),
/// never busy content (a video, photos scrolling under the bar): that keeps the colour it has
#[derive(Clone, Copy, Debug)]
pub(super) struct EdgeState {
    pub(super) stretch: bool,
    /// a solid colour seen once, applied when the next sample agrees (no flicker while content
    /// passes under the edge)
    pub(super) pending: Option<[f32; 4]>,
    pub(super) color: [f32; 4],
    pub(super) target: [f32; 4],
}

/// The bar behind busy content (no solid edge yet): black, as a phone's bar band
const BUSY_EDGE: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

impl EdgeState {
    pub(super) fn new() -> Self {
        Self { stretch: true, pending: None, color: BUSY_EDGE, target: BUSY_EDGE }
    }

    pub(super) fn sample(&mut self, color: [f32; 4], uniform: bool, fresh: bool) {
        if fresh {
            // first sample for this app: its edge colour when solid, else the busy-content bar
            self.stretch = false;
            self.color = if uniform { color } else { BUSY_EDGE };
            self.target = self.color;
            self.pending = None;
            return;
        }
        if !uniform {
            self.pending = None;
            return;
        }
        let near = |a: [f32; 4], b: [f32; 4]| (0..3).all(|k| (a[k] - b[k]).abs() <= 0.04);
        if near(color, self.target) {
            self.pending = None;
        } else if self.pending.is_some_and(|p| near(p, color)) {
            self.target = color;
            self.pending = None;
        } else {
            self.pending = Some(color);
        }
    }

    /// Ease the flat colour (≈150 ms at 60 fps); true while still moving
    pub(super) fn step(&mut self) -> bool {
        let mut moving = false;
        for k in 0..3 {
            let d = self.target[k] - self.color[k];
            if d.abs() > 0.004 {
                self.color[k] += d * 0.22;
                moving = true;
            } else {
                self.color[k] = self.target[k];
            }
        }
        moving
    }
}

/// One app's bar fills and bar ink (light backgrounds), once sampled
#[derive(Clone, Copy, Debug)]
pub(super) struct AppEdge {
    pub(super) state: [EdgeState; 2],
    pub(super) tint: (bool, bool),
    pub(super) sampled: bool,
    /// 0 → 1: the very first time an app is seen its bars fade in after the first sample
    pub(super) shown: f32,
}

/// App edge extension under the bars, and the probe that samples the app's edge rows
pub(super) enum EdgeElement {
    /// The app's edge pixel row (`src`, one physical pixel high) stretched over `dst`
    Stretch {
        id: Id,
        inner: RescaleRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        clip: ([f32; 4], f32, f32),
    },
    /// A 1×1 texture of the bar colour (a texture, so it clips like the app)
    Flat { id: Id, tex: GlesTexture, dst: Rectangle<i32, Physical>, alpha: f32, clip: ([f32; 4], f32, f32) },
    /// Draws nothing; reads the app's edge rows back (it is drawn last, so they are final)
    Probe { id: Id, rows: (i32, i32), phys: (i32, i32) },
    /// Draws nothing; reads the whole finished frame back for a screenshot (drawn last)
    Capture { id: Id, phys: (i32, i32) },
    /// Draws nothing; copies the finished desktop frame into the DisplayLink shim's file
    DesktopOut { id: Id, phys: (i32, i32) },

}

impl Element for EdgeElement {
    fn id(&self) -> &Id {
        match self {
            Self::Stretch { id, .. } | Self::Probe { id, .. } | Self::Flat { id, .. } | Self::Capture { id, .. } | Self::DesktopOut { id, .. } => id,
        }
    }
    fn current_commit(&self) -> CommitCounter {
        match self {
            Self::Stretch { inner, .. } => inner.current_commit(),
            Self::Flat { .. } => CommitCounter::default(),
            Self::Probe { .. } | Self::Capture { .. } | Self::DesktopOut { .. } => CommitCounter::default(),
        }
    }
    fn src(&self) -> Rectangle<f64, BufferCoord> {
        match self {
            Self::Stretch { src, .. } => *src,
            Self::Flat { .. } => Rectangle::from_size(Size::from((1.0, 1.0))),
            Self::Probe { .. } | Self::Capture { .. } | Self::DesktopOut { .. } => Rectangle::from_size(Size::from((1.0, 1.0))),
        }
    }
    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        match self {
            Self::Stretch { dst, .. } => *dst,
            Self::Flat { dst, .. } => *dst,
            Self::Probe { .. } | Self::Capture { .. } | Self::DesktopOut { .. } => Rectangle::from_size(Size::from((1, 1))),
        }
    }
    fn transform(&self) -> Transform {
        Transform::Normal
    }
    fn damage_since(&self, scale: Scale<f64>, _commit: Option<CommitCounter>) -> DamageSet<i32, Physical> {
        DamageSet::from_slice(&[Rectangle::from_size(self.geometry(scale).size)])
    }
    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::default()
    }
    fn alpha(&self) -> f32 {
        match self {
            Self::Stretch { inner, .. } => inner.alpha(),
            Self::Flat { alpha, .. } => *alpha,
            Self::Probe { .. } | Self::Capture { .. } | Self::DesktopOut { .. } => 1.0,
        }
    }
    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for EdgeElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        match self {
            Self::Stretch { inner, clip, .. } => {
                set_next_corner_radius(clip.1);
                set_next_clip_rect(Some(clip.0), clip.2);
                let r = inner.draw(frame, src, dst, damage, &[]);
                set_next_corner_radius(0.0);
                set_next_clip_rect(None, 0.0);
                r
            }
            Self::Flat { tex, alpha, clip, .. } => {
                let _ = opaque_regions;
                set_next_corner_radius(clip.1);
                set_next_clip_rect(Some(clip.0), clip.2);
                let r = frame.render_texture_from_to(tex, src, dst, damage, &[], Transform::Normal, *alpha, None, &[]);
                set_next_corner_radius(0.0);
                set_next_clip_rect(None, 0.0);
                r
            }
            Self::Capture { phys, .. } => {
                let (w, h) = (phys.0.max(1), phys.1.max(1));
                let read = frame.with_context(|gl| unsafe {
                    use smithay::backend::renderer::gles::ffi as gl_ffi;
                    let mut buf = vec![0u8; (w * h * 4) as usize];
                    gl.PixelStorei(gl_ffi::PACK_ALIGNMENT, 1);
                    gl.ReadPixels(0, 0, w, h, gl_ffi::RGBA, gl_ffi::UNSIGNED_BYTE, buf.as_mut_ptr() as *mut _);
                    buf
                });
                if let (Ok(buf), Ok(mut g)) = (read, SCREENSHOT_FRAME.lock()) {
                    *g = Some((w as u32, h as u32, buf));
                }
                Ok(())
            }
            Self::DesktopOut { phys, .. } => {
                let (w, h) = (phys.0.max(1), phys.1.max(1));
                let _ = frame.with_context(|gl| {
                    crate::desktop::publish_frame(w, h, crate::desktop::FLAG_RGBA, |dst| unsafe {
                        use smithay::backend::renderer::gles::ffi as gl_ffi;
                        gl.PixelStorei(gl_ffi::PACK_ALIGNMENT, 1);
                        gl.ReadPixels(0, 0, w, h, gl_ffi::RGBA, gl_ffi::UNSIGNED_BYTE, dst as *mut _);
                    });
                });
                Ok(())
            }
            Self::Probe { rows, phys, .. } => {
                let (w, h) = *phys;
                let read = frame.with_context(|gl| unsafe {
                    use smithay::backend::renderer::gles::ffi as gl_ffi;
                    let read_row = |y: i32| {
                        let mut buf = vec![0u8; (w * 4) as usize];
                        // GL's origin is bottom-left
                        let y = (h - 1 - y).clamp(0, h - 1);
                        gl.ReadPixels(0, y, w, 1, gl_ffi::RGBA, gl_ffi::UNSIGNED_BYTE, buf.as_mut_ptr() as *mut _);
                        buf
                    };
                    // rows.0 / rows.1 are the app's first / last pixel rows
                    let top: Vec<Vec<u8>> = EDGE_ROW_INSETS.iter().map(|d| read_row(rows.0 + d)).collect();
                    let bottom: Vec<Vec<u8>> = EDGE_ROW_INSETS.iter().map(|d| read_row(rows.1 - d)).collect();
                    (top, bottom)
                });
                if let Ok(sample) = read {
                    if let Ok(mut g) = EDGE_SAMPLE.lock() {
                        *g = Some(sample);
                    }
                }
                Ok(())
            }
        }
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}


/// Thin render-element wrapper that applies GPU SDF rounded-corner clipping in GlesRenderer
pub(super) struct RoundedRenderElement<E> {
    pub(super) inner: E,
    pub(super) corner_radius_px: f32,
    /// Shared screen-space rounded clip (framebuffer px) + framebuffer height
    pub(super) clip: Option<([f32; 4], f32)>,
}

impl<E: Element> Element for RoundedRenderElement<E> {
    fn id(&self) -> &Id {
        self.inner.id()
    }

    fn current_commit(&self) -> CommitCounter {
        self.inner.current_commit()
    }

    fn src(&self) -> Rectangle<f64, BufferCoord> {
        self.inner.src()
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.inner.geometry(scale)
    }

    fn location(&self, scale: Scale<f64>) -> Point<i32, Physical> {
        self.inner.location(scale)
    }

    fn transform(&self) -> Transform {
        self.inner.transform()
    }

    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        self.inner.damage_since(scale, commit)
    }

    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        if self.corner_radius_px > 0.5 {
            OpaqueRegions::default()
        } else {
            self.inner.opaque_regions(scale)
        }
    }

    fn alpha(&self) -> f32 {
        self.inner.alpha()
    }

    fn kind(&self) -> Kind {
        self.inner.kind()
    }
}

impl<E: RenderElement<GlesRenderer>> RenderElement<GlesRenderer> for RoundedRenderElement<E> {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        set_next_corner_radius(self.corner_radius_px);
        if let Some((r, h)) = self.clip {
            set_next_clip_rect(Some(r), h);
        }
        let res = self.inner.draw(frame, src, dst, damage, opaque_regions);
        set_next_corner_radius(0.0);
        set_next_clip_rect(None, 0.0);
        res
    }

    fn underlying_storage(&self, renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        if self.corner_radius_px > 0.5 || self.clip.is_some() {
            None
        } else {
            self.inner.underlying_storage(renderer)
        }
    }
}

/// Wrapper around Android's `ANativeWindow*` implementing Smithay's `EGLNativeSurface`
pub(super) struct AndroidNativeSurface {
    pub(super) window: *mut c_void,
}

// Safety: ANativeWindow pointer is only used on the compositor render thread while valid
// (surface is explicitly dropped on MainEvent::TermWindow).
unsafe impl Send for AndroidNativeSurface {}

unsafe impl EGLNativeSurface for AndroidNativeSurface {
    unsafe fn create(
        &self,
        display: &Arc<EGLDisplayHandle>,
        config_id: ffi::egl::types::EGLConfig,
    ) -> Result<*const c_void, EGLError> {
        let surface = ffi::egl::CreateWindowSurface(
            ***display,
            config_id,
            self.window as ffi::NativeWindowType,
            std::ptr::null(),
        );
        if surface == ffi::egl::NO_SURFACE {
            Err(EGLError::BadSurface)
        } else {
            Ok(surface)
        }
    }
}

/// How far a glass panel has slid in (its `backdrop_blur` is progress × the material's blur)
pub(super) fn glass_progress(backdrop_blur: f32) -> f32 {
    let g = crate::hardware_bridge::glass_blur();
    if g > 0.01 { (backdrop_blur / g).clamp(0.0, 1.0) } else { 1.0 }
}

/// Rounded GPU-blurred Liquid Glass backdrop quad clipped to a sliding glass panel's rounded rect
pub(super) struct BackdropBlurElement {
    pub(super) id: Id,
    pub(super) texture: GlesTexture,
    pub(super) glass_program: Option<GlesTexProgram>,
    pub(super) src: Rectangle<f64, BufferCoord>,
    pub(super) dst: Rectangle<i32, Physical>,
    pub(super) tex_size: (i32, i32),
    pub(super) alpha: f32,
    pub(super) strength: f32,
    pub(super) corner_radius_px: f32,
    pub(super) bevel_radius_px: f32,
    /// (refraction, edge width px, dispersion, whole-surface depth px) of the panel lens
    pub(super) lens: (f32, f32, f32, f32),
}

impl Element for BackdropBlurElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        CommitCounter::default()
    }

    fn src(&self) -> Rectangle<f64, BufferCoord> {
        self.src
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.dst
    }

    fn transform(&self) -> Transform {
        Transform::Normal
    }

    fn damage_since(
        &self,
        _scale: Scale<f64>,
        _commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        DamageSet::from_slice(&[Rectangle::from_size(self.dst.size)])
    }

    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::default()
    }

    fn alpha(&self) -> f32 {
        self.alpha
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for BackdropBlurElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        if let Some(ref prog) = self.glass_program {
            let tw = self.tex_size.0.max(1) as f32;
            let th = self.tex_size.1.max(1) as f32;
            let uv_min_x = self.src.loc.x as f32 / tw;
            let uv_min_y = self.src.loc.y as f32 / th;
            let uv_w = self.src.size.w as f32 / tw;
            let uv_h = self.src.size.h as f32 / th;
            frame.render_texture_from_to(
                &self.texture,
                src,
                dst,
                damage,
                opaque_regions,
                Transform::Normal,
                self.alpha,
                Some(prog),
                &[
                    Uniform::new(
                        "u_panel",
                        (
                            self.dst.size.w as f32,
                            self.dst.size.h as f32,
                            self.corner_radius_px,
                            self.bevel_radius_px,
                        ),
                    ),
                    Uniform::new("u_uv_bounds", (uv_min_x, uv_min_y, uv_w, uv_h)),
                    Uniform::new("u_strength", self.strength),
                    Uniform::new("u_lens", (self.lens.0, self.lens.1, self.lens.2, self.bevel_radius_px)),
                    Uniform::new("u_lens2", (self.lens.3, 0.0_f32, 0.0_f32, 0.0_f32)),
                ],
            )
        } else {
            set_next_corner_radius(self.corner_radius_px);
            let res = frame.render_texture_from_to(
                &self.texture,
                src,
                dst,
                damage,
                opaque_regions,
                Transform::Normal,
                self.alpha,
                None,
                &[],
            );
            set_next_corner_radius(0.0);
            res
        }
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

/// Last-frame snapshot of a hibernated app (switcher card / relaunch splash)
pub(super) struct SnapshotElement {
    pub(super) id: Id,
    pub(super) texture: GlesTexture,
    pub(super) tex_size: (i32, i32),
    pub(super) dst: Rectangle<i32, Physical>,
    pub(super) alpha: f32,
    pub(super) corner_radius_px: f32,
}

impl Element for SnapshotElement {
    fn id(&self) -> &Id {
        &self.id
    }
    fn current_commit(&self) -> CommitCounter {
        CommitCounter::default()
    }
    fn src(&self) -> Rectangle<f64, BufferCoord> {
        Rectangle::from_size(Size::from((self.tex_size.0 as f64, self.tex_size.1 as f64)))
    }
    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.dst
    }
    fn transform(&self) -> Transform {
        Transform::Normal
    }
    fn damage_since(
        &self,
        _scale: Scale<f64>,
        _commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        DamageSet::from_slice(&[Rectangle::from_size(self.dst.size)])
    }
    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::default()
    }
    fn alpha(&self) -> f32 {
        self.alpha
    }
    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for SnapshotElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        set_next_corner_radius(self.corner_radius_px);
        let res = frame.render_texture_from_to(
            &self.texture,
            src,
            dst,
            damage,
            opaque_regions,
            Transform::Normal,
            self.alpha,
            None,
            &[],
        );
        set_next_corner_radius(0.0);
        res
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

pub(super) enum CompositorRenderElement {
    Surface(RoundedRenderElement<RescaleRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>>),
    BackdropBlur(BackdropBlurElement),
    Cropped(CropRenderElement<RescaleRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>>),
    Snapshot(SnapshotElement),
    Edge(EdgeElement),
    /// Screen on / off iris: black closing in from the edges, or opening from the centre
    Iris(PixelShaderElement),
}

impl Element for CompositorRenderElement {
    fn id(&self) -> &Id {
        match self {
            Self::Surface(e) => e.id(),
            Self::BackdropBlur(e) => e.id(),
            Self::Cropped(e) => e.id(),
            Self::Snapshot(e) => e.id(),
            Self::Edge(e) => e.id(),
            Self::Iris(e) => e.id(),
        }
    }
    fn current_commit(&self) -> CommitCounter {
        match self {
            Self::Surface(e) => e.current_commit(),
            Self::BackdropBlur(e) => e.current_commit(),
            Self::Cropped(e) => e.current_commit(),
            Self::Snapshot(e) => e.current_commit(),
            Self::Edge(e) => e.current_commit(),
            Self::Iris(e) => e.current_commit(),
        }
    }
    fn src(&self) -> Rectangle<f64, BufferCoord> {
        match self {
            Self::Surface(e) => e.src(),
            Self::BackdropBlur(e) => e.src(),
            Self::Cropped(e) => e.src(),
            Self::Snapshot(e) => e.src(),
            Self::Edge(e) => e.src(),
            Self::Iris(e) => e.src(),
        }
    }
    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        match self {
            Self::Surface(e) => e.geometry(scale),
            Self::BackdropBlur(e) => e.geometry(scale),
            Self::Cropped(e) => e.geometry(scale),
            Self::Snapshot(e) => e.geometry(scale),
            Self::Edge(e) => e.geometry(scale),
            Self::Iris(e) => e.geometry(scale),
        }
    }
    fn transform(&self) -> Transform {
        match self {
            Self::Surface(e) => e.transform(),
            Self::BackdropBlur(e) => e.transform(),
            Self::Cropped(e) => e.transform(),
            Self::Snapshot(e) => e.transform(),
            Self::Edge(e) => e.transform(),
            Self::Iris(e) => e.transform(),
        }
    }
    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        match self {
            Self::Surface(e) => e.damage_since(scale, commit),
            Self::BackdropBlur(e) => e.damage_since(scale, commit),
            Self::Cropped(e) => e.damage_since(scale, commit),
            Self::Snapshot(e) => e.damage_since(scale, commit),
            Self::Edge(e) => e.damage_since(scale, commit),
            Self::Iris(e) => e.damage_since(scale, commit),
        }
    }
    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        match self {
            Self::Surface(e) => e.opaque_regions(scale),
            Self::BackdropBlur(e) => e.opaque_regions(scale),
            Self::Cropped(e) => e.opaque_regions(scale),
            Self::Snapshot(e) => e.opaque_regions(scale),
            Self::Edge(e) => e.opaque_regions(scale),
            Self::Iris(e) => e.opaque_regions(scale),
        }
    }
    fn alpha(&self) -> f32 {
        match self {
            Self::Surface(e) => e.alpha(),
            Self::BackdropBlur(e) => e.alpha(),
            Self::Cropped(e) => e.alpha(),
            Self::Snapshot(e) => e.alpha(),
            Self::Edge(e) => e.alpha(),
            Self::Iris(e) => e.alpha(),
        }
    }
    fn kind(&self) -> Kind {
        match self {
            Self::Surface(e) => e.kind(),
            Self::BackdropBlur(e) => e.kind(),
            Self::Cropped(e) => e.kind(),
            Self::Snapshot(e) => e.kind(),
            Self::Edge(e) => e.kind(),
            Self::Iris(e) => e.kind(),
        }
    }
}

impl RenderElement<GlesRenderer> for CompositorRenderElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        match self {
            Self::Surface(e) => e.draw(frame, src, dst, damage, opaque_regions),
            Self::BackdropBlur(e) => e.draw(frame, src, dst, damage, opaque_regions),
            Self::Cropped(e) => e.draw(frame, src, dst, damage, opaque_regions),
            Self::Snapshot(e) => e.draw(frame, src, dst, damage, opaque_regions),
            Self::Edge(e) => e.draw(frame, src, dst, damage, opaque_regions),
            Self::Iris(e) => e.draw(frame, src, dst, damage, opaque_regions),
        }
    }
    fn underlying_storage(&self, renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        match self {
            Self::Surface(e) => e.underlying_storage(renderer),
            Self::BackdropBlur(e) => e.underlying_storage(renderer),
            Self::Cropped(e) => e.underlying_storage(renderer),
            Self::Snapshot(e) => e.underlying_storage(renderer),
            Self::Edge(e) => e.underlying_storage(renderer),
            Self::Iris(e) => e.underlying_storage(renderer),
        }
    }
}
