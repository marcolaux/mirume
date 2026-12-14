//! Measurement & regression suite comparing all 12 built-in `MonochromeStyle`
//! presets across Rust GPU (`DevelopEngine`), Rust CPU (`render_cpu_with_context`),
//! and (when `MIRUME_BW_MEASURE_DIR` is set) Swift `MirumeDevelop` ground-truth renders.

use std::path::PathBuf;

use mirume_develop::cpu::{DevelopContext, render_cpu_with_context};
use mirume_develop::pointwise::{decode_display_scalar, encode_display_scalar};
use mirume_develop::{
    AdaptiveTone, BlackAndWhite, DevelopEngine, DevelopView, EditRecipe, MomentsQuality, Monochrome, MonochromeStyle,
    Vignette,
};
use mirume_gpu::GpuContext;

const W: usize = 700;
const H: usize = 400;

fn build_synthetic_chart_srgb8() -> Vec<u8> {
    let patches: [(u8, u8, u8); 7] = [
        (220, 45, 45),   // Red
        (230, 205, 40),  // Yellow
        (45, 190, 65),   // Green
        (40, 195, 210),  // Cyan
        (45, 85, 225),   // Blue
        (205, 55, 185),  // Magenta
        (210, 155, 125), // Warm Skin
    ];
    let mut bytes = vec![255u8; W * H * 4];
    for y in 0..H {
        for x in 0..W {
            let i = (y * W + x) * 4;
            let (r, g, b) = if y < 100 {
                patches[(x / 100).min(6)]
            } else if y < 200 {
                let v = ((x as f64 / (W - 1) as f64) * 255.0).round() as u8;
                (v, v, v)
            } else if y < 300 {
                if x < 350 {
                    let fine = (x as f64 * 1.1).sin() * (y as f64 * 1.1).cos() * 10.0;
                    let med = (x as f64 * 0.18).sin() * (y as f64 * 0.18).cos() * 12.0;
                    let v = (128.0 + fine + med).round().clamp(0.0, 255.0) as u8;
                    (v, v, v)
                } else {
                    let v = if x < 525 { 20 } else { 235 };
                    (v, v, v)
                }
            } else {
                (128, 128, 128)
            };
            bytes[i] = r;
            bytes[i + 1] = g;
            bytes[i + 2] = b;
            bytes[i + 3] = 255;
        }
    }
    bytes
}

fn srgb8_to_linear_rgba(bytes: &[u8]) -> Vec<[f32; 4]> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| {
            [
                decode_display_scalar(f32::from(p[0]) / 255.0),
                decode_display_scalar(f32::from(p[1]) / 255.0),
                decode_display_scalar(f32::from(p[2]) / 255.0),
                1.0,
            ]
        })
        .collect()
}

fn linear_rgba_to_srgb8(src: &[[f32; 4]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() * 4);
    for p in src {
        out.push((encode_display_scalar(p[0]).clamp(0.0, 1.0) * 255.0).round() as u8);
        out.push((encode_display_scalar(p[1]).clamp(0.0, 1.0) * 255.0).round() as u8);
        out.push((encode_display_scalar(p[2]).clamp(0.0, 1.0) * 255.0).round() as u8);
        out.push(255);
    }
    out
}

fn patch_avg_rgb(buf: &[u8], x0: usize, y0: usize, x1: usize, y1: usize) -> [f64; 3] {
    let mut sum = [0.0f64; 3];
    let mut n = 0.0;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * W + x) * 4;
            sum[0] += f64::from(buf[i]);
            sum[1] += f64::from(buf[i + 1]);
            sum[2] += f64::from(buf[i + 2]);
            n += 1.0;
        }
    }
    [sum[0] / n, sum[1] / n, sum[2] / n]
}

fn patch_luma(buf: &[u8], x0: usize, y0: usize, x1: usize, y1: usize) -> f64 {
    let rgb = patch_avg_rgb(buf, x0, y0, x1, y1);
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

fn patch_luma_std(buf: &[u8], x0: usize, y0: usize, x1: usize, y1: usize) -> f64 {
    let mean = patch_luma(buf, x0, y0, x1, y1);
    let mut var = 0.0;
    let mut n = 0.0;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * W + x) * 4;
            let l = 0.2126 * f64::from(buf[i]) + 0.7152 * f64::from(buf[i + 1]) + 0.0722 * f64::from(buf[i + 2]);
            let d = l - mean;
            var += d * d;
            n += 1.0;
        }
    }
    (var / n).sqrt()
}

fn diff_stats(a: &[u8], b: &[u8]) -> (f64, f64, u8) {
    let mut diffs = Vec::with_capacity(W * H);
    let mut sum = 0.0f64;
    let mut max_d = 0u8;
    for (pa, pb) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0.iter()) {
        let dr = pa[0].abs_diff(pb[0]);
        let dg = pa[1].abs_diff(pb[1]);
        let db = pa[2].abs_diff(pb[2]);
        let d = dr.max(dg).max(db);
        sum += f64::from(d);
        max_d = max_d.max(d);
        diffs.push(d);
    }
    diffs.sort_unstable();
    let p95 = f64::from(diffs[(diffs.len() * 95) / 100]);
    (sum / diffs.len() as f64, p95, max_d)
}

#[test]
fn measure_bw_presets_against_swift_and_gpu_cpu_parity() {
    let measure_dir = std::env::var("MIRUME_BW_MEASURE_DIR").ok().map(PathBuf::from);
    let chart_srgb = if let Some(ref dir) = measure_dir {
        std::fs::read(dir.join("chart.raw")).unwrap_or_else(|_| build_synthetic_chart_srgb8())
    } else {
        build_synthetic_chart_srgb8()
    };
    assert_eq!(chart_srgb.len(), W * H * 4);
    let linear = srgb8_to_linear_rgba(&chart_srgb);

    let gpu_ctx = GpuContext::new_headless().ok();
    let mut engine = gpu_ctx.as_ref().map(|g| {
        let mut e = DevelopEngine::new(g.device.clone(), g.queue.clone());
        e.set_is_raw(false);
        e.load_rgba_f32(W as u32, H as u32, &linear, 1);
        e
    });

    if measure_dir.is_some() {
        eprintln!(
            "\n{:<14} | {:>16} | {:>16} | {:>11} | {:>11} | {:>11} | {:>11} | {:>11} | {:>13}",
            "Style",
            "GPU vs Swift",
            "CPU vs GPU",
            "RedΔ/BlueΔ",
            "Ramp D/M/L",
            "Corner(10)",
            "Ctr(350)",
            "TexStd S/R",
            "Tint(R-B) S/R"
        );
        eprintln!("{}", "-".repeat(132));
    }

    for style in MonochromeStyle::ALL {
        let recipe = style.recipe(false);
        let (cpu_lin, cw, ch) = render_cpu_with_context(
            &linear,
            W as u32,
            H as u32,
            &recipe,
            MomentsQuality::Full,
            DevelopContext::default(),
        );
        assert_eq!((cw as usize, ch as usize), (W, H));
        let cpu_srgb = linear_rgba_to_srgb8(&cpu_lin);

        let gpu_srgb = if let Some(ref mut eng) = engine {
            let tiles = eng.export_tiled(&recipe).expect("gpu export").0;
            linear_rgba_to_srgb8(&tiles.to_rgba_f32())
        } else {
            cpu_srgb.clone()
        };

        let (cg_mean, cg_p95, cg_max) = diff_stats(&cpu_srgb, &gpu_srgb);

        if let Some(ref dir) = measure_dir {
            let _ = std::fs::write(dir.join(format!("rust_gpu_{}.raw", style.as_str())), &gpu_srgb);
            let swift_path = dir.join(format!("swift_{}.raw", style.as_str()));
            if let Ok(swift_srgb) = std::fs::read(&swift_path) {
                let (gs_mean, gs_p95, gs_max) = diff_stats(&gpu_srgb, &swift_srgb);

                // Region diagnostics (Swift vs Rust GPU)
                let red_d = patch_luma(&gpu_srgb, 20, 20, 80, 80) - patch_luma(&swift_srgb, 20, 20, 80, 80);
                let blu_d = patch_luma(&gpu_srgb, 420, 20, 480, 80) - patch_luma(&swift_srgb, 420, 20, 480, 80);

                let r_dark = patch_luma(&gpu_srgb, 70, 120, 110, 180) - patch_luma(&swift_srgb, 70, 120, 110, 180);
                let r_mid = patch_luma(&gpu_srgb, 330, 120, 370, 180) - patch_luma(&swift_srgb, 330, 120, 370, 180);
                let r_lit = patch_luma(&gpu_srgb, 590, 120, 630, 180) - patch_luma(&swift_srgb, 590, 120, 630, 180);

                let cor_d = patch_luma(&gpu_srgb, 4, 380, 24, 396) - patch_luma(&swift_srgb, 4, 380, 24, 396);
                let ctr_d = patch_luma(&gpu_srgb, 330, 330, 370, 370) - patch_luma(&swift_srgb, 330, 330, 370, 370);

                let tex_s = patch_luma_std(&swift_srgb, 40, 220, 310, 280);
                let tex_r = patch_luma_std(&gpu_srgb, 40, 220, 310, 280);

                let s_mid_rgb = patch_avg_rgb(&swift_srgb, 330, 120, 370, 180);
                let r_mid_rgb = patch_avg_rgb(&gpu_srgb, 330, 120, 370, 180);
                let tint_s = s_mid_rgb[0] - s_mid_rgb[2];
                let tint_r = r_mid_rgb[0] - r_mid_rgb[2];

                eprintln!(
                    "{:<14} | {:>4.1}/{:>4.1}/{:>3} | {:>4.1}/{:>4.1}/{:>3} | {:>+5.1}/{:>+5.1} | {:>+3.0}/{:>+3.0}/{:>+3.0} | {:>+11.1} | {:>+11.1} | {:>5.1}/{:>5.1} | {:>+6.1}/{:>+6.1}",
                    style.as_str(),
                    gs_mean,
                    gs_p95,
                    gs_max,
                    cg_mean,
                    cg_p95,
                    cg_max,
                    red_d,
                    blu_d,
                    r_dark,
                    r_mid,
                    r_lit,
                    cor_d,
                    ctr_d,
                    tex_s,
                    tex_r,
                    tint_s,
                    tint_r,
                );
            }
        }
        // Always assert Rust GPU/CPU agree closely (ignoring grain hash seed differences if any).
        assert!(cg_p95 <= 2.0, "CPU/GPU divergence on {:?}: p95={cg_p95}, max={cg_max}", style);
    }
}

fn patch_luma_dims(buf: &[u8], w: usize, x0: usize, y0: usize, x1: usize, y1: usize) -> f64 {
    let mut sum = 0.0;
    let mut n = 0.0;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * w + x) * 4;
            sum += 0.2126 * f64::from(buf[i]) + 0.7152 * f64::from(buf[i + 1]) + 0.0722 * f64::from(buf[i + 2]);
            n += 1.0;
        }
    }
    sum / n
}

fn patch_std_and_corr(buf: &[u8], w: usize, x0: usize, y0: usize, x1: usize, y1: usize) -> (f64, f64, f64) {
    let mean = patch_luma_dims(buf, w, x0, y0, x1, y1);
    let mut var = 0.0;
    let mut cov = 0.0;
    let mut n = 0.0;
    let mut nc = 0.0;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * w + x) * 4;
            let l = 0.2126 * f64::from(buf[i]) + 0.7152 * f64::from(buf[i + 1]) + 0.0722 * f64::from(buf[i + 2]);
            let d = l - mean;
            var += d * d;
            n += 1.0;
            if x + 1 < x1 {
                let j = (y * w + x + 1) * 4;
                let l2 = 0.2126 * f64::from(buf[j]) + 0.7152 * f64::from(buf[j + 1]) + 0.0722 * f64::from(buf[j + 2]);
                cov += d * (l2 - mean);
                nc += 1.0;
            }
        }
    }
    let std = (var / n).sqrt();
    let corr = if var > 1e-9 { (cov / nc) / (var / n) } else { 0.0 };
    (mean, std, corr)
}

#[test]
fn measure_bw_presets_decomposed_diagnostics() {
    let Ok(dir_str) = std::env::var("MIRUME_BW_MEASURE_DIR") else {
        return;
    };
    let dir = PathBuf::from(dir_str);
    let chart_srgb = std::fs::read(dir.join("chart.raw")).expect("chart.raw");
    let linear = srgb8_to_linear_rgba(&chart_srgb);

    let gpu = GpuContext::new_headless().expect("headless gpu");
    let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    engine.set_is_raw(false);
    engine.load_rgba_f32(W as u32, H as u32, &linear, 1);

    // ---- 1. Grain-Free All 12 Presets vs Swift ----
    eprintln!("\n=== 1. ALL 12 PRESETS — GRAIN REMOVED (isolating Tone / Structure / AdaptiveTone / Protection / Vignette / Burn / Toning) ===");
    eprintln!(
        "{:<14} | {:>16} | {:>11} | {:>11} | {:>11} | {:>11} | {:>11}",
        "Style", "GPU vs Swift", "RedΔ/BlueΔ", "Ramp D/M/L", "Corner(10)", "Ctr(350)", "TexStd S/R"
    );
    eprintln!("{}", "-".repeat(100));
    for style in MonochromeStyle::ALL {
        let mut recipe = style.recipe(false);
        recipe.set_grain_full(None);
        let gpu_srgb = linear_rgba_to_srgb8(&engine.export_tiled(&recipe).expect("export").0.to_rgba_f32());
        let swift_srgb = std::fs::read(dir.join(format!("swift_nograin_{}.raw", style.as_str()))).expect("swift");
        let (mean, p95, max) = diff_stats(&gpu_srgb, &swift_srgb);
        let red_d = patch_luma(&gpu_srgb, 20, 20, 80, 80) - patch_luma(&swift_srgb, 20, 20, 80, 80);
        let blu_d = patch_luma(&gpu_srgb, 420, 20, 480, 80) - patch_luma(&swift_srgb, 420, 20, 480, 80);
        let r_dark = patch_luma(&gpu_srgb, 70, 120, 110, 180) - patch_luma(&swift_srgb, 70, 120, 110, 180);
        let r_mid = patch_luma(&gpu_srgb, 330, 120, 370, 180) - patch_luma(&swift_srgb, 330, 120, 370, 180);
        let r_lit = patch_luma(&gpu_srgb, 590, 120, 630, 180) - patch_luma(&swift_srgb, 590, 120, 630, 180);
        let cor_d = patch_luma(&gpu_srgb, 4, 380, 24, 396) - patch_luma(&swift_srgb, 4, 380, 24, 396);
        let ctr_d = patch_luma(&gpu_srgb, 330, 330, 370, 370) - patch_luma(&swift_srgb, 330, 330, 370, 370);
        let tex_s = patch_luma_std(&swift_srgb, 40, 220, 310, 280);
        let tex_r = patch_luma_std(&gpu_srgb, 40, 220, 310, 280);
        eprintln!(
            "{:<14} | {:>4.1}/{:>4.1}/{:>3} | {:>+5.1}/{:>+5.1} | {:>+3.0}/{:>+3.0}/{:>+3.0} | {:>+11.1} | {:>+11.1} | {:>5.1}/{:>5.1}",
            style.as_str(), mean, p95, max, red_d, blu_d, r_dark, r_mid, r_lit, cor_d, ctr_d, tex_s, tex_r
        );
    }

    // ---- 2. Grain Statistics (1:1 and 0.25x Fit View) ----
    eprintln!("\n=== 2. GRAIN STATISTICS ON UNIFORM GREY 128 (y=315..385, x=200..500) ===");
    eprintln!("{:<18} | {:>13} | {:>13} | {:>13}", "Preset / Scale", "Mean S/R", "StdDev S/R", "Lag1Corr S/R");
    eprintln!("{}", "-".repeat(66));
    for style in [
        MonochromeStyle::Fine,
        MonochromeStyle::Classic,
        MonochromeStyle::Pushed,
        MonochromeStyle::SoftPortrait,
        MonochromeStyle::Sepia,
    ] {
        let recipe = style.recipe(false);
        let gpu_srgb = linear_rgba_to_srgb8(&engine.export_tiled(&recipe).expect("export").0.to_rgba_f32());
        let swift_srgb = std::fs::read(dir.join(format!("swift_{}.raw", style.as_str()))).expect("swift");
        let (sm, ss, sc) = patch_std_and_corr(&swift_srgb, W, 200, 315, 500, 385);
        let (rm, rs, rc) = patch_std_and_corr(&gpu_srgb, W, 200, 315, 500, 385);
        eprintln!("{:<18} | {:>6.2}/{:>6.2} | {:>6.2}/{:>6.2} | {:>6.3}/{:>6.3}", style.as_str(), sm, rm, ss, rs, sc, rc);
    }
    // 0.25x Fit View render of Pushed (175x100) via DevelopEngine::render_into_view (exact live Viewer path)
    {
        let recipe = MonochromeStyle::Pushed.recipe(false);
        let (fw, fh) = (175u32, 100u32);
        let format = mirume_gpu::wgpu::TextureFormat::Rgba8UnormSrgb;
        let tex = gpu.device.create_texture(&mirume_gpu::wgpu::TextureDescriptor {
            label: Some("fit25 target"),
            size: mirume_gpu::wgpu::Extent3d { width: fw, height: fh, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: mirume_gpu::wgpu::TextureDimension::D2,
            format,
            usage: mirume_gpu::wgpu::TextureUsages::RENDER_ATTACHMENT | mirume_gpu::wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        engine.render_into_view(&view, format, (fw, fh), DevelopView::Fit, &recipe, MomentsQuality::Full);
        let row_bytes = (fw * 4).div_ceil(256) * 256;
        let buf = gpu.device.create_buffer(&mirume_gpu::wgpu::BufferDescriptor {
            label: Some("fit25 readback"),
            size: u64::from(row_bytes) * u64::from(fh),
            usage: mirume_gpu::wgpu::BufferUsages::COPY_DST | mirume_gpu::wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            mirume_gpu::wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: mirume_gpu::wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: Some(fh),
                },
            },
            mirume_gpu::wgpu::Extent3d { width: fw, height: fh, depth_or_array_layers: 1 },
        );
        gpu.queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(mirume_gpu::wgpu::MapMode::Read, move |r| { let _ = tx.send(r); });
        let _ = gpu.device.poll(mirume_gpu::wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let data = slice.get_mapped_range().unwrap();
        let mut fit_rgba = Vec::with_capacity((fw * fh * 4) as usize);
        for y in 0..fh as usize {
            let start = y * row_bytes as usize;
            fit_rgba.extend_from_slice(&data[start..start + (fw as usize * 4)]);
        }
        drop(data);
        buf.unmap();

        let swift_fit = std::fs::read(dir.join("swift_pushed_fit25.raw")).expect("swift fit25");
        let (sm, ss, sc) = patch_std_and_corr(&swift_fit, fw as usize, 50, 78, 125, 96);
        let (rm, rs, rc) = patch_std_and_corr(&fit_rgba, fw as usize, 50, 78, 125, 96);
        eprintln!("{:<18} | {:>6.2}/{:>6.2} | {:>6.2}/{:>6.2} | {:>6.3}/{:>6.3}", "pushed @0.25x Fit", sm, rm, ss, rs, sc, rc);
    }

    // ---- 3. Per-Stage Isolation Tests ----
    eprintln!("\n=== 3. ISOLATED STAGE DIAGNOSTICS VS SWIFT ===");
    eprintln!("{:<22} | {:>16} | {:>11} | {:>11} | {:>11}", "Case", "Mean/P95/Max", "Ramp D/M/L", "Corner(10)", "TexStd S/R");
    eprintln!("{}", "-".repeat(82));
    let bw_on = Some(BlackAndWhite { enabled: true, ..Default::default() });
    let iso_cases: Vec<(&str, EditRecipe)> = vec![
        (
            "iso_adaptive",
            EditRecipe {
                black_and_white: bw_on,
                adaptive_tone: Some(AdaptiveTone {
                    dynamic_brightness: -35.0,
                    amplify_whites: 0.0,
                    amplify_blacks: 30.0,
                    soft_contrast: 20.0,
                }),
                ..Default::default()
            },
        ),
        (
            "iso_structure",
            EditRecipe {
                black_and_white: bw_on,
                monochrome: Some(Monochrome { structure: 28.0, fine_structure: 12.0, ..Default::default() }),
                ..Default::default()
            },
        ),
        (
            "iso_fine",
            EditRecipe {
                black_and_white: bw_on,
                monochrome: Some(Monochrome { fine_structure: 15.0, ..Default::default() }),
                ..Default::default()
            },
        ),
        (
            "iso_vignette",
            EditRecipe {
                black_and_white: bw_on,
                vignette: Some(Vignette { amount: -25.0, ..Default::default() }),
                ..Default::default()
            },
        ),
        ("iso_lowkey_novig", {
            let mut r = MonochromeStyle::LowKey.recipe(false);
            r.set_vignette_full(None);
            r
        }),
        ("iso_dramatic_noprot", {
            let mut r = MonochromeStyle::Dramatic.recipe(false);
            r.protection = None;
            r
        }),
        ("iso_highkey_noprot", {
            let mut r = MonochromeStyle::HighKey.recipe(false);
            r.protection = None;
            r
        }),
    ];
    for (name, recipe) in iso_cases {
        let gpu_srgb = linear_rgba_to_srgb8(&engine.export_tiled(&recipe).expect("export").0.to_rgba_f32());
        let swift_srgb = std::fs::read(dir.join(format!("swift_{name}.raw"))).expect(name);
        let (mean, p95, max) = diff_stats(&gpu_srgb, &swift_srgb);
        let r_dark = patch_luma(&gpu_srgb, 70, 120, 110, 180) - patch_luma(&swift_srgb, 70, 120, 110, 180);
        let r_mid = patch_luma(&gpu_srgb, 330, 120, 370, 180) - patch_luma(&swift_srgb, 330, 120, 370, 180);
        let r_lit = patch_luma(&gpu_srgb, 590, 120, 630, 180) - patch_luma(&swift_srgb, 590, 120, 630, 180);
        let cor_d = patch_luma(&gpu_srgb, 4, 380, 24, 396) - patch_luma(&swift_srgb, 4, 380, 24, 396);
        let tex_s = patch_luma_std(&swift_srgb, 40, 220, 310, 280);
        let tex_r = patch_luma_std(&gpu_srgb, 40, 220, 310, 280);
        eprintln!(
            "{:<22} | {:>4.1}/{:>4.1}/{:>3} | {:>+3.0}/{:>+3.0}/{:>+3.0} | {:>+11.1} | {:>5.1}/{:>5.1}",
            name, mean, p95, max, r_dark, r_mid, r_lit, cor_d, tex_s, tex_r
        );
    }

    // ---- 4. RAW Stage-Order Impact (Rust Stage3 BaseCurve vs Swift Pre-Tonemapped CIRAWFilter) ----
    eprintln!("\n=== 4. RAW STAGE-ORDER DELTA (Rust is_raw=true [Adaptive/Struct BEFORE BaseCurve] vs Pre-BaseCurved [Swift order]) ===");
    eprintln!("{:<14} | {:>16} | {:>11} | {:>11}", "Style (RAW)", "Mean/P95/Max", "Ramp D/M/L", "TexStd Pre/Cur");
    eprintln!("{}", "-".repeat(64));
    // Synthetic scene-linear RAW input: scale linear chart by 1.8 so highlights reach 1.8 (headroom)
    let raw_linear: Vec<[f32; 4]> = linear.iter().map(|p| [p[0] * 1.8, p[1] * 1.8, p[2] * 1.8, 1.0]).collect();
    // Pre-apply BaseToneCurve::Auto (identity recipe with is_raw = true) to simulate CIRAWFilter output
    let (pre_curved, _, _) = render_cpu_with_context(
        &raw_linear,
        W as u32,
        H as u32,
        &EditRecipe::default(),
        MomentsQuality::Full,
        DevelopContext { is_raw: true, ..Default::default() },
    );
    let mut eng_raw = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    eng_raw.set_is_raw(true);
    eng_raw.load_rgba_f32(W as u32, H as u32, &raw_linear, 1);

    let mut eng_pre = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    eng_pre.set_is_raw(false);
    eng_pre.load_rgba_f32(W as u32, H as u32, &pre_curved, 1);

    for style in MonochromeStyle::ALL {
        let mut recipe = style.recipe(false);
        recipe.set_grain_full(None);
        let cur_srgb = linear_rgba_to_srgb8(&eng_raw.export_tiled(&recipe).expect("raw").0.to_rgba_f32());
        let pre_srgb = linear_rgba_to_srgb8(&eng_pre.export_tiled(&recipe).expect("pre").0.to_rgba_f32());
        let (mean, p95, max) = diff_stats(&cur_srgb, &pre_srgb);
        let r_dark = patch_luma(&cur_srgb, 70, 120, 110, 180) - patch_luma(&pre_srgb, 70, 120, 110, 180);
        let r_mid = patch_luma(&cur_srgb, 330, 120, 370, 180) - patch_luma(&pre_srgb, 330, 120, 370, 180);
        let r_lit = patch_luma(&cur_srgb, 590, 120, 630, 180) - patch_luma(&pre_srgb, 590, 120, 630, 180);
        let tex_p = patch_luma_std(&pre_srgb, 40, 220, 310, 280);
        let tex_c = patch_luma_std(&cur_srgb, 40, 220, 310, 280);
        eprintln!(
            "{:<14} | {:>4.1}/{:>4.1}/{:>3} | {:>+3.0}/{:>+3.0}/{:>+3.0} | {:>6.1}/{:>6.1}",
            style.as_str(), mean, p95, max, r_dark, r_mid, r_lit, tex_p, tex_c
        );
    }
}
