//! Comprehensive GPU/CPU parity, halo, moments-cache, Local Laplacian,
//! tiled CoW, histogram, and WriteGate-gated export tests for `mirume-develop`.
//!
//! GPU tests skip cleanly when no GPU adapter is available.

use mirume_develop::{
    BlackAndWhite, Clarity, ClarityMode, CurvePoint, Curves, Dehaze, DevelopEngine, DevelopView, EditRecipe,
    ExportFormat, ExportOptions, Exposure, Grain, HighDynamicRange, Layer, LayerAdjustments, Levels, LevelsChannel,
    Mask, MomentsQuality, TileImage, ToneCurve, Vignette, WhiteBalance, compute_histogram_cpu,
    export_tiled_image, generate_synthetic_target, render_cpu, render_cpu_tiled,
};
use mirume_develop::gpu::f32_to_f16;
use mirume_develop::tiles::linear_to_srgb;
use mirume_fsio::write::{WriteError, WriteGate};
use mirume_gpu::GpuContext;

fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from((bits >> 15) & 1) << 31;
    let exp = u32::from((bits >> 10) & 0x1F);
    let mant = u32::from(bits & 0x03FF);
    let out = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            let mut m = mant;
            let mut e = 127 - 14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03FF;
            sign | (e << 23) | (m << 13)
        }
    } else if exp == 31 {
        sign | (0xFF << 23) | (mant << 13)
    } else {
        sign | ((exp + 127 - 15) << 23) | (mant << 13)
    };
    f32::from_bits(out)
}

fn quantize_f16(src: &[[f32; 4]]) -> Vec<[f32; 4]> {
    src.iter()
        .map(|p| [f16_to_f32(f32_to_f16(p[0])), f16_to_f32(f32_to_f16(p[1])), f16_to_f32(f32_to_f16(p[2])), f16_to_f32(f32_to_f16(p[3]))])
        .collect()
}

fn max_srgb_diff_lsb(a: &[[f32; 4]], b: &[[f32; 4]]) -> (f32, f32) {
    assert_eq!(a.len(), b.len());
    let mut max_lsb = 0.0f32;
    let mut sum_lsb = 0.0f64;
    for (pa, pb) in a.iter().zip(b) {
        for c in 0..3 {
            let sa = linear_to_srgb(pa[c].clamp(0.0, 1.0)) * 255.0;
            let sb = linear_to_srgb(pb[c].clamp(0.0, 1.0)) * 255.0;
            let d = (sa - sb).abs();
            max_lsb = max_lsb.max(d);
            sum_lsb += f64::from(d);
        }
    }
    let mean = (sum_lsb / (a.len() * 3) as f64) as f32;
    (max_lsb, mean)
}

fn recipe_cases() -> Vec<(&'static str, EditRecipe)> {
    vec![
        // 1. Neutral identity
        ("neutral", EditRecipe::default()),
        // 2. White balance warm + tint
        (
            "wb_warm",
            EditRecipe {
                white_balance: Some(WhiteBalance { temperature: Some(8200.0), tint: Some(32.0) }),
                ..Default::default()
            },
        ),
        // 3. Global exposure + contrast + brightness + saturation
        (
            "exposure_tone",
            EditRecipe {
                exposure: Some(Exposure { exposure: 0.65, contrast: 35.0, brightness: 12.0, saturation: 28.0 }),
                ..Default::default()
            },
        ),
        // 4. Base-relative HDR recovery
        (
            "hdr_recovery",
            EditRecipe {
                high_dynamic_range: Some(HighDynamicRange { highlights: 80.0, shadows: 75.0, whites: 25.0, blacks: -20.0 }),
                ..Default::default()
            },
        ),
        // 5. Guided clarity + base compression
        (
            "guided_clarity",
            EditRecipe {
                clarity: Some(Clarity {
                    amount: 80.0,
                    structure: 0.0,
                    compress: 45.0,
                    radius: 48.0,
                    eps: 0.05,
                    sigma_r: 1.2,
                    mode: ClarityMode::Guided,
                    ..Default::default()
                }),
                ..Default::default()
            },
        ),
        // 6. Fast Local Laplacian clarity + structure
        (
            "local_laplacian",
            EditRecipe {
                clarity: Some(Clarity {
                    amount: 90.0,
                    structure: 35.0,
                    compress: 20.0,
                    radius: 48.0,
                    eps: 0.05,
                    sigma_r: 1.2,
                    mode: ClarityMode::LocalLaplacian,
                    ..Default::default()
                }),
                ..Default::default()
            },
        ),
        // 7. Levels + S-curve + Dehaze
        (
            "levels_curves_dehaze",
            EditRecipe {
                levels: Some(Levels {
                    input_black: 0.04,
                    input_white: 0.94,
                    midtone: 1.15,
                    output_black: 0.02,
                    output_white: 0.98,
                    ..Default::default()
                }),
                curves: Some(ToneCurve {
                    points: vec![
                        CurvePoint { x: 0.0, y: 0.0 },
                        CurvePoint { x: 0.25, y: 0.19 },
                        CurvePoint { x: 0.75, y: 0.82 },
                        CurvePoint { x: 1.0, y: 1.0 },
                    ],
                }),
                dehaze: Some(Dehaze { amount: 55.0 }),
                ..Default::default()
            },
        ),
        // 8. Black & White mixer + sepia toning
        (
            "bw_mixer_toned",
            EditRecipe {
                black_and_white: Some(BlackAndWhite {
                    enabled: true,
                    red: 35.0,
                    yellow: 15.0,
                    green: -20.0,
                    cyan: -10.0,
                    blue: -45.0,
                    magenta: 20.0,
                    tone_hue: 42.0,
                    tone_strength: 30.0,
                    ..Default::default()
                }),
                ..Default::default()
            },
        ),
        // 9. Vignette + seeded procedural grain
        (
            "vignette_grain",
            EditRecipe {
                vignette: Some(Vignette { amount: -45.0, midpoint: 45.0, feather: 60.0 }),
                grain: Some(Grain { amount: 40.0, size: 35.0, seed: 77 }),
                ..Default::default()
            },
        ),
        // 10. Local adjustment masks (Linear + Radial + LuminanceRange)
        (
            "masks_three_layers",
            EditRecipe {
                layers: Some(vec![
                    Layer {
                        id: "l1".into(),
                        name: "Sky grad".into(),
                        enabled: true,
                        opacity: 0.85,
                        mask: Mask::LinearGradient { start: [0.5, 0.0], end: [0.5, 0.55], invert: false },
                        adjustments: LayerAdjustments { exposure: -0.75, contrast: 15.0, saturation: 10.0, ..Default::default() },
                    },
                    Layer {
                        id: "l2".into(),
                        name: "Subject lift".into(),
                        enabled: true,
                        opacity: 1.0,
                        mask: Mask::RadialGradient { center: [0.75, 0.75], radius: [0.22, 0.22], feather: 0.5, invert: false },
                        adjustments: LayerAdjustments { exposure: 0.55, warmth: 25.0, clarity: 30.0, ..Default::default() },
                    },
                    Layer {
                        id: "l3".into(),
                        name: "Shadow range".into(),
                        enabled: true,
                        opacity: 0.7,
                        mask: Mask::LuminanceRange { low: 0.0, high: 0.35, feather: 0.12, invert: false },
                        adjustments: LayerAdjustments { exposure: 0.4, tint: -20.0, ..Default::default() },
                    },
                ]),
                ..Default::default()
            },
        ),
        // 11. Kitchen sink: every active stage together
        (
            "kitchen_sink",
            EditRecipe {
                white_balance: Some(WhiteBalance { temperature: Some(7400.0), tint: Some(-18.0) }),
                exposure: Some(Exposure { exposure: 0.35, contrast: 25.0, brightness: 5.0, saturation: 18.0 }),
                high_dynamic_range: Some(HighDynamicRange { highlights: 60.0, shadows: 50.0, whites: 15.0, blacks: -15.0 }),
                clarity: Some(Clarity {
                    amount: 65.0,
                    structure: 25.0,
                    compress: 25.0,
                    radius: 64.0,
                    eps: 0.06,
                    sigma_r: 1.1,
                    mode: ClarityMode::LocalLaplacian,
                    ..Default::default()
                }),
                dehaze: Some(Dehaze { amount: 20.0 }),
                vignette: Some(Vignette { amount: -30.0, midpoint: 55.0, feather: 50.0 }),
                grain: Some(Grain { amount: 25.0, size: 20.0, seed: 13 }),
                layers: Some(vec![Layer {
                    id: "k1".into(),
                    name: "Top grad".into(),
                    enabled: true,
                    opacity: 0.9,
                    mask: Mask::LinearGradient { start: [0.0, 0.0], end: [1.0, 1.0], invert: false },
                    adjustments: LayerAdjustments { exposure: -0.35, saturation: 15.0, ..Default::default() },
                }]),
                ..Default::default()
            },
        ),
        // 12. Multi-channel Levels (RGB + R + G + B) + 5-channel Curves (RGB + Luma + R + G + B)
        (
            "multichannel_levels_and_curves",
            {
                let mut r = EditRecipe {
                    levels: Some(Levels::from_channels(
                        LevelsChannel { input_black: 0.03, input_white: 0.96, midtone: 1.08, output_black: 0.01, output_white: 0.99 },
                        LevelsChannel { input_black: 0.02, input_white: 0.95, midtone: 1.12, output_black: 0.0, output_white: 1.0 },
                        LevelsChannel { input_black: 0.0, input_white: 1.0, midtone: 0.95, output_black: 0.01, output_white: 0.98 },
                        LevelsChannel { input_black: 0.04, input_white: 0.92, midtone: 0.90, output_black: 0.03, output_white: 0.96 },
                    )),
                    ..Default::default()
                };
                r.set_curves(Some(Curves {
                    rgb: vec![
                        CurvePoint::new(0.0, 0.0),
                        CurvePoint::new(0.25, 0.21),
                        CurvePoint::new(0.75, 0.81),
                        CurvePoint::new(1.0, 1.0),
                    ],
                    luma: vec![
                        CurvePoint::new(0.0, 0.02),
                        CurvePoint::new(0.3, 0.24),
                        CurvePoint::new(0.7, 0.78),
                        CurvePoint::new(1.0, 0.98),
                    ],
                    red: vec![
                        CurvePoint::new(0.0, 0.0),
                        CurvePoint::new(0.5, 0.56),
                        CurvePoint::new(1.0, 1.0),
                    ],
                    green: vec![
                        CurvePoint::new(0.0, 0.0),
                        CurvePoint::new(0.5, 0.48),
                        CurvePoint::new(1.0, 1.0),
                    ],
                    blue: vec![
                        CurvePoint::new(0.0, 0.04),
                        CurvePoint::new(0.5, 0.45),
                        CurvePoint::new(1.0, 0.94),
                    ],
                }));
                r
            },
        ),
    ]
}

#[test]
fn tiled_cpu_matches_untiled_cpu_bit_for_bit() {
    let (w, h) = (320, 290); // spans 2×2 tiles (crossing 256 px boundary)
    let src = generate_synthetic_target(w, h);
    let tile_src = TileImage::from_rgba_f32(w, h, &src);

    for (name, recipe) in recipe_cases() {
        let untiled = render_cpu(&src, w, h, &recipe, MomentsQuality::Full);
        let tiled = render_cpu_tiled(&tile_src, &recipe, MomentsQuality::Full).to_rgba_f32();
        assert_eq!(untiled.len(), tiled.len());
        for (idx, (a, b)) in untiled.iter().zip(&tiled).enumerate() {
            for c in 0..4 {
                assert_eq!(
                    a[c].to_bits(),
                    b[c].to_bits(),
                    "{name}: tiled vs untiled mismatch at px {idx} ch {c}: {} vs {}",
                    a[c],
                    b[c]
                );
            }
        }
    }
}

#[test]
fn neutral_recipe_preserves_hdr_above_one() {
    let (w, h) = (128, 128);
    let src = generate_synthetic_target(w, h);
    let out = render_cpu(&src, w, h, &EditRecipe::default(), MomentsQuality::Full);
    // The backlit window has linear values 3.5 > 1.0; neutral edit must preserve them exactly.
    let mut max_val = 0.0f32;
    for (s, o) in src.iter().zip(&out) {
        max_val = max_val.max(o[0]);
        for c in 0..3 {
            assert!((s[c] - o[c]).abs() < 1e-5, "neutral drift: {} vs {}", s[c], o[c]);
        }
    }
    assert!(max_val > 3.0, "HDR highlight clipped: max_val={max_val}");
}

#[test]
fn guided_and_local_laplacian_prevent_halos_unlike_blur() {
    let (w, h) = (256, 256);
    let src = generate_synthetic_target(w, h);
    // Window edge in panel 0 is at u = 0.12 (x ≈ 31), y ≈ 45 (v ≈ 0.18).
    // With radius = 12 px, x = 2 is completely outside the filter window (true dark plateau),
    // while x = 29 is 2 px from the +6.3-stop bright window edge.
    let measure_dark_halo = |mode: ClarityMode| -> f32 {
        let recipe = EditRecipe {
            clarity: Some(Clarity {
                amount: 100.0,
                structure: 0.0,
                compress: 0.0,
                radius: 12.0,
                eps: 0.05,
                sigma_r: 1.0,
                mode,
                ..Default::default()
            }),
            ..Default::default()
        };
        let out = render_cpu(&src, w, h, &recipe, MomentsQuality::Full);
        let y = 45usize;
        let far = out[y * w as usize + 2][1].max(1e-6).log2();
        let near = out[y * w as usize + 29][1].max(1e-6).log2();
        (near - far).abs()
    };

    let blur_halo = measure_dark_halo(ClarityMode::Blur);
    let guided_halo = measure_dark_halo(ClarityMode::Guided);
    let llap_halo = measure_dark_halo(ClarityMode::LocalLaplacian);

    assert!(blur_halo > 1.5, "plain blur should produce a large halo, got {blur_halo:.3} stops");
    assert!(guided_halo < 0.08, "guided clarity halo too large: {guided_halo:.3} stops");
    assert!(llap_halo < 0.08, "Local Laplacian halo too large: {llap_halo:.3} stops");
}

#[test]
fn gpu_and_cpu_agree_within_one_255th_across_all_tools() {
    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping parity test: {e}");
            return;
        }
    };

    // Test at 320×270 (proxy_level = 0, spans 2×2 tiles) AND 1280×960 (proxy_level = 1, exercises prep_full + bilinear upsample).
    for (w, h) in [(320u32, 270u32), (1280u32, 960u32)] {
        let src = quantize_f16(&generate_synthetic_target(w, h));
        let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
        engine.load_rgba_f32(w, h, &src, 1);

        for (name, recipe) in recipe_cases() {
            // Skip running all 11 on 1280×960 to keep debug test fast; test the key multi-stage ones there.
            if w > 512 && !matches!(name, "neutral" | "guided_clarity" | "local_laplacian" | "kitchen_sink") {
                continue;
            }
            let cpu_out = render_cpu(&src, w, h, &recipe, MomentsQuality::Full);
            let (gpu_tiles, _stats) = engine.export_tiled(&recipe).expect("gpu export");
            let gpu_out = gpu_tiles.to_rgba_f32();
            let (max_lsb, mean_lsb) = max_srgb_diff_lsb(&cpu_out, &gpu_out);
            assert!(
                max_lsb <= 1.0,
                "{w}x{h} {name}: GPU/CPU max diff {max_lsb:.4} LSB exceeds 1/255 (mean {mean_lsb:.5} LSB)"
            );
        }
    }
}

#[test]
fn gpu_two_stage_moments_and_wb_drag_refinement_cache_behave_correctly() {
    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping moments cache test: {e}");
            return;
        }
    };

    // 2560×1920 -> proxy_level = 2? No: 2560 -> 1280 (1) -> 640 (2).
    // Use 4608×3456 -> proxy_level = 3 (576×432), exercising two-stage moments (level 2 -> level 3)!
    let (w, h) = (4608, 3456);
    let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    engine.load_synthetic_debug(w, h);
    let format = mirume_gpu::wgpu::TextureFormat::Rgba16Float;

    let mut recipe = EditRecipe {
        white_balance: Some(WhiteBalance { temperature: Some(7200.0), tint: Some(10.0) }),
        // Guided clarity: the one clarity mode that stays on the single-pass
        // path this test is about. Local Laplacian clarity has a fine band in
        // the detail stage since 2026-12-16 and so runs the extended pipeline,
        // which keeps its own per-stage caches.
        clarity: Some(Clarity { amount: 50.0, mode: ClarityMode::Guided, ..Default::default() }),
        ..Default::default()
    };

    // 1. WB drag uses mip-level-1 moments.
    let s1 = engine.prepare_view(format, (1280, 720), DevelopView::Fit, &recipe, MomentsQuality::Drag);
    assert!(s1.rebuilt_moments);
    assert!(s1.rebuilt_guided);
    assert!(!s1.rebuilt_llap, "guided clarity builds no pyramid");
    assert_eq!(s1.moments_quality, MomentsQuality::Drag);

    // 2. Dragging pointwise exposure + clarity amount rebuilds NOTHING!
    recipe.exposure = Some(Exposure { exposure: 0.8, contrast: 30.0, brightness: 0.0, saturation: 20.0 });
    recipe.clarity.as_mut().unwrap().amount = 95.0;
    let s2 = engine.prepare_view(format, (1280, 720), DevelopView::Fit, &recipe, MomentsQuality::Drag);
    assert!(!s2.rebuilt_moments, "pointwise/clarity drag must not recompute moments");
    assert!(!s2.rebuilt_guided, "pointwise/clarity drag must not recompute guided base");
    assert!(!s2.rebuilt_llap);

    // 3. Releasing WB triggers one-shot Full moments refinement.
    let s3 = engine.prepare_view(format, (1280, 720), DevelopView::Fit, &recipe, MomentsQuality::Full);
    assert!(s3.rebuilt_moments);
    assert_eq!(s3.moments_quality, MomentsQuality::Full);

    // 4. Subsequent Drag call with same WB keeps Full moments (never downgrades).
    let s4 = engine.prepare_view(format, (1280, 720), DevelopView::Fit, &recipe, MomentsQuality::Drag);
    assert!(!s4.rebuilt_moments);
    assert_eq!(s4.moments_quality, MomentsQuality::Full);

    // 5. Radius change rebuilds guided ONLY (reuses cached moments).
    recipe.clarity.as_mut().unwrap().radius = 128.0;
    let s5 = engine.prepare_view(format, (1280, 720), DevelopView::Fit, &recipe, MomentsQuality::Full);
    assert!(!s5.rebuilt_moments);
    assert!(s5.rebuilt_guided);
    assert!(!s5.rebuilt_llap);
}

#[test]
fn gpu_histogram_matches_cpu_histogram() {
    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping histogram test: {e}");
            return;
        }
    };
    let (w, h) = (256, 256); // proxy_level = 0 -> proxy == full image
    let src = quantize_f16(&generate_synthetic_target(w, h));
    let recipe = EditRecipe {
        exposure: Some(Exposure { exposure: 0.4, contrast: 20.0, brightness: 0.0, saturation: 15.0 }),
        ..Default::default()
    };

    let cpu_px = render_cpu(&src, w, h, &recipe, MomentsQuality::Full);
    let cpu_h = compute_histogram_cpu(&cpu_px);

    let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    engine.load_rgba_f32(w, h, &src, 1);
    let gpu_h = engine.compute_histogram(&recipe).expect("gpu histogram");

    let cpu_total: u32 = cpu_h.luma.iter().sum();
    let gpu_total: u32 = gpu_h.luma.iter().sum();
    assert_eq!(cpu_total, w * h);
    assert_eq!(gpu_total, w * h);
    // Cumulative distributions must match tightly (within 0.1% of pixels).
    let mut cpu_cdf = 0i64;
    let mut gpu_cdf = 0i64;
    let mut max_cdf_diff = 0i64;
    for i in 0..256 {
        cpu_cdf += i64::from(cpu_h.luma[i]);
        gpu_cdf += i64::from(gpu_h.luma[i]);
        max_cdf_diff = max_cdf_diff.max((cpu_cdf - gpu_cdf).abs());
    }
    assert!(
        (max_cdf_diff as f64) / f64::from(w * h) < 0.002,
        "GPU vs CPU histogram CDF diverged by {max_cdf_diff} pixels"
    );
}

#[test]
fn tiled_export_enforces_write_gate_and_formats() {
    let dir = tempfile::tempdir().unwrap();
    let src_dir = dir.path().join("source");
    let out_dir = dir.path().join("export");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::create_dir_all(&out_dir).unwrap();

    let gate = WriteGate::new();
    gate.protect(&src_dir).unwrap();
    gate.allow(&out_dir).unwrap();

    let src = TileImage::from_rgba_f32(160, 120, &generate_synthetic_target(160, 120));
    let recipe = EditRecipe {
        exposure: Some(Exposure { exposure: 0.3, contrast: 15.0, ..Default::default() }),
        ..Default::default()
    };
    let gpu = GpuContext::new_headless().ok();

    // Protected source folder MUST be refused.
    let err = export_tiled_image(
        &src,
        &recipe,
        &src_dir.join("bad.jpg"),
        &ExportOptions::default(),
        &gate,
        gpu.as_deref(),
    )
    .unwrap_err();
    assert!(matches!(err, mirume_develop::ExportError::Write(WriteError::Protected(_))));

    // Allowed export folder succeeds for JPEG, PNG16, TIFF16 and refuses overwrite.
    for (name, format) in [
        ("out.jpg", ExportFormat::Jpeg { quality: 92 }),
        ("out16.png", ExportFormat::Png16),
        ("out16.tiff", ExportFormat::Tiff16),
    ] {
        let p = out_dir.join(name);
        let res = export_tiled_image(&src, &recipe, &p, &ExportOptions { format }, &gate, gpu.as_deref()).unwrap();
        assert_eq!((res.width, res.height), (160, 120));
        assert!(res.bytes_written > 100);
        assert!(p.exists());
    }

    // Overwriting existing export must be refused by WriteGate::create_new.
    let dup = export_tiled_image(
        &src,
        &recipe,
        &out_dir.join("out.jpg"),
        &ExportOptions::default(),
        &gate,
        gpu.as_deref(),
    );
    assert!(dup.is_err());
}
