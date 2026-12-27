//! App edges: the bars filled with the app's own edge colour, sampled from its rows

use super::*;

/// The app's edge rows are sampled at most this often
pub(super) const EDGE_PROBE_EVERY: std::time::Duration = std::time::Duration::from_millis(150);
/// An opening app whose edges never hold still (a video) gets its flat bars after this many samples
pub(super) const EARLY_SAMPLES: u8 = 4;

impl CompositorRenderer {
    /// How long until a frame is due only to sample the app's edges again (None: they're known)
    pub(crate) fn edge_sample_due(&self) -> Option<std::time::Duration> {
        self.edge_unsampled.then(|| EDGE_PROBE_EVERY.saturating_sub(self.edge_last_probe.elapsed()))
    }

    /// A flat bar colour is still easing toward its target (keep rendering frames)
    pub(crate) fn edge_animating(&mut self) -> bool {
        let Some(e) = self.edge_current.as_ref().and_then(|k| self.edge_apps.get_mut(k)) else {
            return false;
        };
        let a = e.state[0].step();
        let b = e.state[1].step();
        let mut fading = false;
        if e.sampled && e.shown < 1.0 {
            e.shown = (e.shown + 0.12).min(1.0);
            fading = true;
        }
        (a && !e.state[0].stretch) || (b && !e.state[1].stretch) || fading
    }

    /// Bar backgrounds behind the status / nav bar changed since last asked: Some(new tint)
    pub(crate) fn take_edge_tint_change(&mut self) -> Option<Option<(bool, bool)>> {
        if crate::hardware_bridge::RESEND_EDGE_TINT.swap(false, std::sync::atomic::Ordering::Relaxed) {
            self.edge_tint_sent = None;
        }
        if self.edge_tint_sent == Some(self.edge_tint) {
            return None;
        }
        self.edge_tint_sent = Some(self.edge_tint);
        Some(self.edge_tint)
    }

    /// The rounded shape shared by the app and its bar extension (framebuffer px) + radius
    pub(crate) fn edge_clip(&self, edge: &EdgeExtend) -> [f32; 4] {
        let s = self.scale;
        let k = edge.scale * s;
        let (ax, ay, aw, ah) = edge.app;
        let th = edge.top_h * k;
        let bh = edge.bottom_h * k;
        [(ax * s) as f32, (ay * s - th) as f32, (aw * s) as f32, (ah * s + th + bh) as f32]
    }

    /// Bar colour as a 1×1 texture (re-made only when the colour changes)
    pub(crate) fn edge_flat_texture(&mut self, which: usize, c: [f32; 4]) -> Option<GlesTexture> {
        let px = [(c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8, 255u8];
        if let Some((t, have)) = &self.edge_flat_tex[which] {
            if *have == px {
                return Some(t.clone());
            }
        }
        let t = self.renderer.import_memory(&px, Fourcc::Abgr8888, (1, 1).into(), false).ok()?;
        self.edge_flat_tex[which] = Some((t.clone(), px));
        Some(t)
    }

    /// Draw the bars above / below the foreground app as part of it (same transform, one rounded
    /// shape); returns the physical rows of the app's first / last pixel row when it may be sampled
    pub(super) fn push_edge_elements(
        &mut self,
        elements: &mut Vec<CompositorRenderElement>,
        surf: &SurfaceToRender,
        scaled_position: Point<i32, Physical>,
        edge: EdgeExtend,
        phys_w: i32,
        phys_h: i32,
    ) -> Option<(i32, i32)> {
        use smithay::reexports::wayland_server::Resource;
        let key = surf.surface.id();
        if self.edge_apps.len() > 48 && !self.edge_apps.contains_key(&key) {
            self.edge_apps.clear();
        }
        let app = *self.edge_apps.entry(key.clone()).or_insert(AppEdge {
            state: [EdgeState::new(), EdgeState::new()],
            tint: (false, false),
            sampled: false,
            early: 0,
            shown: 0.0,
        });
        self.edge_current = Some(key);
        if edge.cover && app.sampled {
            self.edge_tint = Some(app.tint);
        } else {
            self.edge_tint = None;
        }

        let s = self.scale;
        let k = edge.scale * s;
        let (ax, ay, aw, ah) = edge.app;
        let (ax, ay, aw, ah) = ((ax * s).round() as i32, (ay * s).round() as i32, (aw * s).round() as i32, (ah * s).round() as i32);
        let th = (edge.top_h * k).round() as i32;
        let bh = (edge.bottom_h * k).round() as i32;
        let clip_rect = if edge.radius > 0.3 { self.edge_clip(&edge) } else { [0.0; 4] };
        let clip = (clip_rect, edge.radius * s as f32, phys_h as f32);
        // stretch a row slightly inside the edge (anti-aliased borders)
        // The bars reach 3 px under the app (they're drawn behind it): at a fractional
        // scale (opening / closing, 2.75x density) the app's outermost row is partly transparent
        // and the wallpaper showed through as a thin line between the bar and the app
        // Only while the app is (nearly) opaque: early in a fade the overlap was blended twice (a
        // brighter band); from 95 % the difference is ~1 level and it hides the see-through edge row
        let overlap: i32 = if edge.alpha >= 0.95 { 3 } else { 0 };
        let areas = [
            (Rectangle::new(Point::from((ax, ay - th)), Size::from((aw, th + overlap))), ay + 2, 0usize),
            (Rectangle::new(Point::from((ax, ay + ah - overlap)), Size::from((aw, bh + overlap))), ay + ah - 3, 1usize),
        ];
        // Before the first sample (an app still opening) the bars stretch the app's own edge row
        // at the app's opacity: they fade in with the app instead of popping in after it settles
        let alpha = if app.sampled { edge.alpha * app.shown } else { edge.alpha }.clamp(0.0, 1.0);
        if alpha > 0.01 {
            for (area, row, which) in areas {
                if area.size.h <= 0 || area.size.w <= 0 {
                    continue;
                }
                let st = app.state[which];
                if !st.stretch {
                    if let Some(tex) = self.edge_flat_texture(which, st.color) {
                        elements.push(CompositorRenderElement::Edge(EdgeElement::Flat {
                            id: Id::new(),
                            tex,
                            dst: area,
                            alpha,
                            clip,
                        }));
                    }
                    continue;
                }
                let tree: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = render_elements_from_surface_tree(
                    &mut self.renderer,
                    &surf.surface,
                    scaled_position,
                    self.scale,
                    alpha,
                    Kind::Unspecified,
                );
                for elem in tree {
                    let inner = RescaleRenderElement::from_element(elem, scaled_position, Scale::from(surf.render_scale));
                    if inner.transform() != Transform::Normal {
                        continue;
                    }
                    let geo = inner.geometry(Scale::from(self.scale));
                    if geo.size.h <= 0 || row < geo.loc.y || row >= geo.loc.y + geo.size.h {
                        continue;
                    }
                    let src = inner.src();
                    let per_px = src.size.h / geo.size.h as f64;
                    let sy = src.loc.y + (row - geo.loc.y) as f64 * per_px;
                    let x0 = geo.loc.x.max(area.loc.x).max(0);
                    let x1 = (geo.loc.x + geo.size.w).min(area.loc.x + area.size.w).min(phys_w);
                    if x1 <= x0 {
                        continue;
                    }
                    let per_px_x = src.size.w / geo.size.w as f64;
                    let strip_src = Rectangle::new(
                        Point::from((src.loc.x + (x0 - geo.loc.x) as f64 * per_px_x, sy)),
                        Size::from(((x1 - x0) as f64 * per_px_x, per_px.max(0.01))),
                    );
                    let dst = Rectangle::new(Point::from((x0, area.loc.y)), Size::from((x1 - x0, area.size.h)));
                    elements.push(CompositorRenderElement::Edge(EdgeElement::Stretch {
                        id: Id::new(),
                        inner,
                        src: strip_src,
                        dst,
                        clip,
                    }));
                }
            }
        }
        // the app's first / last pixel rows, sampled only while it is fully open and still
        edge.settled.then_some((ay.clamp(0, phys_h - 1), (ay + ah - 1).clamp(0, phys_h - 1)))
    }
}
