//! Direct Android EGL/GLES renderer module
//!
//! Renders Wayland client surfaces directly to Android's ANativeWindow via
//! Smithay's GlesRenderer + EGLSurface (zero CPU pixel readback).

use std::ffi::c_void;
use std::sync::Arc;

use smithay::backend::allocator::Fourcc;
use smithay::backend::egl::display::{EGLDisplay, EGLDisplayHandle, PixelFormat};
use smithay::backend::egl::native::EGLNativeSurface;
use smithay::backend::egl::{ffi, EGLContext, EGLError, EGLSurface};
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::surface::{
    render_elements_from_surface_tree, WaylandSurfaceRenderElement,
};
use smithay::backend::renderer::element::utils::{CropRenderElement, RescaleRenderElement};
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::element::PixelShaderElement;
use smithay::backend::renderer::gles::{
    GlesPixelProgram, set_next_clip_rect, set_next_corner_radius, GlesError, GlesFrame, GlesRenderer, GlesTexProgram, GlesTexture,
    Uniform, UniformName, UniformType,
};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::backend::renderer::{Bind, Frame, ImportMem, Offscreen, Renderer};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Buffer as BufferCoord, Physical, Point, Rectangle, Scale, Size, Transform};
mod snapshots;
mod android_vd;
mod desktop_target;
mod edges;
mod capture;
mod elements;
mod shaders;
mod setup;
use capture::*;
use elements::*;
use shaders::*;

const BLUR_DOWNSAMPLE: i32 = 6;

/// When the last screenshot was taken (the flash fades over `FLASH_MS`)
static FLASH_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
const FLASH_MS: f32 = 280.0;

/// The screenshot flash is still on screen (the loop keeps drawing until it has faded)
pub fn flash_active() -> bool {
    FLASH_AT
        .lock()
        .ok()
        .and_then(|g| *g)
        .is_some_and(|t| t.elapsed().as_secs_f32() * 1000.0 < FLASH_MS)
}

/// A surface to render with its logical position, scale multiplier, opacity, corner radius (dp),
/// and optional compositor-level GPU backdrop blur strength (0.0 = none, 0.0..=1.0 = frosted glass).
#[derive(Clone)]
pub struct SurfaceToRender {
    pub surface: WlSurface,
    pub position: (f64, f64),
    pub render_scale: f64,
    pub alpha: f32,
    pub corner_radius: f32,
    pub backdrop_blur: f32,
    /// Optional logical screen-space clip rect (x, y, w, h), e.g. switcher label atlas rows
    pub crop: Option<(f64, f64, f64, f64)>,
    /// Draw a stored hibernation snapshot (ghost id) of logical `size` instead of `surface`
    pub snapshot: Option<(u32, (f64, f64))>,
    /// Extend this (full-screen app) surface under the status / nav bars
    pub edge_extend: Option<EdgeExtend>,
    /// Draw only inside this rounded rect (logical x, y, w, h) + its corner radius (a shell
    /// style's window, see `shell_style`)
    pub clip: Option<((f64, f64, f64, f64), f32)>,
    /// Draw a flat rounded rect of this colour (straight RGB) at `clip` instead of `surface`
    pub fill: Option<[f32; 3]>,
}

/// The foreground app's content spans logical y `top..bottom`; its edge rows are extended over
/// the bars above and below (iOS-like "edge to edge" for apps that don't know about the bars)
#[derive(Clone, Copy, Debug)]
pub struct EdgeExtend {
    /// The app's content rect on screen (logical, as drawn now: moves / scales with animations)
    pub app: (f64, f64, f64, f64),
    /// Bar heights above / below the app at full size (logical); scaled with the app
    pub top_h: f64,
    pub bottom_h: f64,
    /// The app's current render scale (1.0 when fully open)
    pub scale: f64,
    /// The app's current corner radius (logical): app + extension share one rounded shape
    pub radius: f32,
    pub alpha: f32,
    /// Fully open and still: the edge rows may be sampled
    pub settled: bool,
    /// The app covers (most of) the screen: the bars' ink should follow its edges
    pub cover: bool,
}

/// Direct-to-window EGL/GLES compositor renderer
pub struct CompositorRenderer {
    pub renderer: GlesRenderer,
    pub egl_display: EGLDisplay,
    pub egl_config: ffi::egl::types::EGLConfig,
    pub pixel_format: PixelFormat,
    pub egl_surface: Option<EGLSurface>,
    pub damage_tracker: OutputDamageTracker,
    pub scale: f64,
    /// Logical viewport size
    pub size: (i32, i32),
    /// Quarter-res ping-pong textures, separable Gaussian blur shader, and Liquid Glass refraction shader
    blur_program: Option<GlesTexProgram>,
    iris_program: Option<GlesPixelProgram>,
    flash_program: Option<GlesPixelProgram>,
    card_program: Option<GlesPixelProgram>,
    /// Screen on / off iris for the next frame (1 = open / none)
    pub iris: f32,
    glass_program: Option<GlesTexProgram>,
    blur_tex_a: Option<GlesTexture>,
    blur_tex_b: Option<GlesTexture>,
    blur_tex_size: (i32, i32),
    blur_damage_tracker: Option<OutputDamageTracker>,
    blur_elem_id: Id,
    /// Hibernated-app snapshots by ghost id: (texture, pixel size, element id)
    snapshots: std::collections::HashMap<u32, (GlesTexture, (i32, i32), Id)>,
    /// GL textures the Android apps' SurfaceTextures are attached to, by surface slot
    android_tex: std::collections::HashMap<u32, u32>,
    /// Desktop mode: where each Android app's frame is drawn to be read back (its window there)
    android_fb: std::collections::HashMap<u32, (GlesTexture, (i32, i32))>,
    /// Per app (root surface): how its bars are filled, remembered so a reopened app arrives
    /// with its bars already right (they are drawn as part of the app from the first frame)
    edge_apps: std::collections::HashMap<smithay::reexports::wayland_server::backend::ObjectId, AppEdge>,
    /// App whose edge is on screen this frame
    edge_current: Option<smithay::reexports::wayland_server::backend::ObjectId>,
    /// App the pending probe sample belongs to
    edge_probe_app: Option<smithay::reexports::wayland_server::backend::ObjectId>,
    /// 1×1 textures for flat bar colours (top, bottom) and the colour they hold
    edge_flat_tex: [Option<(GlesTexture, [u8; 4])>; 2],
    edge_last_probe: std::time::Instant,
    /// Light (true) / dark bar backgrounds behind status bar and nav bar; None = no app edge
    edge_tint: Option<(bool, bool)>,
    edge_tint_sent: Option<Option<(bool, bool)>>,
    /// Desktop mode: the scene goes to a monitor-sized target, the panel shows a card
    desktop: Option<DesktopTarget>,
    /// Desktop mode's mouse cursor for the next frame (logical position, image)
    pub cursor: Option<((f64, f64), smithay::input::pointer::CursorImageStatus)>,
    /// The built-in arrow (for clients that set no cursor image): texture, size, hotspot
    arrow: Option<(GlesTexture, (i32, i32), Id)>,
}

/// Desktop mode's render target and what the phone panel shows meanwhile
struct DesktopTarget {
    tex: GlesTexture,
    /// The phone's own scale, size and damage tracker, back when desktop mode ends
    phone_scale: f64,
    phone_size: (i32, i32),
    phone_tracker: OutputDamageTracker,
    /// The "Desktop mode" card (RGBA texture, its size) for the panel
    card: Option<(GlesTexture, (i32, i32), Id)>,
    /// The panel needs drawing (the card is static: drawn once, then on the 1 s heartbeat)
    panel_drawn: Option<std::time::Instant>,
    /// The monitor's size in pixels
    phys: (i32, i32),
    /// A monitor the phone drives itself: our window on it (drawn into directly) and its tracker
    monitor: Option<(EGLSurface, OutputDamageTracker)>,
}

impl CompositorRenderer {
    /// Attach a new `ANativeWindow` after Android `InitWindow` (e.g. resume)
    pub fn attach_window(
        &mut self,
        native_window: *mut c_void,
        physical_width: i32,
        physical_height: i32,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.egl_surface = None;

        let surface = unsafe {
            EGLSurface::new(
                &self.egl_display,
                self.pixel_format,
                self.egl_config,
                AndroidNativeSurface {
                    window: native_window,
                },
            )?
        };
        self.egl_surface = Some(surface);
        self.resize(physical_width, physical_height);
        log::info!(
            "Attached new ANativeWindow surface ({}x{})",
            physical_width,
            physical_height
        );
        Ok(())
    }

    /// Detach the current `EGLSurface` on Android `TermWindow`
    pub fn detach_window(&mut self) {
        self.egl_surface = None;
        log::info!("Detached ANativeWindow EGLSurface");
    }

    /// The phone's scale changed (Settings → Display): drawn at it from the next frame (under
    /// desktop mode, once that ends)
    pub fn set_phone_scale(&mut self, scale: f64, physical_width: i32, physical_height: i32) {
        if let Some(d) = self.desktop.as_mut() {
            d.phone_scale = scale;
        } else {
            self.scale = scale;
        }
        self.resize(physical_width, physical_height);
    }

    /// Update logical/physical viewport size and reset damage tracker
    pub fn resize(&mut self, physical_width: i32, physical_height: i32) {
        if let Some(d) = self.desktop.as_mut() {
            // the phone panel changed under desktop mode: only its own tracker follows
            d.phone_size = ((physical_width as f64 / d.phone_scale) as i32, (physical_height as f64 / d.phone_scale) as i32);
            d.phone_tracker = OutputDamageTracker::new(Size::from((physical_width, physical_height)), d.phone_scale, Transform::Flipped180);
            d.panel_drawn = None;
            return;
        }
        let logical_width = (physical_width as f64 / self.scale) as i32;
        let logical_height = (physical_height as f64 / self.scale) as i32;
        self.size = (logical_width, logical_height);
        let window_size = Size::from((physical_width, physical_height));
        self.damage_tracker = OutputDamageTracker::new(window_size, self.scale, Transform::Flipped180);
    }

    fn ensure_blur_targets(&mut self, phys_w: i32, phys_h: i32) -> bool {
        let bw = (phys_w / BLUR_DOWNSAMPLE).max(16);
        let bh = (phys_h / BLUR_DOWNSAMPLE).max(16);
        if self.blur_tex_a.is_some() && self.blur_tex_b.is_some() && self.blur_tex_size == (bw, bh) {
            return true;
        }
        let tex_a = Offscreen::<GlesTexture>::create_buffer(
            &mut self.renderer,
            Fourcc::Abgr8888,
            (bw, bh).into(),
        );
        let tex_b = Offscreen::<GlesTexture>::create_buffer(
            &mut self.renderer,
            Fourcc::Abgr8888,
            (bw, bh).into(),
        );
        match (tex_a, tex_b) {
            (Ok(a), Ok(b)) => {
                self.blur_tex_a = Some(a);
                self.blur_tex_b = Some(b);
                self.blur_tex_size = (bw, bh);
                self.blur_damage_tracker = Some(OutputDamageTracker::new(
                    Size::from((bw, bh)),
                    self.scale / BLUR_DOWNSAMPLE as f64,
                    Transform::Normal,
                ));
                log::info!("Allocated quarter-res GPU backdrop blur FBOs ({}x{})", bw, bh);
                true
            }
            (Err(e), _) | (_, Err(e)) => {
                log::warn!("Failed to allocate GPU backdrop blur FBOs: {:?}", e);
                false
            }
        }
    }

    fn build_surface_elements(
        &mut self,
        surfaces: &[SurfaceToRender],
        scale: f64,
    ) -> Vec<RoundedRenderElement<RescaleRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>>> {
        let mut elements = Vec::new();
        for surf in surfaces.iter().rev() {
            if surf.crop.is_some() || surf.snapshot.is_some() {
                continue;
            }
            if surf.alpha <= 0.005 || surf.render_scale <= 0.01 {
                continue;
            }
            let scaled_position = Point::from((
                (surf.position.0 * scale).round() as i32,
                (surf.position.1 * scale).round() as i32,
            ));
            if surf.fill.is_some() {
                continue; // (the launch card: not part of a glass backdrop)
            }
            let surface_elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                render_elements_from_surface_tree(
                    &mut self.renderer,
                    &surf.surface,
                    scaled_position,
                    scale,
                    surf.alpha,
                    Kind::Unspecified,
                );
            let radius_px = surf.corner_radius * scale as f32;
            for elem in surface_elements {
                let rescaled = RescaleRenderElement::from_element(
                    elem,
                    scaled_position,
                    Scale::from(surf.render_scale),
                );
                elements.push(RoundedRenderElement {
                    inner: rescaled,
                    corner_radius_px: radius_px,
                    clip: None,
                });
            }
        }
        elements
    }

    /// A plain black frame (screen-off veil: nothing stale is on the panel at the next wake)
    pub fn render_black(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let Some(ref mut egl_surface) = self.egl_surface else {
            return Ok(());
        };
        {
            let mut framebuffer = self.renderer.bind(egl_surface)?;
            let elements: [CompositorRenderElement; 0] = [];
            self.damage_tracker.render_output(&mut self.renderer, &mut framebuffer, 0, &elements, [0.0, 0.0, 0.0, 1.0])?;
        }
        egl_surface.swap_buffers(None)?;
        Ok(())
    }

    pub fn render(&mut self, surfaces: &[SurfaceToRender]) -> Result<(), Box<dyn std::error::Error>> {
        // (desktop mode draws for the monitor with the panel off, too)
        if self.egl_surface.is_none() && self.desktop.is_none() {
            return Ok(());
        }

        let phys_w = (self.size.0 as f64 * self.scale).round() as i32;
        let phys_h = (self.size.1 as f64 * self.scale).round() as i32;

        // Check if any visible surface wants real-time GPU backdrop blur
        let first_blur_idx = surfaces
            .iter()
            .position(|s| s.backdrop_blur > 0.01 && s.alpha > 0.005 && s.render_scale > 0.01);

        let blurred_backdrop_tex: Option<GlesTexture> = if let (Some(blur_idx), Some(blur_prog)) =
            (first_blur_idx, self.blur_program.clone())
        {
            if self.ensure_blur_targets(phys_w, phys_h) {
                let blur_scale = self.scale / BLUR_DOWNSAMPLE as f64;
                let below_elements = self.build_surface_elements(&surfaces[..blur_idx], blur_scale);
                let (bw, bh) = self.blur_tex_size;
                let blur_strength = surfaces[blur_idx].backdrop_blur.clamp(0.0, 1.0);

                // Take textures temporarily so we can bind & sample cleanly without borrow conflicts
                let mut tex_a = self.blur_tex_a.take().unwrap();
                let mut tex_b = self.blur_tex_b.take().unwrap();
                let mut tracker = self.blur_damage_tracker.take().unwrap();

                // 1. Render live scene below the glass overlay into quarter-res tex_a
                let ok_capture = {
                    if let Ok(mut fb) = self.renderer.bind(&mut tex_a) {
                        let _ = tracker.render_output(
                            &mut self.renderer,
                            &mut fb,
                            0,
                            &below_elements,
                            [0.06, 0.06, 0.08, 1.0],
                        );
                        true
                    } else {
                        false
                    }
                };

                // 2. 2-iteration separable 9-tap GPU Gaussian blur (H -> V -> H -> V)
                if ok_capture {
                    let full_src = Rectangle::from_size(Size::from((bw as f64, bh as f64)));
                    let full_dst = Rectangle::from_size(Size::from((bw, bh)));
                    let full_dmg = [full_dst];
                    let inv_w = 1.0 / bw as f32;
                    let inv_h = 1.0 / bh as f32;

                    for pass_mult in [1.2_f32, 2.4_f32, 3.8_f32, 5.6_f32] {
                        let radius_mult = pass_mult * (0.25 + 0.75 * blur_strength);
                        // Horizontal pass: tex_a -> tex_b
                        if let Ok(mut fb) = self.renderer.bind(&mut tex_b) {
                            if let Ok(mut frame) =
                                self.renderer.render(&mut fb, Size::from((bw, bh)), Transform::Normal)
                            {
                                let _ = frame.render_texture_from_to(
                                    &tex_a,
                                    full_src,
                                    full_dst,
                                    &full_dmg,
                                    &[],
                                    Transform::Normal,
                                    1.0,
                                    Some(&blur_prog),
                                    &[Uniform::new("u_step", (inv_w * radius_mult, 0.0))],
                                );
                                let _ = frame.finish();
                            }
                        }
                        // Vertical pass: tex_b -> tex_a
                        if let Ok(mut fb) = self.renderer.bind(&mut tex_a) {
                            if let Ok(mut frame) =
                                self.renderer.render(&mut fb, Size::from((bw, bh)), Transform::Normal)
                            {
                                let _ = frame.render_texture_from_to(
                                    &tex_b,
                                    full_src,
                                    full_dst,
                                    &full_dmg,
                                    &[],
                                    Transform::Normal,
                                    1.0,
                                    Some(&blur_prog),
                                    &[Uniform::new("u_step", (0.0, inv_h * radius_mult))],
                                );
                                let _ = frame.finish();
                            }
                        }
                    }
                }

                let result_tex = if ok_capture { Some(tex_a.clone()) } else { None };
                self.blur_tex_a = Some(tex_a);
                self.blur_tex_b = Some(tex_b);
                self.blur_damage_tracker = Some(tracker);
                result_tex
            } else {
                None
            }
        } else {
            None
        };

        // Build final full-res render element list (top-to-bottom order for Smithay damage_tracker)
        let mut elements: Vec<CompositorRenderElement> = Vec::new();
        // Physical rows of the foreground app's top / bottom edge, if it is extended under the bars
        let mut edge_rows: Option<(i32, i32)> = None;
        let mut edge_any = false;
        let (bw, bh) = self.blur_tex_size;
        for surf in surfaces.iter().rev() {
            if surf.alpha <= 0.005 || surf.render_scale <= 0.01 {
                continue;
            }
            let scaled_position = Point::from((
                (surf.position.0 * self.scale).round() as i32,
                (surf.position.1 * self.scale).round() as i32,
            ));
            if let Some(rgb) = surf.fill {
                if let (Some(((x, y, w, h), r)), Some(prog)) = (surf.clip, self.card_program.as_ref()) {
                    // whole logical pixels for the area; the shape inside is drawn at its exact
                    // fractional size, so the growth doesn't step
                    let (x0, y0) = (x.floor(), y.floor());
                    let (x1, y1) = ((x + w).ceil(), (y + h).ceil());
                    let area = Rectangle::new(
                        (x0 as i32, y0 as i32).into(),
                        (((x1 - x0) as i32).max(1), ((y1 - y0) as i32).max(1)).into(),
                    );
                    let s = self.scale as f32;
                    let (aw, ah) = ((x1 - x0) as f32 * s, (y1 - y0) as f32 * s);
                    let a = surf.alpha;
                    elements.push(CompositorRenderElement::Iris(PixelShaderElement::new(
                        prog.clone(),
                        area,
                        None,
                        1.0,
                        vec![
                            Uniform::new("u_area", (aw, ah)),
                            Uniform::new(
                                "u_rect",
                                ((x - x0) as f32 * s, (y - y0) as f32 * s, w as f32 * s, h as f32 * s),
                            ),
                            Uniform::new("u_radius", r * s),
                            Uniform::new("u_color", (rgb[0] * a, rgb[1] * a, rgb[2] * a, a)),
                        ],
                        Kind::Unspecified,
                    )));
                }
                continue;
            }
            let surface_elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                render_elements_from_surface_tree(
                    &mut self.renderer,
                    &surf.surface,
                    scaled_position,
                    self.scale,
                    surf.alpha,
                    Kind::Unspecified,
                );

            let radius_px = surf.corner_radius * self.scale as f32;
            let mut surf_dst: Option<Rectangle<i32, Physical>> = None;
            if let Some((gid, (lw, lh))) = surf.snapshot {
                if let Some((tex, tsize, id)) = self.snapshots.get(&gid) {
                    let dst = Rectangle::new(
                        scaled_position,
                        Size::from((
                            (lw * surf.render_scale * self.scale).round() as i32,
                            (lh * surf.render_scale * self.scale).round() as i32,
                        )),
                    );
                    elements.push(CompositorRenderElement::Snapshot(SnapshotElement {
                        id: id.clone(),
                        texture: tex.clone(),
                        tex_size: *tsize,
                        dst,
                        alpha: surf.alpha,
                        corner_radius_px: radius_px,
                    }));
                }
                continue;
            }
            if let Some((cx, cy, cw, ch)) = surf.crop {
                let crop_rect = Rectangle::new(
                    Point::from(((cx * self.scale).round() as i32, (cy * self.scale).round() as i32)),
                    Size::from(((cw * self.scale).round() as i32, (ch * self.scale).round() as i32)),
                );
                for elem in surface_elements {
                    let rescaled = RescaleRenderElement::from_element(
                        elem,
                        scaled_position,
                        Scale::from(surf.render_scale),
                    );
                    if let Some(c) =
                        CropRenderElement::from_element(rescaled, Scale::from(self.scale), crop_rect)
                    {
                        elements.push(CompositorRenderElement::Cropped(c));
                    }
                }
                continue;
            }
            for elem in surface_elements {
                let rescaled = RescaleRenderElement::from_element(
                    elem,
                    scaled_position,
                    Scale::from(surf.render_scale),
                );
                // The whole surface tree's extent (the first element is the TOPMOST piece, e.g. a
                // small subsurface: the glass blur behind the panel then shrank to it for that frame)
                let g = rescaled.geometry(Scale::from(self.scale));
                surf_dst = Some(match surf_dst {
                    Some(d) => d.merge(g),
                    None => g,
                });
                // a style's clip (its own rect and radius), else the shared rounded shape with the
                // bar extension (only while the corners are round)
                let (corner_radius_px, clip) = match surf.clip {
                    Some(((cx, cy, cw, ch), r)) => {
                        let s = self.scale;
                        (r * s as f32, Some(([(cx * s) as f32, (cy * s) as f32, (cw * s) as f32, (ch * s) as f32], phys_h as f32)))
                    }
                    None => (
                        radius_px,
                        surf.edge_extend.filter(|e| e.radius > 0.3).map(|e| (self.edge_clip(&e), phys_h as f32)),
                    ),
                };
                elements.push(CompositorRenderElement::Surface(RoundedRenderElement {
                    inner: rescaled,
                    corner_radius_px,
                    clip,
                }));
            }
            if let Some(edge) = surf.edge_extend {
                edge_any = true;
                edge_rows = self.push_edge_elements(&mut elements, surf, scaled_position, edge, phys_w, phys_h);
            }

            // Immediately AFTER the glass surface in top-to-bottom order (= directly BEHIND it on screen!),
            // insert the live GPU-blurred backdrop locked 1:1 to the exact screen rect behind this card!
            if surf.backdrop_blur > 0.01 {
                if let (Some(ref blur_tex), Some(dst)) = (&blurred_backdrop_tex, surf_dst) {
                    let sx = (dst.loc.x as f64 / BLUR_DOWNSAMPLE as f64).clamp(0.0, bw as f64);
                    let sy = (dst.loc.y as f64 / BLUR_DOWNSAMPLE as f64).clamp(0.0, bh as f64);
                    let sw = (dst.size.w as f64 / BLUR_DOWNSAMPLE as f64).min(bw as f64 - sx).max(1.0);
                    let sh = (dst.size.h as f64 / BLUR_DOWNSAMPLE as f64).min(bh as f64 - sy).max(1.0);
                    // Only clip destination to the visible screen area matching the clamped src rect
                    let clamped_dst = Rectangle::new(
                        Point::from((
                            (sx * BLUR_DOWNSAMPLE as f64).round() as i32,
                            (sy * BLUR_DOWNSAMPLE as f64).round() as i32,
                        )),
                        Size::from((
                            (sw * BLUR_DOWNSAMPLE as f64).round() as i32,
                            (sh * BLUR_DOWNSAMPLE as f64).round() as i32,
                        )),
                    );
                    elements.push(CompositorRenderElement::BackdropBlur(BackdropBlurElement {
                        id: self.blur_elem_id.clone(),
                        texture: blur_tex.clone(),
                        glass_program: self.glass_program.clone(),
                        src: Rectangle::new(Point::from((sx, sy)), Size::from((sw, sh))),
                        dst: clamped_dst,
                        tex_size: (bw, bh),
                        // Ramp blurred backdrop opacity quickly so mid-animation never shows sharp ghosting
                        // (by the slide progress only: scaling it by the blur strength left a weak
                        // material's backdrop translucent, the sharp scene showing through it)
                        // Solid within the first ~15% of the slide: the glass itself grows
                        // with the progress (blur radius above, refraction below) instead of a
                        // translucent glass layer crossfading over the sharp scene
                        alpha: {
                            let x = (glass_progress(surf.backdrop_blur) * 7.0).clamp(0.0, 1.0);
                            x * x * (3.0 - 2.0 * x)
                        },
                        strength: surf.backdrop_blur.clamp(0.0, 1.0),
                        corner_radius_px: radius_px,
                        // the lens follows the display's rounded corners once a panel is flush
                        bevel_radius_px: 36.0 * self.scale as f32,
                        lens: {
                            let (r, e, d, z) = crate::hardware_bridge::glass_lens();
                            let k = glass_progress(surf.backdrop_blur);
                            (r * k, e * self.scale as f32, d, z * self.scale as f32)
                        },
                    }));
                }
            }
        }

        // Sample the settled app's edge rows (at most every 150 ms): the probe draws last
        if let (Some(rows), Some(app)) = (edge_rows, self.edge_current.clone()) {
            if self.edge_last_probe.elapsed() >= std::time::Duration::from_millis(150) {
                self.edge_last_probe = std::time::Instant::now();
                self.edge_probe_app = Some(app);
                elements.insert(
                    0,
                    CompositorRenderElement::Edge(EdgeElement::Probe { id: Id::new(), rows, phys: (phys_w, phys_h) }),
                );
            }
        }
        if !edge_any {
            self.edge_current = None;
            self.edge_tint = None;
        }

        // The flash after a screenshot (drawn over the frame, so the capture below never sees it)
        let flash = FLASH_AT
            .lock()
            .ok()
            .and_then(|g| *g)
            .map(|t| 1.0 - t.elapsed().as_secs_f32() * 1000.0 / FLASH_MS)
            .filter(|f| *f > 0.0);
        if let (Some(f), Some(prog)) = (flash, self.flash_program.as_ref()) {
            let area = Rectangle::new((0, 0).into(), (self.size.0 + 2, self.size.1 + 2).into());
            elements.insert(
                0,
                CompositorRenderElement::Iris(PixelShaderElement::new(
                    prog.clone(),
                    area,
                    None,
                    1.0,
                    vec![Uniform::new("u_flash", 0.7 * f * f)],
                    Kind::Unspecified,
                )),
            );
        }

        // A screenshot: read the finished frame back (drawn last, under only the iris)
        if crate::hardware_bridge::SCREENSHOT_REQUESTED.swap(false, std::sync::atomic::Ordering::SeqCst) {
            elements.insert(
                0,
                CompositorRenderElement::Edge(EdgeElement::Capture { id: Id::new(), phys: (phys_w, phys_h) }),
            );
            if let Ok(mut g) = FLASH_AT.lock() {
                *g = Some(std::time::Instant::now());
            }
        }

        // Screen on / off iris, over everything (after the edge probe, which reads the app)
        if self.iris < 0.999 {
            if let Some(ref prog) = self.iris_program {
                let area = Rectangle::new((0, 0).into(), (self.size.0 + 2, self.size.1 + 2).into());
                elements.insert(
                    0,
                    CompositorRenderElement::Iris(PixelShaderElement::new(
                        prog.clone(),
                        area,
                        None,
                        1.0,
                        vec![Uniform::new("u_open", self.iris.clamp(0.0, 1.0))],
                        Kind::Unspecified,
                    )),
                );
            }
        }

        // Desktop mode: the mouse cursor over everything
        if self.desktop.is_some() {
            let cursor = self.cursor_elements();
            for (i, e) in cursor.into_iter().enumerate() {
                elements.insert(i, e);
            }
        }
        // Desktop mode: the frame goes to the monitor: straight into our window on a monitor the
        // phone drives itself, else copied out for the DisplayLink shim
        if let Some(d) = self.desktop.as_mut() {
            if let Some((surface, tracker)) = d.monitor.as_mut() {
                let drawn = (|| -> Result<(), Box<dyn std::error::Error>> {
                    {
                        let mut fb = self.renderer.bind(surface)?;
                        tracker.render_output(&mut self.renderer, &mut fb, 0, &elements, [0.06, 0.06, 0.08, 1.0])?;
                    }
                    surface.swap_buffers(None)?;
                    Ok(())
                })();
                if let Err(e) = drawn {
                    // (the window went: Java takes it back through desktop.rs)
                    log::warn!("Desktop: monitor window: {e}");
                    d.monitor = None;
                }
            } else {
                elements.insert(0, CompositorRenderElement::Edge(EdgeElement::DesktopOut { id: Id::new(), phys: (phys_w, phys_h) }));
                let mut fb = self.renderer.bind(&mut d.tex)?;
                self.damage_tracker.render_output(&mut self.renderer, &mut fb, 0, &elements, [0.06, 0.06, 0.08, 1.0])?;
            }
            self.draw_desktop_panel()?;
            if let Some((w, h, buf)) = SCREENSHOT_FRAME.lock().ok().and_then(|mut g| g.take()) {
                std::thread::spawn(move || write_screenshot(w, h, &buf));
            }
            return Ok(());
        }

        // Always render full frame (age = 0) to EGLSurface
        let Some(ref mut egl_surface) = self.egl_surface else {
            return Ok(());
        };
        {
            let mut framebuffer = self.renderer.bind(egl_surface)?;
            let clear_color = [0.06, 0.06, 0.08, 1.0];
            self.damage_tracker.render_output(
                &mut self.renderer,
                &mut framebuffer,
                0,
                &elements,
                clear_color,
            )?;
        }

        egl_surface.swap_buffers(None)?;
        if let Some((w, h, buf)) = SCREENSHOT_FRAME.lock().ok().and_then(|mut g| g.take()) {
            std::thread::spawn(move || write_screenshot(w, h, &buf));
        }

        let sample = EDGE_SAMPLE.lock().ok().and_then(|mut g| g.take());
        if let (Some((top, bottom)), Some(app)) = (sample, self.edge_probe_app.take()) {
            if let Some(e) = self.edge_apps.get_mut(&app) {
                let fresh = !e.sampled;
                let (tc, tu) = analyze_row(&top);
                let (bc, bu) = analyze_row(&bottom);
                e.state[0].sample(tc, tu, fresh);
                e.state[1].sample(bc, bu, fresh);
                // (the ink follows the bars' steady colours, not the raw rows)
                let (tl, bl) = (luminance(e.state[0].target), luminance(e.state[1].target));
                // hysteresis around mid grey, so a 50 % grey header doesn't flip the clock's colour
                let prev = if fresh { (tl > 0.5, bl > 0.5) } else { e.tint };
                let light = |l: f32, was: bool| if was { l > 0.42 } else { l > 0.58 };
                e.tint = (light(tl, prev.0), light(bl, prev.1));
                if fresh {
                    // already shown (stretched) while unsampled: no second fade-in
                    e.shown = 1.0;
                }
                e.sampled = true;
            }
        }
        Ok(())
    }

}
