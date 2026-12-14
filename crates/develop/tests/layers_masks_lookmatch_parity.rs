//! Wave 2-B parity & integration tests:
//! - `MaskEvaluator` (all `MaskShape` variants, Tone/Color selectivity, boolean composition,
//!   separable 1D FIR Gaussian feather, joint self-guided upsampling, `MaskBounds` scissor)
//! - `BrushRaster` (WGSL compute vs CPU `256²` CoW `TileMask`, pressure curves, hardness,
//!   eraser, incremental `StrokeTail` dirty-rect updates)
//! - `Retouch` (`Clone` & normalized-convolution `Heal`) + 3-band skin `Smoothing`
//! - `Portrait` face-part polygon rasterizer & `"Portrait · …"` non-destructive layer sync
//! - `LookMatch2Bv3.bin` (real 663k-param FP16 load, all 3 Takes, closed-loop skin guardrails,
//!   60-coeff 33³ LUT baker, `ReferenceLookStore` JSON persistence)
//! - `LayerCompositor` (14 stacked layers > legacy `MAX_LAYERS = 8`, `below_active_cache` hit,
//!   Red Mask Overlay `M` GPU vs CPU parity)

use std::sync::Arc;

use mirume_develop::brush::{
    BrushGpuRasterizer, rasterize_stroke_tail_cpu, rasterize_strokes_cpu, tile_mask_to_vec,
};
use mirume_develop::compositor::{
    LayerCompositor, MaskOverlayConfig, apply_mask_overlay_cpu, composite_layers_cpu,
};
use mirume_develop::look_match::{
    FEATURE_PRINT_DIM, LOOK_MATCH_LUT_DIM, LookMatchFeatures, LookMatchModel, LookMatchPicture, LookMatchTake,
    ReferenceLookStore, bake_look_match_lut_33, eval_look_match_oklab_residual,
    guard_portrait_skin_against_non_portrait_ref, sample_look_match_lut_33, srgb_to_oklab,
};
use mirume_develop::masks::{
    ExternalMask, ExternalMaskProvider, MaskGpuEvaluator, compute_mask_bounds, evaluate_mask_cpu,
    joint_guided_upsample_cpu, linear_rgb_to_oklab, sample_color_range_from_patch,
};
use mirume_develop::portrait::{
    FaceLandmarks, PortraitSliders, is_portrait_layer, rasterize_face_external_mask, rasterize_face_part,
};
use mirume_develop::retouch::{RetouchGpuProcessor, apply_retouch_cpu, apply_smoothing_cpu};
use mirume_develop::tiles::{TileMask, linear_to_srgb, srgb_to_linear};
use mirume_develop::{
    AdaptiveTone, AiSelection, BrushStroke, BrushStrokes, Clarity, ColorAdjustment, ColorBalance, ColorBalanceZone,
    ColorBand, ColorEditor, CurvePoint, Curves, Dehaze, EditRecipe, Exposure, FacePart, FaceRegion,
    HighDynamicRange, Levels, LevelsChannel, LinearGradient, LookMatch, LuminanceRange, MaskComponent,
    MaskComponentMode, MaskLayer, MaskShape, Monochrome, NormalizedPoint, NormalizedRect, RadialFalloff,
    RadialGradient, Retouch, RetouchMode, SkinTone, Smoothing, SwiftMask, WhiteBalance,
};
use mirume_gpu::{GpuContext, wgpu};

fn headless_gpu() -> Arc<GpuContext> {
    GpuContext::new_headless().expect("headless wgpu context required on macOS Metal")
}

fn upload_rgba(gpu: &GpuContext, w: u32, h: u32, pixels: &[[f32; 4]]) -> wgpu::Texture {
    let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("test rgba"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        bytemuck::cast_slice(pixels),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 16),
            rows_per_image: Some(h),
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    tex
}

fn upload_r32f(gpu: &GpuContext, w: u32, h: u32, values: &[f32]) -> wgpu::Texture {
    let tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("test r32f"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        bytemuck::cast_slice(values),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 4),
            rows_per_image: Some(h),
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    tex
}

/// Synthetic rich colour + luminance + texture test image (scene-linear RGBA).
fn synthetic_test_image(w: u32, h: u32) -> Vec<[f32; 4]> {
    let mut out = Vec::with_capacity(w as usize * h as usize);
    for y in 0..h {
        let fy = y as f32 / (h - 1).max(1) as f32;
        for x in 0..w {
            let fx = x as f32 / (w - 1).max(1) as f32;
            // Distinct quadrant hues + smooth luminance ramp + fine texture
            let (r, g, b) = if fx < 0.5 && fy < 0.5 {
                // Warm skin/orange-red patch
                (0.72 + 0.12 * fx, 0.42 + 0.10 * fy, 0.28)
            } else if fx >= 0.5 && fy < 0.5 {
                // Cool sky blue patch
                (0.22, 0.46 + 0.15 * fy, 0.82)
            } else if fx < 0.5 {
                // Green foliage patch
                (0.24, 0.62 - 0.10 * fy, 0.25)
            } else {
                // Dark-to-bright neutral gradient
                let g = 0.08 + 0.85 * ((fx - 0.5) * 2.0);
                (g, g, g)
            };
            let tex = ((x as f32 * 0.9).sin() * (y as f32 * 0.7).cos()) * 0.025;
            out.push([
                srgb_to_linear((r + tex).clamp(0.01, 0.99)),
                srgb_to_linear((g + tex).clamp(0.01, 0.99)),
                srgb_to_linear((b + tex).clamp(0.01, 0.99)),
                1.0,
            ]);
        }
    }
    out
}

fn max_abs_diff_f32(a: &[f32], b: &[f32]) -> f32 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max)
}

fn max_srgb_diff_rgba(a: &[[f32; 4]], b: &[[f32; 4]]) -> f32 {
    assert_eq!(a.len(), b.len());
    let mut max_d = 0.0f32;
    for (pa, pb) in a.iter().zip(b) {
        for ch in 0..3 {
            let sa = linear_to_srgb(pa[ch].clamp(0.0, 1.0));
            let sb = linear_to_srgb(pb[ch].clamp(0.0, 1.0));
            max_d = max_d.max((sa - sb).abs());
        }
    }
    max_d
}

// ---- 0. Naga WGSL validation for all 4 new shaders -------------------------------

#[test]
fn all_wave2b_wgsl_shaders_validate_with_naga() {
    let shaders = [
        ("brush.wgsl", include_str!("../src/shaders/brush.wgsl")),
        ("masks.wgsl", include_str!("../src/shaders/masks.wgsl")),
        ("retouch.wgsl", include_str!("../src/shaders/retouch.wgsl")),
        ("compositor.wgsl", include_str!("../src/shaders/compositor.wgsl")),
    ];
    for (name, src) in shaders {
        let module = naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("{name} parse error:\n{}", e.emit_to_string(src)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{name} validation error: {e:?}"));
    }
}

// ---- 1. BrushRaster GPU vs CPU parity, CoW TileMask, StrokeTail ------------------

#[test]
fn brush_raster_gpu_cpu_parity_pressure_hardness_eraser_and_cow_tail() {
    let gpu = headless_gpu();
    let (w, h) = (320u32, 280u32); // Spans 2×2 = 4 CoW 256² tiles!

    let stroke1 = BrushStroke {
        points: vec![
            NormalizedPoint::new(0.10, 0.15),
            NormalizedPoint::new(0.35, 0.25),
            NormalizedPoint::new(0.60, 0.40),
            NormalizedPoint::new(0.85, 0.65),
        ],
        radius: 0.06,
        hardness: 40.0,
        flow: 65.0,
        is_eraser: false,
        pressures: Some(vec![0.15, 0.55, 0.95, 0.30]),
        pressure_sizes: true,
        pressure_flows: true,
    };
    let eraser = BrushStroke {
        points: vec![
            NormalizedPoint::new(0.30, 0.35),
            NormalizedPoint::new(0.65, 0.30),
        ],
        radius: 0.045,
        hardness: 70.0,
        flow: 80.0,
        is_eraser: true,
        pressures: None,
        pressure_sizes: false,
        pressure_flows: false,
    };
    let strokes = BrushStrokes { strokes: vec![stroke1.clone(), eraser] };

    let cpu_tile_mask = rasterize_strokes_cpu(&strokes, w, h);
    let cpu_flat = tile_mask_to_vec(&cpu_tile_mask);

    let mut gpu_brush = BrushGpuRasterizer::new(&gpu.device, w, h);
    gpu_brush.rasterize_strokes(&gpu.device, &gpu.queue, &strokes);
    let gpu_flat = gpu_brush.readback(&gpu.device, &gpu.queue);

    let diff = max_abs_diff_f32(&cpu_flat, &gpu_flat);
    assert!(diff <= 1.0 / 255.0, "Brush GPU vs CPU max diff {diff} > 1/255");
    assert!(cpu_flat.iter().any(|&v| v > 0.5), "Brush should paint non-trivial coverage");

    // Verify incremental StrokeTail matches full rasterization on BOTH CPU (CoW tiles) and GPU!
    let mut partial = stroke1.clone();
    partial.points.truncate(2);
    if let Some(ref mut ps) = partial.pressures {
        ps.truncate(2);
    }

    let mut inc_mask = TileMask::filled(w, h, 0.0);
    let (tail1, rect1) = rasterize_stroke_tail_cpu(&partial, &mut inc_mask, None);
    assert!(tail1.is_some());
    assert!(rect1.is_some());

    // Snapshot CoW TileMask after prefix inside tile (0,0); appending points into tile (1,1)
    // must keep untouched tiles Arc-shared!
    let snap = inc_mask.clone();
    assert_eq!(inc_mask.shared_tile_count(&snap), 4);

    let (tail2, rect2) = rasterize_stroke_tail_cpu(&stroke1, &mut inc_mask, tail1);
    assert!(tail2.is_some());
    assert!(rect2.is_some());
    assert!(
        inc_mask.shared_tile_count(&snap) >= 1,
        "CoW TileMask should keep untouched 256² tiles Arc-shared"
    );

    let full_single = tile_mask_to_vec(&rasterize_strokes_cpu(&BrushStrokes { strokes: vec![stroke1.clone()] }, w, h));
    let inc_flat = tile_mask_to_vec(&inc_mask);
    let tail_cpu_diff = max_abs_diff_f32(&full_single, &inc_flat);
    assert!(tail_cpu_diff <= 1e-5, "Incremental CPU tail diff {tail_cpu_diff}");

    gpu_brush.clear(&gpu.device, &gpu.queue);
    let (g_tail1, _) = gpu_brush.append_tail(&gpu.device, &gpu.queue, &partial, None);
    let (_, _) = gpu_brush.append_tail(&gpu.device, &gpu.queue, &stroke1, g_tail1);
    let gpu_inc_flat = gpu_brush.readback(&gpu.device, &gpu.queue);
    let tail_gpu_diff = max_abs_diff_f32(&full_single, &gpu_inc_flat);
    assert!(tail_gpu_diff <= 1.0 / 255.0, "Incremental GPU tail vs CPU diff {tail_gpu_diff}");
}

// ---- 2. MaskEvaluator: all shapes, selectivity, boolean, feather, guided upsample -

#[test]
fn mask_evaluator_all_shapes_selectivity_booleans_feather_and_guided_upsample_parity() {
    let gpu = headless_gpu();
    let (w, h) = (96u32, 72u32);
    let img = synthetic_test_image(w, h);
    let img_tex = upload_rgba(&gpu, w, h, &img);
    let mut gpu_eval = MaskGpuEvaluator::new(&gpu.device);

    // Prepare external R8 masks for Subject, People, Select, Face
    let mut subj_data = vec![0u8; 48 * 36];
    for y in 8..28 {
        for x in 12..36 {
            subj_data[y * 48 + x] = 255;
        }
    }
    let ai_sel = AiSelection {
        include: vec![NormalizedPoint::new(0.5, 0.5)],
        exclude: vec![],
    };
    let face_region = FaceRegion { part: FacePart::Skin, face: Some(0) };
    let mut ext = ExternalMaskProvider {
        subject: Some(ExternalMask::new(48, 36, subj_data.clone())),
        people: Some(ExternalMask::new(48, 36, subj_data.clone())),
        ..Default::default()
    };
    ext.selections.push((ai_sel.clone(), ExternalMask::new(48, 36, subj_data.clone())));
    ext.faces.insert(face_region, ExternalMask::new(48, 36, subj_data));

    // Eyedropper ColorRange from the warm orange-red quadrant
    let mut patch_oklab = Vec::new();
    for y in 4..12 {
        for x in 4..12 {
            let p = img[y * w as usize + x];
            patch_oklab.push(linear_rgb_to_oklab([p[0], p[1], p[2]]));
        }
    }
    let sampled_color_range = sample_color_range_from_patch(&patch_oklab);
    assert!(
        sampled_color_range.hue > 15.0 && sampled_color_range.hue < 90.0,
        "eyedropper hue should land on warm red/orange, got {}",
        sampled_color_range.hue
    );

    let brush_strokes = BrushStrokes {
        strokes: vec![BrushStroke::new(
            vec![NormalizedPoint::new(0.2, 0.2), NormalizedPoint::new(0.8, 0.8)],
            0.08,
        )],
    };

    let test_masks: Vec<(&str, SwiftMask, bool)> = vec![
        (
            "full",
            SwiftMask { components: vec![MaskComponent::new(MaskShape::Full)], feather: 0.0 },
            false,
        ),
        (
            "linear_selective",
            SwiftMask {
                components: vec![MaskComponent::new(MaskShape::Linear(LinearGradient {
                    start: NormalizedPoint::new(0.15, 0.15),
                    end: NormalizedPoint::new(0.85, 0.85),
                    tone: 65.0,
                    color: 75.0,
                }))],
                feather: 0.0,
            },
            false,
        ),
        (
            "radial_plain_rotated",
            SwiftMask {
                components: vec![MaskComponent::new(MaskShape::Radial(RadialGradient {
                    center: NormalizedPoint::new(0.5, 0.5),
                    radius_x: 0.35,
                    radius_y: 0.18,
                    angle: 35.0,
                    feather: 45.0,
                    falloff: RadialFalloff::Plain,
                    tone: 0.0,
                    color: 0.0,
                }))],
                feather: 0.0,
            },
            false,
        ),
        (
            "radial_bell_control_point_selective",
            SwiftMask {
                components: vec![MaskComponent::new(MaskShape::Radial(RadialGradient {
                    center: NormalizedPoint::new(0.25, 0.25),
                    radius_x: 0.30,
                    radius_y: 0.30,
                    angle: 0.0,
                    feather: 75.0,
                    falloff: RadialFalloff::Bell,
                    tone: 60.0,
                    color: 70.0,
                }))],
                feather: 0.0,
            },
            false,
        ),
        (
            "color_range",
            SwiftMask {
                components: vec![MaskComponent::new(MaskShape::ColorRange(sampled_color_range))],
                feather: 0.0,
            },
            false,
        ),
        (
            "luminance_range",
            SwiftMask {
                components: vec![MaskComponent::new(MaskShape::LuminanceRange(LuminanceRange {
                    low: 0.35,
                    high: 0.85,
                    softness: 0.12,
                }))],
                feather: 0.0,
            },
            false,
        ),
        (
            "brush",
            SwiftMask {
                components: vec![MaskComponent::new(MaskShape::Brush(brush_strokes))],
                feather: 15.0,
            },
            false,
        ),
        (
            "external_subject",
            SwiftMask { components: vec![MaskComponent::new(MaskShape::Subject)], feather: 10.0 },
            false,
        ),
        (
            "external_people",
            SwiftMask { components: vec![MaskComponent::new(MaskShape::People)], feather: 0.0 },
            false,
        ),
        (
            "external_select",
            SwiftMask { components: vec![MaskComponent::new(MaskShape::Select(ai_sel))], feather: 0.0 },
            false,
        ),
        (
            "external_face",
            SwiftMask { components: vec![MaskComponent::new(MaskShape::Face(face_region))], feather: 0.0 },
            false,
        ),
        (
            "boolean_add_sub_intersect_feathered_inverted",
            SwiftMask {
                components: vec![
                    MaskComponent {
                        id: "c1".into(),
                        mode: MaskComponentMode::Add,
                        is_inverted: false,
                        shape: MaskShape::Radial(RadialGradient {
                            center: NormalizedPoint::new(0.45, 0.45),
                            radius_x: 0.35,
                            radius_y: 0.35,
                            angle: 0.0,
                            feather: 30.0,
                            falloff: RadialFalloff::Plain,
                            tone: 0.0,
                            color: 0.0,
                        }),
                        feather: 10.0,
                    },
                    MaskComponent {
                        id: "c2".into(),
                        mode: MaskComponentMode::Subtract,
                        is_inverted: false,
                        shape: MaskShape::Radial(RadialGradient {
                            center: NormalizedPoint::new(0.45, 0.45),
                            radius_x: 0.12,
                            radius_y: 0.12,
                            angle: 0.0,
                            feather: 20.0,
                            falloff: RadialFalloff::Plain,
                            tone: 0.0,
                            color: 0.0,
                        }),
                        feather: 0.0,
                    },
                    MaskComponent {
                        id: "c3".into(),
                        mode: MaskComponentMode::Intersect,
                        is_inverted: false,
                        shape: MaskShape::Linear(LinearGradient {
                            start: NormalizedPoint::new(0.0, 0.5),
                            end: NormalizedPoint::new(1.0, 0.5),
                            tone: 0.0,
                            color: 0.0,
                        }),
                        feather: 0.0,
                    },
                ],
                feather: 12.0,
            },
            true,
        ),
    ];

    for (name, mask, inv) in &test_masks {
        let cpu = evaluate_mask_cpu(mask, w, h, Some(&img), Some(&img), Some(&ext), *inv);
        let gpu_tex = gpu_eval.evaluate_mask(
            &gpu.device,
            &gpu.queue,
            mask,
            w,
            h,
            Some(&img_tex),
            Some(&img),
            Some(&img_tex),
            Some(&img),
            Some(&ext),
            *inv,
        );
        let gpu_out = gpu_eval.readback_mask(&gpu.device, &gpu.queue, &gpu_tex, w, h);
        let diff = max_abs_diff_f32(&cpu, &gpu_out);
        assert!(diff <= 1.0 / 255.0, "Mask `{name}` GPU vs CPU diff {diff} > 1/255");
    }

    // Verify tight MaskBounds scissor on a small radial spot
    let small_spot = SwiftMask {
        components: vec![MaskComponent::new(MaskShape::Radial(RadialGradient {
            center: NormalizedPoint::new(0.75, 0.25),
            radius_x: 0.10,
            radius_y: 0.10,
            angle: 0.0,
            feather: 20.0,
            falloff: RadialFalloff::Plain,
            tone: 0.0,
            color: 0.0,
        }))],
        feather: 0.0,
    };
    let spot_mask = evaluate_mask_cpu(&small_spot, w, h, Some(&img), Some(&img), None, false);
    let bounds = compute_mask_bounds(&spot_mask, w, h).expect("spot bounds non-empty");
    assert!(
        bounds.area() < u64::from(w) * u64::from(h) / 4,
        "MaskBounds should tightly scissor small spot: {bounds:?}"
    );

    // Joint Self-Guided Mask Upsampling GPU vs CPU parity (proxy 32×24 -> full 96×72)
    let (pw, ph) = (32u32, 24u32);
    let mut proxy_mask = vec![0.0f32; (pw * ph) as usize];
    for y in 0..ph {
        for x in 0..pw {
            proxy_mask[(y * pw + x) as usize] = if x < pw / 2 && y < ph / 2 { 1.0 } else { 0.0 };
        }
    }
    let cpu_up = joint_guided_upsample_cpu(&proxy_mask, pw, ph, &img, w, h, 3, 0.01);
    let proxy_tex = upload_r32f(&gpu, pw, ph, &proxy_mask);
    let gpu_up_tex = gpu_eval.joint_guided_upsample(
        &gpu.device,
        &gpu.queue,
        &proxy_tex,
        pw,
        ph,
        &img_tex,
        w,
        h,
        3,
        0.01,
    );
    let gpu_up = gpu_eval.readback_mask(&gpu.device, &gpu.queue, &gpu_up_tex, w, h);
    let up_diff = max_abs_diff_f32(&cpu_up, &gpu_up);
    assert!(up_diff <= 1.0 / 255.0, "Joint guided upsample GPU vs CPU diff {up_diff} > 1/255");
}

// ---- 3. Retouch (Clone & Heal) and 3-Band Smoothing GPU vs CPU parity ------------

#[test]
fn retouch_clone_heal_and_3band_smoothing_gpu_cpu_parity() {
    let gpu = headless_gpu();
    let (w, h) = (96u32, 96u32);

    // Image with a bright right half (source texture) and darker left half (target lighting) + blemish
    let mut img = vec![[0.0f32; 4]; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let base = if x < w / 2 { 0.18 } else { 0.55 };
            let pore = if (x + y) % 2 == 0 { 0.03 } else { -0.03 };
            let blotch = ((x as f32 * 0.18).sin() * (y as f32 * 0.18).cos()) * 0.06;
            let v = (base + pore + blotch).clamp(0.02, 0.95);
            img[(y * w + x) as usize] = [v, v * 0.85, v * 0.72, 1.0];
        }
    }
    // Small radial mask at left side (x=24, y=48), sampling source from right side (+0.5, 0.0)
    let spot = SwiftMask {
        components: vec![MaskComponent::new(MaskShape::Radial(RadialGradient {
            center: NormalizedPoint::new(0.25, 0.50),
            radius_x: 0.09,
            radius_y: 0.09,
            angle: 0.0,
            feather: 35.0,
            falloff: RadialFalloff::Plain,
            tone: 0.0,
            color: 0.0,
        }))],
        feather: 0.0,
    };
    let mask = evaluate_mask_cpu(&spot, w, h, None, None, None, false);

    let img_tex = upload_rgba(&gpu, w, h, &img);
    let mask_tex = upload_r32f(&gpu, w, h, &mask);
    let retouch_gpu = RetouchGpuProcessor::new(&gpu.device);

    // Clone parity
    let clone_cfg = Retouch { mode: RetouchMode::Clone, offset: NormalizedPoint::new(0.45, 0.0) };
    let clone_cpu = apply_retouch_cpu(&img, &mask, w, h, clone_cfg);
    let clone_gpu_tex = retouch_gpu.apply_retouch(&gpu.device, &gpu.queue, &img_tex, &mask_tex, w, h, clone_cfg);
    let clone_gpu = retouch_gpu.readback_rgba(&gpu.device, &gpu.queue, &clone_gpu_tex, w, h);
    let clone_diff = max_srgb_diff_rgba(&clone_cpu, &clone_gpu);
    assert!(clone_diff <= 1.0 / 255.0, "Clone GPU vs CPU diff {clone_diff}");

    // Heal parity + seamless lighting adaptation verification
    let heal_cfg = Retouch { mode: RetouchMode::Heal, offset: NormalizedPoint::new(0.45, 0.0) };
    let heal_cpu = apply_retouch_cpu(&img, &mask, w, h, heal_cfg);
    let heal_gpu_tex = retouch_gpu.apply_retouch(&gpu.device, &gpu.queue, &img_tex, &mask_tex, w, h, heal_cfg);
    let heal_gpu = retouch_gpu.readback_rgba(&gpu.device, &gpu.queue, &heal_gpu_tex, w, h);
    let heal_diff = max_srgb_diff_rgba(&heal_cpu, &heal_gpu);
    assert!(heal_diff <= 1.5 / 255.0, "Heal GPU vs CPU diff {heal_diff}");

    // At the centre of the masked spot (24, 48), Clone carries bright right-side lighting (~0.55)
    // whereas Heal adapts to dark left-side surrounding lighting (~0.18)!
    let center_idx = (48 * w + 24) as usize;
    assert!(
        clone_cpu[center_idx][0] > 0.40 && heal_cpu[center_idx][0] < 0.30,
        "Heal should adopt target lighting ({}) unlike Clone ({})",
        heal_cpu[center_idx][0],
        clone_cpu[center_idx][0]
    );

    // 3-Band Skin Smoothing parity + texture preservation check
    let smooth_cfg = Smoothing { amount: 80.0, texture: 75.0 };
    let smooth_cpu = apply_smoothing_cpu(&img, w, h, smooth_cfg);
    let smooth_gpu_tex = retouch_gpu.apply_smoothing(&gpu.device, &gpu.queue, &img_tex, w, h, smooth_cfg);
    let smooth_gpu = retouch_gpu.readback_rgba(&gpu.device, &gpu.queue, &smooth_gpu_tex, w, h);
    let smooth_diff = max_srgb_diff_rgba(&smooth_cpu, &smooth_gpu);
    assert!(smooth_diff <= 1.0 / 255.0, "3-Band Smoothing GPU vs CPU diff {smooth_diff}");

    // Smoothing with texture=100 preserves more fine high-freq pore energy than texture=0
    let smooth_hi_tex = apply_smoothing_cpu(&img, w, h, Smoothing { amount: 100.0, texture: 100.0 });
    let smooth_lo_tex = apply_smoothing_cpu(&img, w, h, Smoothing { amount: 100.0, texture: 0.0 });
    let hf_energy = |buf: &[[f32; 4]]| -> f32 {
        let mut s = 0.0f32;
        for y in 4..(h - 4) {
            for x in 4..(w / 2 - 6) {
                let i = (y * w + x) as usize;
                s += (buf[i][0] - buf[i - 1][0]).abs();
            }
        }
        s
    };
    assert!(
        hf_energy(&smooth_hi_tex) > hf_energy(&smooth_lo_tex) * 1.3,
        "3-band smoothing texture slider must preserve fine pores ({} vs {})",
        hf_energy(&smooth_hi_tex),
        hf_energy(&smooth_lo_tex)
    );
}

// ---- 4. Portrait Face-Part Rasterizer & Non-Destructive Layer Sync ---------------

#[test]
fn portrait_face_polygon_rasterizer_holes_and_recipe_sync_roundtrip() {
    let face = FaceLandmarks {
        bounds: NormalizedRect::new(0.20, 0.15, 0.60, 0.70),
        face_oval: vec![],
        left_eyebrow: vec![
            NormalizedPoint::new(0.30, 0.30),
            NormalizedPoint::new(0.45, 0.28),
            NormalizedPoint::new(0.45, 0.33),
            NormalizedPoint::new(0.30, 0.34),
        ],
        right_eyebrow: vec![
            NormalizedPoint::new(0.55, 0.28),
            NormalizedPoint::new(0.70, 0.30),
            NormalizedPoint::new(0.70, 0.34),
            NormalizedPoint::new(0.55, 0.33),
        ],
        left_eye: vec![
            NormalizedPoint::new(0.32, 0.38),
            NormalizedPoint::new(0.44, 0.38),
            NormalizedPoint::new(0.44, 0.44),
            NormalizedPoint::new(0.32, 0.44),
        ],
        right_eye: vec![
            NormalizedPoint::new(0.56, 0.38),
            NormalizedPoint::new(0.68, 0.38),
            NormalizedPoint::new(0.68, 0.44),
            NormalizedPoint::new(0.56, 0.44),
        ],
        left_pupil: Some(NormalizedPoint::new(0.38, 0.41)),
        right_pupil: Some(NormalizedPoint::new(0.62, 0.41)),
        nose: vec![],
        outer_lips: vec![
            NormalizedPoint::new(0.38, 0.64),
            NormalizedPoint::new(0.62, 0.64),
            NormalizedPoint::new(0.62, 0.74),
            NormalizedPoint::new(0.38, 0.74),
        ],
        inner_lips: vec![
            NormalizedPoint::new(0.42, 0.67),
            NormalizedPoint::new(0.58, 0.67),
            NormalizedPoint::new(0.58, 0.71),
            NormalizedPoint::new(0.42, 0.71),
        ],
    };

    let (w, h) = (128u32, 128u32);
    let skin = rasterize_face_part(std::slice::from_ref(&face), FaceRegion { part: FacePart::Skin, face: None }, w, h);
    let eyes = rasterize_face_part(std::slice::from_ref(&face), FaceRegion { part: FacePart::Eyes, face: None }, w, h);
    let irises = rasterize_face_part(std::slice::from_ref(&face), FaceRegion { part: FacePart::Irises, face: None }, w, h);
    let teeth = rasterize_face_part(std::slice::from_ref(&face), FaceRegion { part: FacePart::Teeth, face: None }, w, h);
    let lips = rasterize_face_part(std::slice::from_ref(&face), FaceRegion { part: FacePart::Lips, face: None }, w, h);

    let at = |buf: &[u8], nx: f64, ny: f64| -> u8 {
        let x = (nx * f64::from(w)) as usize;
        let y = (ny * f64::from(h)) as usize;
        buf[y * w as usize + x]
    };

    // Cheek pixel (0.50, 0.54) must be solid skin; eye centre (0.38, 0.41) & mouth centre (0.50, 0.69) must be cut out!
    assert!(at(&skin, 0.50, 0.54) > 200, "Cheek should be masked as skin");
    assert!(at(&skin, 0.38, 0.41) < 35, "Left eye must be cut out from skin mask");
    assert!(at(&skin, 0.50, 0.69) < 35, "Lips must be cut out from skin mask");
    assert!(at(&eyes, 0.38, 0.41) > 180, "Eye mask must cover eye centre");
    assert!(at(&irises, 0.38, 0.41) > 180, "Iris mask must cover pupil centre");
    assert!(at(&teeth, 0.50, 0.69) > 160, "Teeth mask must cover inner lips");
    assert!(at(&lips, 0.50, 0.65) > 120, "Lip mask must cover upper lip ring");
    assert!(at(&lips, 0.50, 0.69) < 120, "Lip mask must cut out inner teeth opening");

    // ExternalMask conversion works cleanly
    let ext_skin = rasterize_face_external_mask(&[face], FaceRegion { part: FacePart::Skin, face: Some(0) }, w, h);
    assert_eq!(ext_skin.width, w);
    assert_eq!(ext_skin.height, h);

    // Non-destructive "Portrait · …" recipe sync roundtrip
    let mut recipe = EditRecipe::default();
    let user_layer = MaskLayer::new(
        "User Sky Gradient",
        SwiftMask { components: vec![MaskComponent::new(MaskShape::Full)], feather: 0.0 },
        EditRecipe { exposure: Some(Exposure { exposure: -0.5, ..Default::default() }), ..Default::default() },
    );
    recipe.mask_layers = Some(vec![user_layer]);

    let sliders = PortraitSliders {
        skin_smoothing: 55.0,
        skin_texture: 60.0,
        skin_evenness: 40.0,
        shine: 30.0,
        face_light: 20.0,
        eye_brightness: 35.0,
        eye_whitening: 25.0,
        eye_clarity: 50.0,
        teeth_whitening: 45.0,
        teeth_brightening: 30.0,
        lip_saturation: 18.0,
    };
    sliders.sync_into_recipe(&mut recipe, None);

    let layers = recipe.mask_layers.as_ref().expect("layers present");
    assert_eq!(layers.len(), 6, "1 user layer + 5 portrait layers");
    assert_eq!(layers[0].name, "User Sky Gradient");
    assert!(!is_portrait_layer(&layers[0]));
    assert!(layers[1..].iter().all(is_portrait_layer));

    let read_back = PortraitSliders::read_from_recipe(&recipe, None);
    assert!((read_back.skin_smoothing - sliders.skin_smoothing).abs() < 1e-6);
    assert!((read_back.skin_texture - sliders.skin_texture).abs() < 1e-6);
    assert!((read_back.skin_evenness - sliders.skin_evenness).abs() < 1e-6);
    assert!((read_back.shine - sliders.shine).abs() < 1e-6);
    assert!((read_back.face_light - sliders.face_light).abs() < 1e-6);
    assert!((read_back.eye_brightness - sliders.eye_brightness).abs() < 1e-6);
    assert!((read_back.eye_whitening - sliders.eye_whitening).abs() < 1e-6);
    assert!((read_back.eye_clarity - sliders.eye_clarity).abs() < 1e-6);
    assert!((read_back.teeth_whitening - sliders.teeth_whitening).abs() < 1e-6);
    assert!((read_back.teeth_brightening - sliders.teeth_brightening).abs() < 1e-6);
    assert!((read_back.lip_saturation - sliders.lip_saturation).abs() < 1e-6);

    // Resetting all sliders removes all Portrait layers while preserving the user layer!
    PortraitSliders::default().sync_into_recipe(&mut recipe, None);
    let remaining = recipe.mask_layers.as_ref().expect("user layer kept");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].name, "User Sky Gradient");
}

// ---- 5. LookMatch2Bv3.bin load, 3 Takes, Skin Guardrails, 33³ LUT, Store ---------

#[test]
fn look_match_2bv3_real_weights_takes_skin_guardrails_lut33_and_store() {
    let model = LookMatchModel::load_default().expect("LookMatch2Bv3.bin must load from worktree");
    assert!(
        model.parameter_count > 650_000 && model.parameter_count < 680_000,
        "Expected ~663k parameters, got {}",
        model.parameter_count
    );

    // Reference: warm golden film-like synthetic scene
    let (w, h) = (96u32, 96u32);
    let mut ref_rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let fx = x as f32 / w as f32;
            let fy = y as f32 / h as f32;
            ref_rgba[i] = ((0.18 + 0.65 * fx) * 255.0) as u8;
            ref_rgba[i + 1] = ((0.14 + 0.55 * fy) * 255.0) as u8;
            ref_rgba[i + 2] = ((0.10 + 0.35 * (1.0 - fx)) * 255.0) as u8;
            ref_rgba[i + 3] = 255;
        }
    }
    let ref_pic = LookMatchPicture::from_srgb_rgba8(w, h, &ref_rgba, 128);

    // Target: portrait with realistic skin tone inside face box
    let mut tgt_rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let in_face = (24..72).contains(&x) && (18..78).contains(&y);
            if in_face {
                tgt_rgba[i] = 205;
                tgt_rgba[i + 1] = 152;
                tgt_rgba[i + 2] = 122;
            } else {
                tgt_rgba[i] = 75;
                tgt_rgba[i + 1] = 115;
                tgt_rgba[i + 2] = 155;
            }
            tgt_rgba[i + 3] = 255;
        }
    }
    let tgt_pic = LookMatchPicture::from_srgb_rgba8(w, h, &tgt_rgba, 128);
    let face_box = NormalizedRect::new(0.25, 0.1875, 0.5, 0.625);

    // Headless zero/fallback feature print must work deterministically
    let profile = LookMatchFeatures::extract_reference_profile(&ref_pic, &[], None);
    assert_eq!(profile.feature_print.len(), FEATURE_PRINT_DIM);

    let takes_a = model.predict_all_takes(&profile, "Golden Film", &tgt_pic, &[face_box], &EditRecipe::default());
    let takes_b = model.predict_all_takes(&profile, "Golden Film", &tgt_pic, &[face_box], &EditRecipe::default());
    assert_eq!(takes_a, takes_b, "LookMatch2Bv3 inference must be 100% deterministic");

    assert_eq!(takes_a[0].0, LookMatchTake::Subtle);
    assert_eq!(takes_a[1].0, LookMatchTake::Balanced);
    assert_eq!(takes_a[2].0, LookMatchTake::Bold);

    // Subtle take uses native tools only (no smooth LUT); Balanced & Bold include 60-coeff LookMatch
    assert!(takes_a[0].1.look_match.is_none(), "Subtle take should not emit a LookMatch LUT");
    let balanced_lm = takes_a[1].1.look_match.as_ref().expect("Balanced take should emit 60-coeff LookMatch");
    let bold_lm = takes_a[2].1.look_match.as_ref().expect("Bold take should emit 60-coeff LookMatch");
    assert_eq!(balanced_lm.coefficients.len(), LookMatch::COEFFICIENT_COUNT);
    assert_eq!(bold_lm.coefficients.len(), LookMatch::COEFFICIENT_COUNT);

    // Verify 33³ LUT baking matches direct 60-coeff OKLab basis evaluation at lattice points
    let lut33 = bake_look_match_lut_33(balanced_lm);
    assert_eq!(lut33.len(), LOOK_MATCH_LUT_DIM);
    for &(r, g, b) in &[(0.0f32, 0.0, 0.0), (0.5, 0.5, 0.5), (0.75, 0.5, 0.25), (1.0, 1.0, 1.0)] {
        let sampled = sample_look_match_lut_33(&lut33, [r, g, b]);
        let direct = eval_look_match_oklab_residual([r, g, b], &balanced_lm.coefficients);
        for ch in 0..3 {
            assert!(
                (sampled[ch] - direct[ch]).abs() < 1e-4,
                "33³ LUT mismatch at ({r},{g},{b}) ch {ch}: {} vs {}",
                sampled[ch],
                direct[ch]
            );
        }
    }

    // Closed-loop Portrait Skin Guardrail: verify an extreme purple/magenta cast gets tamed!
    let base_skin = LookMatchFeatures::sample_face_skin(&tgt_pic, &[face_box]).expect("skin sampled");
    let extreme = EditRecipe {
        color_balance: Some(ColorBalance {
            master: ColorBalanceZone::new(310.0, 95.0, 0.0, 0.0),
            midtones: ColorBalanceZone::new(305.0, 90.0, 0.0, 0.0),
            ..Default::default()
        }),
        ..Default::default()
    };
    let guarded = guard_portrait_skin_against_non_portrait_ref(&extreme, &tgt_pic, &base_skin);
    let cb_after = guarded.color_balance.unwrap_or_default();
    assert!(
        cb_after.master.amount < 95.0 || guarded.color_editor.is_some(),
        "Skin guardrail must attenuate extreme purple cast or apply hue recovery"
    );

    // ReferenceLookStore atomic JSON persistence roundtrip
    let dir = tempfile::tempdir().expect("tempdir");
    let store = ReferenceLookStore::new(dir.path());
    let saved = store.save("Kodak Warm", LookMatchTake::Balanced, &profile, 1_700_000_000.0).expect("save");
    assert_eq!(store.list().len(), 1);
    let loaded_profile = store.load_profile(&saved.id).expect("profile roundtrip");
    assert_eq!(loaded_profile, profile);
    store.rename(&saved.id, "Portra Gold").expect("rename");
    store.set_take(&saved.id, LookMatchTake::Bold).expect("set_take");
    let listed = store.list();
    assert_eq!(listed[0].name, "Portra Gold");
    assert_eq!(listed[0].take, LookMatchTake::Bold);
    store.delete(&saved.id).expect("delete");
    assert!(store.list().is_empty());

    // Sanity check srgb_to_oklab on neutral mid-grey
    let grey_lab = srgb_to_oklab([0.5, 0.5, 0.5]);
    assert!(grey_lab[1].abs() < 1e-4 && grey_lab[2].abs() < 1e-4);
}

// ---- 6. Unlimited LayerCompositor (14 layers > 8), below_active_cache, Overlay M -

#[test]
fn unlimited_layer_compositor_14_layers_below_active_cache_and_red_overlay_parity() {
    let gpu = headless_gpu();
    let (w, h) = (80u32, 64u32);
    let base = synthetic_test_image(w, h);

    // Build 14 distinct local adjustment layers (exceeding legacy MAX_LAYERS = 8!)
    let mut layers: Vec<MaskLayer> = Vec::new();
    for i in 0..14usize {
        let cx = 0.15 + 0.05 * (i as f64);
        let cy = 0.20 + 0.04 * (i as f64);
        let mask = SwiftMask {
            components: vec![MaskComponent::new(MaskShape::Radial(RadialGradient {
                center: NormalizedPoint::new(cx, cy),
                radius_x: 0.22,
                radius_y: 0.22,
                angle: (i as f64) * 12.0,
                feather: 50.0,
                falloff: if i % 2 == 0 { RadialFalloff::Plain } else { RadialFalloff::Bell },
                tone: 0.0,
                color: 0.0,
            }))],
            feather: 0.0,
        };
        let mut adj = EditRecipe::default();
        match i % 7 {
            0 => {
                adj.exposure = Some(Exposure {
                    exposure: 0.15,
                    contrast: 12.0,
                    brightness: 5.0,
                    saturation: 8.0,
                });
            }
            1 => {
                adj.white_balance = Some(WhiteBalance { temperature: Some(7400.0), tint: Some(8.0) });
            }
            2 => {
                adj.high_dynamic_range = Some(HighDynamicRange {
                    highlights: 20.0,
                    shadows: 25.0,
                    whites: 10.0,
                    blacks: -8.0,
                });
            }
            3 => {
                adj.clarity = Some(Clarity { amount: 22.0, structure: 15.0, ..Default::default() });
                adj.dehaze = Some(Dehaze { amount: 15.0 });
            }
            4 => {
                let mut ce = ColorEditor::default();
                ce.set_band(ColorBand::Blue, ColorAdjustment::new(10.0, 20.0, -5.0));
                ce.skin_tone = Some(SkinTone { uniformity_hue: 35.0, ..Default::default() });
                adj.color_editor = Some(ce);
                adj.color_balance = Some(ColorBalance {
                    midtones: ColorBalanceZone::new(45.0, 18.0, 5.0, 0.0),
                    ..Default::default()
                });
            }
            5 => {
                let mut lv = Levels::default();
                lv.set_rgb(LevelsChannel {
                    input_black: 0.02,
                    input_white: 0.98,
                    midtone: 1.08,
                    output_black: 0.0,
                    output_white: 1.0,
                });
                adj.levels = Some(lv);
                adj.set_curves(Some(Curves {
                    luma: vec![CurvePoint::new(0.0, 0.0), CurvePoint::new(0.5, 0.54), CurvePoint::new(1.0, 1.0)],
                    ..Default::default()
                }));
            }
            _ => {
                adj.smoothing = Some(Smoothing { amount: 40.0, texture: 60.0 });
                adj.adaptive_tone = Some(AdaptiveTone { dynamic_brightness: 12.0, soft_contrast: 15.0, ..Default::default() });
                adj.monochrome = Some(Monochrome { structure: 18.0, fine_structure: 10.0, ..Default::default() });
            }
        }
        let mut layer = MaskLayer::new(format!("Layer {i}"), mask, adj);
        layer.opacity = 75.0;
        if i == 11 {
            layer.retouch = Some(Retouch { mode: RetouchMode::Clone, offset: NormalizedPoint::new(0.1, -0.05) });
        }
        layers.push(layer);
    }

    let (cpu_out, cpu_stats) = composite_layers_cpu(
        &base,
        Some(&base),
        w,
        h,
        &layers,
        None,
        MaskOverlayConfig::default(),
    );
    assert_eq!(cpu_stats.layers_total, 14);
    assert_eq!(cpu_stats.layers_executed, 14);

    let mut compositor = LayerCompositor::new(&gpu.device);
    // First pass targeting active layer 10 populates `below_active_cache` for layers 0..10
    let (gpu_tex1, stats1) = compositor.composite_layers(
        &gpu.device,
        &gpu.queue,
        &base,
        Some(&base),
        w,
        h,
        42,
        &layers,
        None,
        Some(10),
        MaskOverlayConfig::default(),
    );
    assert_eq!(stats1.layers_total, 14);
    assert_eq!(stats1.layers_executed, 14);
    assert!(!stats1.below_active_cache_hit, "First pass populates below_active_cache");

    let gpu_out1 = compositor.readback_rgba(&gpu.device, &gpu.queue, &gpu_tex1, w, h);
    let diff1 = max_srgb_diff_rgba(&cpu_out, &gpu_out1);
    assert!(diff1 <= 1.5 / 255.0, "14-layer GPU vs CPU parity diff {diff1} > 1.5/255");

    // Drag slider on Layer 10: layers 0..10 MUST hit `below_active_cache` so only 4 layers (10..14) run!
    layers[10].adjustments.exposure = Some(Exposure { exposure: 0.65, contrast: 20.0, brightness: 0.0, saturation: 10.0 });
    let (gpu_tex2, stats2) = compositor.composite_layers(
        &gpu.device,
        &gpu.queue,
        &base,
        Some(&base),
        w,
        h,
        42,
        &layers,
        None,
        Some(10),
        MaskOverlayConfig::default(),
    );
    assert!(stats2.below_active_cache_hit, "Active layer drag must hit below_active_cache");
    assert_eq!(stats2.layers_executed, 4, "Only layers 10..14 should re-execute on drag");

    let (cpu_out2, _) = composite_layers_cpu(
        &base,
        Some(&base),
        w,
        h,
        &layers,
        None,
        MaskOverlayConfig::default(),
    );
    let gpu_out2 = compositor.readback_rgba(&gpu.device, &gpu.queue, &gpu_tex2, w, h);
    let diff2 = max_srgb_diff_rgba(&cpu_out2, &gpu_out2);
    assert!(diff2 <= 1.5 / 255.0, "Cached drag 14-layer GPU vs CPU diff {diff2} > 1.5/255");

    // On-GPU Red Mask Overlay (`M`) parity check
    let overlay_cfg = MaskOverlayConfig { active_layer_index: Some(10), ..Default::default() };
    let (gpu_ov_tex, _) = compositor.composite_layers(
        &gpu.device,
        &gpu.queue,
        &base,
        Some(&base),
        w,
        h,
        42,
        &layers,
        None,
        Some(10),
        overlay_cfg,
    );
    let gpu_ov = compositor.readback_rgba(&gpu.device, &gpu.queue, &gpu_ov_tex, w, h);
    let (cpu_ov, _) = composite_layers_cpu(&base, Some(&base), w, h, &layers, None, overlay_cfg);
    let ov_diff = max_srgb_diff_rgba(&cpu_ov, &gpu_ov);
    assert!(ov_diff <= 1.0 / 255.0, "Red Mask Overlay (M) GPU vs CPU diff {ov_diff} > 1/255");

    // Verify ruby red overlay actually tinted masked pixels (scaled by layer opacity, Swift parity)
    let mask10 = evaluate_mask_cpu(&layers[10].mask, w, h, Some(&base), Some(&base), None, false);
    let mut scaled_color = overlay_cfg.color;
    scaled_color[3] *= (layers[10].opacity / 100.0).clamp(0.0, 1.0) as f32;
    let direct_ov = apply_mask_overlay_cpu(&cpu_out2, &mask10, scaled_color);
    assert!(max_srgb_diff_rgba(&cpu_ov, &direct_ov) < 1e-4);
    assert!(max_srgb_diff_rgba(&cpu_out2, &cpu_ov) > 0.15, "Red overlay must visibly tint active mask");
}

#[test]
fn develop_engine_integrates_lookmatch_smoothing_and_unlimited_layers_parity() {
    let gpu = headless_gpu();
    let (w, h) = (64u32, 48u32);
    let base = synthetic_test_image(w, h);

    let mut coeffs = vec![0.0f32; LookMatch::COEFFICIENT_COUNT];
    coeffs[0] = 0.025;
    coeffs[1] = 0.018;
    coeffs[2] = -0.012;
    let mut layers = Vec::new();
    for i in 0..10usize {
        let mask = SwiftMask {
            components: vec![MaskComponent::new(MaskShape::Radial(RadialGradient {
                center: NormalizedPoint::new(0.2 + 0.06 * i as f64, 0.3 + 0.04 * i as f64),
                radius_x: 0.25,
                radius_y: 0.25,
                angle: 0.0,
                feather: 50.0,
                falloff: RadialFalloff::Bell,
                tone: 0.0,
                color: 0.0,
            }))],
            feather: 0.0,
        };
        let adj = EditRecipe {
            exposure: Some(Exposure { exposure: 0.12, contrast: 8.0, ..Default::default() }),
            ..Default::default()
        };
        layers.push(MaskLayer::new(format!("L{i}"), mask, adj));
    }

    let recipe = EditRecipe {
        look_match: Some(LookMatch {
            is_enabled: true,
            strength: 85.0,
            coefficients: coeffs,
            ..Default::default()
        }),
        smoothing: Some(Smoothing { amount: 45.0, texture: 55.0 }),
        mask_layers: Some(layers),
        ..Default::default()
    };

    let cpu_out = mirume_develop::render_cpu(&base, w, h, &recipe, mirume_develop::MomentsQuality::Full);
    let mut engine = mirume_develop::DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    engine.load_rgba_f32(w, h, &base, 1);
    let (gpu_tiles, _) = engine.export_tiled(&recipe).expect("gpu export_tiled");
    let gpu_out = gpu_tiles.to_rgba_f32();

    let diff = max_srgb_diff_rgba(&cpu_out, &gpu_out);
    assert!(
        diff <= 1.5 / 255.0,
        "End-to-end DevelopEngine LookMatch + Smoothing + 10 MaskLayers GPU vs CPU diff {diff} > 1.5/255"
    );
}

#[test]
fn portrait_raw_orientation_6_layers_brush_gradient_external_mask_dng_and_custom_ce_ranges_parity() {
    let gpu = headless_gpu();
    // Un-oriented sensor frame is 96x64 landscape; EXIF orientation = 6 (90° CW) -> upright 64x96 portrait!
    let (sw, sh) = (96u32, 64u32);
    let (uw, uh) = (64u32, 96u32);
    // Rich blue + warm chromatic test target in sensor space so custom ColorEditor.ranges have saturated hues.
    let mut sensor_src = Vec::with_capacity((sw * sh) as usize);
    for y in 0..sh {
        for x in 0..sw {
            let rgb = if (x + y) % 2 == 0 {
                [0.10, 0.22, 0.52, 1.0] // saturated blue (~260° OKLCh)
            } else {
                [0.48, 0.24, 0.12, 1.0] // warm orange (~55° OKLCh)
            };
            sensor_src.push(rgb);
        }
    }

    // Embedded DNG FixVignetteRadial centered at sensor (0.25, 0.5) to verify pre-lens stays in sensor space.
    let dng_vig = mirume_raw::DngFixVignetteRadial {
        coeffs: [0.35, 0.0, 0.0, 0.0, 0.0],
        center: [0.25, 0.5],
    };
    let dng = mirume_develop::optics::DngOptics {
        warp: None,
        vignette: Some(dng_vig.clone()),
    };

    // Layer 1: Top-third upright LinearGradient (`y: 0.05 -> 0.30` in upright 64x96 portrait!) +1.4 EV.
    let grad_layer = MaskLayer::new(
        "Upright Sky Top",
        SwiftMask {
            components: vec![MaskComponent::new(MaskShape::Linear(LinearGradient {
                start: NormalizedPoint::new(0.5, 0.05),
                end: NormalizedPoint::new(0.5, 0.30),
                tone: 0.0,
                color: 0.0,
            }))],
            feather: 0.0,
        },
        EditRecipe {
            exposure: Some(Exposure { exposure: 1.4, ..Default::default() }),
            ..Default::default()
        },
    );

    // Layer 2: Upright Subject external mask (bottom-third `y in 64..96`) + Brush stroke + custom ColorEditor.ranges!
    let mut subj_r8 = vec![0u8; (uw * uh) as usize];
    for y in 64..uh {
        for x in 8..(uw - 8) {
            subj_r8[(y * uw + x) as usize] = 255;
        }
    }
    let ext_provider = Arc::new(ExternalMaskProvider {
        subject: Some(ExternalMask::new(uw, uh, subj_r8)),
        ..Default::default()
    });

    let stroke = BrushStroke {
        points: vec![NormalizedPoint::new(0.15, 0.78), NormalizedPoint::new(0.85, 0.78)],
        radius: 0.12,
        hardness: 70.0,
        flow: 100.0,
        is_eraser: false,
        pressures: None,
        pressure_sizes: false,
        pressure_flows: false,
    };
    let mut local_ce = ColorEditor::default();
    // ONLY custom ranges (zero basic bands!) to verify `ColorEditor.ranges` on local MaskLayers!
    local_ce.ranges.push(mirume_develop::ColorEditorRange::new(
        260.0,
        60.0,
        25.0,
        ColorAdjustment::new(28.0, 55.0, 20.0),
    ));
    local_ce.ranges.push(mirume_develop::ColorEditorRange::new(
        55.0,
        50.0,
        25.0,
        ColorAdjustment::new(-24.0, -45.0, 15.0),
    ));

    let range_layer = MaskLayer::new(
        "Bottom Custom Ranges",
        SwiftMask {
            components: vec![
                MaskComponent::new(MaskShape::Subject),
                MaskComponent::new(MaskShape::Brush(BrushStrokes { strokes: vec![stroke] })),
            ],
            feather: 0.0,
        },
        EditRecipe {
            color_editor: Some(local_ce),
            ..Default::default()
        },
    );

    let recipe_no_layers = EditRecipe::default();
    let recipe_grad_only = EditRecipe {
        mask_layers: Some(vec![grad_layer.clone()]),
        ..Default::default()
    };
    let recipe_full = EditRecipe {
        mask_layers: Some(vec![grad_layer, range_layer]),
        ..Default::default()
    };

    let ctx = mirume_develop::cpu::DevelopContext {
        orientation: 6,
        dng: Some(&dng),
        external_masks: Some(ext_provider.as_ref()),
        is_raw: true,
        ..Default::default()
    };

    let (cpu_base, bw, bh) =
        mirume_develop::cpu::render_cpu_with_context(&sensor_src, sw, sh, &recipe_no_layers, mirume_develop::MomentsQuality::Full, ctx);
    assert_eq!((bw, bh), (uw, uh));
    let (cpu_grad, _, _) =
        mirume_develop::cpu::render_cpu_with_context(&sensor_src, sw, sh, &recipe_grad_only, mirume_develop::MomentsQuality::Full, ctx);
    let (cpu_full, fw, fh) =
        mirume_develop::cpu::render_cpu_with_context(&sensor_src, sw, sh, &recipe_full, mirume_develop::MomentsQuality::Full, ctx);
    assert_eq!((fw, fh), (uw, uh));

    // Verify top-third upright pixels (`y = 6`, both left `x = 8` and right `x = 56`) were brightened by +1.4 EV,
    // while bottom pixels (`y = 88`) were untouched by `grad_layer` (proving mask was NOT rotated 90°!).
    let top_left_gain = cpu_grad[(6 * uw + 8) as usize][1] / cpu_base[(6 * uw + 8) as usize][1];
    let top_right_gain = cpu_grad[(6 * uw + 56) as usize][1] / cpu_base[(6 * uw + 56) as usize][1];
    let bot_gain = cpu_grad[(88 * uw + 32) as usize][1] / cpu_base[(88 * uw + 32) as usize][1];
    assert!(top_left_gain > 1.35 && top_right_gain > 1.35, "upright top row must be lifted across full width: L={top_left_gain}, R={top_right_gain}");
    assert!((bot_gain - 1.0).abs() < 1e-4, "upright bottom row must be untouched by top gradient, got {bot_gain}");

    // Verify custom `ColorEditor.ranges` on local layer 2 genuinely modified bottom-third pixels!
    let bottom_diff = max_srgb_diff_rgba(
        &cpu_grad[(66 * uw) as usize..(90 * uw) as usize],
        &cpu_full[(66 * uw) as usize..(90 * uw) as usize],
    );
    assert!(bottom_diff > 0.04, "local layer ColorEditor.ranges must visibly shift bottom subject hues, got {bottom_diff}");

    // End-to-end GPU vs CPU parity (`<= 1/255`) on `orientation = 6` portrait RAW with DNG + external mask + brush + CE ranges!
    let mut engine = mirume_develop::DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    engine.set_is_raw(true);
    engine.set_dng_opcodes(None, Some(dng_vig));
    engine.set_external_masks(Some(Arc::clone(&ext_provider)));
    engine.load_rgba_f32(sw, sh, &sensor_src, 6);
    let (gpu_tiles, _) = engine.export_tiled(&recipe_full).expect("gpu portrait export_tiled");
    assert_eq!((gpu_tiles.width(), gpu_tiles.height()), (uw, uh));
    let gpu_full = gpu_tiles.to_rgba_f32();

    let parity_diff = max_srgb_diff_rgba(&cpu_full, &gpu_full);
    assert!(
        parity_diff <= 1.0 / 255.0,
        "Portrait RAW orientation=6 layers + DNG + ColorEditor.ranges GPU vs CPU diff {parity_diff} > 1/255"
    );
}

#[test]
fn non_square_diagonal_linear_gradient_is_pixel_perpendicular_and_bw_matte_overlay_matches_cpu_gpu() {
    let gpu = headless_gpu();
    let (w, h) = (96u32, 48u32); // 2:1 non-square aspect ratio
    let base = synthetic_test_image(w, h);

    // Diagonal linear gradient from (0.25, 0.25) -> (0.75, 0.75) in normalized space.
    // In pixel space: start = (24, 12), end = (72, 36), axis = (48, 24), midpoint = (48, 24).
    // A pixel-space perpendicular vector to (48, 24) is (-12, 24) -> pixel (36, 48) or (60, 0),
    // which must have EXACTLY mask == 0.5 (whereas buggy UV-space math gave != 0.5!).
    let mask = SwiftMask {
        components: vec![MaskComponent::new(MaskShape::Linear(LinearGradient {
            start: NormalizedPoint::new(0.25, 0.25),
            end: NormalizedPoint::new(0.75, 0.75),
            tone: 0.0,
            color: 0.0,
        }))],
        feather: 0.0,
    };

    let cpu_m = evaluate_mask_cpu(&mask, w, h, None, None, None, false);
    let mut eval = MaskGpuEvaluator::new(&gpu.device);
    let gpu_m_tex = eval.evaluate_mask(&gpu.device, &gpu.queue, &mask, w, h, None, None, None, None, None, false);
    let gpu_m = eval.readback_mask(&gpu.device, &gpu.queue, &gpu_m_tex, w, h);

    for (a, b) in cpu_m.iter().zip(&gpu_m) {
        assert!((a - b).abs() < 1e-4, "non-square diagonal linear GPU vs CPU mismatch: {a} vs {b}");
    }
    // Check midpoint (47.5, 23.5) and pixel-perpendicular point (59.5, -0.5 -> (59, 0) ~ (59.5, 0.5)):
    // dot((59.5 - 24, 0.5 - 12), (48, 24)) / (48^2 + 24^2) = (35.5*48 - 11.5*24)/2880 = 1428/2880 ≈ 0.4958 -> m ≈ 0.504
    let perp_m = cpu_m[59];
    assert!(
        (perp_m - 0.504).abs() < 0.02,
        "non-square diagonal linear iso-contour must be pixel-space perpendicular (~0.504), got {perp_m}"
    );

    // Verify BlackAndWhite grayscale matte GPU vs CPU parity scaled by layer opacity (80%).
    let mut layer = MaskLayer::new("Grad", mask, EditRecipe::default());
    layer.opacity = 80.0;
    let layers = vec![layer];
    let bw_cfg = MaskOverlayConfig {
        active_layer_index: Some(0),
        color: [1.0, 1.0, 1.0, 1.0],
        display: mirume_develop::compositor::MaskOverlayDisplay::BlackAndWhite,
    };
    let mut compositor = LayerCompositor::new(&gpu.device);
    let (gpu_bw_tex, _) = compositor.composite_layers(
        &gpu.device,
        &gpu.queue,
        &base,
        Some(&base),
        w,
        h,
        77,
        &layers,
        None,
        Some(0),
        bw_cfg,
    );
    let gpu_bw = compositor.readback_rgba(&gpu.device, &gpu.queue, &gpu_bw_tex, w, h);
    let (cpu_bw, _) = composite_layers_cpu(&base, Some(&base), w, h, &layers, None, bw_cfg);
    let diff = max_srgb_diff_rgba(&cpu_bw, &gpu_bw);
    assert!(diff <= 1.0 / 255.0, "B&W matte overlay GPU vs CPU diff {diff} > 1/255");
    // Unmasked bottom-right corner must be pure black (0, 0, 0), full-masked top-left must be 80% display grey.
    assert!(cpu_bw[(w * h - 1) as usize][0] < 1e-5);
    let top_left_disp = mirume_develop::masks::encode_display_scalar(cpu_bw[0][0]);
    assert!((top_left_disp - 0.8).abs() < 0.01, "full mask at 80% opacity should be 0.80 matte, got {top_left_disp}");
}
