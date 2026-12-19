//! Headless GPU integration test for `mirume-viewer`:
//! - Renders embedded previews onto an `Rgba16Float` surface via `ViewerLayer`
//!   (`mirume_gpu::Layer`).
//! - Verifies linear-light sRGB readback accuracy, aspect-fit letterbox bars,
//!   EXIF orientation on embedded RAW previews, neighbour prefetch latency
//!   (M1 pass bar: ≤100 ms), and clean idle settlement on missing/corrupt files.
//!
//! Skips (passes) when the machine has no GPU adapter.

use std::sync::Arc;
use std::time::{Duration, Instant};

use mirume_core::MediaKind;
use mirume_fsio::LocalFs;
use mirume_gpu::{FrameInfo, GpuContext, Layer, PxRect};
use mirume_media::{DecodedImage, DecoderScratch};
use mirume_viewer::{FsPreviewProvider, ViewerItem, ViewerLayer, ViewerModel, ViewerOptions, ViewerRenderer};

fn srgb_to_linear(v: u8) -> f32 {
    let c = f32::from(v) / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// Decodes IEEE-754 binary16 (f16) bits to f32 without an extra dev dependency.
fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from((bits >> 15) & 1) << 31;
    let exp = u32::from((bits >> 10) & 0x1F);
    let mant = u32::from(bits & 0x03FF);
    let out = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            // Subnormal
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

fn solid_jpeg(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..(w * h) {
        rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
    }
    DecoderScratch::new().encode_jpeg(&DecodedImage { width: w, height: h, rgba }, 90).expect("encode jpeg")
}

/// Builds a synthetic TIFF-based RAW with IFD0 orientation and a 1616×1080
/// embedded JPEG preview in IFD1 (plus dummy raw bytes at the tail).
fn synthetic_raw(preview_jpeg: &[u8], orientation: u16) -> Vec<u8> {
    let ifd0_at = 8u32;
    let ifd0_len = 2 + 12 + 4;
    let ifd1_at = ifd0_at + ifd0_len;
    let ifd1_len = 2 + 4 * 12 + 4;
    let preview_at = ifd1_at + ifd1_len;

    let mut out = Vec::new();
    out.extend_from_slice(b"II*\0");
    out.extend_from_slice(&ifd0_at.to_le_bytes());

    // IFD0: Orientation -> next IFD1
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&0x0112u16.to_le_bytes());
    out.extend_from_slice(&3u16.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&u32::from(orientation).to_le_bytes());
    out.extend_from_slice(&ifd1_at.to_le_bytes());

    // IFD1: embedded preview
    out.extend_from_slice(&4u16.to_le_bytes());
    for (tag, val) in [
        (0x0100u16, 1616u32),
        (0x0101u16, 1080u32),
        (0x0201u16, preview_at),
        (0x0202u16, preview_jpeg.len() as u32),
    ] {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&val.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(preview_jpeg);
    out.extend(std::iter::repeat_n(0xCC, 1024 * 1024));
    out
}

struct Offscreen {
    target: wgpu::Texture,
    view: wgpu::TextureView,
    readback: wgpu::Buffer,
    row_bytes: u32,
    w: u32,
    h: u32,
    format: wgpu::TextureFormat,
}

fn render_until_settled(
    gpu: &GpuContext,
    layer: &mut ViewerLayer,
    model: &mut ViewerModel,
    off: &Offscreen,
) -> (Duration, Vec<u8>) {
    let started = Instant::now();
    loop {
        model.publish();
        let info = FrameInfo {
            gpu,
            format: off.format,
            extended: true,
            viewport: PxRect { x: 0.0, y: 0.0, w: off.w as f32, h: off.h as f32 },
            time: started.elapsed(),
        };
        layer.prepare(&info);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &off.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            layer.draw(&mut pass);
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &off.target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo {
                buffer: &off.readback,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(off.row_bytes), rows_per_image: Some(off.h) },
            },
            wgpu::Extent3d { width: off.w, height: off.h, depth_or_array_layers: 1 },
        );
        gpu.queue.submit([encoder.finish()]);
        if !layer.animating() {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "viewer never settled");
        std::thread::sleep(Duration::from_millis(2));
    }
    let elapsed = started.elapsed();
    off.readback.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).expect("poll");
    let bytes = off.readback.slice(..).get_mapped_range().expect("mapped").to_vec();
    off.readback.unmap();
    (elapsed, bytes)
}

#[test]
fn renders_embedded_preview_on_rgba16float_prefetches_and_goes_idle() {
    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU, skipped: {e}");
            return;
        }
    };

    let dir = tempfile::tempdir().expect("tempdir");
    // Item 1: 1200×600 (2:1 landscape) warm orange JPEG.
    let jpg_path = dir.path().join("01.jpg");
    std::fs::write(&jpg_path, solid_jpeg(1200, 600, [210, 120, 40])).expect("write jpg");
    // Item 2: RAW with 1616×1080 embedded JPEG + orientation 6 (rotates to 1080×1616 portrait) cool teal.
    let raw_path = dir.path().join("02.arw");
    std::fs::write(&raw_path, synthetic_raw(&solid_jpeg(1616, 1080, [40, 180, 200]), 6)).expect("write raw");
    // Item 3: corrupt file -> settles to placeholder and goes idle.
    let bad_path = dir.path().join("03.jpg");
    std::fs::write(&bad_path, b"not a jpeg").expect("write bad");

    let items = Arc::new(vec![
        ViewerItem { id: 1, path: jpg_path, kind: MediaKind::Image, orientation: None },
        ViewerItem { id: 2, path: raw_path, kind: MediaKind::Raw, orientation: None },
        ViewerItem { id: 3, path: bad_path, kind: MediaKind::Image, orientation: None },
    ]);

    let (w, h) = (400u32, 400u32);
    let format = wgpu::TextureFormat::Rgba16Float;
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("viewer target"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    // Rgba16Float = 8 bytes per pixel.
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let row_bytes = (w * 8).div_ceil(align) * align;
    let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("viewer readback"),
        size: u64::from(row_bytes * h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let off = Offscreen { target, view, readback, row_bytes, w, h, format };

    let px_f32 = |buf: &[u8], x: u32, y: u32| -> [f32; 4] {
        let base = (y * off.row_bytes + x * 8) as usize;
        [
            f16_to_f32(u16::from_le_bytes([buf[base], buf[base + 1]])),
            f16_to_f32(u16::from_le_bytes([buf[base + 2], buf[base + 3]])),
            f16_to_f32(u16::from_le_bytes([buf[base + 4], buf[base + 5]])),
            f16_to_f32(u16::from_le_bytes([buf[base + 6], buf[base + 7]])),
        ]
    };

    let mut model = ViewerModel::new();
    model.set_items(items);
    model.set_current(Some(0));
    let provider = Arc::new(FsPreviewProvider::new(Arc::new(LocalFs)));
    let renderer = ViewerRenderer::new(&gpu.device, &gpu.queue, off.format, provider, ViewerOptions::default());
    let mut layer = ViewerLayer::new(renderer, model.view_slot());

    // 1) First preview (landscape 2:1 inside 400×400 -> y in [100, 300]).
    let (elapsed_first, buf1) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert!(layer.renderer().last_stats().ready);
    assert_eq!(layer.renderer().last_stats().image_size, Some((1200, 600)));
    assert!(
        elapsed_first < Duration::from_millis(250),
        "first preview took {:?} (debug build budget 250 ms; release ≤100 ms)",
        elapsed_first
    );
    let center = px_f32(&buf1, 200, 200);
    let exp = [srgb_to_linear(210), srgb_to_linear(120), srgb_to_linear(40)];
    for c in 0..3 {
        assert!((center[c] - exp[c]).abs() < 0.03, "channel {c}: got {}, expected {}", center[c], exp[c]);
    }
    // Top letterbox bar is dark background, not the image.
    let bar = px_f32(&buf1, 200, 20);
    assert!(bar[0] < 0.02 && bar[1] < 0.02 && bar[2] < 0.02, "letterbox bar {bar:?}");

    // Give neighbour prefetch a moment to finish decoding item 2 in the background.
    let wait_prefetch = Instant::now();
    while layer.renderer().loader_stats().decoded < 2 && wait_prefetch.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(2));
    }

    // 2) Step to item 2 (prefetched RAW embedded preview, rotated 90° CW -> 1080×1616 portrait).
    assert!(model.step(1));
    let (elapsed_step, buf2) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert!(layer.renderer().last_stats().ready);
    assert_eq!(layer.renderer().last_stats().image_size, Some((1080, 1616)));
    assert!(
        elapsed_step < Duration::from_millis(100),
        "prefetched RAW preview switch took {:?} (pass bar ≤100 ms)",
        elapsed_step
    );
    let center2 = px_f32(&buf2, 200, 200);
    let exp2 = [srgb_to_linear(40), srgb_to_linear(180), srgb_to_linear(200)];
    for c in 0..3 {
        assert!((center2[c] - exp2[c]).abs() < 0.03, "RAW channel {c}: got {}, expected {}", center2[c], exp2[c]);
    }
    // Left pillarbox bar is dark background because orientation 6 rotated 1616×1080 to portrait.
    let pillar = px_f32(&buf2, 20, 200);
    assert!(pillar[0] < 0.02 && pillar[1] < 0.02 && pillar[2] < 0.02, "pillarbox bar {pillar:?}");

    // 3) Step to item 3 (corrupt): settles to placeholder and goes completely idle.
    assert!(model.step(1));
    let (_, buf3) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert!(!layer.renderer().last_stats().ready);
    assert!(!layer.animating(), "failed item must settle to idle");
    let ph = px_f32(&buf3, 200, 200);
    assert!(ph[0] > 0.015 && ph[0] < 0.04, "placeholder pixel {ph:?}");
}

#[test]
fn progressive_raw_upgrade_renders_full_res_rgba16float() {
    use mirume_raw::color::Mat3;
    use mirume_raw::{CfaPattern, RawFrame, RawMeta};
    use mirume_viewer::{MemoryPreviews, RawProvider};

    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(_) => return,
    };

    struct SyntheticRawProvider;
    impl RawProvider for SyntheticRawProvider {
        fn unpack(&self, item: &ViewerItem) -> Option<RawFrame> {
            if item.kind != MediaKind::Raw {
                return None;
            }
            // Uniform bright warm-neutral Bayer frame (64×48) that demosaics to ~(0.5, 0.5, 0.5).
            let w = 64u32;
            let h = 48u32;
            let pixels = vec![8192u16; (w * h) as usize];
            Some(RawFrame {
                meta: RawMeta {
                    width: w,
                    height: h,
                    active_rect: [0, 0, w, h],
                    cfa: CfaPattern::RGGB,
                    black_level: [0.0; 4],
                    white_level: [16384.0; 4],
                    as_shot_wb: [1.0, 1.0, 1.0],
                    cam_to_srgb: Mat3::IDENTITY.to_f32(),
                    baseline_exposure_ev: 0.0,
                    orientation: 1,
                    make: "Test".into(),
                    model: "SyntheticRaw".into(),
                    as_shot_kelvin: None,
                    as_shot_tint: None,
                    dng_warp: None,
                    dng_vignette: None,
                    profile_tone_curve: None,
                },
                pixels,
            })
        }
    }

    let (w, h) = (200u32, 200u32);
    let format = wgpu::TextureFormat::Rgba16Float;
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("raw viewer target"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let row_bytes = (w * 8).div_ceil(align) * align;
    let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("raw viewer readback"),
        size: u64::from(row_bytes * h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let off = Offscreen { target, view, readback, row_bytes, w, h, format };

    let mut model = ViewerModel::new();
    model.set_items(Arc::new(vec![ViewerItem {
        id: 42,
        path: std::path::PathBuf::from("synthetic.dng"),
        kind: MediaKind::Raw,
        orientation: Some(1),
    }]));
    model.set_current(Some(0));

    let previews = Arc::new(MemoryPreviews::default());
    let renderer = ViewerRenderer::new_with_raw(
        &gpu.device,
        &gpu.queue,
        off.format,
        previews,
        Some(Arc::new(SyntheticRawProvider)),
        ViewerOptions::default(),
    );
    let mut layer = ViewerLayer::new(renderer, model.view_slot());

    let (_elapsed, buf) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let st = layer.renderer().last_stats();
    assert!(st.ready);
    assert!(st.full_raw, "expected progressive upgrade to full GPU RAW");
    assert_eq!(st.image_size, Some((64, 48)));
    assert!(!layer.animating(), "settled RAW must go idle");

    let base = (100 * off.row_bytes + 100 * 8) as usize;
    let r = f16_to_f32(u16::from_le_bytes([buf[base], buf[base + 1]]));
    let g = f16_to_f32(u16::from_le_bytes([buf[base + 2], buf[base + 3]]));
    let b = f16_to_f32(u16::from_le_bytes([buf[base + 4], buf[base + 5]]));
    let expected_auto = mirume_develop::base_curve::base_curve(0.5, 1.0, &mirume_develop::base_curve::adobe_default());
    assert!(
        (r - expected_auto).abs() < 0.02
            && (g - expected_auto).abs() < 0.02
            && (b - expected_auto).abs() < 0.02,
        "unedited RAW center should apply BaseToneCurve::Auto (~{expected_auto}), got ({r}, {g}, {b})"
    );

    // Switching BaseCharacteristics to Linear returns exact scene-linear 0.5.
    let linear_recipe = mirume_develop::EditRecipe {
        base: Some(mirume_develop::BaseCharacteristics {
            tone_curve: mirume_develop::BaseToneCurve::Linear,
            ..Default::default()
        }),
        ..Default::default()
    };
    model.set_recipe(linear_recipe, false);
    let (_elapsed, buf_lin) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let r_lin = f16_to_f32(u16::from_le_bytes([buf_lin[base], buf_lin[base + 1]]));
    let g_lin = f16_to_f32(u16::from_le_bytes([buf_lin[base + 2], buf_lin[base + 3]]));
    let b_lin = f16_to_f32(u16::from_le_bytes([buf_lin[base + 4], buf_lin[base + 5]]));
    assert!(
        (r_lin - 0.5).abs() < 0.02 && (g_lin - 0.5).abs() < 0.02 && (b_lin - 0.5).abs() < 0.02,
        "Linear RAW center should be scene-linear 0.5, got ({r_lin}, {g_lin}, {b_lin})"
    );

    // CompareMode::Before on an edited RAW shows the unedited BaseToneCurve::Auto base (~expected_auto).
    model.set_compare(mirume_viewer::CompareMode::Before);
    let (_elapsed, buf_before) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let r_bef = f16_to_f32(u16::from_le_bytes([buf_before[base], buf_before[base + 1]]));
    let g_bef = f16_to_f32(u16::from_le_bytes([buf_before[base + 2], buf_before[base + 3]]));
    let b_bef = f16_to_f32(u16::from_le_bytes([buf_before[base + 4], buf_before[base + 5]]));
    assert!(
        (r_bef - expected_auto).abs() < 0.02
            && (g_bef - expected_auto).abs() < 0.02
            && (b_bef - expected_auto).abs() < 0.02,
        "RAW Before compare should show unedited Auto base (~{expected_auto}), got ({r_bef}, {g_bef}, {b_bef})"
    );
}

fn make_offscreen(gpu: &GpuContext, w: u32, h: u32) -> Offscreen {
    let format = wgpu::TextureFormat::Rgba16Float;
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("viewer test target"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let row_bytes = (w * 8).div_ceil(align) * align;
    let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("viewer test readback"),
        size: u64::from(row_bytes * h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    Offscreen { target, view, readback, row_bytes, w, h, format }
}

fn read_px_f32(off: &Offscreen, buf: &[u8], x: u32, y: u32) -> [f32; 4] {
    let base = (y * off.row_bytes + x * 8) as usize;
    [
        f16_to_f32(u16::from_le_bytes([buf[base], buf[base + 1]])),
        f16_to_f32(u16::from_le_bytes([buf[base + 2], buf[base + 3]])),
        f16_to_f32(u16::from_le_bytes([buf[base + 4], buf[base + 5]])),
        f16_to_f32(u16::from_le_bytes([buf[base + 6], buf[base + 7]])),
    ]
}

fn render_one_frame(
    gpu: &GpuContext,
    layer: &mut ViewerLayer,
    model: &mut ViewerModel,
    off: &Offscreen,
) -> Vec<u8> {
    model.publish();
    let info = FrameInfo {
        gpu,
        format: off.format,
        extended: true,
        viewport: PxRect { x: 0.0, y: 0.0, w: off.w as f32, h: off.h as f32 },
        time: Duration::ZERO,
    };
    layer.prepare(&info);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &off.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        layer.draw(&mut pass);
    }
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo { texture: &off.target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        wgpu::TexelCopyBufferInfo {
            buffer: &off.readback,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(off.row_bytes), rows_per_image: Some(off.h) },
        },
        wgpu::Extent3d { width: off.w, height: off.h, depth_or_array_layers: 1 },
    );
    gpu.queue.submit([encoder.finish()]);
    off.readback.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).expect("poll");
    let bytes = off.readback.slice(..).get_mapped_range().expect("mapped").to_vec();
    off.readback.unmap();
    bytes
}

#[test]
fn compare_split_and_background_render_distinct_halves_and_surround() {
    use mirume_develop::{EditRecipe, Exposure};
    use mirume_viewer::{CompareMode, MemoryPreviews, ViewerBackground};

    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU, skipped: {e}");
            return;
        }
    };

    let off = make_offscreen(&gpu, 400, 400);
    // 2:1 landscape solid mid-grey (sRGB 120 -> linear ~0.188), occupies y in [100, 300].
    let (iw, ih) = (400u32, 200u32);
    let mut rgba = Vec::with_capacity((iw * ih * 4) as usize);
    for _ in 0..(iw * ih) {
        rgba.extend_from_slice(&[120, 120, 120, 255]);
    }
    let previews = Arc::new(MemoryPreviews(Arc::new(std::collections::HashMap::from([(
        1,
        DecodedImage { width: iw, height: ih, rgba },
    )]))));

    let mut model = ViewerModel::new();
    model.set_items(Arc::new(vec![ViewerItem {
        id: 1,
        path: std::path::PathBuf::from("grey.jpg"),
        kind: MediaKind::Image,
        orientation: Some(1),
    }]));
    model.set_current(Some(0));

    let boosted = EditRecipe {
        exposure: Some(Exposure { exposure: 1.5, ..Exposure::default() }),
        ..EditRecipe::default()
    };
    model.set_recipe(boosted, false);
    model.set_background(ViewerBackground::MidGrey);

    let renderer = ViewerRenderer::new(&gpu.device, &gpu.queue, off.format, previews, ViewerOptions::default());
    let mut layer = ViewerLayer::new(renderer, model.view_slot());

    let expected_before = srgb_to_linear(120);

    // 1) CompareMode::Off with +1.5 EV and MidGrey surround.
    let (_, buf_off) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let off_center = read_px_f32(&off, &buf_off, 200, 200);
    assert!(
        off_center[0] > expected_before * 2.2,
        "expected boosted After pixel > {}, got {}",
        expected_before * 2.2,
        off_center[0]
    );
    let off_bar = read_px_f32(&off, &buf_off, 200, 20);
    assert!(
        (off_bar[0] - 0.18).abs() < 0.01 && (off_bar[1] - 0.18).abs() < 0.01,
        "MidGrey surround bar {off_bar:?}"
    );

    // 2) CompareMode::Before shows untouched original with MidGrey surround.
    model.set_compare(CompareMode::Before);
    let (_, buf_before) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let before_center = read_px_f32(&off, &buf_before, 200, 200);
    assert!(
        (before_center[0] - expected_before).abs() < 0.02,
        "Before pixel {}, expected {}",
        before_center[0],
        expected_before
    );
    let before_bar = read_px_f32(&off, &buf_before, 200, 20);
    assert!((before_bar[0] - 0.18).abs() < 0.01, "Before MidGrey bar {before_bar:?}");

    // 3) CompareMode::Split { position: 0.5 } renders Before on left and After on right,
    //    and White surround across both halves of the letterbox bars.
    model.set_compare(CompareMode::Split { position: 0.5 });
    model.set_background(ViewerBackground::White);
    let (_, buf_split) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let left_px = read_px_f32(&off, &buf_split, 100, 200);
    let right_px = read_px_f32(&off, &buf_split, 300, 200);
    assert!(
        (left_px[0] - expected_before).abs() < 0.02,
        "Split left (Before) {}, expected {}",
        left_px[0],
        expected_before
    );
    assert!(
        right_px[0] > left_px[0] * 2.2,
        "Split right (After) {} should be markedly brighter than left (Before) {}",
        right_px[0],
        left_px[0]
    );
    let left_bar = read_px_f32(&off, &buf_split, 100, 20);
    let right_bar = read_px_f32(&off, &buf_split, 300, 20);
    assert!((left_bar[0] - 0.85).abs() < 0.01, "Split left White bar {left_bar:?}");
    assert!((right_bar[0] - 0.85).abs() < 0.01, "Split right White bar {right_bar:?}");
}

#[test]
fn histogram_slot_populates_updates_and_caches_at_idle() {
    use mirume_develop::{EditRecipe, Exposure, Histogram};
    use mirume_viewer::{HistogramSlot, MemoryPreviews};

    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU, skipped: {e}");
            return;
        }
    };

    fn mean_luma_bin(h: &Histogram) -> f64 {
        let mut weighted = 0u64;
        let mut total = 0u64;
        for (bin, &count) in h.luma.iter().enumerate() {
            weighted += (bin as u64) * u64::from(count);
            total += u64::from(count);
        }
        assert!(total > 0, "histogram must have non-zero pixel count");
        weighted as f64 / total as f64
    }

    let off = make_offscreen(&gpu, 256, 256);
    let (iw, ih) = (128u32, 128u32);
    let mut rgba = Vec::with_capacity((iw * ih * 4) as usize);
    for _ in 0..(iw * ih) {
        rgba.extend_from_slice(&[96, 96, 96, 255]);
    }
    let previews = Arc::new(MemoryPreviews(Arc::new(std::collections::HashMap::from([(
        7,
        DecodedImage { width: iw, height: ih, rgba },
    )]))));

    let shared_slot = HistogramSlot::new();
    let opts = ViewerOptions { histogram_slot: Some(shared_slot.clone()), ..ViewerOptions::default() };
    let renderer = ViewerRenderer::new(&gpu.device, &gpu.queue, off.format, previews, opts);
    let mut model = ViewerModel::new();
    model.set_items(Arc::new(vec![ViewerItem {
        id: 7,
        path: std::path::PathBuf::from("hist.jpg"),
        kind: MediaKind::Image,
        orientation: Some(1),
    }]));
    model.set_current(Some(0));
    let mut layer = ViewerLayer::new(renderer, model.view_slot());
    let layer_slot = layer.histogram_slot();

    // 1) want_histogram = false -> no histogram computed.
    render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert!(shared_slot.latest().is_none());
    assert!(layer_slot.latest().is_none());
    assert_eq!(layer.renderer().last_stats().histogram_computes, 0);

    // 2) Enable want_histogram -> computes once and publishes to HistogramSlot.
    model.set_want_histogram(true);
    render_until_settled(&gpu, &mut layer, &mut model, &off);
    let h1 = shared_slot.latest().expect("histogram populated");
    assert_eq!(layer.renderer().last_stats().histogram_computes, 1);
    let mean1 = mean_luma_bin(&h1);

    // 3) Subsequent idle frames must NOT recompute (cached by active_id, is_full, recipe_hash).
    let _ = render_one_frame(&gpu, &mut layer, &mut model, &off);
    let _ = render_one_frame(&gpu, &mut layer, &mut model, &off);
    assert_eq!(layer.renderer().last_stats().histogram_computes, 1);
    assert!(Arc::ptr_eq(&layer_slot.latest().expect("cached"), &h1));

    // 4) While wb_dragging = true, histogram must NOT recompute.
    let boosted = EditRecipe {
        exposure: Some(Exposure { exposure: 1.5, ..Exposure::default() }),
        ..EditRecipe::default()
    };
    model.set_recipe(boosted.clone(), true);
    render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert_eq!(layer.renderer().last_stats().histogram_computes, 1);
    assert!(Arc::ptr_eq(&shared_slot.latest().expect("still cached during drag"), &h1));

    // 5) On drag release (wb_dragging = false), histogram recomputes and shifts brighter.
    model.set_recipe(boosted, false);
    render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert_eq!(layer.renderer().last_stats().histogram_computes, 2);
    let h2 = shared_slot.latest().expect("updated histogram");
    let mean2 = mean_luma_bin(&h2);
    assert!(mean2 > mean1 + 30.0, "expected brighter histogram mean: {mean1} -> {mean2}");
}

fn read_px(off: &Offscreen, buf: &[u8], x: u32, y: u32) -> [f32; 4] {
    let base = (y * off.row_bytes + x * 8) as usize;
    [
        f16_to_f32(u16::from_le_bytes([buf[base], buf[base + 1]])),
        f16_to_f32(u16::from_le_bytes([buf[base + 2], buf[base + 3]])),
        f16_to_f32(u16::from_le_bytes([buf[base + 4], buf[base + 5]])),
        f16_to_f32(u16::from_le_bytes([buf[base + 6], buf[base + 7]])),
    ]
}

#[test]
fn multi_pane_viewer_viewports_fit_and_200pct_share_develop_without_overwrite() {
    use mirume_develop::{EditRecipe, Exposure};
    use mirume_viewer::{MemoryPreviews, ZoomMode};

    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU, skipped: {e}");
            return;
        }
    };

    // 128×128 image: outer border dark blue (30, 50, 140), inner 32×32 centre bright orange (220, 140, 40).
    let (iw, ih) = (128u32, 128u32);
    let mut rgba = Vec::with_capacity((iw * ih * 4) as usize);
    for y in 0..ih {
        for x in 0..iw {
            let in_center = (48..80).contains(&x) && (48..80).contains(&y);
            let c = if in_center { [220, 140, 40, 255] } else { [30, 50, 140, 255] };
            rgba.extend_from_slice(&c);
        }
    }
    let previews = Arc::new(MemoryPreviews(Arc::new(std::collections::HashMap::from([(
        11,
        DecodedImage { width: iw, height: ih, rgba },
    )]))));

    let (full_w, full_h) = (512u32, 256u32);
    let off = make_offscreen(&gpu, full_w, full_h);
    let mut renderer = ViewerRenderer::new(&gpu.device, &gpu.queue, off.format, previews, ViewerOptions::default());

    let items = Arc::new(vec![ViewerItem {
        id: 11,
        path: std::path::PathBuf::from("dual.jpg"),
        kind: MediaKind::Image,
        orientation: Some(1),
    }]);
    let recipe = EditRecipe {
        exposure: Some(Exposure { exposure: 0.5, ..Exposure::default() }),
        ..EditRecipe::default()
    };

    let mut fit_model = ViewerModel::new();
    fit_model.set_items(Arc::clone(&items));
    fit_model.set_current(Some(0));
    fit_model.set_recipe(recipe.clone(), false);
    fit_model.publish();
    let fit_view = fit_model.view_slot().latest().unwrap();

    let mut zoom_model = ViewerModel::new();
    zoom_model.set_items(items);
    zoom_model.set_current(Some(0));
    zoom_model.set_recipe(recipe, false);
    zoom_model.set_actual(2.0); // 200% zoom -> 256×256 fills pane; centre 32×32 becomes 64×64 (covers x=96..160 in pane)
    zoom_model.publish();
    let zoom_view = zoom_model.view_slot().latest().unwrap();

    let left_rect = [0.0, 0.0, 256.0, 256.0];
    let right_rect = [256.0, 0.0, 256.0, 256.0];

    let started = Instant::now();
    loop {
        renderer.prepare_rect(&fit_view, left_rect);
        renderer.prepare_secondary_viewport(2, &zoom_view, right_rect);
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &off.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            renderer.draw_viewport(&mut pass, 0, (full_w, full_h));
            renderer.draw_viewport(&mut pass, 2, (full_w, full_h));
        }
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &off.target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo {
                buffer: &off.readback,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(off.row_bytes), rows_per_image: Some(off.h) },
            },
            wgpu::Extent3d { width: off.w, height: off.h, depth_or_array_layers: 1 },
        );
        gpu.queue.submit([enc.finish()]);
        if !renderer.needs_frame() && renderer.last_stats().ready {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "multi-pane viewer never settled: needs_frame={}, stats={:?}, loader={:?}",
            renderer.needs_frame(),
            renderer.last_stats(),
            renderer.loader_stats()
        );
        std::thread::sleep(Duration::from_millis(2));
    }

    // Both panes shared the same (item_id, recipe_hash) developed Rgba16Float output:
    // DevelopEngine ran ONCE, not twice!
    assert_eq!(renderer.develop_renders(), 1, "DevelopEngine should run only once across panes");

    off.readback.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).expect("poll");
    let buf = off.readback.slice(..).get_mapped_range().expect("mapped").to_vec();
    off.readback.unmap();

    // Left pane (Fit -> 256×256 from 128×128 = 2×): corner (20, 20) is blue border; centre (128, 128) is orange.
    let left_corner = read_px(&off, &buf, 20, 20);
    let left_center = read_px(&off, &buf, 128, 128);
    assert!(left_corner[2] > left_corner[0] * 3.0, "left pane corner should be blue, got {left_corner:?}");
    assert!(left_center[0] > left_center[2] * 3.0, "left pane centre should be orange, got {left_center:?}");

    // Verify with a 4× zoom on right pane so (256+40, 128) is STILL inside the orange centre
    // while left pane (40, 128) is in the blue border — proving independent pane uniforms!
    zoom_model.set_actual(4.0);
    assert_eq!(zoom_model.zoom(), ZoomMode::Custom { scale: 4.0, pan: [0.0, 0.0] });
    zoom_model.publish();
    let zoom4_view = zoom_model.view_slot().latest().unwrap();

    renderer.prepare_rect(&fit_view, left_rect);
    renderer.prepare_secondary_viewport(2, &zoom4_view, right_rect);
    assert_eq!(renderer.develop_renders(), 1, "changing zoom must reuse cached developed texture");

    let mut enc = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &off.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        renderer.draw_viewport(&mut pass, 0, (full_w, full_h));
        renderer.draw_viewport(&mut pass, 2, (full_w, full_h));
    }
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo { texture: &off.target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        wgpu::TexelCopyBufferInfo {
            buffer: &off.readback,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(off.row_bytes), rows_per_image: Some(off.h) },
        },
        wgpu::Extent3d { width: off.w, height: off.h, depth_or_array_layers: 1 },
    );
    gpu.queue.submit([enc.finish()]);
    off.readback.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).expect("poll");
    let buf2 = off.readback.slice(..).get_mapped_range().expect("mapped").to_vec();
    off.readback.unmap();

    // At x=40 in left pane (Fit, 2×): u = 40/256 = 0.156 -> image x = 20 -> BLUE border!
    // At x=256+70 in right pane (4× zoom, 512 px wide): u = (128+70)/512 = 0.387 -> image x = 49.5 -> ORANGE centre!
    let p_left = read_px(&off, &buf2, 40, 128);
    let p_right = read_px(&off, &buf2, 256 + 70, 128);
    assert!(p_left[2] > p_left[0] * 3.0, "left pane must stay Fit (blue at x=40), got {p_left:?}");
    assert!(p_right[0] > p_right[2] * 3.0, "right pane must be 400% zoom (orange at x=256+70), got {p_right:?}");
}

#[test]
fn diagnostics_focus_peaking_clipping_zones_pointer_and_side_by_side() {
    use mirume_develop::{EditRecipe, Exposure};
    use mirume_viewer::{CompareMode, MemoryPreviews};

    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU, skipped: {e}");
            return;
        }
    };

    let (w, h) = (256u32, 256u32);
    let off = make_offscreen(&gpu, w, h);

    // Build a 256×256 synthetic test image:
    // - Top half (y < 128):
    //   - Left quarter (x < 64): pure black (0, 0, 0) -> shadow clip (Zone 0)
    //   - Second quarter (64..128): pure white (255, 255, 255) -> highlight clip (Zone X)
    //   - Sharp vertical edge at x = 64!
    //   - Right half (x >= 128): smooth horizontal linear gradient 40..200 (zero high-frequency edges!)
    // - Bottom half (y >= 128):
    //   - Left half (x < 128): Zone V mid-grey (sRGB 128 -> display luma ~0.502 -> floor(0.502 * 11) = 5!)
    //   - Right half (x >= 128): dark Zone I (sRGB 30 -> display luma ~0.118 -> floor(0.118 * 11) = 1!)
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let v = if y < 128 {
                if x < 64 {
                    0u8
                } else if x < 128 {
                    255u8
                } else {
                    (40 + ((x - 128) * 160 / 128)) as u8
                }
            } else if x < 128 {
                128u8
            } else {
                30u8
            };
            rgba.extend_from_slice(&[v, v, v, 255]);
        }
    }

    let previews = Arc::new(MemoryPreviews(Arc::new(std::collections::HashMap::from([(
        99,
        DecodedImage { width: w, height: h, rgba },
    )]))));
    let renderer = ViewerRenderer::new(&gpu.device, &gpu.queue, off.format, previews, ViewerOptions::default());
    let mut model = ViewerModel::new();
    model.set_items(Arc::new(vec![ViewerItem {
        id: 99,
        path: std::path::PathBuf::from("diag.jpg"),
        kind: MediaKind::Image,
        orientation: Some(1),
    }]));
    model.set_current(Some(0));
    let mut layer = ViewerLayer::new(renderer, model.view_slot());

    // 1) Focus Peaking (P): lights up the sharp vertical edge at x=64 in neon green, ignores smooth gradient at x=192.
    model.set_focus_peaking(true, 0.5);
    let (_, buf_fp) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let edge_px = read_px(&off, &buf_fp, 64, 64);
    let grad_px = read_px(&off, &buf_fp, 192, 64);
    assert!(
        edge_px[1] > 0.7 && edge_px[1] > edge_px[0] * 2.5 && edge_px[1] > edge_px[2] * 2.0,
        "focus peaking should mark sharp edge at x=64 in neon green, got {edge_px:?}"
    );
    assert!(
        (grad_px[0] - grad_px[1]).abs() < 0.02 && (grad_px[1] - grad_px[2]).abs() < 0.02,
        "focus peaking must ignore smooth gradient at x=192, got {grad_px:?}"
    );
    model.set_focus_peaking(false, 0.5);

    // 2) Clipping Warning (W): >= 0.998 red (x=96, y=64), <= 0.002 blue (x=32, y=64), mid-grey untouched (x=64, y=192).
    model.set_clipping_warning(true);
    let (_, buf_clip) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let hi_px = read_px(&off, &buf_clip, 96, 64);
    let lo_px = read_px(&off, &buf_clip, 32, 64);
    let mid_px = read_px(&off, &buf_clip, 64, 192);
    assert!(hi_px[0] > 0.95 && hi_px[1] < 0.05 && hi_px[2] < 0.05, "highlight clip must be red, got {hi_px:?}");
    assert!(lo_px[2] > 0.95 && lo_px[0] < 0.05 && lo_px[1] < 0.05, "shadow clip must be blue, got {lo_px:?}");
    assert!(
        (mid_px[0] - mid_px[1]).abs() < 0.02 && mid_px[0] > 0.15 && mid_px[0] < 0.30,
        "mid-grey must remain neutral under clipping warning, got {mid_px:?}"
    );
    model.set_clipping_warning(false);

    // 3) 11-Zone Ansel Adams Hatching: Zone V (bit 5) hatches mid-grey (bottom-left) ONLY, not dark Zone I (bottom-right).
    model.set_active_zones_mask(1u16 << 5);
    let (_, buf_z5) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let mut mid_hatched = 0u32;
    let mut mid_unhatched = 0u32;
    for dx in 0..12 {
        let p = read_px(&off, &buf_z5, 40 + dx, 192);
        let chroma = (p[0] - p[1]).abs().max((p[1] - p[2]).abs()).max((p[0] - p[2]).abs());
        if chroma > 0.05 {
            mid_hatched += 1;
        } else {
            mid_unhatched += 1;
        }
    }
    assert!(
        mid_hatched >= 4 && mid_unhatched >= 4,
        "Zone V should produce 6 px diagonal hatching on mid-grey (hatched={mid_hatched}, unhatched={mid_unhatched})"
    );
    for dx in 0..12 {
        let p = read_px(&off, &buf_z5, 180 + dx, 192);
        let chroma = (p[0] - p[1]).abs().max((p[1] - p[2]).abs()).max((p[0] - p[2]).abs());
        assert!(chroma < 0.02, "Zone I pixels must NOT be hatched when only Zone V is active, got {p:?}");
    }
    model.set_active_zones_mask(0);

    // 4) Non-blocking 3×3 pointer sample readback over Zone V mid-grey (u=0.25, v=0.75).
    model.set_pointer_uv(Some([0.25, 0.75]));
    let _ = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let sample = layer.renderer_mut().flush_pointer_sample().expect("pointer sample populated");
    assert_eq!(sample.zone, 5, "pointer over sRGB 128 should report Zone 5, got {sample:?}");
    assert!((sample.display_luma - 0.502).abs() < 0.04, "unexpected display_luma: {sample:?}");
    model.set_pointer_uv(None);

    // 5) CompareMode::SideBySide: left half = untouched Before, right half = +1.5 EV After.
    let boosted = EditRecipe {
        exposure: Some(Exposure { exposure: 1.5, ..Exposure::default() }),
        ..EditRecipe::default()
    };
    model.set_recipe(boosted, false);
    model.set_compare(CompareMode::SideBySide);
    let (_, buf_sbs) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    // Viewport 256×256 -> left sub-viewport [0..127], right sub-viewport [129..256].
    // Square 256×256 image fits inside 127×256 -> y in [64.5, 191.5]; bottom-left of image (mid-grey 128)
    // sits at x = 32, y = 160 in left half and x = 129 + 32 = 161, y = 160 in right half!
    let before_px = read_px(&off, &buf_sbs, 32, 160);
    let after_px = read_px(&off, &buf_sbs, 161, 160);
    let expected_before = srgb_to_linear(128);
    assert!(
        (before_px[0] - expected_before).abs() < 0.04,
        "SideBySide left half should be untouched Before (~{expected_before:.3}), got {before_px:?}"
    );
    assert!(
        after_px[0] > before_px[0] * 2.0,
        "SideBySide right half should be +1.5 EV After (> 2x Before {:.3}), got {after_px:?}",
        before_px[0]
    );
}

#[test]
fn live_graded_video_applies_develop_recipe_on_rgba16f() {
    use mirume_develop::{EditRecipe, Exposure};
    use mirume_viewer::MemoryPreviews;

    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU, skipped: {e}");
            return;
        }
    };

    let (w, h) = (128u32, 128u32);
    let off = make_offscreen(&gpu, w, h);

    // Build a synthetic NV12 mid-grey video frame (Y = 126, UV = 128 -> BT.709 neutral mid-grey).
    let y_plane = vec![126u8; (w * h) as usize];
    let uv_plane = vec![128u8; ((w / 2) * (h / 2) * 2) as usize];
    let desc = mirume_video::ColorDesc {
        width: w,
        height: h,
        layout: mirume_video::PlaneLayout::SemiPlanar2,
        alignment: mirume_video::BitAlignment::Unorm8,
        ..Default::default()
    };
    let cpu_frame = mirume_video::CpuVideoFrame {
        color: desc,
        plane_y: y_plane,
        stride_y: w,
        plane_u: Some(uv_plane),
        stride_u: w,
        chroma_size: (w / 2, h / 2),
        plane_v: None,
        stride_v: 0,
    };
    let gpu_frame = cpu_frame.upload(&gpu.device, &gpu.queue).expect("upload video frame");

    let previews = Arc::new(MemoryPreviews(Arc::new(std::collections::HashMap::new())));
    let mut renderer = ViewerRenderer::new(&gpu.device, &gpu.queue, off.format, previews, ViewerOptions::default());
    renderer.inject_video_frame(500, gpu_frame);

    let mut model = ViewerModel::new();
    model.set_items(Arc::new(vec![ViewerItem {
        id: 500,
        path: std::path::PathBuf::from("clip.mov"),
        kind: MediaKind::Video,
        orientation: Some(1),
    }]));
    model.set_current(Some(0));
    let mut layer = ViewerLayer::new(renderer, model.view_slot());

    // 1) Neutral video frame.
    let (_, buf_neutral) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert!(layer.renderer().last_stats().video_active);
    let neutral_px = read_px(&off, &buf_neutral, 64, 64);

    // 2) Live graded video with +1.5 EV exposure through Rgba16Float -> DevelopEngine.
    let boosted = EditRecipe {
        exposure: Some(Exposure { exposure: 1.5, ..Exposure::default() }),
        ..EditRecipe::default()
    };
    model.set_recipe(boosted, false);
    let (_, buf_graded) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let graded_px = read_px(&off, &buf_graded, 64, 64);
    assert!(
        graded_px[0] > neutral_px[0] * 2.0,
        "graded video should apply +1.5 EV live (neutral={neutral_px:?}, graded={graded_px:?})"
    );
}

#[test]
fn m5_m6_tool_edits_and_mask_overlay_invalidate_viewer_develop_cache() {
    use mirume_develop::{
        ColorBalance, ColorBalanceZone, EditRecipe, Exposure, MaskComponent, MaskLayer, MaskShape, SwiftMask,
    };
    use mirume_viewer::MemoryPreviews;

    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU, skipped: {e}");
            return;
        }
    };

    let (w, h) = (128u32, 128u32);
    let off = make_offscreen(&gpu, w, h);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..(w * h) {
        rgba.extend_from_slice(&[128, 128, 128, 255]);
    }
    let previews = Arc::new(MemoryPreviews(Arc::new(std::collections::HashMap::from([(
        77,
        DecodedImage { width: w, height: h, rgba },
    )]))));

    let renderer = ViewerRenderer::new(&gpu.device, &gpu.queue, off.format, previews, ViewerOptions::default());
    let mut model = ViewerModel::new();
    model.set_items(Arc::new(vec![ViewerItem {
        id: 77,
        path: std::path::PathBuf::from("m5_m6.jpg"),
        kind: MediaKind::Image,
        orientation: Some(1),
    }]));
    model.set_current(Some(0));
    let mut layer = ViewerLayer::new(renderer, model.view_slot());

    // 1) Baseline neutral render (fast path, 0 develop passes).
    let (_, buf0) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let p0 = read_px(&off, &buf0, 64, 64);
    assert_eq!(layer.renderer().develop_renders(), 0);

    // 2) Apply an M5/M6-only tool (`ColorBalance` master tint) with zero M4 `DevelopPlan` changes:
    //    must invalidate cache and run `DevelopEngine`.
    let cb_warm = EditRecipe {
        color_balance: Some(ColorBalance {
            master: ColorBalanceZone::new(30.0, 85.0, 0.0, 0.0),
            ..Default::default()
        }),
        ..EditRecipe::default()
    };
    model.set_recipe(cb_warm, false);
    let (_, buf1) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let p1 = read_px(&off, &buf1, 64, 64);
    assert_eq!(layer.renderer().develop_renders(), 1, "first M5 ColorBalance edit must run DevelopEngine");
    assert!(
        (p1[0] - p0[0]).abs() > 0.03 || (p1[2] - p0[2]).abs() > 0.03,
        "ColorBalance master tint must visibly shift neutral grey ({p0:?} -> {p1:?})"
    );

    // 3) Mutate only the ColorBalance hue (30° warm -> 240° cool blue):
    //    previously M4 `recipe_hash` collided here; `view_develop_hash` must invalidate!
    let cb_cool = EditRecipe {
        color_balance: Some(ColorBalance {
            master: ColorBalanceZone::new(240.0, 85.0, 0.0, 0.0),
            ..Default::default()
        }),
        ..EditRecipe::default()
    };
    model.set_recipe(cb_cool, false);
    let (_, buf2) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let p2 = read_px(&off, &buf2, 64, 64);
    assert_eq!(layer.renderer().develop_renders(), 2, "mutating ColorBalance hue must re-run DevelopEngine");
    assert!(
        p2[2] > p1[2] + 0.04,
        "shifting ColorBalance from 30 deg to 240 deg must boost blue channel ({p1:?} -> {p2:?})"
    );

    // 4) Add a full-frame MaskLayer with neutral-ish adjustments and toggle `M` Red Mask Overlay:
    //    toggling `mask_overlay_layer` on/off must re-render with the red overlay and restore cleanly.
    let mask = SwiftMask {
        components: vec![MaskComponent::new(MaskShape::Full)],
        feather: 0.0,
    };
    let layer_adj = EditRecipe {
        exposure: Some(Exposure { exposure: 0.1, ..Exposure::default() }),
        ..EditRecipe::default()
    };
    let layered = EditRecipe {
        mask_layers: Some(vec![MaskLayer::new("Layer 1", mask, layer_adj)]),
        ..EditRecipe::default()
    };
    model.set_recipe(layered, false);
    model.set_active_layer_index(Some(0));
    model.set_mask_overlay_layer(None);
    let (_, buf_no_ov) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let p_no_ov = read_px(&off, &buf_no_ov, 64, 64);
    assert!((p_no_ov[0] - p_no_ov[1]).abs() < 0.02, "without mask overlay, grey stays neutral: {p_no_ov:?}");

    model.set_mask_overlay_layer(Some(0));
    let (_, buf_ov) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let p_ov = read_px(&off, &buf_ov, 64, 64);
    assert!(
        p_ov[0] > p_ov[1] + 0.15 && p_ov[0] > p_ov[2] + 0.15,
        "toggling `M` mask overlay on layer 0 must composite red tint over covered pixels: {p_ov:?}"
    );

    model.set_mask_overlay_layer(None);
    let (_, buf_restored) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let p_restored = read_px(&off, &buf_restored, 64, 64);
    assert!(
        (p_restored[0] - p_no_ov[0]).abs() < 0.01 && (p_restored[1] - p_no_ov[1]).abs() < 0.01,
        "turning mask overlay off must restore clean image: {p_restored:?} vs {p_no_ov:?}"
    );
}

#[test]
fn preview_loader_eviction_recovers_developed_render_via_priority_requeue() {
    use mirume_develop::{EditRecipe, Exposure};
    use mirume_viewer::{LoaderOptions, MemoryPreviews};

    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(_) => return,
    };

    let off = make_offscreen(&gpu, 128, 128);
    let make_img = |v: u8| -> DecodedImage {
        let mut rgba = Vec::with_capacity(64 * 64 * 4);
        for _ in 0..(64 * 64) {
            rgba.extend_from_slice(&[v, v, v, 255]);
        }
        DecodedImage { width: 64, height: 64, rgba }
    };
    let previews = Arc::new(MemoryPreviews(Arc::new(std::collections::HashMap::from([
        (1, make_img(100)),
        (2, make_img(140)),
    ]))));

    // Tiny RAM LRU (`max_cached = 1`, no prefetch) while GPU cache holds 4 textures:
    // stepping 1 -> 2 evicts item 1 from RAM while keeping item 1 in `gpu_cache`.
    let opts = ViewerOptions {
        loader: LoaderOptions {
            threads: 1,
            max_cached: 1,
            prefetch_ahead: 0,
            prefetch_behind: 0,
            ..Default::default()
        },
        gpu_cache_slots: 4,
        ..Default::default()
    };
    let renderer = ViewerRenderer::new(&gpu.device, &gpu.queue, off.format, previews, opts);
    let mut model = ViewerModel::new();
    model.set_items(Arc::new(vec![
        ViewerItem { id: 1, path: "1.jpg".into(), kind: MediaKind::Image, orientation: Some(1) },
        ViewerItem { id: 2, path: "2.jpg".into(), kind: MediaKind::Image, orientation: Some(1) },
    ]));
    let boosted = EditRecipe {
        exposure: Some(Exposure { exposure: 1.5, ..Exposure::default() }),
        ..EditRecipe::default()
    };
    model.set_recipe(boosted, false);

    // 1) Settle item 1 (+1.5 EV).
    model.set_current(Some(0));
    let mut layer = ViewerLayer::new(renderer, model.view_slot());
    let (_, buf1) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let p1 = read_px(&off, &buf1, 64, 64);
    let unedited_1 = srgb_to_linear(100);
    assert!(p1[0] > unedited_1 * 2.2, "item 1 should render developed (+1.5 EV), got {p1:?}");

    // 2) Step to item 2 -> evicts item 1 from PreviewLoader RAM cache and replaces DevelopEngine active image.
    model.set_current(Some(1));
    let _ = render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert_eq!(layer.renderer().loader_stats().cached, 1);

    // 3) Step back to item 1 (still in gpu_cache, evicted from PreviewLoader RAM):
    //    must priority re-decode and render developed (+1.5 EV), NOT freeze on unedited before_tex!
    model.set_current(Some(0));
    let (_, buf1_back) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let p1_back = read_px(&off, &buf1_back, 64, 64);
    assert!(
        (p1_back[0] - p1[0]).abs() < 0.02,
        "stepping back after PreviewLoader eviction must recover developed output ({p1_back:?} vs {p1:?})"
    );
}

#[test]
fn crop_and_90deg_rotation_fill_viewport_without_baked_bars_and_crop_editing_unveils() {
    use mirume_develop::{EditRecipe, Geometry, NormalizedRect};
    use mirume_viewer::{ImageSizeSlot, MemoryPreviews, ViewerBackground};

    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(_) => return,
    };

    // 300×150 (2:1 landscape): inner 150×150 square (x in 75..225) is bright orange (220, 120, 40);
    // outer wings (x < 75 or x >= 225) are bright cyan (30, 190, 220).
    let (iw, ih) = (300u32, 150u32);
    let mut rgba = Vec::with_capacity((iw * ih * 4) as usize);
    for _y in 0..ih {
        for x in 0..iw {
            let c = if (75..225).contains(&x) { [220, 120, 40, 255] } else { [30, 190, 220, 255] };
            rgba.extend_from_slice(&c);
        }
    }
    let previews = Arc::new(MemoryPreviews(Arc::new(std::collections::HashMap::from([(
        1,
        DecodedImage { width: iw, height: ih, rgba },
    )]))));

    let size_slot = ImageSizeSlot::new();
    let opts = ViewerOptions { image_size_slot: Some(size_slot.clone()), ..Default::default() };
    let off = make_offscreen(&gpu, 300, 300);
    let renderer = ViewerRenderer::new(&gpu.device, &gpu.queue, off.format, previews, opts);
    let mut model = ViewerModel::new();
    model.set_items(Arc::new(vec![ViewerItem {
        id: 1,
        path: "crop.jpg".into(),
        kind: MediaKind::Image,
        orientation: Some(1),
    }]));
    model.set_current(Some(0));
    model.set_background(ViewerBackground::MidGrey);
    let mut layer = ViewerLayer::new(renderer, model.view_slot());

    // 1) 1:1 square crop (x=0.25, w=0.5 -> 150×150) inside 300×300 square viewport:
    //    must report (150, 150) and fill ALL four edges with orange (zero baked black bars!).
    let cropped_recipe = EditRecipe {
        geometry: Some(Geometry {
            crop: Some(NormalizedRect::new(0.25, 0.0, 0.5, 1.0)),
            ..Default::default()
        }),
        ..EditRecipe::default()
    };
    model.set_recipe(cropped_recipe, false);
    let (_, buf_crop) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert_eq!(size_slot.get(), Some((150, 150)));
    assert_eq!(layer.renderer().last_stats().image_size, Some((150, 150)));
    for (x, y) in [(150, 150), (150, 20), (20, 150), (280, 280)] {
        let px = read_px(&off, &buf_crop, x, y);
        assert!(
            px[0] > 0.5 && px[0] > px[2] * 3.0,
            "1:1 crop in square viewport must fill ({x}, {y}) with orange (no baked bars), got {px:?}"
        );
    }

    // 2) Interactive crop_editing = true: unveils full uncropped 300×150 frame so cyan wings are visible!
    model.set_crop_editing(true);
    let (_, buf_edit) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert_eq!(size_slot.get(), Some((300, 150)));
    let wing_px = read_px(&off, &buf_edit, 20, 150);
    let letterbox_px = read_px(&off, &buf_edit, 150, 20);
    assert!(wing_px[2] > wing_px[0] * 3.0, "crop_editing=true must unveil outer cyan wing, got {wing_px:?}");
    assert!((letterbox_px[0] - 0.18).abs() < 0.02, "crop_editing=true top bar must be MidGrey surround, got {letterbox_px:?}");
    model.set_crop_editing(false);

    // 3) 90° CW rotation (`quarter_turns = 1`, no crop): 300×150 -> 150×300 portrait,
    //    filling top/bottom (150, 20) with cyan wing and left/right pillarbox (20, 150) with MidGrey (not baked black!).
    let rotated_recipe = EditRecipe {
        geometry: Some(Geometry { quarter_turns: 1, ..Default::default() }),
        ..EditRecipe::default()
    };
    model.set_recipe(rotated_recipe, false);
    let (_, buf_rot) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert_eq!(size_slot.get(), Some((150, 300)));
    let top_portrait = read_px(&off, &buf_rot, 150, 20);
    let left_pillar = read_px(&off, &buf_rot, 20, 150);
    assert!(top_portrait[2] > top_portrait[0] * 3.0, "90deg portrait top should be cyan image pixel, got {top_portrait:?}");
    assert!((left_pillar[0] - 0.18).abs() < 0.02, "90deg portrait pillarbox must be MidGrey surround, got {left_pillar:?}");
}

#[test]
fn crop_editing_rotation_shows_dimmed_silhouette_outside_crop_and_clean_surround() {
    use mirume_develop::{EditRecipe, Geometry};
    use mirume_viewer::{MemoryPreviews, ViewerBackground};

    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(_) => return,
    };

    // 200×120 solid bright orange photo so inside-crop, rotated out-of-crop silhouette,
    // and MidGrey surround corners are unmistakably distinct.
    let (iw, ih) = (200u32, 120u32);
    let mut rgba = Vec::with_capacity((iw * ih * 4) as usize);
    for _ in 0..(iw * ih) {
        rgba.extend_from_slice(&[240, 120, 20, 255]);
    }
    let previews = Arc::new(MemoryPreviews(Arc::new(std::collections::HashMap::from([(
        1,
        DecodedImage { width: iw, height: ih, rgba },
    )]))));

    let off = make_offscreen(&gpu, 300, 300);
    let renderer = ViewerRenderer::new(&gpu.device, &gpu.queue, off.format, previews, ViewerOptions::default());
    let mut model = ViewerModel::new();
    model.set_items(Arc::new(vec![ViewerItem {
        id: 1,
        path: "straighten.jpg".into(),
        kind: MediaKind::Image,
        orientation: Some(1),
    }]));
    model.set_current(Some(0));
    model.set_background(ViewerBackground::MidGrey);
    // Zoom out slightly below Fit (scale = 1.0 on 200×120 in 300×300 -> rect [50, 90, 200, 120])
    // so all 4 rotated corners remain inside the viewport with generous surround margin.
    model.set_actual(1.0);

    let recipe = EditRecipe {
        geometry: Some(Geometry { angle: 20.0, ..Default::default() }),
        ..EditRecipe::default()
    };
    model.set_recipe(recipe, false);
    model.set_crop_editing(true);

    let mut layer = ViewerLayer::new(renderer, model.view_slot());
    let (_, buf) = render_until_settled(&gpu, &mut layer, &mut model, &off);

    // 1) Center pixel (150, 150) is inside the inscribed crop: full bright linear orange.
    let center = read_px(&off, &buf, 150, 150);
    assert!(center[0] > 0.75 && center[0] > center[2] * 20.0, "center must be bright orange, got {center:?}");

    // 2) Rotated top-right corner of the 200×120 rect (+90, -48 rotated +20° CW around (150, 150))
    //    lands at ≈ (251, 136), which is BOTH outside the inscribed crop AND outside the unrotated
    //    [50..250, 90..210] rect — it must be rendered as a visible dimmed orange silhouette!
    let (s, c) = 20.0_f32.to_radians().sin_cos();
    let wing_x = (150.0 + 90.0 * c - (-48.0) * s).round() as u32;
    let wing_y = (150.0 + 90.0 * s + (-48.0) * c).round() as u32;
    let wing = read_px(&off, &buf, wing_x, wing_y);
    assert!(
        wing[0] > 0.15 && wing[0] < center[0] * 0.45 && wing[0] > wing[2] * 10.0,
        "rotated corner outside crop at ({wing_x}, {wing_y}) must be dimmed orange silhouette, got {wing:?} (center={center:?})"
    );

    // 3) Empty corner wedge inside the unrotated rect [50..250, 90..210] where the rotated photo
    //    pulled away (e.g. top-left (55, 95)) must be clean MidGrey surround (~0.18), NOT black!
    let wedge = read_px(&off, &buf, 55, 95);
    assert!(
        (wedge[0] - 0.18).abs() < 0.02 && (wedge[1] - 0.18).abs() < 0.02 && (wedge[2] - 0.18).abs() < 0.02,
        "empty rotated corner wedge must be MidGrey surround (not black), got {wedge:?}"
    );
}

#[test]
fn as_shot_wb_slot_and_gpu_100pct_loupe_and_video_log_interpretation() {
    use mirume_develop::{BaseCharacteristics, EditRecipe, Exposure, LogInterpretation};
    use mirume_media::log_color::{LogCurve, LogProfile};
    use mirume_raw::color::Mat3;
    use mirume_raw::{CfaPattern, RawFrame, RawMeta};
    use mirume_viewer::{AsShotWbSlot, MemoryPreviews, RawProvider, ViewerDiagnostics};

    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(_) => return,
    };

    struct CalibratedRawProvider;
    impl RawProvider for CalibratedRawProvider {
        fn unpack(&self, item: &ViewerItem) -> Option<RawFrame> {
            if item.kind != MediaKind::Raw {
                return None;
            }
            Some(RawFrame {
                meta: RawMeta {
                    width: 32,
                    height: 32,
                    active_rect: [0, 0, 32, 32],
                    cfa: CfaPattern::RGGB,
                    black_level: [0.0; 4],
                    white_level: [16384.0; 4],
                    as_shot_wb: [1.9, 1.0, 1.4],
                    cam_to_srgb: Mat3::IDENTITY.to_f32(),
                    baseline_exposure_ev: 0.0,
                    orientation: 1,
                    make: "Test".into(),
                    model: "WbRaw".into(),
                    as_shot_kelvin: Some(4850.0),
                    as_shot_tint: Some(-9.5),
                    dng_warp: None,
                    dng_vignette: None,
                    profile_tone_curve: None,
                },
                pixels: vec![8192u16; 32 * 32],
            })
        }
    }

    // 1200×1200 image for 100% Loupe test: dark blue background with a 40×40 bright yellow
    // target at (300, 300) (u=0.25, v=0.25). In a 300×300 viewport (0.25x Fit), the target
    // spans only ±5 px around (75, 75), so (90, 75) is dark blue without Loupe and bright
    // yellow (±20 px at 1:1!) when 100% Loupe is enabled!
    let (lw, lh) = (1200u32, 1200u32);
    let mut loupe_rgba = Vec::with_capacity((lw * lh * 4) as usize);
    for y in 0..lh {
        for x in 0..lw {
            let hit = (280..320).contains(&x) && (280..320).contains(&y);
            let c = if hit { [245, 225, 30, 255] } else { [20, 35, 130, 255] };
            loupe_rgba.extend_from_slice(&c);
        }
    }
    let previews = Arc::new(MemoryPreviews(Arc::new(std::collections::HashMap::from([(
        2,
        DecodedImage { width: lw, height: lh, rgba: loupe_rgba },
    )]))));

    let wb_slot = AsShotWbSlot::new();
    let opts = ViewerOptions { as_shot_wb_slot: Some(wb_slot.clone()), ..Default::default() };
    let off = make_offscreen(&gpu, 300, 300);
    let renderer = ViewerRenderer::new_with_raw(
        &gpu.device,
        &gpu.queue,
        off.format,
        previews,
        Some(Arc::new(CalibratedRawProvider)),
        opts,
    );
    let mut model = ViewerModel::new();
    model.set_items(Arc::new(vec![
        ViewerItem { id: 1, path: "a.dng".into(), kind: MediaKind::Raw, orientation: Some(1) },
        ViewerItem { id: 2, path: "b.jpg".into(), kind: MediaKind::Image, orientation: Some(1) },
        ViewerItem { id: 3, path: "c.mov".into(), kind: MediaKind::Video, orientation: Some(1) },
    ]));

    // 1) RAW item populates AsShotWbSlot.
    model.set_current(Some(0));
    let mut layer = ViewerLayer::new(renderer, model.view_slot());
    let _ = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let (k, t) = wb_slot.get().expect("as-shot WB populated on RAW");
    assert!((k - 4850.0).abs() < 0.1 && (t - (-9.5)).abs() < 0.1);

    // 2) Non-RAW JPEG clears AsShotWbSlot to None; 100% Loupe magnifies (0.25, 0.25) to 1:1!
    model.set_current(Some(1));
    model.set_pointer_uv(Some([0.25, 0.25]));
    let (_, buf_no_loupe) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert_eq!(wb_slot.get(), None, "non-RAW item must clear AsShotWbSlot");
    let before_loupe = read_px(&off, &buf_no_loupe, 90, 75);
    assert!(before_loupe[2] > before_loupe[0] * 3.0, "without Loupe, (90, 75) is dark blue: {before_loupe:?}");

    model.set_diagnostics(ViewerDiagnostics {
        loupe_enabled: true,
        loupe_size_px: 100.0,
        ..Default::default()
    });
    let (_, buf_loupe) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let inside_loupe = read_px(&off, &buf_loupe, 90, 75);
    assert!(
        inside_loupe[0] > 0.7 && inside_loupe[1] > 0.6 && inside_loupe[2] < 0.1,
        "100% Loupe must magnify yellow target onto (90, 75) at 1:1 scale, got {inside_loupe:?}"
    );
    model.set_diagnostics(ViewerDiagnostics::default());
    model.set_pointer_uv(None);

    // Stepping back to cached RAW restores AsShotWbSlot immediately.
    model.set_current(Some(0));
    let _ = render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert!(wb_slot.get().is_some());

    // 3) Video linear cache reuse (1 texture allocation across multiple frames) & LogInterpretation::AsRecorded.
    model.set_current(Some(2));
    model.set_log_profile(Some(LogProfile::SonySLog3));
    // Encode 0% black floor in S-Log3 (~95/1023 -> 24/255): LUT maps black floor to ~0.0,
    // whereas AsRecorded skips the LUT and outputs the lifted raw LOG pedestal!
    let ped = (LogCurve::SonySLog3.code_value(0.0, 10) * 255.0).round() as u8;
    let make_slog_frame = || {
        let mut rgba = Vec::with_capacity(64 * 64 * 4);
        for _ in 0..(64 * 64) {
            rgba.extend_from_slice(&[ped, ped, ped, 255]);
        }
        let cpu = mirume_video::CpuVideoFrame {
            color: mirume_video::ColorDesc {
                width: 64,
                height: 64,
                range: mirume_video::ColorRange::Full,
                layout: mirume_video::PlaneLayout::SingleRgba,
                alignment: mirume_video::BitAlignment::Unorm8,
                ..Default::default()
            },
            plane_y: rgba,
            stride_y: 64 * 4,
            plane_u: None,
            stride_u: 0,
            chroma_size: (0, 0),
            plane_v: None,
            stride_v: 0,
        };
        cpu.upload(&gpu.device, &gpu.queue).expect("upload slog frame")
    };

    // Grade slightly so `ensure_video_linear_texture` runs across 4 consecutive frames.
    let slight_grade = EditRecipe {
        exposure: Some(Exposure { exposure: 0.2, ..Default::default() }),
        ..Default::default()
    };
    model.set_recipe(slight_grade.clone(), false);
    for _ in 0..4 {
        layer.renderer_mut().inject_video_frame(3, make_slog_frame());
        let _ = render_until_settled(&gpu, &mut layer, &mut model, &off);
    }
    assert_eq!(
        layer.renderer().video_linear_allocations(),
        1,
        "VideoLinearCache must reuse its Rgba16Float texture across same-size frames"
    );
    let (_, buf_auto) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let px_corrected = read_px(&off, &buf_auto, 150, 150);

    let as_recorded = EditRecipe {
        base: Some(BaseCharacteristics {
            log_interpretation: LogInterpretation::AsRecorded,
            ..Default::default()
        }),
        ..slight_grade
    };
    model.set_recipe(as_recorded, false);
    let (_, buf_raw_log) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    let px_as_recorded = read_px(&off, &buf_raw_log, 150, 150);
    assert!(
        px_as_recorded[0] > px_corrected[0] + 0.005,
        "LogInterpretation::AsRecorded must bypass S-Log3 LUT (corrected={px_corrected:?}, as_recorded={px_as_recorded:?})"
    );
    assert_eq!(
        layer.renderer().video_linear_allocations(),
        1,
        "toggling LogInterpretation must still reuse the existing VideoLinearCache texture"
    );
}

#[test]
fn whether_a_picture_carries_colour_is_read_from_its_data_not_its_name() {
    use mirume_raw::color::Mat3;
    use mirume_raw::{CfaPattern, RawFrame, RawMeta};
    use mirume_viewer::{MemoryPreviews, MonochromeSlot, RawProvider};

    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(_) => return,
    };

    // Item 1 is a monochrome sensor's RAW from a camera whose name does not say so;
    // item 2 a colour sensor's RAW whose camera rendered its preview in black and white.
    struct TwoSensors;
    impl RawProvider for TwoSensors {
        fn unpack(&self, item: &ViewerItem) -> Option<RawFrame> {
            if item.kind != MediaKind::Raw {
                return None;
            }
            Some(RawFrame {
                meta: RawMeta {
                    width: 32,
                    height: 32,
                    active_rect: [0, 0, 32, 32],
                    cfa: if item.id == 1 { CfaPattern::Monochrome } else { CfaPattern::RGGB },
                    black_level: [0.0; 4],
                    white_level: [16384.0; 4],
                    as_shot_wb: [1.0, 1.0, 1.0],
                    cam_to_srgb: Mat3::IDENTITY.to_f32(),
                    baseline_exposure_ev: 0.0,
                    orientation: 1,
                    make: "Test".into(),
                    model: "Plain Name".into(),
                    as_shot_kelvin: None,
                    as_shot_tint: None,
                    dng_warp: None,
                    dng_vignette: None,
                    profile_tone_curve: None,
                },
                pixels: vec![8192u16; 32 * 32],
            })
        }
    }

    let solid = |rgb: [u8; 3]| DecodedImage {
        width: 64,
        height: 64,
        rgba: (0..64 * 64).flat_map(|_| [rgb[0], rgb[1], rgb[2], 255]).collect(),
    };
    let previews = Arc::new(MemoryPreviews(Arc::new(std::collections::HashMap::from([
        (2, solid([90, 90, 90])),   // the colour RAW's black-and-white preview
        (3, solid([90, 90, 90])),   // a finished picture without colour
        (4, solid([90, 120, 60])),  // a finished picture with colour
    ]))));

    let slot = MonochromeSlot::new();
    let opts = ViewerOptions { monochrome_slot: Some(slot.clone()), ..Default::default() };
    let off = make_offscreen(&gpu, 128, 128);
    let renderer = ViewerRenderer::new_with_raw(
        &gpu.device,
        &gpu.queue,
        off.format,
        previews,
        Some(Arc::new(TwoSensors)),
        opts,
    );
    let mut model = ViewerModel::new();
    model.set_items(Arc::new(vec![
        ViewerItem { id: 1, path: "mono.dng".into(), kind: MediaKind::Raw, orientation: Some(1) },
        ViewerItem { id: 2, path: "colour.rw2".into(), kind: MediaKind::Raw, orientation: Some(1) },
        ViewerItem { id: 3, path: "grey.tif".into(), kind: MediaKind::Image, orientation: Some(1) },
        ViewerItem { id: 4, path: "colour.jpg".into(), kind: MediaKind::Image, orientation: Some(1) },
    ]));
    model.set_current(Some(0));
    let mut layer = ViewerLayer::new(renderer, model.view_slot());

    let _ = render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert_eq!(slot.get(), Some((1, true)), "a monochrome sensor is known from the RAW itself");
    assert_eq!(slot.for_item(1, MediaKind::Raw), Some(true));
    assert_eq!(slot.for_item(2, MediaKind::Raw), None, "and says nothing about another picture");

    model.set_current(Some(1));
    let _ = render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert_eq!(slot.get(), Some((2, false)), "a colour RAW stays one, whatever its preview looks like");

    model.set_current(Some(2));
    let _ = render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert_eq!(slot.get(), Some((3, true)), "a finished picture without colour is read from its pixels");

    model.set_current(Some(3));
    let _ = render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert_eq!(slot.get(), Some((4, false)), "and one with colour is not monochrome");

    // A colour RAW shown through its companion JPEG is a finished picture under the
    // RAW's id. The camera rendered that JPEG in black and white; it says nothing
    // about the sensor, so nothing is answered about the RAW.
    model.set_items(Arc::new(vec![ViewerItem {
        id: 2,
        path: "colour.jpg".into(),
        kind: MediaKind::Image,
        orientation: Some(1),
    }]));
    model.set_current(Some(0));
    let _ = render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert_eq!(slot.get(), Some((2, true)), "the companion's own pixels carry no colour");
    assert_eq!(slot.for_item(2, MediaKind::Image), Some(true));
    assert_eq!(slot.for_item(2, MediaKind::Raw), None, "which is no answer about the RAW's sensor");
}

#[test]
fn zero_copy_video_hover_preserves_zero_linear_allocations_and_samples_pointer() {
    use mirume_viewer::MemoryPreviews;

    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU, skipped: {e}");
            return;
        }
    };

    let (w, h) = (128u32, 128u32);
    let off = make_offscreen(&gpu, w, h);

    // Build a synthetic NV12 mid-grey video frame (Y = 126, UV = 128 -> BT.709 neutral mid-grey).
    let y_plane = vec![126u8; (w * h) as usize];
    let uv_plane = vec![128u8; ((w / 2) * (h / 2) * 2) as usize];
    let desc = mirume_video::ColorDesc {
        width: w,
        height: h,
        layout: mirume_video::PlaneLayout::SemiPlanar2,
        alignment: mirume_video::BitAlignment::Unorm8,
        ..Default::default()
    };
    let cpu_frame = mirume_video::CpuVideoFrame {
        color: desc,
        plane_y: y_plane,
        stride_y: w,
        plane_u: Some(uv_plane),
        stride_u: w,
        chroma_size: (w / 2, h / 2),
        plane_v: None,
        stride_v: 0,
    };
    let gpu_frame = cpu_frame.upload(&gpu.device, &gpu.queue).expect("upload video frame");

    let previews = Arc::new(MemoryPreviews(Arc::new(std::collections::HashMap::new())));
    let mut renderer = ViewerRenderer::new(&gpu.device, &gpu.queue, off.format, previews, ViewerOptions::default());
    renderer.inject_video_frame(501, gpu_frame);

    let mut model = ViewerModel::new();
    model.set_items(Arc::new(vec![ViewerItem {
        id: 501,
        path: std::path::PathBuf::from("hover_clip.mov"),
        kind: MediaKind::Video,
        orientation: Some(1),
    }]));
    model.set_current(Some(0));
    model.set_pointer_uv(Some([0.5, 0.5]));
    let mut layer = ViewerLayer::new(renderer, model.view_slot());

    let (_, buf) = render_until_settled(&gpu, &mut layer, &mut model, &off);
    assert!(layer.renderer().last_stats().video_active);
    assert_eq!(
        layer.renderer().video_linear_allocations(),
        0,
        "hovering over an unedited video must stay zero-copy (0 linear cache allocations)"
    );
    assert_eq!(
        layer.renderer().develop_renders(),
        0,
        "hovering over an unedited video must not reload DevelopEngine"
    );

    // Main video pixel still rendered cleanly, AND the 3x3 zero-copy pointer probe populated PointerSample!
    let center = read_px(&off, &buf, 64, 64);
    assert!(center[0] > 0.15 && center[0] < 0.35, "expected neutral mid-grey video pixel, got {center:?}");
    let sample = layer
        .renderer_mut()
        .flush_pointer_sample()
        .expect("zero-copy video pointer probe must populate PointerSampleSlot");
    assert!(
        (sample.display_luma - 0.5).abs() < 0.08,
        "expected mid-grey display_luma (~0.5), got {sample:?}"
    );
    assert_eq!(sample.zone, 5, "mid-grey video hover should report Zone 5, got {sample:?}");
}
