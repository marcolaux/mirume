//! Integration tests for `mirume-raw`:
//! - GPU vs. CPU parity within `1/255` across Bayer, X-Trans, Monochrome, and
//!   saturated highlights (Design Rule 5).
//! - Monochrome exact 1:1 passthrough (zero demosaic smoothing).
//! - Neutral highlight reconstruction (zero magenta cast under asymmetric WB).
//! - Sandboxed `mirume-raw-worker` IPC via read-only `LocalSourceFs` + recovery.
//! - 24 MP GPU demosaic timing sanity check.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use mirume_fsio::LocalFs;
use mirume_gpu::{wgpu, GpuContext};
use mirume_raw::color::{cam_to_srgb_from_dng, Mat3};
use mirume_raw::worker::{encode_uncompressed_dng, unpack_basic_dng, RawError};
use mirume_raw::{
    estimate_auto_wb, render_cpu, CfaPattern, DngFixVignetteRadial, DngWarpPlane,
    DngWarpRectilinear, HighlightMode, RawFrame, RawGpuPipeline, RawMeta, RawRenderParams,
    RawWorker, CH_B, CH_G, CH_R,
};

/// Decodes IEEE-754 binary16 (`f16`) bits into `f32` for `Rgba16Float` readback.
fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exp = u32::from((bits >> 10) & 0x1f);
    let mant = u32::from(bits & 0x03ff);
    let f32_bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            // Subnormal f16
            let mut m = mant;
            let mut e = 127 - 14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03ff;
            sign | (e << 23) | (m << 13)
        }
    } else if exp == 31 {
        sign | (0xff << 23) | (mant << 13)
    } else {
        sign | ((exp + (127 - 15)) << 23) | (mant << 13)
    };
    f32::from_bits(f32_bits)
}

/// Reads back an `Rgba16Float` texture into `[f32; 4]` per pixel.
fn readback_rgba16f(gpu: &GpuContext, tex: &wgpu::Texture) -> Vec<[f32; 4]> {
    let w = tex.width();
    let h = tex.height();
    let bpp = 8u32; // 4 × f16
    let unpadded_row = w * bpp;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded_row = unpadded_row.div_ceil(align) * align;

    let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("raw readback"),
        size: u64::from(padded_row) * u64::from(h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut enc = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("raw readback") });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    gpu.queue.submit([enc.finish()]);

    let slice = staging.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv().expect("map channel").expect("map ok");

    let data = slice.get_mapped_range().expect("mapped range");
    let mut out = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        let row = &data[(y * padded_row) as usize..(y * padded_row + unpadded_row) as usize];
        for px in row.as_chunks::<8>().0 {
            let r = f16_to_f32(u16::from_le_bytes([px[0], px[1]]));
            let g = f16_to_f32(u16::from_le_bytes([px[2], px[3]]));
            let b = f16_to_f32(u16::from_le_bytes([px[4], px[5]]));
            let a = f16_to_f32(u16::from_le_bytes([px[6], px[7]]));
            out.push([r, g, b, a]);
        }
    }
    drop(data);
    staging.unmap();
    out
}

fn gpu_context() -> Arc<GpuContext> {
    GpuContext::new_headless().expect("headless wgpu context")
}

/// Canonical Fujifilm 6×6 X-Trans CFA pattern.
fn xtrans_pattern() -> CfaPattern {
    #[rustfmt::skip]
    let p = vec![
        CH_G, CH_B, CH_G, CH_G, CH_R, CH_G,
        CH_R, CH_G, CH_R, CH_B, CH_G, CH_B,
        CH_G, CH_B, CH_G, CH_G, CH_R, CH_G,
        CH_G, CH_R, CH_G, CH_G, CH_B, CH_G,
        CH_B, CH_G, CH_B, CH_R, CH_G, CH_R,
        CH_G, CH_R, CH_G, CH_G, CH_B, CH_G,
    ];
    CfaPattern::XTrans(p)
}

/// Synthesizes a mosaic frame from a continuous scene-linear RGB test pattern
/// (gradients + sharp vertical/horizontal edges + optional saturated sun disc).
fn synth_mosaic(
    width: u32,
    height: u32,
    cfa: CfaPattern,
    wb: [f32; 3],
    cam_to_srgb: [[f32; 3]; 3],
    include_clipped_sun: bool,
) -> RawFrame {
    let black = 512.0f32;
    let white = 16383.0f32;
    let span = white - black;
    let mut pixels = Vec::with_capacity((width * height) as usize);

    let cx = width as f32 * 0.5;
    let cy = height as f32 * 0.5;

    for y in 0..height {
        for x in 0..width {
            let fx = x as f32 / width as f32;
            let fy = y as f32 / height as f32;
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            let dist = (dx * dx + dy * dy).sqrt();

            // Scene RGB in WB-balanced camera space before dividing by WB.
            let mut rgb = if include_clipped_sun && dist < 10.0 {
                // Strongly overexposed white sun core: all channels saturate sensor.
                [3.5, 3.5, 3.5]
            } else if include_clipped_sun && dist < 18.0 {
                // Soft highlight rolloff halo where only some channels clip.
                let t = 1.0 - (dist - 10.0) / 8.0;
                let v = 0.6 + 2.4 * t;
                [v, v, v]
            } else if x > width / 3 && x < (width * 2) / 3 && y > height / 4 && y < (height * 3) / 4
            {
                // High-contrast crisp edge block for RCD directionality testing.
                [0.72, 0.45, 0.22]
            } else {
                [0.10 + 0.50 * fx, 0.12 + 0.40 * fy, 0.15 + 0.35 * (1.0 - fx)]
            };

            // Convert back to pre-WB sensor fraction.
            for c in 0..3 {
                rgb[c] /= wb[c];
            }

            let ch = cfa.channel_at(x, y) as usize;
            let adu = (black + rgb[ch].clamp(0.0, 1.0) * span).round() as u16;
            pixels.push(adu);
        }
    }

    let meta = RawMeta {
        width,
        height,
        active_rect: [2, 2, width - 4, height - 4],
        cfa,
        black_level: [black; 4],
        white_level: [white; 4],
        as_shot_wb: wb,
        cam_to_srgb,
        baseline_exposure_ev: 0.0,
        orientation: 1,
        make: "Synthetic".into(),
        model: "ParityCam".into(),
        as_shot_kelvin: None,
        as_shot_tint: None,
        dng_warp: None,
        dng_vignette: None,
        profile_tone_curve: None,
    };
    RawFrame { meta, pixels }
}

fn assert_gpu_cpu_parity(frame: &RawFrame, params: &RawRenderParams, label: &str) {
    let gpu = gpu_context();
    let pipe = RawGpuPipeline::new(&gpu.device);
    let tex = pipe.render(&gpu, frame, params).expect("gpu render");
    let gpu_px = readback_rgba16f(&gpu, &tex);
    let cpu = render_cpu(frame, params).expect("cpu render");

    assert_eq!(tex.width(), cpu.width, "{label}: width mismatch");
    assert_eq!(tex.height(), cpu.height, "{label}: height mismatch");
    assert_eq!(gpu_px.len(), (cpu.width * cpu.height) as usize);

    let mut max_diff = 0.0f32;
    for (i, g) in gpu_px.iter().enumerate() {
        let base = i * 4;
        for c in 0..4 {
            let d = (g[c] - cpu.rgba_f32[base + c]).abs();
            if d > max_diff {
                max_diff = d;
            }
        }
    }
    assert!(
        max_diff < 1.0 / 255.0,
        "{label}: GPU vs CPU max diff {max_diff:.6} exceeds 1/255 ({:.6})",
        1.0 / 255.0
    );
}

#[test]
fn bayer_xtrans_gpu_cpu_parity() {
    // Realistic DNG XYZ->camera matrix (Sony A7-like).
    let dng_cm = [
        [0.6722, -0.0635, -0.0963],
        [-0.4287, 1.2460, 0.2028],
        [-0.0908, 0.2162, 0.5668],
    ];
    let cam_to_srgb = cam_to_srgb_from_dng(dng_cm, None, None);

    let bayer = synth_mosaic(64, 48, CfaPattern::RGGB, [2.15, 1.0, 1.55], cam_to_srgb, false);
    let params = RawRenderParams::from_meta(&bayer.meta);
    assert_gpu_cpu_parity(&bayer, &params, "Bayer RGGB");

    let xtrans = synth_mosaic(60, 48, xtrans_pattern(), [1.95, 1.0, 1.65], cam_to_srgb, false);
    let xparams = RawRenderParams::from_meta(&xtrans.meta);
    assert_gpu_cpu_parity(&xtrans, &xparams, "X-Trans 6x6");
}

#[test]
fn monochrome_exact_passthrough_zero_smoothing() {
    let w = 32u32;
    let h = 32u32;
    let mut pixels = Vec::with_capacity((w * h) as usize);
    // Alternating single-pixel grain checkerboard: any demosaic blur would collapse contrast.
    for y in 0..h {
        for x in 0..w {
            pixels.push(if (x + y) % 2 == 0 { 1000u16 } else { 15000u16 });
        }
    }
    let meta = RawMeta {
        width: w,
        height: h,
        active_rect: [0, 0, w, h],
        cfa: CfaPattern::Monochrome,
        black_level: [0.0; 4],
        white_level: [16383.0; 4],
        as_shot_wb: [2.5, 1.0, 2.0], // Must be ignored for Monochrome.
        cam_to_srgb: Mat3::IDENTITY.to_f32(),
        baseline_exposure_ev: 0.0,
        orientation: 1,
        make: "Leica".into(),
        model: "M11 Monochrom".into(),
        as_shot_kelvin: None,
        as_shot_tint: None,
        dng_warp: None,
        dng_vignette: None,
        profile_tone_curve: None,
    };
    let frame = RawFrame { meta, pixels };
    let params = RawRenderParams::from_meta(&frame.meta);

    assert_gpu_cpu_parity(&frame, &params, "Monochrome checkerboard");

    let cpu = render_cpu(&frame, &params).expect("cpu mono");
    let low = 1000.0 / 16383.0;
    let high = 15000.0 / 16383.0;
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let expected = if (x + y) % 2 == 0 { low } else { high };
            assert!((cpu.rgba_f32[i] - expected).abs() < 1e-5, "smoothed at ({x},{y})");
            assert_eq!(cpu.rgba_f32[i], cpu.rgba_f32[i + 1]);
            assert_eq!(cpu.rgba_f32[i], cpu.rgba_f32[i + 2]);
        }
    }
}

#[test]
fn neutral_highlights_have_zero_magenta_cast() {
    let wb = [2.2, 1.0, 1.8];
    let frame = synth_mosaic(64, 64, CfaPattern::RGGB, wb, Mat3::IDENTITY.to_f32(), true);

    for mode in [HighlightMode::NeutralReconstruct, HighlightMode::Clip] {
        let params = RawRenderParams { wb, exposure_ev: 0.0, highlights: mode };
        assert_gpu_cpu_parity(&frame, &params, &format!("Highlights {mode:?}"));

        let gpu = gpu_context();
        let pipe = RawGpuPipeline::new(&gpu.device);
        let tex = pipe.render(&gpu, &frame, &params).expect("gpu render");
        let px = readback_rgba16f(&gpu, &tex);

        // Centre of output corresponds to the saturated sun core.
        let cx = tex.width() / 2;
        let cy = tex.height() / 2;
        let c = px[(cy * tex.width() + cx) as usize];
        assert!(c[0] >= 0.99 && c[1] >= 0.99 && c[2] >= 0.99, "sun core too dark: {c:?}");
        assert!(
            (c[0] - c[1]).abs() < 0.01 && (c[2] - c[1]).abs() < 0.01,
            "{mode:?}: saturated highlight has colour cast (magenta check failed): {c:?}"
        );
    }
}

/// The default mode: clipped channels are rebuilt from the colour around
/// them, identically on both paths, and nothing unclipped is touched.
#[test]
fn reconstructed_highlights_match_on_gpu_and_cpu_and_leave_unclipped_colour_alone() {
    let wb = [2.2, 1.0, 1.8];
    let frame = synth_mosaic(64, 64, CfaPattern::RGGB, wb, Mat3::IDENTITY.to_f32(), true);
    let params = RawRenderParams { wb, exposure_ev: 0.0, highlights: HighlightMode::Reconstruct };
    assert_eq!(RawRenderParams::from_meta(&frame.meta).highlights, HighlightMode::Reconstruct);
    assert_gpu_cpu_parity(&frame, &params, "Highlights Reconstruct");

    let cpu = render_cpu(&frame, &params).expect("cpu reconstruct");
    let at = |img: &mirume_raw::LinearImage, x: u32, y: u32| {
        let i = ((y * img.width + x) * 4) as usize;
        [img.rgba_f32[i], img.rgba_f32[i + 1], img.rgba_f32[i + 2]]
    };
    // The white sun core: every channel clipped. The raw ceilings alone
    // (2.2, 1.0, 1.8) would be magenta; rebuilt, green is no longer the
    // lowest channel and the three are within a fifth of each other (what
    // is left is the tint of this small frame's coloured surroundings, which
    // a guide cell half its width averages).
    let core = at(&cpu, cpu.width / 2, cpu.height / 2);
    let (lo, hi) = (core[0].min(core[1]).min(core[2]), core[0].max(core[1]).max(core[2]));
    assert!(core[1] > lo && hi - lo < 0.2 * hi, "core {core:?}");
    assert!(core[1] >= 2.0, "core should be rebuilt above the green ceiling: {core:?}");
    // The halo, where only green clipped: rebuilt above its ceiling, brighter towards the core.
    let (inner, outer) = (at(&cpu, cpu.width / 2 + 11, cpu.height / 2), at(&cpu, cpu.width / 2 + 15, cpu.height / 2));
    assert!(inner[1] > 1.2 && inner[1] > outer[1], "halo green {} then {}", inner[1], outer[1]);

    // Away from the sun nothing is near a ceiling: the same pixels as plain clipping gives.
    let clip = render_cpu(&frame, &RawRenderParams { highlights: HighlightMode::Clip, ..params }).expect("cpu clip");
    for (x, y) in [(4u32, 4u32), (60, 8), (8, 58), (40, 52)] {
        let (a, b) = (at(&cpu, x, y), at(&clip, x, y));
        for c in 0..3 {
            assert!((a[c] - b[c]).abs() < 1e-5, "({x},{y}) changed: {a:?} vs {b:?}");
        }
    }
}

#[test]
fn gpu_24mp_demosaic_within_m2_budget() {
    let gpu = gpu_context();
    let pipe = RawGpuPipeline::new(&gpu.device);
    let w = 6000u32;
    let h = 4000u32;
    let pixels = vec![4096u16; (w * h) as usize];
    let meta = RawMeta {
        width: w,
        height: h,
        active_rect: [0, 0, w, h],
        cfa: CfaPattern::RGGB,
        black_level: [512.0; 4],
        white_level: [16383.0; 4],
        as_shot_wb: [2.0, 1.0, 1.6],
        cam_to_srgb: Mat3::IDENTITY.to_f32(),
        baseline_exposure_ev: 0.0,
        orientation: 1,
        make: "Bench".into(),
        model: "24MP".into(),
        as_shot_kelvin: None,
        as_shot_tint: None,
        dng_warp: None,
        dng_vignette: None,
        profile_tone_curve: None,
    };
    let frame = RawFrame { meta, pixels };
    let params = RawRenderParams::from_meta(&frame.meta);

    let t0 = Instant::now();
    let tex = pipe.render(&gpu, &frame, &params).expect("24MP render");
    let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
    let elapsed = t0.elapsed();
    assert_eq!((tex.width(), tex.height()), (w, h));
    eprintln!("24 MP GPU demosaic (including upload): {:.1} ms", elapsed.as_secs_f64() * 1000.0);
    // M2 bar is 0.8 s in release; allow a generous 4 s ceiling for unoptimised debug runs.
    assert!(elapsed.as_secs_f64() < 4.0, "24 MP GPU demosaic too slow: {elapsed:?}");
}

#[test]
fn sandboxed_worker_ipc_and_recovery() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dng_path = dir.path().join("synthetic.dng");

    let frame = synth_mosaic(32, 24, CfaPattern::RGGB, [2.0, 1.0, 1.5], Mat3::IDENTITY.to_f32(), false);
    let dng_bytes = encode_uncompressed_dng(&frame);
    std::fs::write(&dng_path, &dng_bytes).expect("write synthetic dng");
    let before = std::fs::read(&dng_path).expect("read before");

    let fs = LocalFs;
    let worker_bin = PathBuf::from(env!("CARGO_BIN_EXE_mirume-raw-worker"));
    let mut worker = RawWorker::new(worker_bin);

    // 1. Valid DNG unpack via read-only SourceFs + sandboxed worker.
    let unpacked = worker.unpack_file(&fs, &dng_path).expect("sandboxed unpack");
    let pid1 = worker.child_pid().expect("worker pid");
    assert_eq!(unpacked.meta.width, frame.meta.width);
    assert_eq!(unpacked.meta.height, frame.meta.height);
    assert_eq!(unpacked.pixels, frame.pixels);

    // 2. Malformed bytes return Decode error cleanly without killing the worker.
    let err = worker.unpack_bytes(b"NOT A VALID RAW FILE").expect_err("garbage must fail");
    assert!(matches!(err, RawError::Decode(_)), "expected Decode error, got {err:?}");
    assert_eq!(worker.child_pid(), Some(pid1), "worker should survive decode errors");

    // 3. Subsequent valid unpack succeeds on the same worker.
    let unpacked2 = worker.unpack_bytes(&dng_bytes).expect("unpack after error");
    assert_eq!(unpacked2.pixels, frame.pixels);

    // 4. Killing the worker transparently respawns a fresh process on next request.
    worker.shutdown();
    assert!(worker.child_pid().is_none());
    let unpacked3 = worker.unpack_file(&fs, &dng_path).expect("unpack after respawn");
    let pid2 = worker.child_pid().expect("respawned pid");
    assert_ne!(pid1, pid2);
    assert_eq!(unpacked3.pixels, frame.pixels);

    // 5. Source file is byte-for-byte untouched (Invariant 1).
    let after = std::fs::read(&dng_path).expect("read after");
    assert_eq!(before, after);
}

#[test]
fn linear_rgb_dng_roundtrip_and_gpu_cpu_parity() {
    let w = 64u32;
    let h = 48u32;
    let black = 512.0f32;
    let white = 16383.0f32;
    let span = white - black;
    let wb = [1.85f32, 1.0, 1.45];
    let dng_cm = [
        [0.6722, -0.0635, -0.0963],
        [-0.4287, 1.2460, 0.2028],
        [-0.0908, 0.2162, 0.5668],
    ];
    let cam_to_srgb = cam_to_srgb_from_dng(dng_cm, None, None);

    let mut pixels = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            let fx = x as f32 / w as f32;
            let fy = y as f32 / h as f32;
            // Include a clipped highlight patch + sharp edge + smooth ramp.
            let rgb = if x > 26 && x < 38 && y > 18 && y < 30 {
                [2.4 / wb[0], 2.4 / wb[1], 2.4 / wb[2]]
            } else if x > 40 {
                [0.65 / wb[0], 0.35 / wb[1], 0.20 / wb[2]]
            } else {
                [(0.1 + 0.5 * fx) / wb[0], (0.1 + 0.4 * fy) / wb[1], (0.15 + 0.3 * (1.0 - fx)) / wb[2]]
            };
            for &ch_val in &rgb {
                pixels.push((black + ch_val.clamp(0.0, 1.0) * span).round() as u16);
            }
        }
    }

    let warp = DngWarpRectilinear {
        planes: vec![DngWarpPlane {
            radial: [1.0, -0.05, 0.01, 0.0],
            tangential: [0.0001, -0.0002],
        }],
        center: [0.5, 0.5],
    };
    let vignette = DngFixVignetteRadial {
        coeffs: [0.22, -0.08, 0.02, 0.0, 0.0],
        center: [0.5, 0.5],
    };

    let frame = RawFrame {
        meta: RawMeta {
            width: w,
            height: h,
            active_rect: [2, 2, w - 4, h - 4],
            cfa: CfaPattern::LinearRgb,
            black_level: [black, black, black, 0.0],
            white_level: [white, white, white, white],
            as_shot_wb: wb,
            cam_to_srgb,
            baseline_exposure_ev: 0.0,
            orientation: 1,
            make: "Apple".into(),
            model: "ProRAW-Test".into(),
            as_shot_kelvin: None,
            as_shot_tint: None,
            dng_warp: Some(warp.clone()),
            dng_vignette: Some(vignette.clone()),
            profile_tone_curve: None,
        },
        pixels,
    };

    let dng = encode_uncompressed_dng(&frame);
    let basic = unpack_basic_dng(&dng).expect("unpack_basic_dng LinearRgb");
    assert_eq!(basic.meta.cfa, CfaPattern::LinearRgb);
    assert_eq!(basic.pixels, frame.pixels);
    assert_eq!(basic.meta.dng_warp, Some(warp.clone()));
    assert_eq!(basic.meta.dng_vignette, Some(vignette.clone()));

    let unpacked = mirume_raw::unpack_bytes(&dng).expect("unpack_bytes LinearRgb");
    assert_eq!(unpacked.meta.cfa, CfaPattern::LinearRgb);
    assert_eq!(unpacked.pixels, frame.pixels);
    assert_eq!(unpacked.meta.dng_warp, Some(warp));
    assert_eq!(unpacked.meta.dng_vignette, Some(vignette));

    let params = RawRenderParams::from_meta(&frame.meta);
    assert_gpu_cpu_parity(&frame, &params, "LinearRgb NeutralReconstruct");
    let clip_params = RawRenderParams { highlights: HighlightMode::Clip, ..params };
    assert_gpu_cpu_parity(&frame, &clip_params, "LinearRgb Clip");

    // Verify auto WB works on LinearRgb too.
    let est = estimate_auto_wb(&frame);
    assert!(est[0] > 0.5 && est[0] < 4.0 && (est[1] - 1.0).abs() < 1e-6 && est[2] > 0.5 && est[2] < 4.0);
}

#[test]
fn xtrans_edge_directed_beats_isotropic_5x5_psnr() {
    // Ground-truth scene with crisp horizontal, vertical, and 45-degree diagonal
    // step edges on a 72×72 sensor.
    let w = 72u32;
    let h = 72u32;
    let cfa = xtrans_pattern();
    let black = 512.0f32;
    let white = 16383.0f32;
    let span = white - black;
    let wb = [1.0f32, 1.0, 1.0];

    let mut gt = vec![[0.0f32; 3]; (w * h) as usize];
    let mut pixels = vec![0u16; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let rgb = if (12..34).contains(&x) && (12..34).contains(&y) {
                // Crisp vertical & horizontal step-edge block
                [0.85, 0.85, 0.85]
            } else if x + y > 92 {
                // Crisp 45-degree diagonal edge
                [0.82, 0.78, 0.74]
            } else {
                [0.12, 0.14, 0.16]
            };
            gt[(y * w + x) as usize] = rgb;
            let ch = cfa.channel_at(x, y) as usize;
            pixels[(y * w + x) as usize] = (black + rgb[ch] * span).round() as u16;
        }
    }

    let frame = RawFrame {
        meta: RawMeta {
            width: w,
            height: h,
            active_rect: [4, 4, w - 8, h - 8],
            cfa: cfa.clone(),
            black_level: [black; 4],
            white_level: [white; 4],
            as_shot_wb: wb,
            cam_to_srgb: Mat3::IDENTITY.to_f32(),
            baseline_exposure_ev: 0.0,
            orientation: 1,
            make: "Fujifilm".into(),
            model: "X-Trans-EdgeTest".into(),
            as_shot_kelvin: None,
            as_shot_tint: None,
            dng_warp: None,
            dng_vignette: None,
            profile_tone_curve: None,
        },
        pixels: pixels.clone(),
    };
    let params = RawRenderParams::from_meta(&frame.meta);
    assert_gpu_cpu_parity(&frame, &params, "X-Trans edge-directed sharp edges");

    let edge_img = render_cpu(&frame, &params).expect("edge-directed cpu");

    // Compute old isotropic 5×5 weighted-average baseline PSNR vs ground truth.
    let norm: Vec<f32> = pixels.iter().map(|&p| ((f32::from(p) - black) / span).max(0.0)).collect();
    let mut mse_edge = 0.0f64;
    let mut mse_iso = 0.0f64;
    let mut count = 0u64;
    for oy in 0..edge_img.height {
        let sy = (4 + oy) as i32;
        for ox in 0..edge_img.width {
            let sx = (4 + ox) as i32;
            let mut sum = [0.0f32; 3];
            let mut wsum = [0.0f32; 3];
            for dy in -2..=2 {
                for dx in -2..=2 {
                    let nx = (sx + dx).clamp(0, w as i32 - 1);
                    let ny = (sy + dy).clamp(0, h as i32 - 1);
                    let ch = cfa.channel_at(nx as u32, ny as u32) as usize;
                    let d2 = (dx * dx + dy * dy) as f32;
                    let wt = 1.0 / (1.0 + d2 * 1.5);
                    sum[ch] += norm[ny as usize * w as usize + nx as usize] * wt;
                    wsum[ch] += wt;
                }
            }
            let mut iso = [sum[0] / wsum[0], sum[1] / wsum[1], sum[2] / wsum[2]];
            let own = cfa.channel_at(sx as u32, sy as u32) as usize;
            iso[own] = norm[sy as usize * w as usize + sx as usize];

            let truth = gt[sy as usize * w as usize + sx as usize];
            let dst = (oy as usize * edge_img.width as usize + ox as usize) * 4;
            for c in 0..3 {
                let de = f64::from(edge_img.rgba_f32[dst + c] - truth[c]);
                let di = f64::from(iso[c] - truth[c]);
                mse_edge += de * de;
                mse_iso += di * di;
                count += 1;
            }
        }
    }
    let psnr_edge = -10.0 * (mse_edge / count as f64).max(1e-12).log10();
    let psnr_iso = -10.0 * (mse_iso / count as f64).max(1e-12).log10();
    eprintln!(
        "X-Trans sharp-edge PSNR: edge-directed={psnr_edge:.2} dB vs isotropic 5x5={psnr_iso:.2} dB (+{:.2} dB)",
        psnr_edge - psnr_iso
    );
    assert!(
        psnr_edge > psnr_iso + 4.0,
        "expected >= 4 dB sharp-edge PSNR gain over isotropic 5x5: edge={psnr_edge:.2} dB vs iso={psnr_iso:.2} dB"
    );
}

#[test]
fn tiled_gpu_demosaic_exceeding_2048_matches_untiled_cpu_seam_free() {
    let dng_cm = [
        [0.6722, -0.0635, -0.0963],
        [-0.4287, 1.2460, 0.2028],
        [-0.0908, 0.2162, 0.5668],
    ];
    let cam_to_srgb = cam_to_srgb_from_dng(dng_cm, None, None);

    // 1. Wide Bayer (>2048 width) crossing horizontal tile seam at x = 2048 with non-zero active origin.
    let bayer_wide = synth_mosaic(2144, 64, CfaPattern::RGGB, [2.1, 1.0, 1.5], cam_to_srgb, true);
    let params_bw = RawRenderParams::from_meta(&bayer_wide.meta);
    assert_gpu_cpu_parity(&bayer_wide, &params_bw, "Tiled Bayer wide (>2048)");

    // 2. Tall Bayer (>2048 height) crossing vertical tile seam at y = 2048.
    let bayer_tall = synth_mosaic(64, 2144, CfaPattern::BGGR, [1.9, 1.0, 1.6], cam_to_srgb, false);
    let params_bt = RawRenderParams::from_meta(&bayer_tall.meta);
    assert_gpu_cpu_parity(&bayer_tall, &params_bt, "Tiled Bayer tall (>2048)");

    // 3. 2×2 multi-tile Bayer (>2048 in BOTH width & height) exercising the 4-way corner seam at (2048, 2048).
    let bayer_2x2 = synth_mosaic(2112, 2112, CfaPattern::GRBG, [2.05, 1.0, 1.45], cam_to_srgb, false);
    let params_2x2 = RawRenderParams::from_meta(&bayer_2x2.meta);
    assert_gpu_cpu_parity(&bayer_2x2, &params_2x2, "Tiled Bayer 2x2 (>2048x2048)");

    // 4. Wide X-Trans (>2048 width, where tile origin 2048 % 6 != 0!) proving global 6×6 CFA phase alignment.
    let xtrans_wide =
        synth_mosaic(2148, 60, xtrans_pattern(), [1.95, 1.0, 1.65], cam_to_srgb, false);
    let params_xw = RawRenderParams::from_meta(&xtrans_wide.meta);
    assert_gpu_cpu_parity(&xtrans_wide, &params_xw, "Tiled X-Trans wide (>2048, phase % 6 != 0)");

    // 5. Wide LinearRgb (>693 width -> multi-tile 3-channel) proving tiled LinearRgb parity.
    let lw = 1500u32;
    let lh = 32u32;
    let mut lpx = Vec::with_capacity((lw * lh * 3) as usize);
    for y in 0..lh {
        for x in 0..lw {
            lpx.push(600 + ((x * 7) % 12000) as u16);
            lpx.push(700 + ((y * 250 + x * 3) % 12000) as u16);
            lpx.push(800 + (((lw - x) * 5) % 12000) as u16);
        }
    }
    let linear_wide = RawFrame {
        meta: RawMeta {
            width: lw,
            height: lh,
            active_rect: [3, 2, lw - 6, lh - 4],
            cfa: CfaPattern::LinearRgb,
            black_level: [512.0, 512.0, 512.0, 0.0],
            white_level: [16383.0, 16383.0, 16383.0, 16383.0],
            as_shot_wb: [1.7, 1.0, 1.35],
            cam_to_srgb,
            baseline_exposure_ev: 0.0,
            orientation: 1,
            make: "Apple".into(),
            model: "TiledLinearRgb".into(),
            as_shot_kelvin: None,
            as_shot_tint: None,
            dng_warp: None,
            dng_vignette: None,
            profile_tone_curve: None,
        },
        pixels: lpx,
    };
    let params_lw = RawRenderParams::from_meta(&linear_wide.meta);
    assert_gpu_cpu_parity(&linear_wide, &params_lw, "Tiled LinearRgb multi-tile");
}
