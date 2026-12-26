//! The blurred picture behind glass panels.
//!
//! The scene under a panel is drawn at a sixth of the screen's size and kept: it is drawn again only
//! where it changed. The blur runs at a twenty-fourth, where a wide radius takes few samples, and is
//! enlarged softly. The glass's own look (lens, colours, edge light) is drawn over that at a third of
//! the screen's size: the picture is soft already, and the shader is too heavy for every pixel.
//! Whatever didn't change since the last frame is used as it is.
use smithay::reexports::wayland_server::{backend::ObjectId, Resource};

use super::*;

/// Variance of one pass of the 9-tap kernel at a step of one pixel
const KERNEL_VARIANCE: f32 = 2.854;
/// What halving twice and doubling twice blur by themselves, in pixels of the smallest size
const RESIZE_VARIANCE: f32 = 0.78;

/// How much smaller than the panel its glass is drawn
const GLASS_DOWNSAMPLE: i32 = 3;

#[derive(Default)]
pub(super) struct Backdrop {
    /// Size of `scene` and `result`
    pub(super) size: (i32, i32),
    scale: f64,
    targets: Option<Targets>,
    drawn: Option<Drawn>,
    /// Counts the pictures in `Targets::result`
    version: u32,
    glass: Option<(GlesTexture, Glass, u32)>,
}

/// One panel's glass
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Glass {
    /// The part of the blurred picture behind the panel
    pub(super) src: Rectangle<f64, BufferCoord>,
    pub(super) size: Size<i32, Physical>,
    pub(super) strength: f32,
    /// (refraction, edge width px, dispersion, whole-surface depth px) of the panel lens
    pub(super) lens: (f32, f32, f32, f32),
}

struct Targets {
    /// The scene under the glass, kept between frames
    scene: GlesTexture,
    result: GlesTexture,
    half: GlesTexture,
    small: [GlesTexture; 2],
    tracker: OutputDamageTracker,
}

/// What the kept pictures show, apart from the surfaces' content (the damage tracker's part)
#[derive(PartialEq)]
struct Drawn {
    layout: Vec<(ObjectId, [i32; 5])>,
    step: i32,
}

/// The step between samples (pixels of the smallest size) of the two blur rounds for a strength
fn blur_step(strength: f32) -> f32 {
    let width = 0.25 + 0.75 * strength.clamp(0.0, 1.0);
    ((9.45 * width * width - RESIZE_VARIANCE).max(0.0) / (2.0 * KERNEL_VARIANCE)).sqrt()
}

fn smaller((w, h): (i32, i32), by: i32) -> (i32, i32) {
    ((w / by).max(4), (h / by).max(4))
}

impl CompositorRenderer {
    fn backdrop_targets(&mut self, phys: (i32, i32)) -> Option<Targets> {
        let size = smaller(phys, BLUR_DOWNSAMPLE);
        if self.backdrop.size == size && self.backdrop.scale == self.scale {
            if let Some(targets) = self.backdrop.targets.take() {
                return Some(targets);
            }
        }
        self.backdrop = Backdrop { size, scale: self.scale, ..Default::default() };
        let mut texture = |size: (i32, i32)| {
            Offscreen::<GlesTexture>::create_buffer(&mut self.renderer, Fourcc::Abgr8888, size.into())
                .map_err(|e| log::warn!("No texture for the glass backdrop: {e:?}"))
                .ok()
        };
        Some(Targets {
            scene: texture(size)?,
            result: texture(size)?,
            half: texture(smaller(size, 2))?,
            small: [texture(smaller(size, 4))?, texture(smaller(size, 4))?],
            tracker: OutputDamageTracker::new(Size::from(size), self.scale / BLUR_DOWNSAMPLE as f64, Transform::Normal),
        })
    }

    /// The scene under `surfaces[glass]`, blurred for it
    pub(super) fn blurred_backdrop(
        &mut self,
        surfaces: &[SurfaceToRender],
        glass: usize,
        phys: (i32, i32),
    ) -> Option<GlesTexture> {
        let (blur, resize) = (self.blur_program.clone()?, self.resize_program.clone()?);
        let mut targets = self.backdrop_targets(phys)?;
        let below = &surfaces[..glass];
        let step = blur_step(surfaces[glass].backdrop_blur);
        let now = Drawn {
            layout: below
                .iter()
                .map(|s| {
                    let hundredths = |v: f64| (v * 100.0).round() as i32;
                    let shape = [
                        hundredths(s.position.0),
                        hundredths(s.position.1),
                        (s.render_scale * 1e4).round() as i32,
                        hundredths(s.alpha as f64),
                        hundredths(s.corner_radius as f64),
                    ];
                    (s.surface.id(), shape)
                })
                .collect(),
            step: (step * 100.0).round() as i32,
        };
        let same_layout = self.backdrop.drawn.as_ref().is_some_and(|d| d.layout == now.layout);
        let same_step = self.backdrop.drawn.as_ref().is_some_and(|d| d.step == now.step);

        let elements = self.build_surface_elements(below, self.scale / BLUR_DOWNSAMPLE as f64);
        let changed = {
            let mut fb = self.renderer.bind(&mut targets.scene).ok()?;
            targets
                .tracker
                .render_output(&mut self.renderer, &mut fb, usize::from(same_layout), &elements, [0.06, 0.06, 0.08, 1.0])
                .map(|r| r.damage.is_some())
                .unwrap_or(true)
        };
        if changed || !same_step {
            let done = self.blur_scene(&mut targets, &blur, &resize, step);
            if done.is_none() {
                self.backdrop.drawn = None;
                return None;
            }
            self.backdrop.version = self.backdrop.version.wrapping_add(1);
        }
        let result = targets.result.clone();
        self.backdrop.targets = Some(targets);
        self.backdrop.drawn = Some(now);
        Some(result)
    }

    /// The blurred picture seen through a panel's glass: the texture and the part of it to show
    pub(super) fn glass_picture(
        &mut self,
        blurred: &GlesTexture,
        glass: Glass,
    ) -> Option<(GlesTexture, Rectangle<f64, BufferCoord>)> {
        let program = self.glass_program.clone()?;
        let by = GLASS_DOWNSAMPLE;
        let most = self.backdrop.size;
        let most = (most.0 * BLUR_DOWNSAMPLE / by + 2, most.1 * BLUR_DOWNSAMPLE / by + 2);
        let size = (((glass.size.w + by - 1) / by).clamp(1, most.0), ((glass.size.h + by - 1) / by).clamp(1, most.1));
        // (half a pixel in: past the edge the texture holds an earlier, larger panel)
        let shown = Rectangle::new(
            Point::from((0.5, 0.5)),
            Size::from(((size.0 as f64 - 1.0).max(0.5), (size.1 as f64 - 1.0).max(0.5))),
        );
        let version = self.backdrop.version;
        let mut texture = match self.backdrop.glass.take() {
            Some((texture, was, v)) if was == glass && v == version => {
                self.backdrop.glass = Some((texture.clone(), was, v));
                return Some((texture, shown));
            }
            Some((texture, ..)) => texture,
            None => Offscreen::<GlesTexture>::create_buffer(&mut self.renderer, Fourcc::Abgr8888, most.into())
                .map_err(|e| log::warn!("No texture for the glass: {e:?}"))
                .ok()?,
        };
        let (tw, th) = (self.backdrop.size.0 as f32, self.backdrop.size.1 as f32);
        let bounds = (
            glass.src.loc.x as f32 / tw,
            glass.src.loc.y as f32 / th,
            glass.src.size.w as f32 / tw,
            glass.src.size.h as f32 / th,
        );
        let (refraction, edge, dispersion, depth) = glass.lens;
        let dst = Rectangle::from_size(Size::from(size));
        {
            let mut fb = self.renderer.bind(&mut texture).ok()?;
            let mut frame = self.renderer.render(&mut fb, Size::from(most), Transform::Normal).ok()?;
            frame
                .render_texture_from_to(
                    blurred,
                    glass.src,
                    dst,
                    &[dst],
                    &[],
                    Transform::Normal,
                    1.0,
                    Some(&program),
                    &[
                        Uniform::new("u_panel", (glass.size.w as f32, glass.size.h as f32)),
                        Uniform::new("u_uv_bounds", bounds),
                        Uniform::new("u_strength", glass.strength),
                        Uniform::new("u_lens", (refraction, edge, dispersion, depth)),
                    ],
                )
                .ok()?;
            let _ = frame.finish().ok()?;
        }
        self.backdrop.glass = Some((texture.clone(), glass, version));
        Some((texture, shown))
    }

    fn blur_scene(&mut self, t: &mut Targets, blur: &GlesTexProgram, resize: &GlesTexProgram, step: f32) -> Option<()> {
        const HALVE: (f32, f32, f32) = (0.5, 0.125, 0.0);
        const DOUBLE: (f32, f32, f32) = (0.0, 1.0 / 6.0, 1.0 / 12.0);
        let full = self.backdrop.size;
        let (half, small) = (smaller(full, 2), smaller(full, 4));
        let texel = |(w, h): (i32, i32), by: f32| Uniform::new("u_step", (by / w as f32, by / h as f32));
        let weights = |w: (f32, f32, f32)| Uniform::new("u_weights", w);

        self.redraw(&t.scene, full, &mut t.half, half, resize, &[texel(full, 1.0), weights(HALVE)])?;
        self.redraw(&t.half, half, &mut t.small[0], small, resize, &[texel(half, 1.0), weights(HALVE)])?;
        if step > 0.0 {
            let [a, b] = &mut t.small;
            for _ in 0..2 {
                self.redraw(a, small, b, small, blur, &[Uniform::new("u_step", (step / small.0 as f32, 0.0))])?;
                self.redraw(b, small, a, small, blur, &[Uniform::new("u_step", (0.0, step / small.1 as f32))])?;
            }
        }
        self.redraw(&t.small[0], small, &mut t.half, half, resize, &[texel(small, 0.5), weights(DOUBLE)])?;
        self.redraw(&t.half, half, &mut t.result, full, resize, &[texel(half, 0.5), weights(DOUBLE)])
    }

    /// Draw one whole texture into another through a shader
    fn redraw(
        &mut self,
        from: &GlesTexture,
        from_size: (i32, i32),
        to: &mut GlesTexture,
        to_size: (i32, i32),
        program: &GlesTexProgram,
        uniforms: &[Uniform<'_>],
    ) -> Option<()> {
        let dst = Rectangle::from_size(Size::from(to_size));
        let src = Rectangle::from_size(Size::from((from_size.0 as f64, from_size.1 as f64)));
        let mut fb = self.renderer.bind(to).ok()?;
        let mut frame = self.renderer.render(&mut fb, Size::from(to_size), Transform::Normal).ok()?;
        frame
            .render_texture_from_to(from, src, dst, &[dst], &[], Transform::Normal, 1.0, Some(program), uniforms)
            .ok()?;
        let _ = frame.finish().ok()?;
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::blur_step;

    #[test]
    fn blur_grows_with_strength() {
        let steps: Vec<f32> = (0..=10).map(|i| blur_step(i as f32 / 10.0)).collect();
        assert!(steps.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(steps[0], 0.0);
        // more than two pixels between samples would show as rings
        assert!(steps[10] < 2.0);
    }
}
