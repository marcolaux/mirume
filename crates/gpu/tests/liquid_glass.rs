//! Headless GPU & WGSL validation tests for `mirume_gpu::LiquidGlassPass`
//! (3-mip Dual-Kawase blur pyramid, calm `.glassEffect(.regular)` uniform edge-to-edge
//! frost, subtle directional Fresnel hairline, SurroundScheme frost tinting, and
//! Reduce Transparency solid fill).

use half::f16;
use mirume_gpu::{GlassPrimitive, GlassShape, GpuContext, LiquidGlassConfig, LiquidGlassPass, wgpu};

#[test]
fn liquid_glass_wgsl_validates_with_naga() {
    let src = mirume_gpu::liquid_glass::WGSL;
    let module = naga::front::wgsl::parse_str(src)
        .unwrap_or_else(|e| panic!("liquid_glass.wgsl parse failed:\n{}", e.emit_to_string(src)));
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
        .validate(&module)
        .unwrap_or_else(|e| panic!("liquid_glass.wgsl validation failed: {e:?}"));
}

fn upload_rgba16f(queue: &wgpu::Queue, tex: &wgpu::Texture, w: u32, h: u32, pixels: &[[f32; 4]]) {
    let mut raw = Vec::with_capacity((w * h * 8) as usize);
    for px in pixels {
        for &c in px {
            raw.extend_from_slice(&f16::from_f32(c).to_le_bytes());
        }
    }
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &raw,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 8),
            rows_per_image: Some(h),
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
}

fn render_glass_offscreen(
    gpu: &GpuContext,
    w: u32,
    h: u32,
    scene_pixels: &[[f32; 4]],
    config: LiquidGlassConfig,
    primitives: &[GlassPrimitive],
) -> Vec<[f32; 4]> {
    let format = wgpu::TextureFormat::Rgba16Float;
    let mut pass_mgr = LiquidGlassPass::new(&gpu.device, format);

    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("glass test target"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());

    pass_mgr.prepare(&gpu.device, &gpu.queue, (w, h), config, primitives);

    let mut enc = gpu.device.create_command_encoder(&Default::default());
    if config.active() {
        let scene_tex = pass_mgr.scene_texture().expect("scene texture allocated");
        upload_rgba16f(&gpu.queue, scene_tex, w, h, scene_pixels);
        pass_mgr.encode_blur(&mut enc);
        {
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("glass test composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass_mgr.draw_scene_blit(&mut rp);
            pass_mgr.draw_primitives(&mut rp);
        }
    } else {
        // Upload scene directly to target (simulating layer drawing directly to swapchain).
        upload_rgba16f(&gpu.queue, &target, w, h, scene_pixels);
        let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("glass test solid"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        pass_mgr.draw_primitives(&mut rp);
    }

    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let row_bytes = (w * 8).div_ceil(align) * align;
    let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("glass readback"),
        size: u64::from(row_bytes * h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row_bytes),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    gpu.queue.submit([enc.finish()]);

    readback.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    gpu.device
        .poll(wgpu::PollType::Wait { submission_index: None, timeout: None })
        .expect("poll");
    let mapped = readback.slice(..).get_mapped_range().expect("range");

    let mut out = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        let row = (y * row_bytes) as usize;
        for x in 0..w {
            let i = row + (x * 8) as usize;
            let r = f16::from_le_bytes([mapped[i], mapped[i + 1]]).to_f32();
            let g = f16::from_le_bytes([mapped[i + 2], mapped[i + 3]]).to_f32();
            let b = f16::from_le_bytes([mapped[i + 4], mapped[i + 5]]).to_f32();
            let a = f16::from_le_bytes([mapped[i + 6], mapped[i + 7]]).to_f32();
            out.push([r, g, b, a]);
        }
    }
    out
}

fn luma(px: [f32; 4]) -> f32 {
    0.2126 * px[0] + 0.7152 * px[1] + 0.0722 * px[2]
}

#[test]
fn liquid_glass_blur_refraction_specular_surround_and_reduce_transparency() {
    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU, skipped: {e}");
            return;
        }
    };

    let (w, h) = (256u32, 256u32);
    // High-contrast 4×4 pixel checkerboard (0.0 vs 1.0) across the full scene.
    let mut checker = vec![[0.0f32; 4]; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let hi = ((x / 4) + (y / 4)) % 2 == 0;
            let v = if hi { 1.0 } else { 0.0 };
            checker[(y * w + x) as usize] = [v, v, v, 1.0];
        }
    }

    let pill = GlassPrimitive {
        rect_px: [48.0, 72.0, 160.0, 112.0],
        shape: GlassShape::Squircle { radius_px: 24.0 },
        is_light_surround: false,
        interactive_press: 0.0,
        hover: 0.0,
        opacity: 1.0,
        tint_rgba: [0.0; 4],
    };
    let active_cfg = LiquidGlassConfig { enabled: true, reduce_transparency: false, scale_factor: 2.0 };

    // (a) Dual-Kawase blur pyramid smooths the checkerboard behind the glass interior.
    let dark_out = render_glass_offscreen(&gpu, w, h, &checker, active_cfg, &[pill]);
    let mut bg_min = f32::INFINITY;
    let mut bg_max = f32::NEG_INFINITY;
    for y in 8..32 {
        for x in 8..64 {
            let y_val = luma(dark_out[(y * w + x) as usize]);
            bg_min = bg_min.min(y_val);
            bg_max = bg_max.max(y_val);
        }
    }
    let mut glass_min = f32::INFINITY;
    let mut glass_max = f32::NEG_INFINITY;
    for y in 104..152 {
        for x in 88..168 {
            let px = dark_out[(y * w + x) as usize];
            assert!((px[3] - 1.0).abs() < 0.02, "interior glass alpha must be 1.0, got {}", px[3]);
            let y_val = luma(px);
            glass_min = glass_min.min(y_val);
            glass_max = glass_max.max(y_val);
        }
    }
    let bg_range = bg_max - bg_min;
    let glass_range = glass_max - glass_min;
    assert!(bg_range > 0.9, "expected raw checkerboard contrast > 0.9, got {bg_range}");
    assert!(
        glass_range < 0.15,
        "Dual-Kawase blur should smooth checkerboard inside glass (got range {glass_range}, bg {bg_range})"
    );

    // (a2) Uniform frosted Kawase blur extends cleanly to the rim with zero RGB chromatic dispersion.
    let mut rim_min = f32::INFINITY;
    let mut rim_max = f32::NEG_INFINITY;
    let mut rb_min = f32::INFINITY;
    let mut rb_max = f32::NEG_INFINITY;
    for y in 108..148 {
        let px = dark_out[(y * w + 51) as usize];
        assert!((px[3] - 1.0).abs() < 0.02, "inner-rim glass alpha must be 1.0, got {}", px[3]);
        let rb = px[2] - px[0];
        rb_min = rb_min.min(rb);
        rb_max = rb_max.max(rb);
        let y_val = luma(px);
        rim_min = rim_min.min(y_val);
        rim_max = rim_max.max(y_val);
    }
    assert!(
        (rb_max - rb_min) < 0.002,
        "greyscale checkerboard must have no alternating R/B chromatic dispersion fringes at rim (rb range {})",
        rb_max - rb_min
    );
    assert!(
        (rim_max - rim_min) < 0.15,
        "Kawase blur should remain frosted right up to the rim without crisp rim bleed (got range {})",
        rim_max - rim_min
    );

    // (b) Subtle directional top-left Fresnel hairline > bottom-right rim on uniform neutral backdrop,
    // without gaudy plastic bevel glare or convex tube sheen.
    let neutral = vec![[0.12, 0.12, 0.12, 1.0]; (w * h) as usize];
    let spec_out = render_glass_offscreen(&gpu, w, h, &neutral, active_cfg, &[pill]);
    // Pill rect is [48, 72, 160, 112] with radius 24 -> flat horizontal span is x in 72..184,
    // top edge y=72, bottom edge y=184. Sample strictly inside top-left vs bottom-right rims.
    let spec_ref = &spec_out;
    let tl_peak = (72..76)
        .flat_map(|y| (76..112).map(move |x| luma(spec_ref[(y * w + x) as usize])))
        .fold(0.0f32, f32::max);
    let br_peak = (180..184)
        .flat_map(|y| (144..180).map(move |x| luma(spec_ref[(y * w + x) as usize])))
        .fold(0.0f32, f32::max);
    let dark_center = luma(spec_out[(128 * w + 128) as usize]);
    assert!(
        tl_peak > br_peak + 0.03,
        "top-left Fresnel hairline ({tl_peak:.4}) must exceed bottom-right rim ({br_peak:.4})"
    );
    assert!(
        tl_peak < dark_center + 0.12,
        "top-left Fresnel hairline ({tl_peak:.4}) must stay understated over dark frost ({dark_center:.4})"
    );
    let top_inner = luma(spec_out[(84 * w + 128) as usize]);
    let bot_inner = luma(spec_out[(172 * w + 128) as usize]);
    assert!(
        (top_inner - bot_inner) <= 0.008,
        "dark top_sheen must stay <= 0.006 linear without plastic-tube gradient (top {top_inner:.4}, bot {bot_inner:.4})"
    );

    // (c) `is_light_surround: true` vs `false` produces distinct luminance frost.
    let light_pill = GlassPrimitive { is_light_surround: true, ..pill };
    let light_out = render_glass_offscreen(&gpu, w, h, &neutral, active_cfg, &[light_pill]);
    let light_center = luma(light_out[(128 * w + 128) as usize]);
    assert!(
        light_center > dark_center + 0.35,
        "light surround glass ({light_center:.3}) must be significantly brighter than dark surround ({dark_center:.3})"
    );

    // (d) `reduce_transparency: true` produces solid non-refracted fill over checkerboard.
    let reduce_cfg = LiquidGlassConfig { enabled: true, reduce_transparency: true, scale_factor: 2.0 };
    let solid_out = render_glass_offscreen(&gpu, w, h, &checker, reduce_cfg, &[pill]);
    let mut solid_min = f32::INFINITY;
    let mut solid_max = f32::NEG_INFINITY;
    for y in 104..152 {
        for x in 88..168 {
            let px = solid_out[(y * w + x) as usize];
            assert!((px[3] - 1.0).abs() < 0.01, "solid glass alpha must be 1.0, got {}", px[3]);
            let y_val = luma(px);
            solid_min = solid_min.min(y_val);
            solid_max = solid_max.max(y_val);
        }
    }
    assert!(
        (solid_max - solid_min) < 1e-3,
        "reduce_transparency must produce completely uniform solid fill, got range {}",
        solid_max - solid_min
    );
}
