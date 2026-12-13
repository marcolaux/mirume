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
    assert!((r - 0.5).abs() < 0.02 && (g - 0.5).abs() < 0.02 && (b - 0.5).abs() < 0.02, "RAW center ({r}, {g}, {b})");
}
