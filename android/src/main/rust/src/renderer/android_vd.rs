//! The Android apps' frames (a SurfaceTexture each, on its virtual display) as textures, by
//! surface slot (`android_apps::SLOTS`)

use super::*;

impl CompositorRenderer {
    /// Attach surface `slot`'s (new) SurfaceTexture to a fresh external GL texture and show it
    /// under its snapshot id; false if the surface isn't there yet
    pub(crate) fn android_attach(&mut self, slot: u32, size_px: (i32, i32)) -> bool {
        use smithay::backend::renderer::gles::ffi as gl_ffi;
        let old = self.android_tex.remove(&slot);
        let tex = self.renderer.with_context(|gl| unsafe {
            if let Some(t) = old {
                gl.DeleteTextures(1, &t);
            }
            let mut tex = 0u32;
            gl.GenTextures(1, &mut tex);
            gl.BindTexture(gl_ffi::TEXTURE_EXTERNAL_OES, tex);
            for (k, v) in [
                (gl_ffi::TEXTURE_MIN_FILTER, gl_ffi::LINEAR),
                (gl_ffi::TEXTURE_MAG_FILTER, gl_ffi::LINEAR),
                (gl_ffi::TEXTURE_WRAP_S, gl_ffi::CLAMP_TO_EDGE),
                (gl_ffi::TEXTURE_WRAP_T, gl_ffi::CLAMP_TO_EDGE),
            ] {
                gl.TexParameteri(gl_ffi::TEXTURE_EXTERNAL_OES, k, v as i32);
            }
            gl.BindTexture(gl_ffi::TEXTURE_EXTERNAL_OES, 0);
            if crate::hardware_bridge::vd_attach(slot, tex) {
                Some(tex)
            } else {
                gl.DeleteTextures(1, &tex);
                None
            }
        });
        let Ok(Some(tex)) = tex else { return false };
        self.android_tex.insert(slot, tex);
        let t = unsafe { GlesTexture::from_raw_external(&self.renderer, tex, size_px.into(), false) };
        self.store_snapshot(crate::android_apps::gid(slot), t, size_px);
        log::info!("android: surface {slot} attached to GL texture {tex} ({}x{})", size_px.0, size_px.1);
        true
    }

    /// Surface `slot`'s display was resized: the same texture, sampled at its new size
    pub(crate) fn android_resized(&mut self, slot: u32, size_px: (i32, i32)) {
        let Some(&tex) = self.android_tex.get(&slot) else { return };
        let t = unsafe { GlesTexture::from_raw_external(&self.renderer, tex, size_px.into(), false) };
        self.store_snapshot(crate::android_apps::gid(slot), t, size_px);
    }

    /// Latch surface `slot`'s newest frame; true if there is a new one to draw
    pub(crate) fn android_update(&mut self, slot: u32) -> bool {
        if !self.android_tex.contains_key(&slot) {
            return false;
        }
        self.renderer.with_context(|_| crate::hardware_bridge::vd_update(slot)).unwrap_or(false)
    }

    /// Surface `slot`'s current frame as BGRA bytes (wl_shm ARGB8888), for its window on the
    /// nested desktop (desktop mode): drawn into an offscreen target of its size and read back
    pub(crate) fn android_pixels(&mut self, slot: u32) -> Option<(i32, i32, Vec<u8>)> {
        use smithay::backend::renderer::gles::ffi as gl_ffi;
        let (tex, size) = self.snapshots.get(&crate::android_apps::gid(slot)).map(|(t, s, _)| (t.clone(), *s))?;
        let (w, h) = size;
        if w <= 0 || h <= 0 || !self.android_tex.contains_key(&slot) {
            return None;
        }
        if self.android_fb.get(&slot).map(|(_, s)| *s) != Some(size) {
            let t = Offscreen::<GlesTexture>::create_buffer(&mut self.renderer, Fourcc::Abgr8888, (w, h).into()).ok()?;
            self.android_fb.insert(slot, (t, size));
        }
        let (target, _) = self.android_fb.get_mut(&slot)?;
        let mut fb = self.renderer.bind(target).ok()?;
        let mut frame = self.renderer.render(&mut fb, Size::from((w, h)), Transform::Normal).ok()?;
        let dst = Rectangle::from_size(Size::from((w, h)));
        frame
            .render_texture_from_to(
                &tex,
                Rectangle::from_size(Size::from((w as f64, h as f64))),
                dst,
                &[dst],
                &[],
                Transform::Normal,
                1.0,
                None,
                &[],
            )
            .ok()?;
        let px = frame
            .with_context(|gl| unsafe {
                let mut buf = vec![0u8; (w * h * 4) as usize];
                gl.PixelStorei(gl_ffi::PACK_ALIGNMENT, 1);
                gl.ReadPixels(0, 0, w, h, gl_ffi::RGBA, gl_ffi::UNSIGNED_BYTE, buf.as_mut_ptr() as *mut _);
                buf
            })
            .ok()?;
        let _ = frame.finish();
        // RGBA → BGRA (wl_shm's ARGB8888 in memory, the format every compositor takes)
        let mut px = px;
        for p in px.chunks_exact_mut(4) {
            p.swap(0, 2);
        }
        Some((w, h, px))
    }

    pub(crate) fn android_release(&mut self, slot: u32) {
        self.android_fb.remove(&slot);
        if self.android_tex.remove(&slot).is_some() {
            // detaching deletes the GL texture
            let _ = self.renderer.with_context(|_| crate::hardware_bridge::vd_release(slot));
        }
    }
}
