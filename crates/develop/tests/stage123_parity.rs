//! Comprehensive Stage 1, 2A/2B, and 3 GPU/CPU `<= 1/255` parity & solver test suite
//! for `mirume-develop`.

use std::sync::Arc;

use mirume_develop::cpu::{DevelopContext, render_cpu_with_context};
use mirume_develop::gpu::f32_to_f16;
use mirume_develop::lut::{
    CubeLut, ExportLutOptions, FilmLutRegistry, LutAdapter, LutStack, MemoryLutResolver, bake_export_lut,
    bundled_film_luts, format_cube, write_export_lut,
};
use mirume_develop::optics::{
    DngOptics, GeometryMath, GuideLine, KeystoneSolver, apply_geometry_cpu, apply_optics_cpu,
    estimate_auto_straighten,
};
use mirume_develop::params::wb_multipliers;
use mirume_develop::pointwise::to_oklab;
use mirume_develop::solvers::{pick_white_balance, pick_white_balance_checked, solve_auto_light};
use mirume_develop::tiles::linear_to_srgb;
use mirume_develop::{
    AdaptiveTone, BaseCharacteristics, BaseToneCurve, BlackAndWhite, BurnEdge, BurnEdges, Clarity, ClarityMethod,
    ClarityMode, ColorAdjustment, ColorBalance, ColorBalanceZone, ColorBand, ColorEditor, ColorEditorRange,
    ColorFilter, CurvePoint, Curves, Dehaze, DevelopEngine, DevelopView, EditRecipe, Exposure, Geometry, GrainFull,
    GrainKind, HighDynamicRange, Keystone, LensCorrection, Levels, LevelsChannel, LutDomain, LutEntry, Moire,
    MomentsQuality, Monochrome, NoiseReduction, NormalizedPoint, NormalizedRect, PurpleFringe, Sharpening, SkinTone,
    TonalityProtection, ToningPreset, VignetteFull, generate_synthetic_target, render_cpu,
};
use mirume_fsio::write::{WriteError, WriteGate};
use mirume_gpu::GpuContext;
use mirume_raw::{DngFixVignetteRadial, DngWarpPlane, DngWarpRectilinear};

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
        .map(|p| {
            [
                f16_to_f32(f32_to_f16(p[0])),
                f16_to_f32(f32_to_f16(p[1])),
                f16_to_f32(f32_to_f16(p[2])),
                f16_to_f32(f32_to_f16(p[3])),
            ]
        })
        .collect()
}

fn max_srgb_diff_lsb(a: &[[f32; 4]], b: &[[f32; 4]]) -> (f32, f32) {
    assert_eq!(a.len(), b.len(), "buffer lengths differ");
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
    (max_lsb, (sum_lsb / (a.len() * 3).max(1) as f64) as f32)
}

#[allow(clippy::too_many_arguments)]
fn assert_gpu_cpu_parity(
    name: &str,
    gpu: &GpuContext,
    src: &[[f32; 4]],
    w: u32,
    h: u32,
    orientation: u16,
    recipe: &EditRecipe,
    dng: Option<&DngOptics>,
    lut_resolver: Option<Arc<dyn mirume_develop::lut::LutResolver>>,
    max_tol_lsb: f32,
) -> (Vec<[f32; 4]>, u32, u32) {
    let ctx = DevelopContext { orientation, dng, lut_resolver: lut_resolver.as_deref(), ..Default::default() };
    let (cpu_out, cw, ch) = render_cpu_with_context(src, w, h, recipe, MomentsQuality::Full, ctx);

    let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    engine.load_rgba_f32(w, h, src, orientation);
    if let Some(d) = dng {
        engine.set_dng_opcodes(d.warp.clone(), d.vignette.clone());
    }
    if let Some(res) = lut_resolver {
        engine.set_lut_resolver(Some(res));
    }
    let (gpu_tiles, _) = engine.export_tiled(recipe).expect("gpu export_tiled");
    assert_eq!((gpu_tiles.width(), gpu_tiles.height()), (cw, ch), "{name}: output dimensions mismatch");
    let gpu_out = gpu_tiles.to_rgba_f32();
    let (max_lsb, mean_lsb) = max_srgb_diff_lsb(&cpu_out, &gpu_out);
    assert!(
        max_lsb <= max_tol_lsb,
        "{name}: GPU/CPU max diff {max_lsb:.4} LSB exceeds {max_tol_lsb} (mean {mean_lsb:.5} LSB)"
    );
    (cpu_out, cw, ch)
}

/// Builds a deterministic synthetic 3D LUT with a warm cinematic colour shift for testing.
fn make_synthetic_lut(dim: usize, title: &str, warm_shift: f32) -> Arc<CubeLut> {
    let mut data = Vec::with_capacity(dim * dim * dim);
    let denom = (dim - 1) as f32;
    for b in 0..dim {
        for g in 0..dim {
            for r in 0..dim {
                let rf = r as f32 / denom;
                let gf = g as f32 / denom;
                let bf = b as f32 / denom;
                let out_r = (rf + warm_shift * rf * (1.0 - rf)).clamp(0.0, 1.0);
                let out_g = (gf + 0.3 * warm_shift * gf * (1.0 - gf)).clamp(0.0, 1.0);
                let out_b = (bf - warm_shift * 0.8 * bf * (1.0 - bf)).clamp(0.0, 1.0);
                data.push([out_r, out_g, out_b, 1.0]);
            }
        }
    }
    let tmp = CubeLut {
        dimension: dim,
        data,
        domain_min: [0.0, 0.0, 0.0],
        domain_max: [1.0, 1.0, 1.0],
        digest: String::new(),
        title: title.to_owned(),
        comments: Vec::new(),
    };
    let text = format_cube(&tmp, &ExportLutOptions { size: dim, title: Some(title.to_owned()), ..Default::default() });
    Arc::new(CubeLut::parse_bytes(text.as_bytes(), title).expect("parse synthetic cube"))
}

// ---- 1. Stage 3 Pointwise GPU/CPU Parity (Base, ColorBalance, ColorEditor, SkinTone, B&W, Toning, Protection, Finish) ---

#[test]
fn stage3_pointwise_tools_gpu_cpu_parity() {
    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping: {e}");
            return;
        }
    };
    let (w, h) = (160u32, 128u32);
    let src = quantize_f16(&generate_synthetic_target(w, h));

    // BaseCharacteristics: Auto SDR vs Auto HDR vs Linear + RAW highlight desaturation.
    let r_auto_sdr = EditRecipe {
        base: Some(BaseCharacteristics {
            tone_curve: BaseToneCurve::Auto,
            highlight_recovery: true,
            high_dynamic_range: false,
            ..Default::default()
        }),
        high_dynamic_range: Some(HighDynamicRange { highlights: 70.0, ..Default::default() }),
        ..Default::default()
    };
    let (sdr_out, _, _) = assert_gpu_cpu_parity("base_auto_sdr", &gpu, &src, w, h, 1, &r_auto_sdr, None, None, 1.0);
    let sdr_max = sdr_out.iter().map(|p| p[0].max(p[1]).max(p[2])).fold(0.0f32, f32::max);
    assert!(sdr_max <= 1.02, "Auto SDR should roll off highlights near 1.0, got {sdr_max}");

    let r_auto_hdr = EditRecipe {
        base: Some(BaseCharacteristics {
            tone_curve: BaseToneCurve::Auto,
            highlight_recovery: true,
            high_dynamic_range: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let (hdr_out, _, _) = assert_gpu_cpu_parity("base_auto_hdr", &gpu, &src, w, h, 1, &r_auto_hdr, None, None, 1.0);
    let hdr_max = hdr_out.iter().map(|p| p[0].max(p[1]).max(p[2])).fold(0.0f32, f32::max);
    assert!(hdr_max > 1.5, "Auto HDR must preserve extended headroom above 1.0, got {hdr_max}");

    let r_linear = EditRecipe {
        base: Some(BaseCharacteristics { tone_curve: BaseToneCurve::Linear, highlight_recovery: false, ..Default::default() }),
        ..Default::default()
    };
    assert_gpu_cpu_parity("base_linear", &gpu, &src, w, h, 1, &r_linear, None, None, 1.0);

    // 4-Wheel ColorBalance
    let r_cb = EditRecipe {
        color_balance: Some(ColorBalance {
            master: ColorBalanceZone::new(40.0, 25.0, 10.0, 5.0),
            shadows: ColorBalanceZone::new(225.0, 45.0, -10.0, -12.0),
            midtones: ColorBalanceZone::new(75.0, 30.0, 15.0, 8.0),
            highlights: ColorBalanceZone::new(50.0, 40.0, 5.0, 10.0),
        }),
        ..Default::default()
    };
    assert_gpu_cpu_parity("color_balance_4wheels", &gpu, &src, w, h, 1, &r_cb, None, None, 1.0);

    // ColorEditor: all 8 Basic bands + custom ColorEditorRange + SkinTone uniformity
    let mut ce = ColorEditor::default();
    ce.set_band(ColorBand::Red, ColorAdjustment::new(15.0, 30.0, -10.0));
    ce.set_band(ColorBand::Orange, ColorAdjustment::new(-10.0, 20.0, 12.0));
    ce.set_band(ColorBand::Yellow, ColorAdjustment::new(12.0, -25.0, 8.0));
    ce.set_band(ColorBand::Green, ColorAdjustment::new(-18.0, 35.0, -5.0));
    ce.set_band(ColorBand::Cyan, ColorAdjustment::new(20.0, 15.0, 10.0));
    ce.set_band(ColorBand::Blue, ColorAdjustment::new(-15.0, 40.0, -15.0));
    ce.set_band(ColorBand::Purple, ColorAdjustment::new(10.0, -20.0, 5.0));
    ce.set_band(ColorBand::Magenta, ColorAdjustment::new(-12.0, 25.0, -8.0));
    ce.ranges.push(ColorEditorRange::new(155.0, 45.0, 30.0, ColorAdjustment::new(22.0, -35.0, 14.0)));
    ce.skin_tone = Some(SkinTone {
        range: ColorEditorRange::new(52.0, 42.0, 25.0, ColorAdjustment::new(5.0, -10.0, 6.0)),
        uniformity_hue: 70.0,
        uniformity_saturation: 60.0,
        uniformity_lightness: 50.0,
        target_chroma: 0.08,
        target_lightness: 0.70,
    });
    let r_ce = EditRecipe { color_editor: Some(ce), ..Default::default() };
    assert_gpu_cpu_parity("color_editor_8bands_range_skintone", &gpu, &src, w, h, 1, &r_ce, None, None, 1.0);

    // BlackAndWhite + ColorFilter + Split Toning
    let mut bw = ColorFilter::Red.applied(BlackAndWhite::default(), 75.0);
    bw.highlight_hue = 55.0;
    bw.highlight_saturation = 40.0;
    bw.shadow_hue = 235.0;
    bw.shadow_saturation = 35.0;
    let r_bw = EditRecipe { black_and_white: Some(bw), ..Default::default() };
    assert_gpu_cpu_parity("bw_color_filter_split_tone", &gpu, &src, w, h, 1, &r_bw, None, None, 1.0);

    // All 8 Darkroom ToningPresets
    for preset in ToningPreset::ALL {
        let r_tone = EditRecipe {
            black_and_white: Some(BlackAndWhite { enabled: true, ..Default::default() }),
            monochrome: Some(Monochrome { toning: preset.toning(), ..Default::default() }),
            ..Default::default()
        };
        assert_gpu_cpu_parity(&format!("toning_{preset:?}"), &gpu, &src, w, h, 1, &r_tone, None, None, 1.0);
    }

    // TonalityProtection (compresses HDR highlights > 1.0 and recovers crushed levels black)
    let mut r_prot = EditRecipe {
        levels: Some(Levels::from_channels(
            LevelsChannel { input_black: 0.12, input_white: 0.88, midtone: 1.0, output_black: 0.0, output_white: 1.0 },
            LevelsChannel::default(),
            LevelsChannel::default(),
            LevelsChannel::default(),
        )),
        protection: Some(TonalityProtection::new(70.0, 80.0)),
        ..Default::default()
    };
    r_prot.set_curves(Some(Curves {
        rgb: vec![CurvePoint::new(0.0, 0.0), CurvePoint::new(0.5, 0.55), CurvePoint::new(1.0, 1.0)],
        ..Default::default()
    }));
    let (prot_out, _, _) = assert_gpu_cpu_parity("tonality_protection", &gpu, &src, w, h, 1, &r_prot, None, None, 1.0);
    let prot_max = prot_out.iter().map(|p| p[0].max(p[1]).max(p[2])).fold(0.0f32, f32::max);
    assert!(prot_max < 2.5, "TonalityProtection should compress 3.5 HDR peak, got {prot_max}");

    // Finish Pass: VignetteFull (roundness + off-center) + BurnEdges + all 4 GrainKind styles
    for kind in [GrainKind::Fine, GrainKind::Soft, GrainKind::Harsh, GrainKind::Film] {
        let mut r_fin = EditRecipe {
            burn_edges: Some(BurnEdges {
                left: BurnEdge::new(50.0, 35.0, 60.0),
                right: BurnEdge::new(40.0, 30.0, 50.0),
                top: BurnEdge::new(60.0, 40.0, 70.0),
                bottom: BurnEdge::new(45.0, 25.0, 40.0),
            }),
            ..Default::default()
        };
        r_fin.set_vignette_full(Some(VignetteFull {
            amount: -65.0,
            midpoint: 42.0,
            roundness: 60.0,
            feather: 55.0,
            center_x: 15.0,
            center_y: -12.0,
        }));
        r_fin.set_grain_full(Some(GrainFull {
            kind,
            amount: 55.0,
            granularity: 45.0,
            hardness: 35.0,
            seed: 1234,
        }));
        assert_gpu_cpu_parity(&format!("finish_{kind:?}"), &gpu, &src, w, h, 1, &r_fin, None, None, 1.0);
    }
}

// ---- 2. Stage 2A/2B Spatial Passes GPU/CPU Parity -------------------------------

#[test]
fn stage2_spatial_tools_gpu_cpu_parity() {
    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping: {e}");
            return;
        }
    };
    let (w, h) = (160u32, 128u32);
    let src = quantize_f16(&generate_synthetic_target(w, h));

    // ClarityMethod: Natural, Punch, Neutral + fine structure
    let mut method_outputs = Vec::new();
    for method in [ClarityMethod::Natural, ClarityMethod::Punch, ClarityMethod::Neutral] {
        let r = EditRecipe {
            clarity: Some(Clarity {
                method,
                amount: 75.0,
                structure: 40.0,
                radius: 48.0,
                mode: ClarityMode::LocalLaplacian,
                ..Default::default()
            }),
            ..Default::default()
        };
        let (out, _, _) = assert_gpu_cpu_parity(&format!("clarity_{method:?}"), &gpu, &src, w, h, 1, &r, None, None, 1.0);
        method_outputs.push(out);
    }
    // Verify the three methods are meaningfully distinct on saturated/textured regions.
    let (diff_np, _) = max_srgb_diff_lsb(&method_outputs[0], &method_outputs[1]);
    let (diff_nn, _) = max_srgb_diff_lsb(&method_outputs[0], &method_outputs[2]);
    assert!(diff_np > 2.0, "ClarityMethod::Punch must differ from Natural, diff={diff_np}");
    assert!(diff_nn > 1.0, "ClarityMethod::Neutral must differ from Natural, diff={diff_nn}");

    // Dehaze positive (dark-channel + top-0.1% airlight + self-guided transmission) and negative
    for amt in [65.0, -45.0] {
        let r = EditRecipe { dehaze: Some(Dehaze { amount: amt }), ..Default::default() };
        assert_gpu_cpu_parity(&format!("dehaze_{amt}"), &gpu, &src, w, h, 1, &r, None, None, 1.0);
    }

    // AdaptiveTone (4-blur Silver-Efex 9-knot dynamic curves)
    let r_at = EditRecipe {
        adaptive_tone: Some(AdaptiveTone {
            dynamic_brightness: 45.0,
            amplify_whites: 35.0,
            amplify_blacks: 30.0,
            soft_contrast: 40.0,
        }),
        ..Default::default()
    };
    assert_gpu_cpu_parity("adaptive_tone", &gpu, &src, w, h, 1, &r_at, None, None, 1.5);

    // Monochrome Spatial Engine (7-step paired-tap à-trous + tonal zones + FineStructure)
    let r_mono = EditRecipe {
        black_and_white: Some(BlackAndWhite { enabled: true, ..Default::default() }),
        monochrome: Some(Monochrome {
            structure: 40.0,
            structure_shadows: 25.0,
            structure_midtones: 30.0,
            structure_highlights: -20.0,
            fine_structure: 45.0,
            toning: ToningPreset::Selenium.toning(),
        }),
        ..Default::default()
    };
    assert_gpu_cpu_parity("monochrome_spatial_7step", &gpu, &src, w, h, 1, &r_mono, None, None, 1.5);

    // Sharpening (USM with tanh halo suppression)
    let r_sharp = EditRecipe {
        sharpening: Some(Sharpening { amount: 140.0, radius: 1.6, threshold: 2.0, halo_suppression: 65.0 }),
        ..Default::default()
    };
    assert_gpu_cpu_parity("sharpening_usm_tanh", &gpu, &src, w, h, 1, &r_sharp, None, None, 1.0);

    // Structure (fine detail against a 3 px blur, midtone-weighted), both ways and with sharpening after it.
    for (name, structure, sharpening) in [
        ("structure_plus", 100.0, None),
        ("structure_minus", -60.0, None),
        ("structure_then_sharpening", 70.0, r_sharp.sharpening),
    ] {
        let r_structure =
            EditRecipe { clarity: Some(Clarity { structure, ..Default::default() }), sharpening, ..Default::default() };
        assert_gpu_cpu_parity(name, &gpu, &src, w, h, 1, &r_structure, None, None, 1.0);
    }

    // NoiseReduction (Anscombe 3-level wavelet Luma + OKLab Chroma + detail)
    let mut noisy = src.clone();
    for (i, p) in noisy.iter_mut().enumerate() {
        let n = (((i * 2654435761) ^ (i >> 3)) & 0xff) as f32 / 255.0 - 0.5;
        p[0] = (p[0] + n * 0.08).max(0.0);
        p[1] = (p[1] - n * 0.05).max(0.0);
        p[2] = (p[2] + n * 0.09).max(0.0);
    }
    let noisy = quantize_f16(&noisy);
    let r_nr = EditRecipe {
        noise_reduction: Some(NoiseReduction { luminance: Some(65.0), color: Some(70.0), detail: Some(40.0) }),
        ..Default::default()
    };
    assert_gpu_cpu_parity("noise_reduction_anscombe_chroma", &gpu, &noisy, w, h, 1, &r_nr, None, None, 1.5);

    // Moire (multi-scale OKLab chroma high-frequency attenuation)
    let r_moire = EditRecipe { moire: Some(Moire { amount: Some(80.0) }), ..Default::default() };
    assert_gpu_cpu_parity("moire_oklab", &gpu, &noisy, w, h, 1, &r_moire, None, None, 1.5);

    // PurpleFringe (saturated violet/magenta fringe along high-contrast edge)
    let mut fringe_img = vec![[0.05f32, 0.05, 0.05, 1.0]; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) as usize;
            if x > w / 2 + 2 {
                fringe_img[idx] = [0.95, 0.95, 0.95, 1.0];
            } else if x >= w / 2 - 2 {
                // High-contrast purple/magenta fringe right at the edge!
                fringe_img[idx] = [0.65, 0.05, 0.80, 1.0];
            }
        }
    }
    let fringe_img = quantize_f16(&fringe_img);
    let r_pf = EditRecipe { purple_fringe: Some(PurpleFringe { amount: 90.0 }), ..Default::default() };
    let (pf_out, _, _) = assert_gpu_cpu_parity("purple_fringe", &gpu, &fringe_img, w, h, 1, &r_pf, None, None, 1.0);
    // Verify fringe pixel chroma dropped significantly.
    let before_lab = to_oklab([fringe_img[(h / 2 * w + w / 2) as usize][0], fringe_img[(h / 2 * w + w / 2) as usize][1], fringe_img[(h / 2 * w + w / 2) as usize][2]]);
    let after_lab = to_oklab([pf_out[(h / 2 * w + w / 2) as usize][0], pf_out[(h / 2 * w + w / 2) as usize][1], pf_out[(h / 2 * w + w / 2) as usize][2]]);
    let c_before = before_lab[1].hypot(before_lab[2]);
    let c_after = after_lab[1].hypot(after_lab[2]);
    assert!(c_after < c_before * 0.5, "PurpleFringe should desaturate violet edge fringe: {c_before:.3} -> {c_after:.3}");
}

// ---- 3. 4-Slot Tetrahedral 3D LutStack, LOG Domains, Bundled spektrafilm, ExportLUT ---

/// A picture big and noisy enough for the denoiser to measure its noise: the
/// GPU measures in a pass of its own and reads the result back, the CPU in a
/// loop, and both must come to the same thresholds.
#[test]
fn luminance_noise_reduction_measures_the_noise_on_gpu_and_cpu_alike() {
    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping: {e}");
            return;
        }
    };
    let (w, h) = (512u32, 384u32);
    // Six brightness steps, photon noise (variance 4e-4 · y) on each.
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut uniform = || {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((state >> 40) as f32 + 0.5) / (1u64 << 24) as f32
    };
    let mut src = Vec::with_capacity((w * h) as usize);
    for _y in 0..h {
        for x in 0..w {
            let level = 0.02 * 2f32.powi((x * 6 / w) as i32);
            // Sum of four uniforms: close enough to a bell, variance 1/3.
            let g = (uniform() + uniform() + uniform() + uniform() - 2.0) * 3f32.sqrt();
            let v = (level + (4e-4 * level).sqrt() * g).max(0.0);
            src.push([v, v * 0.9, v * 0.8, 1.0]);
        }
    }
    let src = quantize_f16(&src);
    let fine = |img: &[[f32; 4]]| -> f32 {
        // Mean absolute difference between horizontal neighbours inside one brightness step.
        let mut sum = 0.0f32;
        let mut n = 0u32;
        for y in 0..h {
            for x in 8..(w / 6 - 8) {
                let i = (y * w + x) as usize;
                sum += (img[i][1] - img[i + 1][1]).abs();
                n += 1;
            }
        }
        sum / n as f32
    };
    let r = EditRecipe {
        noise_reduction: Some(NoiseReduction { luminance: Some(60.0), ..Default::default() }),
        ..Default::default()
    };
    let (out, _, _) = assert_gpu_cpu_parity("nr_measured", &gpu, &src, w, h, 1, &r, None, None, 1.0);
    let (before, after) = (fine(&src), fine(&out));
    assert!(after < before * 0.6, "the measured thresholds must take the noise down: {before} -> {after}");
}

#[test]
fn a_monochrome_sensors_raw_gets_no_default_noise_reduction_on_gpu_and_cpu() {
    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping: {e}");
            return;
        }
    };
    let (w, h) = (512u32, 384u32);
    // Six grey brightness steps with photon noise, as a monochrome sensor delivers them.
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    let mut uniform = || {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((state >> 40) as f32 + 0.5) / (1u64 << 24) as f32
    };
    let mut src = Vec::with_capacity((w * h) as usize);
    for _y in 0..h {
        for x in 0..w {
            let level = 0.02 * 2f32.powi((x * 6 / w) as i32);
            let g = (uniform() + uniform() + uniform() + uniform() - 2.0) * 3f32.sqrt();
            let v = (level + (4e-4 * level).sqrt() * g).max(0.0);
            src.push([v, v, v, 1.0]);
        }
    }
    let src = quantize_f16(&src);
    let plain = EditRecipe::default();
    let off = EditRecipe {
        noise_reduction: Some(NoiseReduction { luminance: Some(0.0), color: Some(0.0), ..Default::default() }),
        ..Default::default()
    };
    let set = EditRecipe {
        noise_reduction: Some(NoiseReduction { luminance: Some(60.0), ..Default::default() }),
        ..Default::default()
    };
    let ctx_raw = DevelopContext { is_raw: true, ..Default::default() };
    let ctx_mono = DevelopContext { is_raw: true, monochrome_sensor: true, ..Default::default() };

    // CPU: an untouched recipe on a monochrome sensor's RAW is the picture with noise
    // reduction switched off, not the one a colour RAW's defaults give.
    let (cpu_mono, _, _) = render_cpu_with_context(&src, w, h, &plain, MomentsQuality::Full, ctx_mono);
    let (cpu_off, _, _) = render_cpu_with_context(&src, w, h, &off, MomentsQuality::Full, ctx_raw);
    let (cpu_raw, _, _) = render_cpu_with_context(&src, w, h, &plain, MomentsQuality::Full, ctx_raw);
    assert_eq!(max_srgb_diff_lsb(&cpu_mono, &cpu_off).0, 0.0, "monochrome default must equal noise reduction off");
    assert!(max_srgb_diff_lsb(&cpu_mono, &cpu_raw).0 > 1.0, "a colour RAW's defaults must still denoise");
    // What the recipe sets still runs.
    let (cpu_mono_set, _, _) = render_cpu_with_context(&src, w, h, &set, MomentsQuality::Full, ctx_mono);
    assert!(max_srgb_diff_lsb(&cpu_mono_set, &cpu_mono).0 > 1.0, "an explicit amount must denoise");

    // GPU: the same, and switching the flag drops what was cached under the other setting.
    let mut eng = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    eng.set_is_raw(true);
    eng.set_monochrome_sensor(true);
    eng.load_rgba_f32(w, h, &src, 1);
    let gpu_mono = eng.export_tiled(&plain).expect("gpu mono").0.to_rgba_f32();
    let (lsb, _) = max_srgb_diff_lsb(&cpu_mono, &gpu_mono);
    assert!(lsb <= 1.0, "monochrome default GPU/CPU diff {lsb} > 1 LSB");
    let gpu_mono_set = eng.export_tiled(&set).expect("gpu mono set").0.to_rgba_f32();
    let (lsb, _) = max_srgb_diff_lsb(&cpu_mono_set, &gpu_mono_set);
    assert!(lsb <= 1.0, "monochrome explicit amount GPU/CPU diff {lsb} > 1 LSB");
    eng.set_monochrome_sensor(false);
    let gpu_raw = eng.export_tiled(&plain).expect("gpu raw").0.to_rgba_f32();
    let (lsb, _) = max_srgb_diff_lsb(&cpu_raw, &gpu_raw);
    assert!(lsb <= 1.0, "colour RAW default GPU/CPU diff {lsb} > 1 LSB");
    assert!(max_srgb_diff_lsb(&gpu_mono, &gpu_raw).0 > 1.0, "the flag must change the GPU render");
    eng.set_monochrome_sensor(true);
    let gpu_mono_again = eng.export_tiled(&plain).expect("gpu mono again").0.to_rgba_f32();
    assert_eq!(max_srgb_diff_lsb(&gpu_mono, &gpu_mono_again).0, 0.0, "and switching back must give the first render");
}

#[test]
fn colour_noise_reduction_measures_the_noise_on_gpu_and_cpu_alike() {
    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping: {e}");
            return;
        }
    };
    let (w, h) = (512u32, 384u32);
    // Six brightness steps of a warm colour, each channel with its own photon noise.
    let mut state = 0xD1B5_4A32_D192_ED03u64;
    let mut uniform = || {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((state >> 40) as f32 + 0.5) / (1u64 << 24) as f32
    };
    let mut src = Vec::with_capacity((w * h) as usize);
    for _y in 0..h {
        for x in 0..w {
            let level = 0.02 * 2f32.powi((x * 6 / w) as i32);
            let mut ch = |v: f32| {
                let g = (uniform() + uniform() + uniform() + uniform() - 2.0) * 3f32.sqrt();
                (v + (6e-4 * v).sqrt() * g).max(0.0)
            };
            src.push([ch(level), ch(level * 0.8), ch(level * 0.6), 1.0]);
        }
    }
    let src = quantize_f16(&src);
    let colour = |img: &[[f32; 4]]| -> f32 {
        // Mean absolute difference of R − G between horizontal neighbours inside one brightness step.
        let mut sum = 0.0f32;
        let mut n = 0u32;
        for y in 0..h {
            for x in 8..(w / 6 - 8) {
                let i = (y * w + x) as usize;
                sum += ((img[i][0] - img[i][1]) - (img[i + 1][0] - img[i + 1][1])).abs();
                n += 1;
            }
        }
        sum / n as f32
    };
    for (name, luminance) in [("cnr_measured", 0.0), ("cnr_after_luma", 40.0)] {
        let r = EditRecipe {
            noise_reduction: Some(NoiseReduction { luminance: Some(luminance), color: Some(60.0), ..Default::default() }),
            ..Default::default()
        };
        let (out, _, _) = assert_gpu_cpu_parity(name, &gpu, &src, w, h, 1, &r, None, None, 1.0);
        let (before, after) = (colour(&src), colour(&out));
        assert!(after < before * 0.4, "{name}: the measured thresholds must take the colour noise down: {before} -> {after}");
    }
}

/// Deep shadows at an extreme ISO, cut off at black as a decoded file is: the
/// luminance pass lifts the black pixels, keeps every channel at or above black
/// when no colour pass follows, and the colour pass fades the cut's violet,
/// all alike on GPU and CPU.
#[test]
fn black_shadows_are_denoised_on_gpu_and_cpu_alike() {
    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping: {e}");
            return;
        }
    };
    let (w, h) = (512u32, 384u32);
    let mut state = 0x5851_F42D_4C95_7F2Du64;
    let mut uniform = || {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((state >> 40) as f32 + 0.5) / (1u64 << 24) as f32
    };
    let mut src = Vec::with_capacity((w * h) as usize);
    for _y in 0..h {
        for x in 0..w {
            // Six steps from almost black up, shared luminance noise and red and blue noisier.
            let level = 0.002 * 2f32.powi((x * 6 / w) as i32);
            let mut g = || (uniform() + uniform() + uniform() + uniform() - 2.0) * 3f32.sqrt();
            let y = 0.012 * g();
            let (nr, nb) = (g(), g());
            src.push([(level + y + 0.02 * nr).max(0.0), (level + y - 0.004 * (nr + nb)).max(0.0), (level + y + 0.022 * nb).max(0.0), 1.0]);
        }
    }
    let src = quantize_f16(&src);
    let black = |img: &[[f32; 4]]| img.iter().filter(|p| p[0].max(p[1]).max(p[2]) <= 0.0).count() as f32 / img.len() as f32;
    for (name, l, c, d) in [("nr_black_luma_only", 55.0, 0.0, 50.0), ("nr_black_luma_colour", 55.0, 65.0, 25.0), ("nr_black_default", 30.0, 50.0, 50.0)] {
        let r = EditRecipe {
            noise_reduction: Some(NoiseReduction { luminance: Some(l), color: Some(c), detail: Some(d) }),
            ..Default::default()
        };
        let (out, _, _) = assert_gpu_cpu_parity(name, &gpu, &src, w, h, 1, &r, None, None, 1.0);
        assert!(black(&src) > 0.04, "the input must have black pixels: {}", black(&src));
        assert!(black(&out) < 0.01 * black(&src) + 0.002, "{name}: black pixels {} -> {}", black(&src), black(&out));
    }
}

#[test]
fn lut_stack_all_domains_bundled_spektrafilm_and_export_lut() {
    // 1. Bundled spektrafilm manifest + all 20 .cube files load cleanly.
    let reg = bundled_film_luts().expect("bundled spektrafilm FilmLuts registry must load");
    assert_eq!(reg.entries().len(), 20, "expected 20 bundled spektrafilm LUTs");
    assert!(reg.attribution().source.contains("spektrafilm"));
    let first_meta = &reg.entries()[0];
    let first_cube = reg.load_cube(&first_meta.digest).expect("load bundled .cube");
    assert_eq!(first_cube.dimension, 33);
    assert_eq!(first_cube.digest, first_meta.digest);

    // Also verify FilmLutRegistry::load_from_dir directly.
    let reg2 = FilmLutRegistry::load_from_dir(reg.dir()).expect("load_from_dir");
    assert_eq!(reg2.entries().len(), 20);

    // 2. LUTAdapter round-trip across all 9 LutDomains.
    let all_domains = [
        LutDomain::DisplaySrgb,
        LutDomain::AppleLog,
        LutDomain::SonySLog3,
        LutDomain::SonySLog2,
        LutDomain::PanasonicVLog,
        LutDomain::CanonCLog3,
        LutDomain::NikonNLog,
        LutDomain::FujiFLog2,
        LutDomain::DjiDLogM,
    ];
    for domain in all_domains {
        let lin = [0.18f32, 0.22, 0.14];
        let enc = LutAdapter::encode_from_linear(lin, domain);
        let dec = LutAdapter::decode_to_linear([f64::from(enc[0]), f64::from(enc[1]), f64::from(enc[2])], domain);
        for c in 0..3 {
            assert!(
                (lin[c] - dec[c]).abs() < 1e-3,
                "LutAdapter encode/decode round-trip failed for {domain:?} ch {c}: {} vs {}",
                lin[c],
                dec[c]
            );
        }
    }

    // 3. 4-Slot chained Tetrahedral LutStack GPU vs CPU parity (including disabled slot + LOG domains + bundled spektrafilm).
    if let Ok(gpu) = GpuContext::new_headless() {
        let (w, h) = (128u32, 96u32);
        let src = quantize_f16(&generate_synthetic_target(w, h));
        let lut_a = make_synthetic_lut(17, "WarmA", 0.18);
        let lut_b = make_synthetic_lut(17, "CoolB", -0.15);
        let lut_c = make_synthetic_lut(17, "LogS3", 0.12);
        let mut mem = MemoryLutResolver::new();
        mem.insert(Arc::clone(&lut_a));
        mem.insert(Arc::clone(&lut_b));
        mem.insert(Arc::clone(&lut_c));
        let resolver: Arc<dyn mirume_develop::lut::LutResolver> = Arc::new(mem);

        let r_luts = EditRecipe {
            luts: Some(vec![
                LutEntry {
                    digest: first_meta.digest.clone(), // Resolved via bundled spektrafilm fallback!
                    name: first_meta.name.clone(),
                    input_domain: LutDomain::DisplaySrgb,
                    intensity: 75.0,
                    is_enabled: true,
                },
                LutEntry {
                    digest: lut_a.digest.clone(),
                    name: "Disabled".into(),
                    input_domain: LutDomain::DisplaySrgb,
                    intensity: 100.0,
                    is_enabled: false, // Must be skipped!
                },
                LutEntry {
                    digest: lut_c.digest.clone(),
                    name: "SonySLog3".into(),
                    input_domain: LutDomain::SonySLog3,
                    intensity: 60.0,
                    is_enabled: true,
                },
                LutEntry {
                    digest: lut_b.digest.clone(),
                    name: "AppleLog".into(),
                    input_domain: LutDomain::AppleLog,
                    intensity: 50.0,
                    is_enabled: true,
                },
            ]),
            ..Default::default()
        };
        assert_gpu_cpu_parity("lut_stack_4slots_log_and_spektrafilm", &gpu, &src, w, h, 1, &r_luts, None, Some(resolver), 1.0);
    }

    // 4. ExportLUT: bake recipe -> format .cube (#LUMIXPHOTOSTYLE) -> parse -> re-apply round-trip + WriteGate!
    let mut grade = EditRecipe {
        exposure: Some(Exposure { exposure: 0.25, contrast: 20.0, brightness: 0.0, saturation: 15.0 }),
        color_balance: Some(ColorBalance {
            shadows: ColorBalanceZone::new(220.0, 30.0, 0.0, 0.0),
            highlights: ColorBalanceZone::new(45.0, 25.0, 0.0, 0.0),
            ..Default::default()
        }),
        vignette: Some(mirume_develop::Vignette { amount: -30.0, ..Default::default() }), // must be excluded!
        ..Default::default()
    };
    grade.set_curves(Some(Curves {
        rgb: vec![CurvePoint::new(0.0, 0.0), CurvePoint::new(0.25, 0.20), CurvePoint::new(0.75, 0.80), CurvePoint::new(1.0, 1.0)],
        ..Default::default()
    }));

    let opts = ExportLutOptions {
        size: 33,
        title: Some("Mirume Test Look".into()),
        lumix_realtime_lut: true,
        domain: LutDomain::DisplaySrgb,
        comments: vec!["Exported by mirume-develop".into()],
    };
    let (baked, excluded) = bake_export_lut(&grade, &opts, None).expect("bake_export_lut");
    assert!(excluded.iter().any(|s| s == "vignette"), "non-pointwise vignette must be listed as excluded");
    let cube_text = format_cube(&baked, &opts);
    assert!(cube_text.starts_with("#LUMIXPHOTOSTYLE\n"), "Lumix header must be line 1");
    assert!(cube_text.contains("TITLE \"Mirume Test Look\"\n"));
    assert!(cube_text.contains("LUT_3D_SIZE 33\n"));

    let parsed = Arc::new(CubeLut::parse_bytes(cube_text.as_bytes(), "test").expect("parse exported .cube"));
    assert_eq!(parsed.dimension, 33);
    assert!(parsed.comments.iter().any(|c| c == "LUMIXPHOTOSTYLE"));

    // Verify Lumix size > 33 is rejected.
    let bad_lumix = ExportLutOptions { size: 65, lumix_realtime_lut: true, ..Default::default() };
    assert!(bake_export_lut(&grade, &bad_lumix, None).is_err());

    // Round-trip accuracy: applying the baked LUT matches rendering the pointwise recipe!
    let mut r_pure = grade.clone();
    r_pure.vignette = None;
    let test_px = vec![
        [0.08f32, 0.12, 0.16, 1.0],
        [0.18, 0.18, 0.18, 1.0],
        [0.45, 0.25, 0.15, 1.0],
        [0.20, 0.50, 0.30, 1.0],
    ];
    let direct = render_cpu(&test_px, 4, 1, &r_pure, MomentsQuality::Full);
    let mut mem = MemoryLutResolver::new();
    mem.insert(Arc::clone(&parsed));
    let stack = LutStack::resolve(&[LutEntry::new(parsed.digest.clone(), "Baked")], Some(&mem));
    for (i, &px) in test_px.iter().enumerate() {
        let via_lut = stack.apply_pixel([px[0], px[1], px[2]]);
        for c in 0..3 {
            let d = (linear_to_srgb(direct[i][c].clamp(0.0, 1.0)) - linear_to_srgb(via_lut[c].clamp(0.0, 1.0))).abs() * 255.0;
            assert!(d < 2.0, "ExportLUT round-trip mismatch at px {i} ch {c}: {d:.3} LSB");
        }
    }

    // WriteGate enforcement for ExportLUT writer.
    let dir = tempfile::tempdir().unwrap();
    let prot_dir = dir.path().join("protected");
    let out_dir = dir.path().join("out");
    std::fs::create_dir_all(&prot_dir).unwrap();
    std::fs::create_dir_all(&out_dir).unwrap();
    let gate = WriteGate::new();
    gate.protect(&prot_dir).unwrap();
    gate.allow(&out_dir).unwrap();

    let err = write_export_lut(&prot_dir.join("bad.cube"), &grade, &opts, None, &gate).unwrap_err();
    assert!(matches!(err, mirume_develop::lut::LutExportError::Write(WriteError::Protected(_))));
    let (bytes, _) = write_export_lut(&out_dir.join("look.cube"), &grade, &opts, None, &gate).unwrap();
    assert!(bytes > 1000);
    assert!(out_dir.join("look.cube").is_file());
}

// ---- 4. Stage 1 Optics, Geometry, Keystone, DNG Opcodes, EXIF 6 & 8, AutoStraighten ---

#[test]
fn stage1_optics_geometry_keystone_dng_and_exif_parity() {
    // GeometryMath & Homography unit checks
    let k = Keystone { vertical: 45.0, horizontal: -30.0, aspect: 100.0 };
    let h = GeometryMath::keystone_unmap_homography(&k);
    let h_inv = h.inverse();
    let (fx, fy) = h.apply(0.35, 0.65);
    let (bx, by) = h_inv.apply(fx, fy);
    assert!((bx - 0.35).abs() < 1e-9 && (by - 0.65).abs() < 1e-9);

    // Forward/inverse point transform round-trip across orientation 6 + flips + turns + keystone + angle + crop.
    let geom = Geometry {
        quarter_turns: 1,
        flip_horizontal: true,
        flip_vertical: false,
        angle: 7.5,
        crop: Some(NormalizedRect::new(0.12, 0.14, 0.72, 0.70)),
    };
    let p_in = NormalizedPoint::new(0.42, 0.58);
    let p_out = GeometryMath::source_to_output(p_in, 6, Some(&geom), Some(&k), (400.0, 300.0));
    let p_back = GeometryMath::output_to_source(p_out, 6, Some(&geom), Some(&k), (400.0, 300.0));
    assert!((p_back.x - p_in.x).abs() < 1e-6 && (p_back.y - p_in.y).abs() < 1e-6);

    // KeystoneSolver guide lines + 256-sample inscribed_crop_rect + stable_roi.
    let guides = [
        GuideLine::new(NormalizedPoint::new(0.25, 0.15), NormalizedPoint::new(0.18, 0.85)),
        GuideLine::new(NormalizedPoint::new(0.75, 0.15), NormalizedPoint::new(0.82, 0.85)),
    ];
    let sol = KeystoneSolver::solve(&guides, (1000.0, 800.0), 100.0).expect("keystone solve");
    assert!(sol.keystone.vertical > 10.0, "converging verticals should produce positive vertical keystone, got {:?}", sol);
    let inscribed = KeystoneSolver::inscribed_crop_rect(&k, 8.0, (400.0, 300.0));
    assert!(inscribed.width > 0.4 && inscribed.width < 1.0 && inscribed.height > 0.4);
    let roi = KeystoneSolver::stable_roi([50.0, 50.0, 120.0, 100.0], Some(&geom), Some(&k), (400.0, 300.0), 64.0);
    assert!(roi[2] > 0.0 && roi[3] > 0.0);
    assert_eq!(roi[0] % 64.0, 0.0);

    // GPU/CPU parity for LensCorrection + DNG WarpRectilinear (3-plane) + DNG FixVignetteRadial + Geometry + Keystone + EXIF 6 & 8!
    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping Stage 1 GPU test: {e}");
            return;
        }
    };
    let (w, h) = (160u32, 120u32);
    let src = quantize_f16(&generate_synthetic_target(w, h));

    // EXIF orientation 6 (90° CW -> 120×160) & 8 (90° CCW -> 120×160) on export.wgsl fast path!
    for orient in [6u16, 8u16] {
        let r_neutral = EditRecipe {
            exposure: Some(Exposure { exposure: 0.2, contrast: 15.0, ..Default::default() }),
            ..Default::default()
        };
        let (_, ow, oh) = assert_gpu_cpu_parity(&format!("exif_orient_{orient}"), &gpu, &src, w, h, orient, &r_neutral, None, None, 1.0);
        assert_eq!((ow, oh), (h, w), "EXIF orientation {orient} must swap width and height");
    }

    // Verify `view.wgsl` EXIF orientation 6 matches `export.wgsl` orientation 6!
    {
        let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
        engine.load_rgba_f32(w, h, &src, 6);
        assert_eq!(engine.oriented_size(), Some((h, w)));
        let _ = engine.render_offscreen_rgba16f((h, w), DevelopView::Fit, &EditRecipe::default(), MomentsQuality::Full);
    }

    // Manual LensCorrection + DNG WarpRectilinear (3-plane) + DNG FixVignetteRadial + Geometry + Keystone
    let dng = DngOptics {
        warp: Some(DngWarpRectilinear {
            planes: vec![
                DngWarpPlane { radial: [1.0, 0.04, -0.01, 0.0], tangential: [0.001, -0.001] },
                DngWarpPlane { radial: [1.0, 0.035, -0.01, 0.0], tangential: [0.001, -0.001] },
                DngWarpPlane { radial: [1.0, 0.03, -0.01, 0.0], tangential: [0.001, -0.001] },
            ],
            center: [0.5, 0.5],
        }),
        vignette: Some(DngFixVignetteRadial {
            coeffs: [0.25, 0.10, 0.0, 0.0, 0.0],
            center: [0.5, 0.5],
        }),
    };
    let r_optics = EditRecipe {
        base: Some(BaseCharacteristics { vendor_lens_correction: true, tone_curve: BaseToneCurve::Linear, ..Default::default() }),
        lens: Some(LensCorrection { distortion: 35.0, red_cyan: 50.0, blue_yellow: -40.0, light_falloff: 45.0 }),
        keystone: Some(Keystone { vertical: 30.0, horizontal: -20.0, aspect: 100.0 }),
        geometry: Some(Geometry {
            quarter_turns: 1,
            flip_horizontal: false,
            flip_vertical: true,
            angle: 6.0,
            crop: Some(NormalizedRect::new(0.10, 0.10, 0.78, 0.78)),
        }),
        ..Default::default()
    };
    assert_gpu_cpu_parity("stage1_dng_lens_keystone_geometry", &gpu, &src, w, h, 1, &r_optics, Some(&dng), None, 1.0);

    // Also exercise standalone apply_optics_cpu + apply_geometry_cpu
    let (standalone, sw, sh) = apply_optics_cpu(&src, w, h, 6, r_optics.lens.as_ref(), Some(&dng), true, r_optics.geometry.as_ref(), r_optics.keystone.as_ref());
    assert_eq!(standalone.len(), (sw * sh) as usize);
    let (rot_only, rw, rh) = apply_geometry_cpu(&src, w, h, 8, None, None);
    assert_eq!((rw, rh), (h, w));
    assert_eq!(rot_only.len(), (rw * rh) as usize);
}

/// What a warp reads between texels (`optics::sample_rgba_cubic_cpu`, mirrored
/// in `optics.wgsl`): bicubic, so fine detail survives a lens correction or a
/// straighten; within the range of its nearest texels, so an edge in
/// scene-linear light gets no dark rim; and exact where no reading between
/// texels is needed.
#[test]
fn a_warp_keeps_fine_detail_never_overshoots_and_leaves_a_plain_turn_exact() {
    let (w, h) = (240u32, 160u32);
    let straighten = |angle: f64| Geometry { angle, ..Default::default() };

    // 1. A sinusoid four pixels long, turned by a fraction of a degree so every
    //    reading falls between texels. Bilinear reading keeps 82 % of it,
    //    bicubic 94 %.
    let wave: Vec<[f32; 4]> = (0..w * h)
        .map(|i| {
            let v = 0.5 + 0.4 * ((i % w) as f32 * std::f32::consts::FRAC_PI_2).sin();
            [v, v, v, 1.0]
        })
        .collect();
    let (out, ow, oh) = apply_geometry_cpu(&wave, w, h, 1, Some(&straighten(0.4)), None);
    let rms = |px: &[[f32; 4]], pw: u32, ph: u32| {
        let (mut sum, mut n) = (0.0f64, 0u32);
        for y in ph / 4..ph * 3 / 4 {
            for x in pw / 4..pw * 3 / 4 {
                sum += f64::from(px[(y * pw + x) as usize][1] - 0.5).powi(2);
                n += 1;
            }
        }
        (sum / f64::from(n)).sqrt()
    };
    let kept = rms(&out, ow, oh) / rms(&wave, w, h);
    assert!(kept > 0.90, "a four-pixel wave keeps {kept:.3} of its strength through a warp");

    // 2. Hard edges between deep shadow and a highlight well above white:
    //    nothing in the turned picture is darker or brighter than the picture was.
    let (dark, bright) = (0.01f32, 8.0f32);
    let checker: Vec<[f32; 4]> = (0..w * h)
        .map(|i| {
            let v = if ((i % w) / 5 + (i / w) / 5) % 2 == 0 { dark } else { bright };
            [v, v, v, 1.0]
        })
        .collect();
    let (turned, _, _) = apply_geometry_cpu(&checker, w, h, 1, Some(&straighten(3.0)), None);
    let inside: Vec<f32> = turned.iter().filter(|p| p[3] > 0.0).map(|p| p[1]).collect();
    assert!(!inside.is_empty());
    let (lo, hi) = inside.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
    assert!(lo >= dark && hi <= bright, "turned edges stay within {dark}..{bright}, got {lo}..{hi}");
    assert!(inside.iter().any(|&v| v > dark + 0.5 && v < bright - 0.5), "the turn did read between texels");

    // 3. A half turn reads every texel on its centre: the picture comes back
    //    value for value.
    let noise: Vec<[f32; 4]> = (0..w * h)
        .map(|i| {
            let v = (i.wrapping_mul(2_654_435_761) >> 8) as f32 / 16_777_216.0;
            [v, v * 0.5, 1.0 - v, 1.0]
        })
        .collect();
    let (half_turn, tw, th) = apply_geometry_cpu(&noise, w, h, 3, None, None);
    assert_eq!((tw, th), (w, h));
    for (i, px) in noise.iter().enumerate() {
        let back = half_turn[half_turn.len() - 1 - i];
        for c in 0..4 {
            assert!((px[c] - back[c]).abs() <= 1e-5, "texel {i} channel {c}: {} became {}", px[c], back[c]);
        }
    }
}

#[test]
fn auto_straighten_horizon_solver_recovers_tilt_and_rejects_flat() {
    let (w, h) = (256u32, 192u32);

    // 1. Flat textureless frame -> None.
    let flat = vec![[0.18f32, 0.18, 0.18, 1.0]; (w * h) as usize];
    assert_eq!(estimate_auto_straighten(&flat, w, h), None);

    // 2. Synthetic horizon tilted clockwise by +6.0° and -8.5°.
    for &tilt_deg in &[6.0_f64, -8.5_f64] {
        let slope = tilt_deg.to_radians().tan();
        let cx = w as f64 * 0.5;
        let cy = h as f64 * 0.5;
        let mut img = vec![[0.0f32; 4]; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                let line_y = cy + (x as f64 - cx) * slope;
                let dist = y as f64 - line_y;
                // Smooth anti-aliased horizon step (bright sky above, darker ocean below) + second parallel deck line
                let t1 = (dist * 0.8 + 0.5).clamp(0.0, 1.0);
                let line2_y = line_y + 42.0;
                let t2 = ((y as f64 - line2_y) * 0.8 + 0.5).clamp(0.0, 1.0);
                let val = (0.75 * (1.0 - t1) + 0.20 * t1 * (1.0 - t2) + 0.05 * t1 * t2) as f32;
                img[(y * w + x) as usize] = [val, val, val, 1.0];
            }
        }
        let est = estimate_auto_straighten(&img, w, h).expect("must detect tilted horizon");
        // Clockwise tilt of +tilt_deg requires straightening angle of -tilt_deg.
        let expected = -tilt_deg;
        assert!(
            (est - expected).abs() < 0.6,
            "AutoStraighten for tilt {tilt_deg}°: expected ~{expected}°, got {est}°"
        );
    }
}

// ---- 5. Solvers: AutoLight & WhiteBalancePicker ----------------------------------

#[test]
fn auto_light_solver_corrects_underexposed_and_overexposed_frames() {
    let (w, h) = (128u32, 96u32);
    let base = generate_synthetic_target(w, h);

    // Underexposed (-2.5 stops)
    let dark: Vec<[f32; 4]> = base
        .iter()
        .map(|p| [p[0] * 0.15, p[1] * 0.15, p[2] * 0.15, p[3]])
        .collect();
    let (exp_dark, hdr_dark) = solve_auto_light(&dark, w, h);
    assert!(
        exp_dark.exposure > 0.4 || hdr_dark.shadows > 10.0,
        "AutoLight should lift underexposed frame: exp={exp_dark:?}, hdr={hdr_dark:?}"
    );

    // Overexposed (+2.5 stops)
    let bright: Vec<[f32; 4]> = base
        .iter()
        .map(|p| [p[0] * 5.0, p[1] * 5.0, p[2] * 5.0, p[3]])
        .collect();
    let (exp_bright, hdr_bright) = solve_auto_light(&bright, w, h);
    assert!(
        exp_bright.exposure < -0.4 || hdr_bright.highlights > 10.0,
        "AutoLight should pull down overexposed frame: exp={exp_bright:?}, hdr={hdr_bright:?}"
    );

    // Deterministic across repeated invocations.
    assert_eq!(solve_auto_light(&dark, w, h), (exp_dark, hdr_dark));
}

#[test]
fn white_balance_picker_neutralizes_2500k_to_12000k_casts() {
    assert_eq!(pick_white_balance_checked([0.0, 0.0, 0.0], None), None);

    for &(target_temp, target_tint) in &[
        (2500.0, -30.0),
        (3200.0, 20.0),
        (4800.0, -15.0),
        (6500.0, 0.0),
        (8500.0, 35.0),
        (12000.0, -25.0),
    ] {
        // Synthesize a grey patch under the inverse cast so applying (target_temp, target_tint) neutralizes it.
        let m = wb_multipliers(Some(target_temp), Some(target_tint));
        let patch = [0.25 / m[0], 0.25 / m[1], 0.25 / m[2]];

        let solved = pick_white_balance(patch, None);
        let temp = solved.temperature.expect("temp");
        let tint = solved.tint.expect("tint");
        assert!((2000.0..=50000.0).contains(&temp), "temp out of bounds: {temp}");
        assert!((-150.0..=150.0).contains(&tint), "tint out of bounds: {tint}");

        let wbm = wb_multipliers(Some(temp), Some(tint));
        let nr = patch[0] * wbm[0];
        let ng = patch[1] * wbm[1];
        let nb = patch[2] * wbm[2];
        assert!(
            ((nr / ng) - 1.0).abs() < 0.005 && ((nb / ng) - 1.0).abs() < 0.005,
            "cast ({target_temp}K, {target_tint}) not neutralized -> solved ({temp}K, {tint}), RGB=({nr:.4}, {ng:.4}, {nb:.4})"
        );
    }
}

#[test]
fn raw_base_characteristics_normalized_auto_vs_linear_highlight_recovery_and_as_shot_wb_parity() {
    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping: {e}");
            return;
        }
    };
    let (w, h) = (96u32, 72u32);
    let mut src = quantize_f16(&generate_synthetic_target(w, h));
    // Inject a saturated warm HDR highlight patch (> 1.0) to exercise highlight_recovery desaturation.
    for y in 4..20 {
        for x in 4..20 {
            src[(y * w + x) as usize] = quantize_f16(&[[3.2, 1.8, 0.9, 1.0]])[0];
        }
    }

    // 1. Default normalized recipe (`recipe.base == None`) with `is_raw = true`:
    //    must apply `BaseToneCurve::Auto` (rolling off SDR highlights <= ~1.02) and GPU == CPU <= 1/255.
    let r_default_norm = EditRecipe::default().normalized();
    assert!(r_default_norm.base.is_none());
    let ctx_raw = DevelopContext { is_raw: true, ..Default::default() };
    let (cpu_raw_auto, _, _) = render_cpu_with_context(&src, w, h, &r_default_norm, MomentsQuality::Full, ctx_raw);

    let mut eng = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    eng.set_is_raw(true);
    eng.load_rgba_f32(w, h, &src, 1);
    let (gpu_raw_auto_tiles, _) = eng.export_tiled(&r_default_norm).expect("gpu raw auto");
    let (max_lsb, _) = max_srgb_diff_lsb(&cpu_raw_auto, &gpu_raw_auto_tiles.to_rgba_f32());
    assert!(max_lsb <= 1.0, "RAW default Auto GPU/CPU diff {max_lsb} > 1 LSB");
    let auto_peak = cpu_raw_auto.iter().map(|p| p[0].max(p[1]).max(p[2])).fold(0.0f32, f32::max);
    assert!(auto_peak <= 1.02, "RAW default Auto must roll off highlights <= 1.02, got {auto_peak}");

    // 1b. The HDR base curve: the same picture up to a quarter of sensor white, then its own
    //     shoulder above display white. GPU == CPU, and the warm patch keeps its channel order.
    let r_raw_hdr = EditRecipe {
        base: Some(BaseCharacteristics { high_dynamic_range: true, ..Default::default() }),
        ..Default::default()
    }
    .normalized();
    let (cpu_raw_hdr, _, _) = render_cpu_with_context(&src, w, h, &r_raw_hdr, MomentsQuality::Full, ctx_raw);
    let (gpu_raw_hdr_tiles, _) = eng.export_tiled(&r_raw_hdr).expect("gpu raw hdr");
    let (hdr_lsb, _) = max_srgb_diff_lsb(&cpu_raw_hdr, &gpu_raw_hdr_tiles.to_rgba_f32());
    assert!(hdr_lsb <= 1.0, "RAW Auto HDR GPU/CPU diff {hdr_lsb} > 1 LSB");
    let warm = cpu_raw_hdr[(10 * w + 10) as usize];
    assert!(warm[0] > 1.3 && warm[0] <= 4.0, "HDR keeps the patch above display white: {warm:?}");
    assert!(warm[0] > warm[1] && warm[1] > warm[2], "and warm: {warm:?}");
    let warm_sdr = cpu_raw_auto[(10 * w + 10) as usize];
    // In SDR every channel of it is at or past sensor white: nearly white, still in order.
    assert!(warm_sdr[0] > warm_sdr[1] && warm_sdr[1] > warm_sdr[2], "SDR keeps its order: {warm_sdr:?}");

    // 1c. Dehaze on a RAW works a stop brighter than the scene values it is given
    //     (`params::dehaze_scene_gain`) and hands them back at their own level. GPU == CPU.
    let r_raw_dehaze = EditRecipe { dehaze: Some(Dehaze { amount: 80.0 }), ..Default::default() }.normalized();
    assert_eq!(mirume_develop::params::dehaze_scene_gain(&r_raw_dehaze, true), 2.0);
    assert_eq!(mirume_develop::params::dehaze_scene_gain(&r_raw_dehaze, false), 1.0);
    let (cpu_raw_dehaze, _, _) = render_cpu_with_context(&src, w, h, &r_raw_dehaze, MomentsQuality::Full, ctx_raw);
    let (gpu_raw_dehaze_tiles, _) = eng.export_tiled(&r_raw_dehaze).expect("gpu raw dehaze");
    let (dh_lsb, _) = max_srgb_diff_lsb(&cpu_raw_dehaze, &gpu_raw_dehaze_tiles.to_rgba_f32());
    assert!(dh_lsb <= 1.0, "RAW Dehaze GPU/CPU diff {dh_lsb} > 1 LSB");
    assert!(max_srgb_diff_lsb(&cpu_raw_dehaze, &cpu_raw_auto).0 > 4.0, "Dehaze must change the picture");

    // 1d. A file's own base curve (DNG `ProfileToneCurve`) takes the default one's place on
    //     GPU and CPU alike, in the monochrome stages that run after the curve as well, and
    //     leaves a Linear recipe alone.
    let profile = mirume_develop::base_curve::from_profile_points(&[[0.0, 0.0], [0.05, 0.02], [0.2, 0.2], [0.5, 0.62], [1.0, 1.0]])
        .expect("a valid profile curve");
    let ctx_profile = DevelopContext { is_raw: true, base_curve: Some(&profile), ..Default::default() };
    let r_mono = EditRecipe {
        monochrome: Some(Monochrome { structure: 40.0, ..Default::default() }),
        ..Default::default()
    }
    .normalized();
    for (name, recipe) in [("auto", &r_default_norm), ("hdr", &r_raw_hdr), ("monochrome", &r_mono)] {
        let (cpu_profile, _, _) = render_cpu_with_context(&src, w, h, recipe, MomentsQuality::Full, ctx_profile);
        eng.set_base_curve(Some(profile.clone()));
        let (gpu_profile, _) = eng.export_tiled(recipe).expect("gpu profile curve");
        let (lsb, _) = max_srgb_diff_lsb(&cpu_profile, &gpu_profile.to_rgba_f32());
        assert!(lsb <= 1.0, "profile curve, {name}: GPU/CPU diff {lsb} > 1 LSB");
        let (cpu_default, _, _) = render_cpu_with_context(&src, w, h, recipe, MomentsQuality::Full, ctx_raw);
        assert!(max_srgb_diff_lsb(&cpu_profile, &cpu_default).0 > 8.0, "profile curve, {name}: must differ from the default curve");
        // Back to the default curve: the engine must not keep the profile's picture.
        eng.set_base_curve(None);
        let (gpu_default, _) = eng.export_tiled(recipe).expect("gpu default curve");
        let (lsb, _) = max_srgb_diff_lsb(&cpu_default, &gpu_default.to_rgba_f32());
        assert!(lsb <= 1.0, "default curve after a profile's, {name}: GPU/CPU diff {lsb} > 1 LSB");
    }
    // Mid-grey through the profile is the profile's value: 0.2 stays 0.2 where the default lifts it to 0.42.
    let grey = [[0.2f32, 0.2, 0.2, 1.0]; 16];
    let (g_profile, _, _) = render_cpu_with_context(&grey, 4, 4, &r_default_norm, MomentsQuality::Full, ctx_profile);
    let (g_default, _, _) = render_cpu_with_context(&grey, 4, 4, &r_default_norm, MomentsQuality::Full, ctx_raw);
    assert!((g_profile[5][1] - 0.2).abs() < 0.01 && g_default[5][1] > 0.38, "{:?} / {:?}", g_profile[5], g_default[5]);

    // 2. Switching RAW (`is_raw = true`) to `BaseToneCurve::Linear` genuinely switches to linear response!
    let r_raw_linear = EditRecipe {
        base: Some(BaseCharacteristics {
            tone_curve: BaseToneCurve::Linear,
            ..Default::default()
        }),
        ..Default::default()
    }
    .normalized();
    let (cpu_raw_lin, _, _) = render_cpu_with_context(&src, w, h, &r_raw_linear, MomentsQuality::Full, ctx_raw);
    let (gpu_raw_lin_tiles, _) = eng.export_tiled(&r_raw_linear).expect("gpu raw linear");
    let (lin_lsb, _) = max_srgb_diff_lsb(&cpu_raw_lin, &gpu_raw_lin_tiles.to_rgba_f32());
    assert!(lin_lsb <= 1.0, "RAW Linear GPU/CPU diff {lin_lsb} > 1 LSB");
    let lin_peak = cpu_raw_lin.iter().map(|p| p[0].max(p[1]).max(p[2])).fold(0.0f32, f32::max);
    assert!(lin_peak > 2.5, "RAW Linear must preserve scene-linear HDR > 2.5, got {lin_peak}");

    // 3. Toggling `highlight_recovery = false` on RAW with HDR highlight pull genuinely changes highlight chroma!
    let r_hl_on = EditRecipe {
        high_dynamic_range: Some(HighDynamicRange { highlights: 80.0, ..Default::default() }),
        ..Default::default()
    }
    .normalized();
    let r_hl_off = EditRecipe {
        base: Some(BaseCharacteristics {
            highlight_recovery: false,
            ..Default::default()
        }),
        high_dynamic_range: Some(HighDynamicRange { highlights: 80.0, ..Default::default() }),
        ..Default::default()
    }
    .normalized();
    let (cpu_hl_on, _, _) = render_cpu_with_context(&src, w, h, &r_hl_on, MomentsQuality::Full, ctx_raw);
    let (cpu_hl_off, _, _) = render_cpu_with_context(&src, w, h, &r_hl_off, MomentsQuality::Full, ctx_raw);
    let (gpu_hl_off_tiles, _) = eng.export_tiled(&r_hl_off).expect("gpu hl off");
    assert!(max_srgb_diff_lsb(&cpu_hl_off, &gpu_hl_off_tiles.to_rgba_f32()).0 <= 1.0);
    let px_on = cpu_hl_on[(10 * w + 10) as usize];
    let px_off = cpu_hl_off[(10 * w + 10) as usize];
    let spread_on = px_on[0] - px_on[2];
    let spread_off = px_off[0] - px_off[2];
    assert!(
        spread_off > spread_on + 0.03,
        "Disabling highlight_recovery must disable highlight desaturation rolloff: on={px_on:?}, off={px_off:?}"
    );

    // 4. Non-RAW (`is_raw = false`, JPEG): toggling `vendor_lens_correction = false` must NOT turn on RAW filmic S-curve!
    let r_jpeg_vlc_off = EditRecipe {
        base: Some(BaseCharacteristics {
            vendor_lens_correction: false,
            ..Default::default()
        }),
        ..Default::default()
    }
    .normalized();
    let ctx_jpeg = DevelopContext { is_raw: false, ..Default::default() };
    let (cpu_jpeg_def, _, _) = render_cpu_with_context(&src, w, h, &EditRecipe::default(), MomentsQuality::Full, ctx_jpeg);
    let (cpu_jpeg_vlc, _, _) = render_cpu_with_context(&src, w, h, &r_jpeg_vlc_off, MomentsQuality::Full, ctx_jpeg);
    assert!(
        max_srgb_diff_lsb(&cpu_jpeg_def, &cpu_jpeg_vlc).0 < 1e-4,
        "Toggling vendor_lens_correction on a JPEG must not apply a double RAW filmic S-curve"
    );

    // 5. `as_shot_wb`: moving Temperature from `as_shot` (4200 K, +12 tint) by +50 K never jumps!
    let as_shot = Some((4200.0, 12.0));
    assert_eq!(
        mirume_develop::wb_multipliers_relative(Some(4200.0), Some(12.0), as_shot),
        [1.0, 1.0, 1.0]
    );
    let nudge = mirume_develop::wb_multipliers_relative(Some(4250.0), Some(12.0), as_shot);
    assert!(
        (nudge[0] - 1.0).abs() < 0.02 && (nudge[2] - 1.0).abs() < 0.02 && nudge[0] > nudge[2],
        "+50 K from as_shot must be a gentle warm nudge, got {nudge:?}"
    );
    let r_wb = EditRecipe {
        white_balance: Some(mirume_develop::WhiteBalance {
            temperature: Some(4250.0),
            tint: Some(12.0),
        }),
        ..Default::default()
    };
    let ctx_wb = DevelopContext { is_raw: true, as_shot_wb: as_shot, ..Default::default() };
    let (cpu_wb, _, _) = render_cpu_with_context(&src, w, h, &r_wb, MomentsQuality::Full, ctx_wb);
    eng.set_as_shot_wb(as_shot);
    let (gpu_wb_tiles, _) = eng.export_tiled(&r_wb).expect("gpu wb");
    assert!(max_srgb_diff_lsb(&cpu_wb, &gpu_wb_tiles.to_rgba_f32()).0 <= 1.0);
}

#[test]
fn gpu_histogram_reflects_stage3_luts_color_balance_layers_and_crop_reusing_extended_cache() {
    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU adapter, skipping: {e}");
            return;
        }
    };
    let (w, h) = (128u32, 96u32);
    let src = quantize_f16(&generate_synthetic_target(w, h));

    let warm_lut = make_synthetic_lut(17, "HistWarm17", 0.35);
    let mut resolver = MemoryLutResolver::new();
    resolver.insert(Arc::clone(&warm_lut));
    let resolver_arc: Arc<dyn mirume_develop::lut::LutResolver> = Arc::new(resolver);

    let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    engine.set_lut_resolver(Some(Arc::clone(&resolver_arc)));
    engine.load_rgba_f32(w, h, &src, 1);

    let base_hist = engine.compute_histogram(&EditRecipe::default()).expect("base hist");

    // Recipe exercising Stage 3 (ColorBalance + 3D LUT), Stage 4b (MaskLayer), Stage 6 (Crop), Stage 7 (BurnEdges).
    let mask = mirume_develop::SwiftMask {
        components: vec![mirume_develop::MaskComponent::new(mirume_develop::MaskShape::Linear(
            mirume_develop::LinearGradient {
                start: NormalizedPoint::new(0.5, 0.0),
                end: NormalizedPoint::new(0.5, 0.7),
                tone: 0.0,
                color: 0.0,
            },
        ))],
        feather: 0.0,
    };
    let layer = mirume_develop::MaskLayer::new(
        "Top Warm Lift",
        mask,
        EditRecipe {
            exposure: Some(Exposure { exposure: 0.9, ..Default::default() }),
            ..Default::default()
        },
    );
    let staged_recipe = EditRecipe {
        color_balance: Some(ColorBalance {
            master: ColorBalanceZone::new(45.0, 65.0, 20.0, 10.0),
            ..Default::default()
        }),
        luts: Some(vec![LutEntry {
            name: "HistWarm17".into(),
            digest: warm_lut.digest.clone(),
            intensity: 90.0,
            is_enabled: true,
            input_domain: LutDomain::DisplaySrgb,
        }]),
        mask_layers: Some(vec![layer]),
        geometry: Some(Geometry {
            crop: Some(NormalizedRect::new(0.1, 0.1, 0.75, 0.75)),
            ..Default::default()
        }),
        burn_edges: Some(BurnEdges {
            left: BurnEdge::new(60.0, 35.0, 50.0),
            ..Default::default()
        }),
        ..Default::default()
    };

    let gpu_hist = engine.compute_histogram(&staged_recipe).expect("extended gpu hist");
    assert_ne!(gpu_hist.r, base_hist.r, "GPU histogram must reflect Stage 3–7 tools");

    // `prepare_view` immediately after `compute_histogram` for the same recipe MUST reuse `extended_cache`!
    let prep = engine.prepare_view(
        mirume_gpu::wgpu::TextureFormat::Rgba16Float,
        (256, 192),
        mirume_develop::DevelopView::Fit,
        &staged_recipe,
        MomentsQuality::Full,
    );
    assert!(
        !prep.rebuilt_moments,
        "prepare_view must reuse extended_cache populated by compute_histogram"
    );

    // Compare against CPU extended histogram over the exact cropped post-Stage-1..7 output!
    let ctx = DevelopContext { lut_resolver: Some(resolver_arc.as_ref()), ..Default::default() };
    let (cpu_px, cw, ch) = render_cpu_with_context(&src, w, h, &staged_recipe, MomentsQuality::Full, ctx);
    let cpu_hist = mirume_develop::compute_histogram_cpu(&cpu_px);
    let gpu_total: u32 = gpu_hist.luma.iter().sum();
    assert_eq!(gpu_total, cw * ch, "cropped extended histogram pixel count must match cropped output size");

    let mut cdf_gpu = 0i64;
    let mut cdf_cpu = 0i64;
    let mut max_cdf_diff = 0i64;
    for b in 0..256 {
        cdf_gpu += i64::from(gpu_hist.r[b]);
        cdf_cpu += i64::from(cpu_hist.r[b]);
        max_cdf_diff = max_cdf_diff.max((cdf_gpu - cdf_cpu).abs());
    }
    assert!(
        max_cdf_diff <= (cw * ch) as i64 / 100 + 4,
        "Stage 1-7 GPU vs CPU histogram R CDF diff too large: {max_cdf_diff} on {} px",
        cw * ch
    );
}
