//! App snapshots: capturing, importing, keeping and warming them

use super::*;

impl CompositorRenderer {
    /// Render a window's surface tree into an offscreen texture at 1.5x (half of the 3x
    /// output density — plenty for a card / splash, ~2.5 MB per app).
    pub(crate) fn capture_snapshot(&mut self, surface: &WlSurface, size: (f64, f64)) -> Option<(GlesTexture, (i32, i32))> {
        const SNAP_SCALE: f64 = 1.5;
        let pw = ((size.0 * SNAP_SCALE).round() as i32).clamp(16, 4096);
        let ph = ((size.1 * SNAP_SCALE).round() as i32).clamp(16, 4096);
        let mut tex = Offscreen::<GlesTexture>::create_buffer(
            &mut self.renderer,
            Fourcc::Abgr8888,
            (pw, ph).into(),
        )
        .ok()?;
        let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = render_elements_from_surface_tree(
            &mut self.renderer,
            surface,
            Point::from((0, 0)),
            SNAP_SCALE,
            1.0,
            Kind::Unspecified,
        );
        let mut tracker = OutputDamageTracker::new(Size::from((pw, ph)), SNAP_SCALE, Transform::Normal);
        {
            let mut fb = self.renderer.bind(&mut tex).ok()?;
            tracker
                .render_output(&mut self.renderer, &mut fb, 0, &elements, [0.0, 0.0, 0.0, 0.0])
                .ok()?;
        }
        log::info!("Captured app snapshot {}x{}", pw, ph);
        Some((tex, (pw, ph)))
    }

    /// True if any rendered surface has a committed buffer that failed to import into a
    /// texture (transient EGLImage failures on Adreno/Turnip dmabufs). The caller schedules a
    /// retry frame so the surface never stays stale under render-on-demand.
    pub(crate) fn has_missing_textures(&self, surfaces: &[SurfaceToRender]) -> bool {
        use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
        use smithay::backend::renderer::Renderer as _;
        use smithay::wayland::compositor::{with_surface_tree_downward, TraversalAction};
        let ctx = self.renderer.context_id();
        let missing_cell = std::cell::Cell::new(false);
        let missing = &missing_cell;
        for surf in surfaces.iter().filter(|s| s.snapshot.is_none()) {
            with_surface_tree_downward(
                &surf.surface,
                (),
                |_, _, _| TraversalAction::DoChildren(()),
                |_, states, _| {
                    if let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>() {
                        let st = data.lock().unwrap();
                        if st.buffer().is_some() && st.texture::<GlesTexture>(ctx.clone()).is_none() {
                            missing.set(true);
                        }
                    }
                },
                |_, _, _| !missing.get(),
            );
            if missing.get() {
                break;
            }
        }
        missing.get()
    }

    /// Read a snapshot texture back to RGBA bytes (for persisting it)
    pub(crate) fn export_snapshot(&mut self, tex: &GlesTexture, px: (i32, i32)) -> Option<(Vec<u8>, bool)> {
        use smithay::backend::renderer::{ExportMem, TextureMapping};
        let mapping = self
            .renderer
            .copy_texture(tex, Rectangle::from_size(Size::from(px)), Fourcc::Abgr8888)
            .ok()?;
        let flipped = mapping.flipped();
        let data = self.renderer.map_texture(&mapping).ok()?.to_vec();
        Some((data, flipped))
    }

    /// Upload persisted RGBA bytes as a snapshot texture
    pub(crate) fn import_snapshot(&mut self, rgba: &[u8], px: (i32, i32), flipped: bool) -> Option<GlesTexture> {
        use smithay::backend::renderer::ImportMem;
        self.renderer
            .import_memory(rgba, Fourcc::Abgr8888, Size::from(px), flipped)
            .ok()
    }

    pub(crate) fn store_snapshot(&mut self, gid: u32, tex: GlesTexture, size: (i32, i32)) {
        self.warm_texture(&tex, size);
        self.snapshots.insert(gid, (tex, size, Id::new()));
    }

    /// Draw a texture once into a tiny offscreen target, so the driver uploads it now and not
    /// on its first frame on screen (a hibernated app's card first shown in the switcher cost
    /// a 32 ms frame mid-gesture)
    pub(crate) fn warm_texture(&mut self, tex: &GlesTexture, size: (i32, i32)) {
        let Ok(mut target) = Offscreen::<GlesTexture>::create_buffer(&mut self.renderer, Fourcc::Abgr8888, (4, 4).into()) else {
            return;
        };
        if let Ok(mut fb) = self.renderer.bind(&mut target) {
        if let Ok(mut frame) = self.renderer.render(&mut fb, Size::from((4, 4)), Transform::Normal) {
            let dst = Rectangle::from_size(Size::from((4, 4)));
            let _ = frame.render_texture_from_to(
                tex,
                Rectangle::from_size(Size::from((size.0 as f64, size.1 as f64))),
                dst,
                &[dst],
                &[],
                Transform::Normal,
                1.0,
                None,
                &[],
            );
            let _ = frame.finish();
        };
        };
    }

    pub(crate) fn drop_snapshot(&mut self, gid: u32) {
        self.snapshots.remove(&gid);
        if let Some(slot) = crate::android_apps::slot_of_gid(gid) {
            self.android_release(slot);
        }
    }
}
