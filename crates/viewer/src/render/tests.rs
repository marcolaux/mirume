use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mirume_core::MediaKind;
use mirume_develop::{EditRecipe, Exposure};
use mirume_gpu::{GpuContext, Layer};
use mirume_media::{DecodedImage, DecoderScratch};
use mirume_raw::color::Mat3;
use mirume_raw::{CfaPattern, RawFrame, RawMeta};
use mirume_video::f16_to_f32;

use crate::loader::PreviewProvider;
use crate::model::{
    AsShotWbSlot, MagnifierRequest, ViewerBackground, ViewerDiagnostics, ViewerItem, ViewerModel,
    multi_grid_rects,
};
use crate::raw_loader::RawProvider;

use super::*;

struct TestTarget {
    target: wgpu::Texture,
    view: wgpu::TextureView,
    readback: wgpu::Buffer,
    row_bytes: u32,
    w: u32,
    h: u32,
}

fn make_target(gpu: &GpuContext, w: u32, h: u32) -> TestTarget {
    let format = wgpu::TextureFormat::Rgba16Float;
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("viewer unit target"),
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
        label: Some("viewer unit readback"),
        size: u64::from(row_bytes * h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    TestTarget { target, view, readback, row_bytes, w, h }
}

fn draw_and_read(
    gpu: &GpuContext,
    tgt: &TestTarget,
    clear_color: Option<wgpu::Color>,
    draw_fn: impl FnOnce(&mut wgpu::RenderPass<'_>),
) -> Vec<u8> {
    let mut enc = gpu.device.create_command_encoder(&Default::default());
    {
        let load = match clear_color {
            Some(c) => wgpu::LoadOp::Clear(c),
            None => wgpu::LoadOp::Load,
        };
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &tgt.view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        draw_fn(&mut pass);
    }
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &tgt.target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &tgt.readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(tgt.row_bytes),
                rows_per_image: Some(tgt.h),
            },
        },
        wgpu::Extent3d { width: tgt.w, height: tgt.h, depth_or_array_layers: 1 },
    );
    gpu.queue.submit([enc.finish()]);
    tgt.readback.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).expect("poll");
    let bytes = tgt.readback.slice(..).get_mapped_range().expect("mapped").to_vec();
    tgt.readback.unmap();
    bytes
}

fn px_f32(bytes: &[u8], row_bytes: u32, x: u32, y: u32) -> [f32; 4] {
    let i = (y * row_bytes + x * 8) as usize;
    [
        f16_to_f32(u16::from_le_bytes([bytes[i], bytes[i + 1]])),
        f16_to_f32(u16::from_le_bytes([bytes[i + 2], bytes[i + 3]])),
        f16_to_f32(u16::from_le_bytes([bytes[i + 4], bytes[i + 5]])),
        f16_to_f32(u16::from_le_bytes([bytes[i + 6], bytes[i + 7]])),
    ]
}

fn solid_img(w: u32, h: u32, rgba: [u8; 4]) -> DecodedImage {
    let mut buf = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..(w * h) {
        buf.extend_from_slice(&rgba);
    }
    DecodedImage { width: w, height: h, rgba: buf }
}

#[test]
fn shader_validates() {
    let src = super::WGSL;
    let module = naga::front::wgsl::parse_str(src)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap_or_else(|e| panic!("{e:?}"));
}

#[test]
fn companion_switch_recomputes_develop_and_wb_without_cache_collision() {
    let Ok(gpu) = GpuContext::new_headless() else { return };

    struct SplitKindPreview;
    impl PreviewProvider for SplitKindPreview {
        fn load(&self, item: &ViewerItem, _max_edge: u32, _scratch: &mut DecoderScratch) -> Option<DecodedImage> {
            let color = match item.kind {
                MediaKind::Raw => [240, 20, 20, 255],
                MediaKind::Image => [20, 20, 240, 255],
                _ => [128, 128, 128, 255],
            };
            Some(solid_img(64, 48, color))
        }
    }

    struct GreenRawProvider;
    impl RawProvider for GreenRawProvider {
        fn unpack(&self, item: &ViewerItem) -> Option<RawFrame> {
            if item.kind != MediaKind::Raw {
                return None;
            }
            let (w, h) = (64u32, 48u32);
            let mut pixels = vec![500u16; (w * h) as usize];
            for y in 0..h {
                for x in 0..w {
                    // RGGB: green sites at (odd, even) and (even, odd)
                    if (x % 2) != (y % 2) {
                        pixels[(y * w + x) as usize] = 14000;
                    }
                }
            }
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
                    model: "GreenRaw".into(),
                    as_shot_kelvin: Some(4800.0),
                    as_shot_tint: Some(2.0),
                    dng_warp: None,
                    dng_vignette: None,
                    profile_tone_curve: None,
                },
                pixels,
            })
        }
    }

    let tgt = make_target(&gpu, 160, 120);
    let wb_slot = AsShotWbSlot::new();
    let mut renderer = ViewerRenderer::new_with_raw(
        &gpu.device,
        &gpu.queue,
        wgpu::TextureFormat::Rgba16Float,
        Arc::new(SplitKindPreview),
        Some(Arc::new(GreenRawProvider)),
        ViewerOptions {
            as_shot_wb_slot: Some(wb_slot.clone()),
            gpu_cache_slots: 4,
            ..Default::default()
        },
    );

    let raw_item = ViewerItem {
        id: 10,
        path: PathBuf::from("/shot/10.arw"),
        kind: MediaKind::Raw,
        orientation: Some(1),
    };
    let jpg_item = ViewerItem {
        id: 10,
        path: PathBuf::from("/shot/10.jpg"),
        kind: MediaKind::Image,
        orientation: Some(1),
    };

    let mut model = ViewerModel::new();
    model.set_recipe(
        EditRecipe {
            exposure: Some(Exposure { exposure: 0.2, ..Exposure::default() }),
            ..Default::default()
        },
        false,
    );
    model.set_items(Arc::new(vec![raw_item.clone()]));
    model.set_current(Some(0));
    model.publish();

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let v = model.view_slot().latest().unwrap();
        let st = renderer.prepare(&v, (160.0, 120.0));
        if st.full_raw && !renderer.needs_frame() {
            break;
        }
        assert!(Instant::now() < deadline, "RAW never settled");
        std::thread::sleep(Duration::from_millis(2));
    }
    let raw_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
    let p_raw = px_f32(&raw_px, tgt.row_bytes, 80, 60);
    assert!(p_raw[1] > p_raw[2] + 0.15, "RAW must render green demosaic: {p_raw:?}");
    assert_eq!(wb_slot.get(), Some((4800.0, 2.0)));

    // Switch to companion JPEG with identical item.id = 10.
    model.set_items(Arc::new(vec![jpg_item]));
    model.set_current(Some(0));
    model.publish();

    let jpg_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let v = model.view_slot().latest().unwrap();
        let st = renderer.prepare(&v, (160.0, 120.0));
        if st.ready && !renderer.needs_frame() {
            break;
        }
        assert!(Instant::now() < jpg_deadline, "companion JPEG never settled");
        std::thread::sleep(Duration::from_millis(2));
    }
    let jpg_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
    let p_jpg = px_f32(&jpg_px, tgt.row_bytes, 80, 60);
    assert!(p_jpg[2] > p_jpg[1] + 0.25, "companion JPEG must render blue, not stale RAW: {p_jpg:?}");
    assert_eq!(wb_slot.get(), None);
    assert!(!renderer.last_stats().full_raw);

    // Toggle back to RAW: hits cached full-RAW rendition immediately without re-decoding.
    let uploads_before = renderer.last_stats().uploads;
    model.set_items(Arc::new(vec![raw_item]));
    model.set_current(Some(0));
    model.publish();
    let v = model.view_slot().latest().unwrap();
    let st_back = renderer.prepare(&v, (160.0, 120.0));
    assert!(st_back.ready && st_back.full_raw);
    assert_eq!(renderer.last_stats().uploads, uploads_before);
    assert_eq!(wb_slot.get(), Some((4800.0, 2.0)));
    let back_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
    let p_back = px_f32(&back_px, tgt.row_bytes, 80, 60);
    assert!(p_back[1] > p_back[2] + 0.15, "RAW toggle back must restore green demosaic: {p_back:?}");
}

#[test]
fn standin_thumbnail_eliminates_grey_flash_and_upgrades_to_preview() {
    let Ok(gpu) = GpuContext::new_headless() else { return };

    struct GatedPreview(Arc<AtomicBool>);
    impl PreviewProvider for GatedPreview {
        fn load(&self, _item: &ViewerItem, _max_edge: u32, _scratch: &mut DecoderScratch) -> Option<DecodedImage> {
            while !self.0.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(2));
            }
            Some(solid_img(64, 48, [10, 220, 30, 255]))
        }
    }

    let gate = Arc::new(AtomicBool::new(false));
    let tgt = make_target(&gpu, 160, 120);
    let mut renderer = ViewerRenderer::new_with_raw(
        &gpu.device,
        &gpu.queue,
        wgpu::TextureFormat::Rgba16Float,
        Arc::new(GatedPreview(Arc::clone(&gate))),
        None,
        ViewerOptions {
            standin_provider: Some(Arc::new(|_item: &ViewerItem| {
                Some(solid_img(32, 24, [255, 128, 10, 255]))
            })),
            ..Default::default()
        },
    );

    let mut model = ViewerModel::new();
    model.set_items(Arc::new(vec![ViewerItem {
        id: 1,
        path: PathBuf::from("a.jpg"),
        kind: MediaKind::Image,
        orientation: Some(1),
    }]));
    model.set_current(Some(0));
    model.publish();
    let v = model.view_slot().latest().unwrap();

    // Frame 0 while PreviewLoader is gated: must draw orange stand-in instead of grey placeholder.
    let st0 = renderer.prepare(&v, (160.0, 120.0));
    assert!(!st0.ready);
    assert!(renderer.needs_frame());
    let bytes0 = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
    let c0 = px_f32(&bytes0, tgt.row_bytes, 80, 60);
    assert!(c0[0] > 0.7 && c0[1] > 0.15 && c0[2] < 0.05, "frame 0 must show orange stand-in, got {c0:?}");

    // Release gate -> upgrades cleanly to full green preview.
    gate.store(true, Ordering::Release);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let st = renderer.prepare(&v, (160.0, 120.0));
        if st.ready && !renderer.needs_frame() {
            break;
        }
        assert!(Instant::now() < deadline, "preview never finished after gate release");
        std::thread::sleep(Duration::from_millis(2));
    }
    let bytes1 = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
    let c1 = px_f32(&bytes1, tgt.row_bytes, 80, 60);
    assert!(c1[1] > 0.6 && c1[0] < 0.05, "upgraded frame must show green preview, got {c1:?}");
}

#[test]
fn hero_transition_blends_backdrop_over_existing_grid_and_interpolates_rect() {
    let Ok(gpu) = GpuContext::new_headless() else { return };

    let tgt = make_target(&gpu, 200, 100);
    let mut renderer = ViewerRenderer::new_with_raw(
        &gpu.device,
        &gpu.queue,
        wgpu::TextureFormat::Rgba16Float,
        Arc::new(crate::loader::MemoryPreviews(Arc::new(HashMap::from([(
            1i64,
            solid_img(100, 100, [0, 200, 255, 255]),
        )])))),
        None,
        ViewerOptions::default(),
    );

    let mut model = ViewerModel::new();
    model.set_background(ViewerBackground::Black);
    model.set_items(Arc::new(vec![ViewerItem {
        id: 1,
        path: PathBuf::from("sq.jpg"),
        kind: MediaKind::Image,
        orientation: Some(1),
    }]));
    model.set_current(Some(0));
    model.publish();
    let v = model.view_slot().latest().unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let st = renderer.prepare(&v, (200.0, 100.0));
        if st.ready && !renderer.needs_frame() {
            break;
        }
        assert!(Instant::now() < deadline, "preview never loaded");
        std::thread::sleep(Duration::from_millis(2));
    }

    // Underlying "grid" color: bright magenta (1, 0, 1).
    let grid_bg = wgpu::Color { r: 1.0, g: 0.0, b: 1.0, a: 1.0 };
    let from_rect = [10.0, 10.0, 20.0, 20.0];
    let vp_rect = [0.0, 0.0, 200.0, 100.0];

    // At t = 0.0 (GridToViewer): surround alpha = 0 -> corner remains magenta; hero box (10..30, 10..30) shows cyan photo.
    renderer.prepare_rect_with_transition(
        &v,
        vp_rect,
        HeroTransitionParams {
            from_rect_px: from_rect,
            target_viewport_px: vp_rect,
            progress: 0.0,
            entering_viewer: true,
        },
    );
    // Seed target with grid_bg first, then blend Viewer on top via LoadOp::Load.
    let _ = draw_and_read(&gpu, &tgt, Some(grid_bg), |_| {});
    let b0 = draw_and_read(&gpu, &tgt, None, |pass| renderer.draw(pass));
    let corner0 = px_f32(&b0, tgt.row_bytes, 190, 90);
    let hero0 = px_f32(&b0, tgt.row_bytes, 20, 20);
    assert!((corner0[0] - 1.0).abs() < 0.02 && corner0[1] < 0.02 && (corner0[2] - 1.0).abs() < 0.02, "t=0 corner must stay magenta: {corner0:?}");
    assert!(hero0[1] > 0.5 && hero0[2] > 0.8 && hero0[0] < 0.05, "t=0 hero rect must show cyan photo: {hero0:?}");

    // At t = 0.5 (e = 0.875): Black backdrop blends 87.5% over magenta -> ~(0.125, 0.0, 0.125).
    renderer.prepare_rect_with_transition(
        &v,
        vp_rect,
        HeroTransitionParams {
            from_rect_px: from_rect,
            target_viewport_px: vp_rect,
            progress: 0.5,
            entering_viewer: true,
        },
    );
    let _ = draw_and_read(&gpu, &tgt, Some(grid_bg), |_| {});
    let bmid = draw_and_read(&gpu, &tgt, None, |pass| renderer.draw(pass));
    let corner_mid = px_f32(&bmid, tgt.row_bytes, 190, 90);
    assert!((corner_mid[0] - 0.125).abs() < 0.02 && (corner_mid[2] - 0.125).abs() < 0.02, "t=0.5 surround must crossfade 87.5% to black: {corner_mid:?}");

    // At t = 1.0 (GridToViewer): surround is opaque black, resting square (50..150, 0..100) is cyan.
    renderer.prepare_rect_with_transition(
        &v,
        vp_rect,
        HeroTransitionParams {
            from_rect_px: from_rect,
            target_viewport_px: vp_rect,
            progress: 1.0,
            entering_viewer: true,
        },
    );
    let _ = draw_and_read(&gpu, &tgt, Some(grid_bg), |_| {});
    let b1 = draw_and_read(&gpu, &tgt, None, |pass| renderer.draw(pass));
    let corner1 = px_f32(&b1, tgt.row_bytes, 190, 90);
    let center1 = px_f32(&b1, tgt.row_bytes, 100, 50);
    assert!(corner1[0] < 0.01 && corner1[2] < 0.01, "t=1 corner must be black: {corner1:?}");
    assert!(center1[1] > 0.5 && center1[2] > 0.8, "t=1 center must be cyan photo: {center1:?}");
}

#[test]
fn gpu_magnifier_renders_smooth_keystone_pixelated_eyedropper_and_fallbacks() {
    let Ok(gpu) = GpuContext::new_headless() else { return };

    // 600×600 image: dark blue everywhere, with:
    // - a 40×40 bright yellow square centered at (150, 150) -> norm (0.25, 0.25)
    // - single-pixel target at (450, 450) -> norm (0.7508, 0.7508): red at (450, 450),
    //   green at (451, 450), white at (450, 451)
    let (w, h) = (600u32, 600u32);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let c = if (130..170).contains(&x) && (130..170).contains(&y) {
                [245, 225, 20, 255]
            } else if x == 450 && y == 450 {
                [245, 20, 20, 255]
            } else if x == 451 && y == 450 {
                [20, 240, 20, 255]
            } else if x == 450 && y == 451 {
                [245, 245, 245, 255]
            } else {
                [15, 30, 130, 255]
            };
            rgba.extend_from_slice(&c);
        }
    }

    let tgt = make_target(&gpu, 300, 300);
    let mut renderer = ViewerRenderer::new_with_raw(
        &gpu.device,
        &gpu.queue,
        wgpu::TextureFormat::Rgba16Float,
        Arc::new(crate::loader::MemoryPreviews(Arc::new(HashMap::from([(
            1i64,
            DecodedImage { width: w, height: h, rgba },
        )])))),
        None,
        ViewerOptions::default(),
    );

    let mut model = ViewerModel::new();
    model.set_background(ViewerBackground::Black);

    // 1) Graceful fallback when no item / texture is loaded yet.
    model.set_magnifier(Some(MagnifierRequest {
        norm_pos: [0.5, 0.5],
        center_px: [150.0, 150.0],
        radius_px: 40.0,
        zoom: 4.0,
        pixelated: false,
    }));
    model.publish();
    let empty_v = model.view_slot().latest().unwrap();
    let st_empty = renderer.prepare(&empty_v, (300.0, 300.0));
    assert!(!st_empty.ready);
    let empty_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
    let empty_center = px_f32(&empty_px, tgt.row_bytes, 150, 150);
    assert!(empty_center[0] < 0.02 && empty_center[1] < 0.02 && empty_center[2] < 0.02);

    // Load item and apply a small develop recipe so `developed_cache` (Rgba16Float) is active.
    model.set_items(Arc::new(vec![ViewerItem {
        id: 1,
        path: PathBuf::from("mag.jpg"),
        kind: MediaKind::Image,
        orientation: Some(1),
    }]));
    model.set_current(Some(0));
    model.set_recipe(
        EditRecipe {
            exposure: Some(Exposure { exposure: 0.1, ..Exposure::default() }),
            ..Default::default()
        },
        false,
    );
    model.set_magnifier(None);
    model.publish();

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let v = model.view_slot().latest().unwrap();
        let st = renderer.prepare(&v, (300.0, 300.0));
        if st.ready && !renderer.needs_frame() {
            break;
        }
        assert!(Instant::now() < deadline, "preview never settled");
        std::thread::sleep(Duration::from_millis(2));
    }

    // 2) Keystone smooth 4× magnifier centered on (200, 200) sampling norm (0.25, 0.25).
    //    Also enable 100% loupe to confirm circular magnifier takes priority.
    //    In 300×300 Fit (0.5×), the 40×40 yellow square is ±10 px on canvas; at 4× Keystone
    //    zoom it expands to ±40 px -> pixel (225, 200) inside the r=45 lens is bright yellow,
    //    while pixel (255, 200) outside the circular lens remains dark blue!
    model.set_diagnostics(ViewerDiagnostics {
        loupe_enabled: true,
        loupe_size_px: 120.0,
        ..Default::default()
    });
    model.set_pointer_uv(Some([0.75, 0.25]));
    model.set_magnifier(Some(MagnifierRequest {
        norm_pos: [0.25, 0.25],
        center_px: [200.0, 200.0],
        radius_px: 32.0,
        zoom: 4.0,
        pixelated: false,
    }));
    model.publish();
    let v_ks = model.view_slot().latest().unwrap();
    renderer.prepare(&v_ks, (300.0, 300.0));
    let ks_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
    let ks_center = px_f32(&ks_px, tgt.row_bytes, 200, 200);
    let ks_mag_offset = px_f32(&ks_px, tgt.row_bytes, 225, 200);
    let ks_aa_edge = px_f32(&ks_px, tgt.row_bytes, 222, 222); // dist ≈ 31.82 on r=32 -> ~76% yellow + ~24% blue
    let ks_outside_circle = px_f32(&ks_px, tgt.row_bytes, 236, 200);
    assert!(
        ks_center[0] > 0.7 && ks_center[1] > 0.6 && ks_center[2] < 0.05,
        "Keystone magnifier center must be yellow: {ks_center:?}"
    );
    assert!(
        ks_mag_offset[0] > 0.7 && ks_mag_offset[1] > 0.6 && ks_mag_offset[2] < 0.05,
        "Keystone 4x zoom must keep (225, 200) inside yellow square: {ks_mag_offset:?}"
    );
    assert!(
        ks_aa_edge[0] > 0.35 && ks_aa_edge[0] < ks_center[0] * 0.9 && ks_aa_edge[2] > ks_center[2] + 0.03,
        "1 px anti-aliased circular edge at r=32 must blend yellow and blue: {ks_aa_edge:?}"
    );
    assert!(
        ks_outside_circle[2] > ks_outside_circle[0] * 3.0,
        "Outside circular Keystone lens must stay dark blue canvas: {ks_outside_circle:?}"
    );

    // 3) Eyedropper pixelated magnifier (`pixelated = true`, `zoom = 6.0`, `radius_px = 45.0`):
    //    `block_px = (45 * 6 / 30).max(6) = 9.0` px per texel -> 10×10 crisp pixel neighborhood!
    //    Sampling norm (450.5/600, 450.5/600) centered at (150, 150):
    //    - (150, 150) & (152, 150) are inside the 9×9 red center block -> pure red!
    //    - (159, 150) (+9 px = +1 texel right) is inside the green block (451, 450) -> pure green!
    //    - (150, 159) (+9 px = +1 texel down) is inside the white block (450, 451) -> white!
    //    - (200, 150) (outside radius 45) remains dark blue canvas!
    model.set_diagnostics(ViewerDiagnostics::default());
    model.set_pointer_uv(None);
    model.set_magnifier(Some(MagnifierRequest {
        norm_pos: [450.5 / 600.0, 450.5 / 600.0],
        center_px: [150.0, 150.0],
        radius_px: 45.0,
        zoom: 6.0,
        pixelated: true,
    }));
    model.publish();
    let v_eye = model.view_slot().latest().unwrap();
    renderer.prepare(&v_eye, (300.0, 300.0));
    let eye_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
    let eye_c0 = px_f32(&eye_px, tgt.row_bytes, 150, 150);
    let eye_c1 = px_f32(&eye_px, tgt.row_bytes, 152, 150);
    let eye_grid = px_f32(&eye_px, tgt.row_bytes, 154, 150);
    let eye_right = px_f32(&eye_px, tgt.row_bytes, 159, 150);
    let eye_down = px_f32(&eye_px, tgt.row_bytes, 150, 159);
    let eye_outside = px_f32(&eye_px, tgt.row_bytes, 200, 150);
    assert!(eye_c0[0] > 0.7 && eye_c0[1] < 0.05 && eye_c0[2] < 0.05, "center red block: {eye_c0:?}");
    assert!(eye_c1[0] > 0.7 && eye_c1[1] < 0.05 && eye_c1[2] < 0.05, "nearest-neighbor unblurred block: {eye_c1:?}");
    assert!(
        eye_grid[1] < eye_right[1] - 0.15 && eye_grid[0] > eye_right[0] + 0.01,
        "1 px hairline pixel grid line at block boundary (154, 150): {eye_grid:?} vs {eye_right:?}"
    );
    assert!(eye_right[1] > 0.6 && eye_right[0] < 0.05 && eye_right[2] < 0.05, "adjacent green pixel block: {eye_right:?}");
    assert!(eye_down[0] > 0.7 && eye_down[1] > 0.7 && eye_down[2] > 0.7, "adjacent white pixel block: {eye_down:?}");
    assert!(eye_outside[2] > eye_outside[0] * 3.0, "outside eyedropper lens must remain dark blue: {eye_outside:?}");

    // 4) Zoomed-in mode + offset pane viewport (`[60, 40, 220, 220]`): swapchain `center_px`
    //    renders accurately at swapchain pixel `(180, 160)` and clips cleanly at pane edges.
    model.set_actual(2.0);
    model.set_magnifier(Some(MagnifierRequest {
        norm_pos: [0.25, 0.25],
        center_px: [180.0, 160.0],
        radius_px: 30.0,
        zoom: 4.0,
        pixelated: false,
    }));
    model.publish();
    let v_zoom = model.view_slot().latest().unwrap();
    let offset_vp = [60.0, 40.0, 220.0, 220.0];
    renderer.prepare_rect(&v_zoom, offset_vp);
    let zoom_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| {
        pass.set_viewport(60.0, 40.0, 220.0, 220.0, 0.0, 1.0);
        pass.set_scissor_rect(60, 40, 220, 220);
        renderer.draw(pass);
    });
    let zoom_center = px_f32(&zoom_px, tgt.row_bytes, 180, 160);
    let zoom_outside_pane = px_f32(&zoom_px, tgt.row_bytes, 20, 20);
    assert!(zoom_center[0] > 0.7 && zoom_center[1] > 0.6, "zoomed + offset pane center must be yellow: {zoom_center:?}");
    assert!(zoom_outside_pane[0] < 0.02 && zoom_outside_pane[2] < 0.02, "outside pane stays clear black: {zoom_outside_pane:?}");

    // 5) ViewerLayer::set_magnifier_override overrides published view cleanly and updates animating().
    model.set_fit();
    model.set_magnifier(None);
    model.publish();
    let mut layer = ViewerLayer::new(renderer, model.view_slot());
    let frame = mirume_gpu::FrameInfo {
        gpu: &gpu,
        format: wgpu::TextureFormat::Rgba16Float,
        extended: true,
        viewport: mirume_gpu::PxRect { x: 0.0, y: 0.0, w: 300.0, h: 300.0 },
        time: Duration::ZERO,
    };
    layer.prepare(&frame);
    assert!(!layer.animating());

    layer.set_magnifier_override(Some(Some(MagnifierRequest {
        norm_pos: [0.25, 0.25],
        center_px: [220.0, 220.0],
        radius_px: 30.0,
        zoom: 4.0,
        pixelated: false,
    })));
    assert!(layer.animating());
    layer.prepare(&frame);
    assert!(!layer.animating());
    let ov_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| layer.draw(pass));
    let ov_center = px_f32(&ov_px, tgt.row_bytes, 220, 220);
    assert!(ov_center[0] > 0.7 && ov_center[1] > 0.6, "ViewerLayer override must render yellow lens: {ov_center:?}");

    layer.set_magnifier_override(Some(None));
    assert!(layer.animating());
    layer.prepare(&frame);
    let cleared_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| layer.draw(pass));
    let cleared_center = px_f32(&cleared_px, tgt.row_bytes, 220, 220);
    assert!(cleared_center[2] > cleared_center[0] * 3.0, "cleared override must restore dark blue canvas: {cleared_center:?}");
}

#[test]
fn multi_image_grid_renders_distinct_tiles_preserves_edited_standin_and_scrolls() {
    let Ok(gpu) = GpuContext::new_headless() else { return };

    // 12 items with distinct preview colors; item 2 has an edited cyan stand-in
    // that must NOT be overwritten by its green unedited preview.
    let mut previews = HashMap::new();
    previews.insert(1, solid_img(64, 64, [240, 20, 20, 255])); // red
    previews.insert(2, solid_img(64, 64, [20, 240, 20, 255])); // green (unedited preview)
    previews.insert(3, solid_img(64, 64, [20, 40, 240, 255])); // blue
    previews.insert(4, solid_img(64, 64, [240, 230, 20, 255])); // yellow
    for id in 5..=12i64 {
        previews.insert(id, solid_img(64, 64, [200, 80, 200, 255])); // magenta
    }

    struct EditedProvider(Arc<std::sync::Mutex<HashMap<i64, DecodedImage>>>);
    impl ThumbStandInProvider for EditedProvider {
        fn load_thumb(&self, item: &ViewerItem) -> Option<DecodedImage> {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).get(&item.id).cloned()
        }

        fn load_edited_thumb(&self, item: &ViewerItem) -> Option<DecodedImage> {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).get(&item.id).cloned()
        }
    }

    let edited_map = Arc::new(std::sync::Mutex::new(HashMap::from([(
        2i64,
        solid_img(48, 48, [10, 230, 240, 255]), // cyan edited stand-in
    )])));

    let tgt = make_target(&gpu, 240, 240);
    let mut renderer = ViewerRenderer::new_with_raw(
        &gpu.device,
        &gpu.queue,
        wgpu::TextureFormat::Rgba16Float,
        Arc::new(crate::loader::MemoryPreviews(Arc::new(previews))),
        None,
        ViewerOptions {
            gpu_cache_slots: 4,
            standin_provider: Some(Arc::new(EditedProvider(Arc::clone(&edited_map)))),
            ..Default::default()
        },
    );

    let mk_item = |id: i64| ViewerItem {
        id,
        path: PathBuf::from(format!("{id}.jpg")),
        kind: MediaKind::Image,
        orientation: Some(1),
    };

    // 1) 4-item 2x2 grid with explicit layout matching 240x240 target.
    let mut model = ViewerModel::new();
    model.set_background(ViewerBackground::Black);
    model.set_multi_layout_px(10.0, 10.0, 10.0, 20.0, 80.0);
    model.set_multi_items(Arc::new((1..=4).map(mk_item).collect()));
    model.publish();
    let v4 = model.view_slot().latest().unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let st = renderer.prepare(&v4, (240.0, 240.0));
        if st.ready && !renderer.needs_frame() {
            break;
        }
        assert!(Instant::now() < deadline, "4-item multi view never settled");
        std::thread::sleep(Duration::from_millis(2));
    }

    let bytes = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
    let layout4 = multi_grid_rects(4, [0.0, 0.0, 240.0, 240.0], 10.0, 10.0, 10.0, 20.0, 80.0, 0.0);
    let center_of = |c: [f32; 4]| ((c[0] + c[2] * 0.5) as u32, (c[1] + c[3] * 0.5) as u32);
    let (x0, y0) = center_of(layout4.cells[0]);
    let (x1, y1) = center_of(layout4.cells[1]);
    let (x2, y2) = center_of(layout4.cells[2]);
    let (x3, y3) = center_of(layout4.cells[3]);
    let p0 = px_f32(&bytes, tgt.row_bytes, x0, y0);
    let p1 = px_f32(&bytes, tgt.row_bytes, x1, y1);
    let p2 = px_f32(&bytes, tgt.row_bytes, x2, y2);
    let p3 = px_f32(&bytes, tgt.row_bytes, x3, y3);
    let gap_px = px_f32(&bytes, tgt.row_bytes, 120, 120);

    assert!(p0[0] > 0.7 && p0[1] < 0.05 && p0[2] < 0.05, "tile 0 must be red: {p0:?}");
    assert!(p1[1] > 0.7 && p1[2] > 0.7 && p1[0] < 0.05, "tile 1 must keep cyan edited stand-in: {p1:?}");
    assert!(p2[2] > 0.7 && p2[0] < 0.05 && p2[1] < 0.1, "tile 2 must be blue: {p2:?}");
    assert!(p3[0] > 0.7 && p3[1] > 0.6 && p3[2] < 0.05, "tile 3 must be yellow: {p3:?}");
    assert!(gap_px[0] < 0.02 && gap_px[1] < 0.02 && gap_px[2] < 0.02, "center gap must show black bg: {gap_px:?}");

    // 2) invalidate_standins refreshes edited tile 2 to orange without touching others.
    edited_map
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(2, solid_img(48, 48, [250, 120, 10, 255]));
    renderer.invalidate_standins(&[2]);
    assert!(renderer.needs_frame());
    renderer.prepare(&v4, (240.0, 240.0));
    let bytes_inv = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| renderer.draw(pass));
    let p1_new = px_f32(&bytes_inv, tgt.row_bytes, x1, y1);
    assert!(p1_new[0] > 0.8 && p1_new[1] > 0.15 && p1_new[2] < 0.05, "invalidated edited tile must show orange: {p1_new:?}");

    // 3) 12-item scrollable multi-image grid with partial top/bottom clipping + dynamic cache floor > 4.
    model.set_multi_layout_px(8.0, 8.0, 8.0, 8.0, 64.0);
    model.set_multi_items(Arc::new((1..=12).map(mk_item).collect()));
    model.set_multi_scroll_px(30.0);
    model.publish();
    let v12 = model.view_slot().latest().unwrap();

    loop {
        let st = renderer.prepare(&v12, (240.0, 240.0));
        if st.ready && !renderer.needs_frame() {
            break;
        }
        assert!(Instant::now() < deadline, "12-item scrolled multi view never settled");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        renderer.last_stats().gpu_cached >= 6,
        "dynamic cache floor must retain all visible tiles without thrashing: {}",
        renderer.last_stats().gpu_cached
    );
    let scrolled_px = draw_and_read(&gpu, &tgt, Some(wgpu::Color::BLACK), |pass| {
        renderer.draw_viewport(pass, 0, (240, 240));
    });
    // Tile 5+ (magenta) should now be visible in the lower half of the 240x240 target.
    let p_lower = px_f32(&scrolled_px, tgt.row_bytes, 120, 200);
    assert!(p_lower[0] > 0.4 && p_lower[2] > 0.4, "scrolled lower tile must render magenta: {p_lower:?}");
}

#[test]
fn developed_thumb_capture_delivers_edited_pixels_and_drains_via_poll_thumb_readback() {
    use mirume_develop::{EditRecipe, Exposure};

    let Ok(gpu) = GpuContext::new_headless() else {
        return;
    };
    let thumb_slot = crate::model::DevelopedThumbSlot::new();

    // Base preview is dark mid-grey ([60, 60, 60]); +2.0 EV edit lifts it well above 140.
    let mut map = HashMap::new();
    let mut base_rgba = Vec::with_capacity(64 * 48 * 4);
    for _ in 0..(64 * 48) {
        base_rgba.extend_from_slice(&[60, 60, 60, 255]);
    }
    map.insert(1i64, DecodedImage { width: 64, height: 48, rgba: base_rgba });
    let provider = Arc::new(crate::loader::MemoryPreviews(Arc::new(map)));

    let mut renderer = ViewerRenderer::new(
        &gpu.device,
        &gpu.queue,
        wgpu::TextureFormat::Rgba16Float,
        provider,
        ViewerOptions {
            developed_thumb_slot: Some(thumb_slot.clone()),
            ..ViewerOptions::default()
        },
    );

    let recipe = EditRecipe {
        exposure: Some(Exposure { exposure: 2.0, ..Exposure::default() }),
        ..Default::default()
    };
    let expected_hash = recipe.content_hash();

    let mut model = ViewerModel::new();
    model.set_items(Arc::new(vec![ViewerItem {
        id: 1,
        path: PathBuf::from("/p/test.jpg"),
        kind: MediaKind::Image,
        orientation: Some(1),
    }]));
    model.set_current(Some(0));
    model.set_recipe(recipe, false);
    model.publish();

    // Prepare until the GPU develop renders and enqueues the async thumbnail capture,
    // then drain via `poll_thumb_readback()` alone (simulating immediate return to Grid).
    // Use separate deadlines so cold Metal shader compilation on CI runners does not
    // exhaust the readback drain budget before the first poll runs.
    let prepare_deadline = Instant::now() + Duration::from_secs(30);
    let mut cap = None;
    loop {
        let v = model.view_slot().latest().unwrap();
        let st = renderer.prepare(&v, (200.0, 200.0));
        if let Some(c) = thumb_slot.take() {
            cap = Some(c);
            break;
        }
        if st.ready && renderer.has_pending_thumb_readback() {
            break;
        }
        assert!(Instant::now() < prepare_deadline, "viewer never started developed thumb capture");
        std::thread::sleep(Duration::from_millis(2));
    }

    let drain_deadline = Instant::now() + Duration::from_secs(10);
    let cap = cap.unwrap_or_else(|| loop {
        renderer.poll_thumb_readback();
        if let Some(c) = thumb_slot.take() {
            break c;
        }
        assert!(Instant::now() < drain_deadline, "poll_thumb_readback never completed");
        std::thread::sleep(Duration::from_millis(2));
    });

    assert_eq!(cap.item_id, 1);
    assert_eq!(cap.recipe_hash, expected_hash);
    assert_eq!((cap.width, cap.height), (64, 48));
    assert_eq!(cap.rgba.len(), 64 * 48 * 4);
    // sRGB 60 -> linear 0.0452; +2.0 EV (x4) -> linear 0.1808 -> sRGB ~118.
    let mid = ((24 * 64 + 32) * 4) as usize;
    assert!(
        (110..=126).contains(&cap.rgba[mid])
            && (110..=126).contains(&cap.rgba[mid + 1])
            && (110..=126).contains(&cap.rgba[mid + 2]),
        "captured developed thumbnail must reflect +2 EV edit (~118, not base 60), got {:?}",
        &cap.rgba[mid..mid + 4]
    );
    assert!(!renderer.has_pending_thumb_readback());
}
