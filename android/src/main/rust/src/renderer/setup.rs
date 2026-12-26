//! The renderer's start: EGL display and GLES3 context, Smithay's GlesRenderer, the shaders and
//! targets it keeps

use super::*;

impl CompositorRenderer {
    /// Initialize EGL display, GLES3 context, and Smithay GlesRenderer.
    /// Call `attach_window` once Android provides an `ANativeWindow`.
    pub fn new(
        native_window: *mut c_void,
        physical_width: i32,
        physical_height: i32,
        scale: f64,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let logical_width = (physical_width as f64 / scale) as i32;
        let logical_height = (physical_height as f64 / scale) as i32;

        log::info!(
            "Initializing direct EGL/GLES renderer: physical {}x{}, logical {}x{} @ {}x",
            physical_width,
            physical_height,
            logical_width,
            logical_height,
            scale
        );

        let egl_display_ptr = unsafe {
            ffi::make_sure_egl_is_loaded()?;
            let display = ffi::egl::GetDisplay(ffi::egl::DEFAULT_DISPLAY);
            if display == ffi::egl::NO_DISPLAY {
                return Err("Failed to get EGL display".into());
            }
            display
        };

        let (egl_display, config) = unsafe {
            let mut major = 0;
            let mut minor = 0;
            if ffi::egl::Initialize(egl_display_ptr, &mut major, &mut minor) == 0 {
                return Err("Failed to initialize EGL".into());
            }
            log::info!("EGL initialized: {}.{}", major, minor);

            if ffi::egl::BindAPI(ffi::egl::OPENGL_ES_API) == 0 {
                return Err("Failed to bind OpenGL ES API".into());
            }

            let config_attribs = [
                ffi::egl::RENDERABLE_TYPE as i32,
                ffi::egl::OPENGL_ES3_BIT as i32,
                ffi::egl::SURFACE_TYPE as i32,
                ffi::egl::WINDOW_BIT as i32,
                ffi::egl::RED_SIZE as i32,
                8,
                ffi::egl::GREEN_SIZE as i32,
                8,
                ffi::egl::BLUE_SIZE as i32,
                8,
                ffi::egl::ALPHA_SIZE as i32,
                8,
                ffi::egl::NONE as i32,
            ];

            let mut configs: [*const c_void; 1] = [std::ptr::null()];
            let mut num_configs = 0;
            if ffi::egl::ChooseConfig(
                egl_display_ptr,
                config_attribs.as_ptr(),
                configs.as_mut_ptr(),
                1,
                &mut num_configs,
            ) == 0
                || num_configs == 0
            {
                return Err("Failed to choose EGL window config".into());
            }

            let config = configs[0];
            let display = EGLDisplay::from_raw(egl_display_ptr as *const _, config)?;
            (display, config)
        };

        // High GPU priority (EGL_IMG_context_priority, as Android's SurfaceFlinger): the shell
        // redrawing Home in the background (a widget tick) made a gesture frame wait ~30 ms for
        // the GPU; ours now go first. Falls back to a normal context if the driver says no.
        let context = EGLContext::new_with_priority(&egl_display, smithay::backend::egl::context::ContextPriority::High)
            .or_else(|e| {
                log::warn!("High-priority EGL context refused ({e}); using a normal one");
                EGLContext::new(&egl_display)
            })?;
        log::info!(
            "EGL context: high priority requested (EGL_IMG_context_priority {})",
            if egl_display.extensions().iter().any(|e| e == "EGL_IMG_context_priority") { "available" } else { "missing" }
        );
        let pixel_format = context.pixel_format().unwrap_or(PixelFormat {
            hardware_accelerated: true,
            color_bits: 24,
            alpha_bits: 8,
            depth_bits: 0,
            stencil_bits: 0,
            stereoscopy: false,
            multisampling: None,
            srgb: false,
        });
        let egl_config = config;

        // no window yet (desktop mode with the panel off): the surface comes with attach_window
        let egl_surface = if native_window.is_null() {
            None
        } else {
            Some(unsafe {
                EGLSurface::new(
                    &egl_display,
                    pixel_format,
                    egl_config,
                    AndroidNativeSurface {
                        window: native_window,
                    },
                )?
            })
        };

        // Disable swap interval blocking if needed? Keep vsync (1) for smooth 60/120fps without tearing.
        let mut renderer = unsafe { GlesRenderer::new(context)? };
        let blur_program = match renderer.compile_custom_texture_shader(
            BLUR_FRAGMENT_SHADER,
            &[UniformName::new("u_step", UniformType::_2f)],
        ) {
            Ok(p) => {
                log::info!("Compiled GPU backdrop blur shader successfully");
                Some(p)
            }
            Err(e) => {
                log::warn!("Could not compile GPU backdrop blur shader: {:?}", e);
                None
            }
        };
        let resize_program = renderer
            .compile_custom_texture_shader(
                RESIZE_FRAGMENT_SHADER,
                &[UniformName::new("u_step", UniformType::_2f), UniformName::new("u_weights", UniformType::_3f)],
            )
            .map_err(|e| log::warn!("Could not compile the backdrop resize shader: {e:?}"))
            .ok();
        let glass_program = match renderer.compile_custom_texture_shader(
            LIQUID_GLASS_FRAGMENT_SHADER,
            &[
                UniformName::new("u_panel", UniformType::_2f),
                UniformName::new("u_uv_bounds", UniformType::_4f),
                UniformName::new("u_strength", UniformType::_1f),
                UniformName::new("u_lens", UniformType::_4f),
            ],
        ) {
            Ok(p) => {
                log::info!("Compiled GPU Liquid Glass refraction shader successfully");
                Some(p)
            }
            Err(e) => {
                log::warn!("Could not compile GPU Liquid Glass refraction shader: {:?}", e);
                None
            }
        };

        let iris_program = match renderer
            .compile_custom_pixel_shader(IRIS_FRAGMENT_SHADER, &[UniformName::new("u_open", UniformType::_1f)])
        {
            Ok(p) => Some(p),
            Err(e) => {
                log::warn!("Could not compile iris shader: {:?}", e);
                None
            }
        };

        let flash_program = renderer
            .compile_custom_pixel_shader(FLASH_FRAGMENT_SHADER, &[UniformName::new("u_flash", UniformType::_1f)])
            .map_err(|e| log::warn!("Could not compile flash shader: {:?}", e))
            .ok();

        let card_program = renderer
            .compile_custom_pixel_shader(
                CARD_FRAGMENT_SHADER,
                &[
                    UniformName::new("u_area", UniformType::_2f),
                    UniformName::new("u_rect", UniformType::_4f),
                    UniformName::new("u_radius", UniformType::_1f),
                    UniformName::new("u_color", UniformType::_4f),
                ],
            )
            .map_err(|e| log::warn!("Could not compile card shader: {:?}", e))
            .ok();

        let window_size = Size::from((physical_width, physical_height));
        let damage_tracker = OutputDamageTracker::new(window_size, scale, Transform::Flipped180);

        Ok(CompositorRenderer {
            renderer,
            egl_display,
            egl_config,
            pixel_format,
            egl_surface,
            damage_tracker,
            scale,
            size: (logical_width, logical_height),
            iris_program,
            flash_program,
            card_program,
            iris: 1.0,
            blur_program,
            glass_program,
            resize_program,
            backdrop: Default::default(),
            blur_elem_id: Id::new(),
            snapshots: std::collections::HashMap::new(),
            android_tex: std::collections::HashMap::new(),
            android_fb: std::collections::HashMap::new(),
            edge_apps: std::collections::HashMap::new(),
            edge_current: None,
            edge_probe_app: None,
            edge_flat_tex: [None, None],
            edge_last_probe: std::time::Instant::now(),
            edge_unsampled: false,
            edge_tint: None,
            edge_tint_sent: None,
            desktop: None,
            cursor: None,
            arrow: None,
        })
    }
}
