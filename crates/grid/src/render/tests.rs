use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use mirume_gpu::GpuContext;

use crate::item::{Item, MediaKind, SortOrder};
use crate::layout::Params;
use crate::loader::lock;
use crate::model::GridModel;
use crate::source::{
    DualThumbnailSource, EditedThumbStore, MemoryThumbnails, SourceError, ThumbnailReader,
    ThumbnailSource,
};

use super::draw::RingFade;
use super::uniforms::{IMAGE, Instance, RING, SOLID};
use super::{Colors, GridRenderer, RenderOptions, WGSL};

fn frame(r: &mut RingFade, dt: f32) {
    r.end_frame();
    r.begin_frame();
    r.dt = dt;
}

#[test]
fn rings_fade_on_selection_change_but_not_when_scrolled_into_view() {
    let mut r = RingFade::default();
    r.begin_frame();
    // First sight of a selected tile (scrolled into view): fully drawn at once.
    let changed = r.begin_scope(0, 1);
    assert!(!changed);
    assert_eq!(r.level(0, 5, true, changed), 1.0);
    frame(&mut r, 0.016);
    // The selection identity changes: tile 6 fades in, tile 5 fades out.
    let changed = r.begin_scope(0, 2);
    assert!(changed);
    let a = r.level(0, 6, true, changed);
    let b = r.level(0, 5, false, changed);
    assert_eq!(a, 0.0);
    assert!(b > 0.5 && b < 1.0);
    r.end_frame();
    assert!(r.active, "a fade keeps the frame loop running");
    let mut last = a;
    for _ in 0..10 {
        r.begin_frame();
        r.dt = 0.016;
        let changed = r.begin_scope(0, 2);
        let lvl = r.level(0, 6, true, changed);
        r.level(0, 5, false, changed);
        assert!(lvl >= last);
        last = lvl;
        r.end_frame();
    }
    assert_eq!(last, 1.0);
    assert!(!r.active, "settled: no more frames needed");
    assert!(!r.levels.contains_key(&(0, 5)), "the faded-out ring is forgotten");
}

#[test]
fn colors_for_appearance_dark_light_and_accent() {
    let dark_default = Colors::for_appearance(true, None);
    assert_eq!(dark_default, Colors::default());
    assert_eq!(dark_default.background, [0.010, 0.010, 0.011, 1.0]);
    assert_eq!(dark_default.placeholder, [0.032, 0.032, 0.036, 1.0]);
    assert_eq!(dark_default.header, [0.020, 0.022, 0.028, 1.0]);
    assert_eq!(dark_default.focus, [0.35, 0.35, 0.37, 1.0]);
    assert_eq!(dark_default.accent, [0.0030, 0.235, 1.0, 1.0]);

    let light_default = Colors::for_appearance(false, None);
    assert_eq!(light_default.background, [0.956, 0.956, 0.965, 1.0]);
    assert_eq!(light_default.placeholder, [0.815, 0.815, 0.840, 1.0]);
    assert_eq!(light_default.header, [0.896, 0.896, 0.913, 1.0]);
    assert_eq!(light_default.focus, [0.22, 0.22, 0.25, 1.0]);
    assert_eq!(light_default.accent, [0.0030, 0.235, 1.0, 1.0]);

    // Custom sRGB accent converts cleanly to linear light (sRGB 128 ≈ 0.21586 linear).
    let custom = Colors::for_appearance(false, Some([255, 128, 0]));
    assert!((custom.accent[0] - 1.0).abs() < 1e-5);
    assert!((custom.accent[1] - 0.21586).abs() < 1e-3);
    assert!((custom.accent[2] - 0.0).abs() < 1e-5);
    assert_eq!(custom.accent[3], 1.0);

    // Low-end linear segment (v <= 10 -> c <= 0.04045 -> c / 12.92).
    let low = Colors::for_appearance(true, Some([10, 0, 255]));
    assert!((low.accent[0] - (10.0 / 255.0 / 12.92)).abs() < 1e-6);
    assert_eq!(low.accent[1], 0.0);
    assert!((low.accent[2] - 1.0).abs() < 1e-6);
}

#[test]
fn set_colors_updates_rendered_background_immediately() {
    let Some(h) = Harness::new(160, 120) else {
        return;
    };
    let params = Params { viewport_w: h.w as f64, viewport_h: h.h as f64, tile: 80.0, ..Params::default() };
    let model = GridModel::new(Vec::new(), SortOrder::NewestFirst, params, 1.0);
    let source = MemoryThumbnails(Arc::new(HashMap::new()));
    let mut renderer = GridRenderer::new(
        &h.gpu.device,
        &h.gpu.queue,
        h.format,
        &source,
        RenderOptions { threads: 1, ..Default::default() },
    )
    .expect("renderer");

    let dark_buf = h.step(&model, &mut renderer);
    let p_dark = h.px(&dark_buf, 80, 60);
    assert!(p_dark[0] < 20 && p_dark[1] < 20 && p_dark[2] < 20, "expected dark bg, got {p_dark:?}");

    let light = Colors::for_appearance(false, Some([255, 64, 0]));
    renderer.set_colors(light);
    assert_eq!(renderer.colors(), light);
    assert!(renderer.needs_frame(), "set_colors should mark a frame needed");

    let light_buf = h.step(&model, &mut renderer);
    let p_light = h.px(&light_buf, 80, 60);
    assert!(p_light[0] > 220 && p_light[1] > 220 && p_light[2] > 220, "expected light bg, got {p_light:?}");
}

#[test]
fn shader_validates() {
    let src = WGSL;
    let module = naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
        .validate(&module)
        .unwrap_or_else(|e| panic!("{e:?}"));
}

#[test]
fn instance_matches_the_vertex_layout() {
    // 3 × vec4 + u32 + u32 + f32 + f32.
    assert_eq!(std::mem::size_of::<Instance>(), 64);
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

#[derive(Clone)]
struct GatedSource {
    inner: Arc<dyn ThumbnailSource>,
    blocked: Arc<(Mutex<bool>, Condvar)>,
}

impl ThumbnailSource for GatedSource {
    fn open_reader(&self) -> Result<Box<dyn ThumbnailReader>, SourceError> {
        Ok(Box::new(GatedReader {
            inner: self.inner.open_reader()?,
            blocked: self.blocked.clone(),
        }))
    }
}

struct GatedReader {
    inner: Box<dyn ThumbnailReader>,
    blocked: Arc<(Mutex<bool>, Condvar)>,
}

impl ThumbnailReader for GatedReader {
    fn read(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError> {
        let (lock, cvar) = &*self.blocked;
        let mut b = lock.lock().unwrap_or_else(|e| e.into_inner());
        while *b {
            b = cvar.wait(b).unwrap_or_else(|e| e.into_inner());
        }
        drop(b);
        self.inner.read(id, out)
    }

    fn read_original(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError> {
        self.inner.read_original(id, out)
    }
}

struct Harness {
    gpu: Arc<GpuContext>,
    format: wgpu::TextureFormat,
    target_view: wgpu::TextureView,
    target: wgpu::Texture,
    readback: wgpu::Buffer,
    row_bytes: u32,
    w: u32,
    h: u32,
}

impl Harness {
    fn new(w: u32, h: u32) -> Option<Self> {
        let gpu = GpuContext::new_headless().ok()?;
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test target"),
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
            label: Some("test readback"),
            size: (row_bytes * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Some(Self { gpu, format, target_view, target, readback, row_bytes, w, h })
    }

    fn step(&self, model: &GridModel, renderer: &mut GridRenderer) -> Vec<u8> {
        let view = model.view();
        renderer.prepare(&view, (self.w as f32, self.h as f32));
        let mut enc = self.gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            renderer.draw(&mut pass);
        }
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.row_bytes),
                    rows_per_image: Some(self.h),
                },
            },
            wgpu::Extent3d { width: self.w, height: self.h, depth_or_array_layers: 1 },
        );
        self.gpu.queue.submit([enc.finish()]);
        self.readback.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("map"));
        self.gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).expect("poll");
        let bytes = self.readback.slice(..).get_mapped_range().expect("mapped").to_vec();
        self.readback.unmap();
        bytes
    }

    fn render_settled(&self, model: &GridModel, renderer: &mut GridRenderer) -> Vec<u8> {
        let started = Instant::now();
        loop {
            let bytes = self.step(model, renderer);
            if !renderer.needs_frame() && renderer.last_stats().missing == 0 && renderer.last_stats().stale == 0 {
                return bytes;
            }
            assert!(started.elapsed() < Duration::from_secs(10), "grid never settled: {:?}", renderer.last_stats());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn px(&self, buf: &[u8], x: u32, y: u32) -> [u8; 4] {
        let i = (y * self.row_bytes + x * 4) as usize;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }
}

fn tile_image_and_ring_rects(renderer: &GridRenderer) -> (Vec<[f32; 4]>, Vec<[f32; 4]>, usize) {
    let mut images = Vec::new();
    let mut rings = Vec::new();
    let mut placeholders = 0usize;
    for inst in &renderer.instances {
        match inst.kind {
            IMAGE => images.push(inst.rect),
            RING => rings.push(inst.rect),
            // Background is the full viewport solid; tile placeholders have radius > 0.
            SOLID if inst.radius > 0.0 => placeholders += 1,
            _ => {}
        }
    }
    (images, rings, placeholders)
}

#[test]
fn stale_while_revalidate_no_placeholder_and_stable_aspect_on_edit_and_reset() {
    let Some(h) = Harness::new(400, 240) else {
        return;
    };
    let orig_4_3 = solid_jpeg(64, 48, [40, 200, 60]); // green 4:3
    let edit_1_1 = solid_jpeg(64, 64, [220, 40, 40]); // red 1:1 crop
    let mut base = HashMap::new();
    base.insert(1, orig_4_3);
    let edited_store = EditedThumbStore::new();
    let dual = Arc::new(DualThumbnailSource::new(
        Arc::new(MemoryThumbnails(Arc::new(base))),
        edited_store.clone(),
    ));
    let blocked = Arc::new((Mutex::new(false), Condvar::new()));
    let gated = GatedSource { inner: dual, blocked: blocked.clone() };

    let params = Params { viewport_w: h.w as f64, viewport_h: h.h as f64, tile: 120.0, ..Params::default() };
    // `item.aspect` intentionally differs from both 4:3 (1.333) and 1:1 (1.0) to catch aspect fallback flicker!
    let items = vec![Item { id: 1, key: 100, day: 7, aspect: 1.8, kind: MediaKind::Image }];
    let mut model = GridModel::new(items, SortOrder::NewestFirst, params, 1.0);
    model.select_single(Some(0));

    let mut renderer = GridRenderer::new(
        &h.gpu.device,
        &h.gpu.queue,
        h.format,
        &gated,
        RenderOptions { threads: 2, ..Default::default() },
    )
    .expect("renderer");

    // 1. Settle initial green 4:3 original.
    let buf1 = h.render_settled(&model, &mut renderer);
    let r0 = model.layout().item_rect(0);
    let cx = (r0.x + r0.w * 0.5) as u32;
    let cy = (r0.y + (r0.h - 22.0) * 0.5) as u32;
    let p_orig = h.px(&buf1, cx, cy);
    assert!(p_orig[1] > 100 && p_orig[0] < 40, "expected green original, got {p_orig:?}");
    let (imgs_orig, rings_orig, ph_orig) = tile_image_and_ring_rects(&renderer);
    assert_eq!((imgs_orig.len(), rings_orig.len(), ph_orig), (1, 1, 0));
    let rect_4_3 = imgs_orig[0];
    let ring_4_3 = rings_orig[0];

    // 2. Block loader, insert red 1:1 edit, invalidate -> zero blank flash & zero aspect jump across frames!
    *blocked.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
    edited_store.insert(1, edit_1_1);
    renderer.invalidate_ids(&[1]);
    assert!(renderer.needs_frame());

    for frame in 0..3 {
        let buf_mid = h.step(&model, &mut renderer);
        let stats = renderer.last_stats();
        assert_eq!(stats.missing, 0, "frame {frame}: must never flash placeholder");
        assert_eq!(stats.stale, 1, "frame {frame}: stale slot should be counted while revalidating");
        let p_mid = h.px(&buf_mid, cx, cy);
        assert!(p_mid[1] > 100 && p_mid[0] < 40, "frame {frame}: stale green thumb must stay visible, got {p_mid:?}");
        let (imgs_mid, rings_mid, ph_mid) = tile_image_and_ring_rects(&renderer);
        assert_eq!((imgs_mid.len(), rings_mid.len(), ph_mid), (1, 1, 0));
        assert_eq!(imgs_mid[0], rect_4_3, "frame {frame}: image rect must not jump to item.aspect()");
        assert_eq!(rings_mid[0], ring_4_3, "frame {frame}: selection ring must not jump vertically");
    }

    // Release loader -> settles cleanly to red 1:1.
    {
        let mut b = blocked.0.lock().unwrap_or_else(|e| e.into_inner());
        *b = false;
        blocked.1.notify_all();
    }
    let buf2 = h.render_settled(&model, &mut renderer);
    let p_edit = h.px(&buf2, cx, cy);
    assert!(p_edit[0] > 120 && p_edit[1] < 40, "expected red edited thumb, got {p_edit:?}");
    let (imgs_edit, rings_edit, ph_edit) = tile_image_and_ring_rects(&renderer);
    assert_eq!((imgs_edit.len(), rings_edit.len(), ph_edit), (1, 1, 0));
    let rect_1_1 = imgs_edit[0];
    let ring_1_1 = rings_edit[0];
    assert!(rect_1_1[3] > rect_4_3[3] + 1.0, "1:1 thumb height {} should exceed 4:3 {}", rect_1_1[3], rect_4_3[3]);

    // 3. Neutral reset back to original while loader blocked -> keeps red 1:1 with zero flash, then swaps to green 4:3.
    *blocked.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
    edited_store.remove(1);
    renderer.invalidate_ids(&[1]);
    for frame in 0..2 {
        let buf_reset = h.step(&model, &mut renderer);
        let stats = renderer.last_stats();
        assert_eq!(stats.missing, 0, "reset frame {frame}: zero placeholder flash");
        assert_eq!(stats.stale, 1);
        let p_mid = h.px(&buf_reset, cx, cy);
        assert!(p_mid[0] > 120 && p_mid[1] < 40, "reset frame {frame}: stale red must remain visible, got {p_mid:?}");
        let (imgs_mid, rings_mid, ph_mid) = tile_image_and_ring_rects(&renderer);
        assert_eq!((imgs_mid.len(), rings_mid.len(), ph_mid), (1, 1, 0));
        assert_eq!(imgs_mid[0], rect_1_1);
        assert_eq!(rings_mid[0], ring_1_1);
    }

    {
        let mut b = blocked.0.lock().unwrap_or_else(|e| e.into_inner());
        *b = false;
        blocked.1.notify_all();
    }
    let buf3 = h.render_settled(&model, &mut renderer);
    let p_back = h.px(&buf3, cx, cy);
    assert!(p_back[1] > 100 && p_back[0] < 40, "expected green original after reset, got {p_back:?}");
}

#[test]
fn neutral_reset_to_missing_base_clears_stale_slot() {
    let Some(h) = Harness::new(320, 200) else {
        return;
    };
    let edit_jpg = solid_jpeg(64, 48, [220, 40, 40]);
    let edited_store = EditedThumbStore::new();
    edited_store.insert(1, edit_jpg);
    // Base source has NO thumbnail for id 1.
    let dual = DualThumbnailSource::new(Arc::new(MemoryThumbnails(Arc::new(HashMap::new()))), edited_store.clone());

    let params = Params { viewport_w: h.w as f64, viewport_h: h.h as f64, tile: 100.0, ..Params::default() };
    let items = vec![Item { id: 1, key: 100, day: 7, aspect: 4.0 / 3.0, kind: MediaKind::Image }];
    let model = GridModel::new(items, SortOrder::NewestFirst, params, 1.0);
    let mut renderer = GridRenderer::new(
        &h.gpu.device,
        &h.gpu.queue,
        h.format,
        &dual,
        RenderOptions { threads: 2, ..Default::default() },
    )
    .expect("renderer");

    let buf1 = h.render_settled(&model, &mut renderer);
    let r0 = model.layout().item_rect(0);
    let cx = (r0.x + r0.w * 0.5) as u32;
    let cy = (r0.y + (r0.h - 22.0) * 0.5) as u32;
    let p1 = h.px(&buf1, cx, cy);
    assert!(p1[0] > 120 && p1[1] < 40, "expected red edited thumb, got {p1:?}");

    // Neutral reset removes edited thumb -> Loader sees Ok(false), clears stale slot, settles to placeholder.
    edited_store.remove(1);
    renderer.invalidate_ids(&[1]);
    let buf2 = h.render_settled(&model, &mut renderer);
    let stats = renderer.last_stats();
    assert_eq!((stats.stale, stats.missing), (0, 0));
    assert!(!renderer.needs_frame());
    let (imgs, _, placeholders) = tile_image_and_ring_rects(&renderer);
    assert_eq!((imgs.len(), placeholders), (0, 1));
    let p2 = h.px(&buf2, cx, cy);
    assert!(p2[0] < 25 && p2[1] < 25 && p2[2] < 25, "expected placeholder after clearing stale, got {p2:?}");
}

#[test]
fn in_flight_invalidation_discards_stale_decode_and_requeues_latest() {
    let Some(h) = Harness::new(320, 200) else {
        return;
    };
    struct RaceSource {
        green: Vec<u8>,
        blue: Vec<u8>,
        calls: AtomicUsize,
        first_entered: Arc<(Mutex<bool>, Condvar)>,
        release_first: Arc<(Mutex<bool>, Condvar)>,
    }
    struct SharedRaceSource(Arc<RaceSource>);
    struct SharedRaceReader(Arc<RaceSource>);
    impl ThumbnailSource for SharedRaceSource {
        fn open_reader(&self) -> Result<Box<dyn ThumbnailReader>, SourceError> {
            Ok(Box::new(SharedRaceReader(self.0.clone())))
        }
    }
    impl ThumbnailReader for SharedRaceReader {
        fn read(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError> {
            if id != 1 {
                return Ok(false);
            }
            let n = self.0.calls.fetch_add(1, Ordering::AcqRel);
            out.clear();
            if n == 0 {
                {
                    let (lk, cv) = &*self.0.first_entered;
                    let mut entered = lk.lock().unwrap_or_else(|e| e.into_inner());
                    *entered = true;
                    cv.notify_all();
                }
                let (lk, cv) = &*self.0.release_first;
                let mut go = lk.lock().unwrap_or_else(|e| e.into_inner());
                while !*go {
                    go = cv.wait(go).unwrap_or_else(|e| e.into_inner());
                }
                out.extend_from_slice(&self.0.green);
            } else {
                out.extend_from_slice(&self.0.blue);
            }
            Ok(true)
        }
    }

    let first_entered = Arc::new((Mutex::new(false), Condvar::new()));
    let release_first = Arc::new((Mutex::new(false), Condvar::new()));
    let source = SharedRaceSource(Arc::new(RaceSource {
        green: solid_jpeg(64, 48, [40, 200, 60]),
        blue: solid_jpeg(64, 48, [30, 100, 230]),
        calls: AtomicUsize::new(0),
        first_entered: first_entered.clone(),
        release_first: release_first.clone(),
    }));

    let params = Params { viewport_w: h.w as f64, viewport_h: h.h as f64, tile: 100.0, ..Params::default() };
    let items = vec![Item { id: 1, key: 100, day: 7, aspect: 4.0 / 3.0, kind: MediaKind::Image }];
    let model = GridModel::new(items, SortOrder::NewestFirst, params, 1.0);
    let mut renderer = GridRenderer::new(
        &h.gpu.device,
        &h.gpu.queue,
        h.format,
        &source,
        RenderOptions { threads: 2, ..Default::default() },
    )
    .expect("renderer");

    // Trigger initial request (gen 0, green) and wait until worker 0 is inside `read`.
    let _ = h.step(&model, &mut renderer);
    {
        let (lk, cv) = &*first_entered;
        let mut entered = lk.lock().unwrap_or_else(|e| e.into_inner());
        while !*entered {
            entered = cv.wait(entered).unwrap_or_else(|e| e.into_inner());
        }
    }

    // Invalidate while gen 0 is STILL in flight -> worker 1 immediately picks up gen 1 (blue)!
    renderer.invalidate_ids(&[1]);
    let buf_blue = h.render_settled(&model, &mut renderer);
    let r0 = model.layout().item_rect(0);
    let cx = (r0.x + r0.w * 0.5) as u32;
    let cy = (r0.y + (r0.h - 22.0) * 0.5) as u32;
    let p_blue = h.px(&buf_blue, cx, cy);
    assert!(p_blue[2] > 140 && p_blue[1] < 60, "gen 1 blue must load while gen 0 is blocked, got {p_blue:?}");

    // Now release late gen 0 (green): it must be discarded and NEVER overwrite blue!
    {
        let (lk, cv) = &*release_first;
        let mut go = lk.lock().unwrap_or_else(|e| e.into_inner());
        *go = true;
        cv.notify_all();
    }
    std::thread::sleep(Duration::from_millis(50));
    let buf_after = h.render_settled(&model, &mut renderer);
    let p_after = h.px(&buf_after, cx, cy);
    assert!(p_after[2] > 140 && p_after[1] < 60, "late gen 0 green must not overwrite gen 1 blue, got {p_after:?}");
}

#[test]
fn scroll_away_skips_decode_and_upload_for_offscreen_in_flight_tile() {
    let Some(h) = Harness::new(260, 140) else { return };

    struct GateSource {
        jpeg: Vec<u8>,
        first_entered: Arc<(Mutex<bool>, Condvar)>,
        release_first: Arc<(Mutex<bool>, Condvar)>,
    }
    struct SharedGateSource(Arc<GateSource>);
    struct SharedGateReader(Arc<GateSource>);
    impl ThumbnailSource for SharedGateSource {
        fn open_reader(&self) -> Result<Box<dyn ThumbnailReader>, SourceError> {
            Ok(Box::new(SharedGateReader(self.0.clone())))
        }
    }
    impl ThumbnailReader for SharedGateReader {
        fn read(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError> {
            out.clear();
            if id == 1 {
                {
                    let (lk, cv) = &*self.0.first_entered;
                    *lk.lock().unwrap_or_else(|e| e.into_inner()) = true;
                    cv.notify_all();
                }
                let (lk, cv) = &*self.0.release_first;
                let mut go = lk.lock().unwrap_or_else(|e| e.into_inner());
                while !*go {
                    go = cv.wait(go).unwrap_or_else(|e| e.into_inner());
                }
            }
            out.extend_from_slice(&self.0.jpeg);
            Ok(true)
        }
    }

    let first_entered = Arc::new((Mutex::new(false), Condvar::new()));
    let release_first = Arc::new((Mutex::new(false), Condvar::new()));
    let source = SharedGateSource(Arc::new(GateSource {
        jpeg: solid_jpeg(64, 48, [40, 200, 60]),
        first_entered: first_entered.clone(),
        release_first: release_first.clone(),
    }));

    let params = Params { viewport_w: h.w as f64, viewport_h: h.h as f64, tile: 100.0, ..Params::default() };
    let items: Vec<Item> = (1..=400)
        .map(|id| Item { id, key: 1000 - id, day: 7, aspect: 4.0 / 3.0, kind: MediaKind::Image })
        .collect();
    let mut model = GridModel::new(items, SortOrder::NewestFirst, params, 1.0);
    let mut renderer = GridRenderer::new(
        &h.gpu.device,
        &h.gpu.queue,
        h.format,
        &source,
        RenderOptions { threads: 1, ahead: 0.0, behind: 0.0, ..Default::default() },
    )
    .expect("renderer");

    // Start reading tile 1 at the top, and wait for the single worker to enter `read(1)`.
    let _ = h.step(&model, &mut renderer);
    {
        let (lk, cv) = &*first_entered;
        let mut entered = lk.lock().unwrap_or_else(|e| e.into_inner());
        while !*entered {
            entered = cv.wait(entered).unwrap_or_else(|e| e.into_inner());
        }
    }

    // Scroll all the way to the bottom BEFORE tile 1 finishes reading!
    model.set_scroll_fraction(1.0);
    let _ = h.step(&model, &mut renderer);

    // Release tile 1's blocked read: it must skip decode & upload because it scrolled off-screen!
    {
        let (lk, cv) = &*release_first;
        *lk.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cv.notify_all();
    }
    let _ = h.render_settled(&model, &mut renderer);

    // Tile 1 must NOT have been uploaded into the GPU cache; bottom tiles must be resident.
    let cache = lock(&renderer.cache);
    let class = cache.class;
    assert!(
        !cache.pool.has_variant(1, class, false),
        "scrolled-away in-flight tile 1 must skip decode and GPU upload"
    );
    assert!(
        cache.pool.has_variant(400, class, false),
        "bottom visible tile 400 must be uploaded after scrolling"
    );
}
