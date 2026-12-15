//! The renderer end to end on a headless device: a model, a `GridLayer`
//! drawn through the `mirume_gpu::Layer` trait into a texture, read back.
//! Skips (passes) when the machine has no GPU adapter.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mirume_gpu::{FrameInfo, GpuContext, Layer, PxRect};
use mirume_grid::{
    GridLayer, GridModel, GridRenderer, Item, MediaKind, MemoryThumbnails, Modifiers, Params, RenderOptions, SortOrder,
};

/// A synthetic 64 × 48 JPEG of one colour, sRGB (200, 120, 40).
const TINY: &[u8] = include_bytes!("data/tiny.jpg");

fn linear(v: u8) -> f32 {
    let c = v as f32 / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

#[test]
fn draws_thumbnails_placeholders_and_rings_then_goes_idle() {
    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU, skipped: {e}");
            return;
        }
    };
    let item = |id: i64| Item { id, key: 1_000 - id, day: 7, aspect: 4.0 / 3.0, kind: MediaKind::Image };
    // Id 1 has a thumbnail, id 2 is garbage, id 3 has none.
    let items = vec![item(1), item(2), item(3)];
    let mut thumbs = HashMap::new();
    thumbs.insert(1, TINY.to_vec());
    thumbs.insert(2, b"not a jpeg".to_vec());
    let source = MemoryThumbnails(Arc::new(thumbs));

    let (w, h) = (400u32, 300u32);
    // Rows fill the width, so a 46 pt margin makes three 100 pt cells (3·100 + 2·4 + 2·46 = 400).
    let params = Params { viewport_w: w as f64, viewport_h: h as f64, tile: 100.0, margin: 46.0, ..Params::default() };
    let mut model = GridModel::new(items, SortOrder::NewestFirst, params, 1.0);
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let renderer = GridRenderer::new(&gpu.device, &gpu.queue, format, &source, RenderOptions { threads: 2, ..Default::default() })
        .expect("renderer");
    let mut layer = GridLayer::new(renderer, model.view_slot());
    model.click(96.0, 90.0, Modifiers::NONE);

    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("target"),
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
    let row_bytes = (w * 4).div_ceil(align) * align;
    let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: (row_bytes * h) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let started = Instant::now();
    let mut frames = 0;
    loop {
        model.publish();
        let info = FrameInfo {
            gpu: &gpu,
            format,
            extended: false,
            viewport: PxRect { x: 0.0, y: 0.0, w: w as f32, h: h as f32 },
            time: started.elapsed(),
        };
        layer.prepare(&info);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            layer.draw(&mut pass);
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row_bytes), rows_per_image: Some(h) },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        gpu.queue.submit([encoder.finish()]);
        frames += 1;
        if !layer.animating() {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "never settled after {frames} frames");
        std::thread::sleep(Duration::from_millis(5));
    }

    let stats = layer.renderer().last_stats();
    assert_eq!(stats.visible, 3);
    // The two holes are final, so nothing counts as missing and the layer is idle.
    assert_eq!(stats.missing, 0, "{stats:?}");
    let loader = layer.renderer().loader_stats();
    assert_eq!((loader.uploaded, loader.missing, loader.errors), (1, 1, 1), "{loader:?}");

    readback.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).expect("poll");
    let pixels = readback.slice(..).get_mapped_range().expect("mapped").to_vec();
    let px = |x: u32, y: u32| -> [u8; 4] {
        let i = (y * row_bytes + x * 4) as usize;
        [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
    };
    let near = |a: u8, b: f32, tol: f32| (a as f32 - b).abs() <= tol;
    // Layout: 3 columns of 100 pt, first tile at x 46, y 40; a 4:3 thumbnail
    // is 100 × 75, centred.
    let thumb = px(96, 90);
    let expect = [linear(200) * 255.0, linear(120) * 255.0, linear(40) * 255.0];
    assert!(
        near(thumb[0], expect[0], 6.0) && near(thumb[1], expect[1], 6.0) && near(thumb[2], expect[2], 6.0),
        "thumbnail pixel {thumb:?}, expected about {expect:?}"
    );
    // The second tile is a placeholder.
    let hole = px(200, 90);
    assert!(hole[0] < 20 && hole[1] < 20 && hole[2] < 20 && hole[0] > 3, "placeholder pixel {hole:?}");
    // The selected first tile has the accent ring just outside its image (x 46 - 2).
    let ring = px(44, 90);
    assert!(ring[2] > 150 && ring[0] < 40, "ring pixel {ring:?}");
    // The background between the second and third tiles.
    let gap = px(252, 90);
    assert!(gap[0] < 6 && gap[2] < 6, "gap pixel {gap:?}");
}

/// Loader threads upload while the frame thread submits as fast as it can,
/// scrolling through 20,000 items in all three size classes. On wgpu 30 the
/// lazy zero-fill of the thumbnail array in `Queue::submit` deadlocked with
/// `Queue::write_texture` on the loaders; the cache now clears the array at
/// creation. A watchdog fails the test instead of hanging it.
#[test]
fn uploads_while_submitting_never_deadlock() {
    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU, skipped: {e}");
            return;
        }
    };
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watch = done.clone();
    std::thread::spawn(move || {
        let started = Instant::now();
        while !watch.load(std::sync::atomic::Ordering::Acquire) {
            if started.elapsed() > Duration::from_secs(90) {
                eprintln!("deadlock: frames stopped (uploads vs submit)");
                std::process::exit(101);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });

    let n = 20_000i64;
    let items: Vec<Item> =
        (0..n).map(|id| Item { id, key: n - id, day: (id / 300) as i32, aspect: 4.0 / 3.0, kind: MediaKind::Image }).collect();
    let thumbs: HashMap<i64, Vec<u8>> = (0..n).map(|id| (id, TINY.to_vec())).collect();
    let source = MemoryThumbnails(Arc::new(thumbs));
    let (w, h) = (800u32, 600u32);
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let params = Params { viewport_w: w as f64, viewport_h: h as f64, tile: 40.0, ..Params::default() };
    let mut model = GridModel::new(items, SortOrder::NewestFirst, params, 2.0);
    let renderer = GridRenderer::new(&gpu.device, &gpu.queue, format, &source, RenderOptions { threads: 6, budget_mb: 64, ..Default::default() })
        .expect("renderer");
    let mut layer = GridLayer::new(renderer, model.view_slot());
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let started = Instant::now();
    let mut frame = 0u32;
    while started.elapsed() < Duration::from_secs(4) {
        frame += 1;
        // Scroll, and change the tile size now and then across 128 / 256 px.
        model.scroll_by(150.0);
        if model.scroll() >= model.max_scroll() {
            model.set_scroll(0.0);
        }
        if frame.is_multiple_of(40) {
            model.set_tile([40.0, 100.0, 160.0][(frame / 40 % 3) as usize]);
        }
        model.publish();
        let info = FrameInfo {
            gpu: &gpu,
            format,
            extended: false,
            viewport: PxRect { x: 0.0, y: 0.0, w: w as f32, h: h as f32 },
            time: started.elapsed(),
        };
        layer.prepare(&info);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            layer.draw(&mut pass);
        }
        gpu.queue.submit([encoder.finish()]);
        if frame.is_multiple_of(8) {
            let _ = gpu.device.poll(wgpu::PollType::Poll);
        }
    }
    done.store(true, std::sync::atomic::Ordering::Release);
    let loader = layer.renderer().loader_stats();
    eprintln!("{frame} frames, {} uploads", loader.uploaded);
    assert!(loader.uploaded > 500, "{loader:?}");
}

fn solid_jpeg(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..(w * h) {
        rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
    }
    mirume_media::DecoderScratch::new()
        .encode_jpeg(&mirume_media::DecodedImage { width: w, height: h, rgba }, 92)
        .expect("encode jpeg")
}

#[test]
fn multi_viewport_grid_preserves_independent_pane_buffers() {
    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU, skipped: {e}");
            return;
        }
    };
    let orange = solid_jpeg(64, 48, [220, 110, 30]);
    let blue = solid_jpeg(64, 48, [30, 120, 230]);
    let mut thumbs = HashMap::new();
    thumbs.insert(1, orange);
    thumbs.insert(2, blue);
    let source = MemoryThumbnails(Arc::new(thumbs));

    let (full_w, full_h) = (400u32, 240u32);
    let pane_w = 200u32;
    let params = Params { viewport_w: pane_w as f64, viewport_h: full_h as f64, tile: 100.0, ..Params::default() };
    let item1 = Item { id: 1, key: 100, day: 7, aspect: 4.0 / 3.0, kind: MediaKind::Image };
    let item2 = Item { id: 2, key: 99, day: 7, aspect: 4.0 / 3.0, kind: MediaKind::Image };
    let model1 = GridModel::new(vec![item1], SortOrder::NewestFirst, params, 1.0);
    let model2 = GridModel::new(vec![item2], SortOrder::NewestFirst, params, 1.0);

    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut renderer = GridRenderer::new(&gpu.device, &gpu.queue, format, &source, RenderOptions { threads: 2, ..Default::default() })
        .expect("renderer");

    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("multi-vp target"),
        size: wgpu::Extent3d { width: full_w, height: full_h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let row_bytes = (full_w * 4).div_ceil(align) * align;
    let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("multi-vp readback"),
        size: (row_bytes * full_h) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let rect1 = PxRect { x: 0.0, y: 0.0, w: pane_w as f32, h: full_h as f32 };
    let rect2 = PxRect { x: pane_w as f32, y: 0.0, w: pane_w as f32, h: full_h as f32 };
    let v1 = model1.view();
    let v2 = model2.view();

    let started = Instant::now();
    loop {
        renderer.prepare_viewports(&[(1, &v1, rect1), (2, &v2, rect2)]);
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            renderer.draw_viewport(&mut pass, 1, (full_w, full_h));
            renderer.draw_viewport(&mut pass, 2, (full_w, full_h));
        }
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row_bytes), rows_per_image: Some(full_h) },
            },
            wgpu::Extent3d { width: full_w, height: full_h, depth_or_array_layers: 1 },
        );
        gpu.queue.submit([enc.finish()]);
        if !renderer.needs_frame() && renderer.last_stats().missing == 0 {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "multi-viewport never settled");
        std::thread::sleep(Duration::from_millis(5));
    }

    readback.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).expect("poll");
    let pixels = readback.slice(..).get_mapped_range().expect("mapped").to_vec();
    let px = |x: u32, y: u32| -> [u8; 4] {
        let i = (y * row_bytes + x * 4) as usize;
        [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
    };

    let r1 = model1.layout().item_rect(0);
    let cx1 = (r1.x + r1.w * 0.5) as u32;
    let cy1 = (r1.y + (r1.h - 22.0) * 0.5) as u32;
    let left_px = px(cx1, cy1);
    let right_px = px(pane_w + cx1, cy1);
    // Left pane is warm orange (R >> B); right pane is cool blue (B >> R).
    assert!(left_px[0] > 120 && left_px[2] < 40, "pane 1 should remain orange, got {left_px:?}");
    assert!(right_px[2] > 140 && right_px[0] < 40, "pane 2 should be blue, got {right_px:?}");
}

#[test]
fn invalidate_ids_show_original_and_connected_copy_rails() {
    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("no GPU, skipped: {e}");
            return;
        }
    };
    let orig_jpg = solid_jpeg(64, 48, [40, 200, 60]); // green original
    let edit_jpg = solid_jpeg(64, 48, [220, 40, 40]); // red edited
    let mut base = HashMap::new();
    base.insert(1, orig_jpg.clone());
    base.insert(2, orig_jpg.clone());
    base.insert(3, orig_jpg);
    let edited_store = mirume_grid::EditedThumbStore::new();
    let dual = mirume_grid::DualThumbnailSource::new(Arc::new(MemoryThumbnails(Arc::new(base))), edited_store.clone());

    let (w, h) = (400u32, 240u32);
    let params = Params { viewport_w: w as f64, viewport_h: h as f64, tile: 100.0, gap: 10.0, ..Params::default() };
    let items = vec![
        Item { id: 1, key: 100, day: 7, aspect: 4.0 / 3.0, kind: MediaKind::Image },
        Item { id: 2, key: 99, day: 7, aspect: 4.0 / 3.0, kind: MediaKind::Image },
        Item { id: 3, key: 98, day: 7, aspect: 4.0 / 3.0, kind: MediaKind::Image },
    ];
    let mut model = GridModel::new(items, SortOrder::NewestFirst, params, 1.0);
    let mut roles = HashMap::new();
    roles.insert(1, mirume_grid::CopyGroupRole::Leading);
    roles.insert(2, mirume_grid::CopyGroupRole::Middle);
    roles.insert(3, mirume_grid::CopyGroupRole::Trailing);
    model.set_copy_rail_roles(roles);

    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut renderer =
        GridRenderer::new(&gpu.device, &gpu.queue, format, &dual, RenderOptions { threads: 2, ..Default::default() })
            .expect("renderer");

    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("rails target"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let row_bytes = (w * 4).div_ceil(align) * align;
    let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rails readback"),
        size: (row_bytes * h) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let render_settled = |model: &GridModel, renderer: &mut GridRenderer| -> Vec<u8> {
        let view = model.view();
        let started = Instant::now();
        loop {
            renderer.prepare(&view, (w as f32, h as f32));
            let mut enc = gpu.device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &target_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                });
                renderer.draw(&mut pass);
            }
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo { texture: &target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row_bytes), rows_per_image: Some(h) },
                },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            gpu.queue.submit([enc.finish()]);
            if !renderer.needs_frame() && renderer.last_stats().missing == 0 {
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(10), "grid never settled");
            std::thread::sleep(Duration::from_millis(5));
        }
        readback.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("map"));
        gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).expect("poll");
        let bytes = readback.slice(..).get_mapped_range().expect("mapped").to_vec();
        readback.unmap();
        bytes
    };

    let px = |buf: &[u8], x: u32, y: u32| -> [u8; 4] {
        let i = (y * row_bytes + x * 4) as usize;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    };

    let r0 = model.layout().item_rect(0);
    let r1 = model.layout().item_rect(1);
    let cx0 = (r0.x + r0.w * 0.5) as u32;
    let cy0 = (r0.y + (r0.h - 22.0) * 0.5) as u32;

    // 1) Initial load: green original + connected accent rail spanning gutter between tile 0 and tile 1.
    let buf1 = render_settled(&model, &mut renderer);
    let p_orig = px(&buf1, cx0, cy0);
    assert!(p_orig[1] > 100 && p_orig[0] < 40, "expected green original, got {p_orig:?}");

    // Connected 2.5 pt top rail at y = r0.y - 1 spans the midpoint of the gutter between tile 0 and tile 1!
    let gutter_mid_x = (r0.x + r0.w + (r1.x - (r0.x + r0.w)) * 0.5) as u32;
    let rail_y = (r0.y - 1.0).max(0.0) as u32;
    let rail_px = px(&buf1, gutter_mid_x, rail_y);
    assert!(rail_px[2] > 100, "connected copy rail should bridge gutter in accent blue, got {rail_px:?}");

    // 2) Insert edited red thumb and invalidate id 1 -> tile 1 updates to red!
    edited_store.insert(1, edit_jpg);
    renderer.invalidate_ids(&[1]);
    assert!(renderer.needs_frame(), "invalidate_ids must trigger redraw");
    let buf2 = render_settled(&model, &mut renderer);
    let p_edit = px(&buf2, cx0, cy0);
    assert!(p_edit[0] > 120 && p_edit[1] < 40, "expected red edited thumb after invalidate_ids, got {p_edit:?}");

    // 3) Toggle `\` (`show_original = true`) -> swaps back to untouched green original!
    model.set_show_original(true);
    let buf3 = render_settled(&model, &mut renderer);
    let p_back = px(&buf3, cx0, cy0);
    assert!(p_back[1] > 100 && p_back[0] < 40, "show_original=true should display green original, got {p_back:?}");
}

#[test]
fn edited_thumb_worker_renders_developed_jpeg() {
    let store = mirume_grid::EditedThumbStore::new();
    let worker = mirume_grid::EditedThumbWorker::new(store.clone(), None);
    let mut rgba = Vec::with_capacity(32 * 32 * 4);
    for _ in 0..(32 * 32) {
        rgba.extend_from_slice(&[90, 90, 90, 255]);
    }
    let recipe = mirume_develop::EditRecipe {
        exposure: Some(mirume_develop::Exposure { exposure: 1.5, ..Default::default() }),
        ..Default::default()
    };
    worker.submit(mirume_grid::EditedThumbJob {
        id: 42,
        source: mirume_media::DecodedImage { width: 32, height: 32, rgba },
        orientation: 1,
        recipe,
    });
    let started = Instant::now();
    while worker.completed() == 0 {
        assert!(started.elapsed() < Duration::from_secs(5), "worker timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
    let jpeg = store.get(42).expect("edited jpeg stored");
    let decoded = mirume_media::DecoderScratch::new().decode_jpeg_bytes(&jpeg, 512).expect("valid jpeg");
    assert_eq!((decoded.width, decoded.height), (32, 32));
    // +1.5 EV should brighten mid-dark 90 -> > 140 in sRGB.
    assert!(decoded.rgba[0] > 140, "expected brightened pixel > 140, got {}", decoded.rgba[0]);
}
