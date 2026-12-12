//! Desktop mode: rendering for the dock's monitor, the panel's card, the mouse cursor

use super::*;

impl CompositorRenderer {
    /// Render Wayland surfaces directly to the Android `EGLSurface` and swap buffers.
    /// When an overlay requests `backdrop_blur > 0.0`, renders the live scene below it into
    /// quarter-res offscreen FBOs, runs a 2-iteration separable 9-tap GPU Gaussian blur, and
    /// composites the blurred backdrop cleanly clipped to the sliding glass panel's rounded corners!
    /// Desktop mode on: render the scene at `w`×`h` pixels (`scale`) into an offscreen target;
    /// the panel shows `card` (RGBA, panel-sized) meanwhile
    pub(crate) fn enter_desktop(&mut self, w: i32, h: i32, scale: f64, card: Option<(Vec<u8>, (i32, i32))>) -> bool {
        self.exit_desktop();
        let Ok(tex) = Offscreen::<GlesTexture>::create_buffer(&mut self.renderer, Fourcc::Abgr8888, (w, h).into()) else {
            log::error!("Desktop: no {w}x{h} target");
            return false;
        };
        let card = card.and_then(|(px, size)| {
            let t = self.renderer.import_memory(&px, Fourcc::Abgr8888, Size::from(size), false).ok()?;
            Some((t, size, Id::new()))
        });
        let phone_tracker = std::mem::replace(
            &mut self.damage_tracker,
            OutputDamageTracker::new(Size::from((w, h)), scale, Transform::Normal),
        );
        self.desktop = Some(DesktopTarget {
            tex,
            phone_scale: self.scale,
            phone_size: self.size,
            phone_tracker,
            card,
            panel_drawn: None,
            phys: (w, h),
            monitor: None,
        });
        self.scale = scale;
        self.size = ((w as f64 / scale) as i32, (h as f64 / scale) as i32);
        log::info!("Desktop: rendering {w}x{h} @ {scale}x");
        true
    }

    /// A monitor the phone drives itself: draw into our window on it (`window`: an
    /// `ANativeWindow*`, None: let go of it). Only while in desktop mode.
    pub(crate) fn set_monitor_window(&mut self, window: Option<*mut c_void>) {
        let Some(d) = self.desktop.as_mut() else { return };
        d.monitor = None;
        let Some(window) = window else { return };
        // SAFETY: the window stays valid until desktop.rs is told it was let go of
        let surface = unsafe {
            EGLSurface::new(&self.egl_display, self.pixel_format, self.egl_config, AndroidNativeSurface { window })
        };
        match surface {
            Ok(s) => {
                // (window surfaces are drawn flipped, as the panel's)
                let tracker = OutputDamageTracker::new(Size::from(d.phys), self.scale, Transform::Flipped180);
                d.monitor = Some((s, tracker));
                log::info!("Desktop: drawing into the monitor window {:?}", d.phys);
            }
            Err(e) => log::error!("Desktop: monitor window surface: {e}"),
        }
    }

    /// Back to the phone panel
    pub(crate) fn exit_desktop(&mut self) {
        if let Some(d) = self.desktop.take() {
            self.scale = d.phone_scale;
            self.size = d.phone_size;
            self.damage_tracker = d.phone_tracker;
            log::info!("Desktop: back to the panel {:?}", self.size);
        }
    }

    /// The cursor's elements (top first): the client's cursor surface at its hotspot, or our arrow
    pub(super) fn cursor_elements(&mut self) -> Vec<CompositorRenderElement> {
        use smithay::input::pointer::{CursorImageStatus, CursorImageSurfaceData};
        let Some(((x, y), image)) = self.cursor.clone() else { return Vec::new() };
        let s = self.scale;
        match image {
            CursorImageStatus::Hidden => Vec::new(),
            CursorImageStatus::Surface(surface) => {
                let hotspot = smithay::wayland::compositor::with_states(&surface, |states| {
                    states
                        .data_map
                        .get::<CursorImageSurfaceData>()
                        .and_then(|d| d.lock().ok().map(|a| a.hotspot))
                        .unwrap_or_default()
                });
                let pos = Point::from((((x - hotspot.x as f64) * s).round() as i32, ((y - hotspot.y as f64) * s).round() as i32));
                let elems: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                    render_elements_from_surface_tree(&mut self.renderer, &surface, pos, s, 1.0, Kind::Cursor);
                elems
                    .into_iter()
                    .map(|e| {
                        CompositorRenderElement::Surface(RoundedRenderElement {
                            inner: RescaleRenderElement::from_element(e, pos, Scale::from(1.0)),
                            corner_radius_px: 0.0,
                            clip: None,
                        })
                    })
                    .collect()
            }
            CursorImageStatus::Named(_) => {
                if self.arrow.is_none() {
                    let px = (24.0 * s).round() as i32;
                    let rgba = arrow_rgba(px);
                    if let Ok(t) = self.renderer.import_memory(&rgba, Fourcc::Abgr8888, Size::from((px, px)), false) {
                        self.arrow = Some((t, (px, px), Id::new()));
                    }
                }
                let Some((tex, size, id)) = self.arrow.as_ref() else { return Vec::new() };
                // the tip is the hotspot, 1 px in from the corner
                let pos = Point::from(((x * s).round() as i32 - 1, (y * s).round() as i32 - 1));
                vec![CompositorRenderElement::Snapshot(SnapshotElement {
                    id: id.clone(),
                    texture: tex.clone(),
                    tex_size: *size,
                    dst: Rectangle::new(pos, Size::from(*size)),
                    alpha: 1.0,
                    corner_radius_px: 0.0,
                })]
            }
        }
    }

    /// The panel during desktop mode: the card (or black), redrawn only when it's stale
    pub(crate) fn draw_desktop_panel(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let Some(d) = self.desktop.as_mut() else { return Ok(()) };
        if d.panel_drawn.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(1)) {
            return Ok(());
        }
        let Some(ref mut egl_surface) = self.egl_surface else { return Ok(()) };
        let phys = (
            (d.phone_size.0 as f64 * d.phone_scale).round() as i32,
            (d.phone_size.1 as f64 * d.phone_scale).round() as i32,
        );
        let mut elements: Vec<CompositorRenderElement> = Vec::new();
        if let Some((tex, size, id)) = d.card.as_ref() {
            elements.push(CompositorRenderElement::Snapshot(SnapshotElement {
                id: id.clone(),
                texture: tex.clone(),
                tex_size: *size,
                dst: Rectangle::from_size(Size::from(phys)),
                alpha: 1.0,
                corner_radius_px: 0.0,
            }));
        }
        {
            let mut fb = self.renderer.bind(egl_surface)?;
            d.phone_tracker.render_output(&mut self.renderer, &mut fb, 0, &elements, [0.0, 0.0, 0.0, 1.0])?;
        }
        egl_surface.swap_buffers(None)?;
        d.panel_drawn = Some(std::time::Instant::now());
        Ok(())
    }
}
