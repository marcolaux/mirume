//! Non-blocking 3×3 pointer RGB/zone readback, zero-copy video 3×3 probe,
//! and circular magnifier / 100% loupe preparation.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mirume_video::{ColorHookParams, f16_to_f32};

use crate::model::{
    DevelopedThumbCapture, PointerSample, ViewerDiagnostics, ViewerView, image_rect, loupe_rect,
    loupe_zoom,
};

use super::ViewerRenderer;
use super::develop_bridge::{TextureOrigin, mask_overlay_config_for_view};
use super::uniforms::{
    PreparedLoupe, Uniforms, make_bind_group, orient_uv_cpu, srgb_u8_to_linear, viewport_scissor,
};

pub(super) const READBACK_ROW_BYTES: u32 = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT; // 256 bytes >= 3 * 8 bytes
pub(super) const READBACK_BUF_SIZE: u64 = (READBACK_ROW_BYTES * 3) as u64;
pub(super) const DEVELOPED_THUMB_MAX_EDGE: u32 = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReadbackState {
    Idle,
    Mapping,
}

pub(super) struct ThumbReadbackSlot {
    pub(super) texture: Option<(u32, u32, wgpu::Texture)>,
    pub(super) buffer: Option<(u64, wgpu::Buffer)>,
    pub(super) state: ReadbackState,
    pub(super) ready: Arc<AtomicBool>,
    pub(super) ok: Arc<AtomicBool>,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) bytes_per_row: u32,
    pub(super) item_id: i64,
    pub(super) recipe_hash: String,
    pub(super) full_raw: bool,
}

impl ThumbReadbackSlot {
    pub(super) fn new() -> Self {
        Self {
            texture: None,
            buffer: None,
            state: ReadbackState::Idle,
            ready: Arc::new(AtomicBool::new(false)),
            ok: Arc::new(AtomicBool::new(false)),
            width: 0,
            height: 0,
            bytes_per_row: 0,
            item_id: 0,
            recipe_hash: String::new(),
            full_raw: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PointerTexFormat {
    Rgba16Float,
    Rgba8Srgb,
    Bgra8Srgb,
}

impl PointerTexFormat {
    pub(super) fn from_wgpu(fmt: wgpu::TextureFormat) -> Self {
        match fmt {
            wgpu::TextureFormat::Rgba16Float => Self::Rgba16Float,
            wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Bgra8Unorm => Self::Bgra8Srgb,
            _ => Self::Rgba8Srgb,
        }
    }
}

pub(super) struct PointerReadbackSlot {
    pub(super) buffer: wgpu::Buffer,
    pub(super) state: ReadbackState,
    pub(super) ready: Arc<AtomicBool>,
    pub(super) ok: Arc<AtomicBool>,
    pub(super) tex_format: PointerTexFormat,
    pub(super) width: u32,
    pub(super) height: u32,
}

pub(super) fn make_readback_slot(device: &wgpu::Device) -> PointerReadbackSlot {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("viewer pointer 3x3 staging"),
        size: READBACK_BUF_SIZE,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    PointerReadbackSlot {
        buffer,
        state: ReadbackState::Idle,
        ready: Arc::new(AtomicBool::new(false)),
        ok: Arc::new(AtomicBool::new(false)),
        tex_format: PointerTexFormat::Rgba8Srgb,
        width: 1,
        height: 1,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_loupe(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipeline: &wgpu::RenderPipeline,
    sampler: &wgpu::Sampler,
    view: &ViewerView,
    diag: ViewerDiagnostics,
    bg: [f32; 4],
    placeholder: [f32; 4],
    allow_loupe: bool,
    hero_rect_local: Option<[f32; 4]>,
    loupe_buf: &wgpu::Buffer,
    loupe_tex: &wgpu::Texture,
    loupe_orient: u16,
    img_w: f32,
    img_h: f32,
    sub_vp: [f32; 4],
    main_r: [f32; 4],
) -> Option<PreparedLoupe> {
    if !allow_loupe || hero_rect_local.is_some() {
        return None;
    }
    if let Some(req) = view.magnifier {
        if !req.is_valid() {
            return None;
        }
        let vp_s = viewport_scissor(sub_vp);
        if vp_s.2 == 0 || vp_s.3 == 0 {
            return None;
        }
        let r = req.radius_px;
        let x0 = (req.center_px[0] - r - 1.0).floor().max(vp_s.0 as f32);
        let y0 = (req.center_px[1] - r - 1.0).floor().max(vp_s.1 as f32);
        let x1 = (req.center_px[0] + r + 1.0).ceil().min((vp_s.0 + vp_s.2) as f32);
        let y1 = (req.center_px[1] + r + 1.0).ceil().min((vp_s.1 + vp_s.3) as f32);
        let sub_w = x1 - x0;
        let sub_h = y1 - y0;
        if sub_w < 1.0 || sub_h < 1.0 {
            return None;
        }
        let mag_center = [req.center_px[0] - x0, req.center_px[1] - y0];
        let zoom = req.zoom.clamp(1.0, 64.0);
        let (loupe_mode, mag_circle, mag_sample) = if req.pixelated {
            let norm_pos = [req.norm_pos[0].clamp(0.0, 1.0), req.norm_pos[1].clamp(0.0, 1.0)];
            let tex_oriented_w = if matches!(loupe_orient, 5..=8) {
                loupe_tex.height()
            } else {
                loupe_tex.width()
            }
            .max(1) as f32;
            let tex_scale_on_screen = main_r[2].max(1.0) / tex_oriented_w;
            let block_px = (tex_scale_on_screen * (zoom / 3.0).max(1.5))
                .max(r * (zoom / 30.0))
                .max(zoom);
            (
                3u32,
                [mag_center[0], mag_center[1], r, block_px],
                [norm_pos[0], norm_pos[1], 0.0, 0.0],
            )
        } else {
            let norm_pos = [req.norm_pos[0].clamp(-2.0, 3.0), req.norm_pos[1].clamp(-2.0, 3.0)];
            let uv_step_x = 1.0 / (main_r[2].max(1.0) * zoom);
            let uv_step_y = 1.0 / (main_r[3].max(1.0) * zoom);
            (
                2u32,
                [mag_center[0], mag_center[1], r, 0.0],
                [norm_pos[0], norm_pos[1], uv_step_x, uv_step_y],
            )
        };
        let u_loupe = Uniforms::from_diag(
            [0.0, 0.0, sub_w, sub_h],
            sub_w,
            sub_h,
            2.0,
            loupe_orient,
            bg,
            placeholder,
            1.0,
            ViewerDiagnostics::default(),
        )
        .with_magnifier_circle(loupe_mode, mag_circle, mag_sample);
        queue.write_buffer(loupe_buf, 0, bytemuck::bytes_of(&u_loupe));
        let bind = make_bind_group(device, pipeline, loupe_buf, sampler, loupe_tex);
        return Some(PreparedLoupe {
            sub_rect: [x0, y0, sub_w, sub_h],
            bind,
        });
    }
    if !diag.loupe_enabled {
        return None;
    }
    let puv = view.pointer_uv?;
    let anchor_local = [
        main_r[0] + puv[0].clamp(0.0, 1.0) * main_r[2],
        main_r[1] + puv[1].clamp(0.0, 1.0) * main_r[3],
    ];
    let l_local = loupe_rect(anchor_local, [sub_vp[2], sub_vp[3]], diag.loupe_size_px);
    if l_local[2] < 4.0 || l_local[3] < 4.0 {
        return None;
    }
    let l_zoom = loupe_zoom(anchor_local, main_r, [img_w, img_h], l_local[2]);
    let l_img_rect = image_rect(img_w, img_h, l_local[2], l_local[3], l_zoom);
    let tex_oriented_w = if matches!(loupe_orient, 5..=8) {
        loupe_tex.height()
    } else {
        loupe_tex.width()
    }
    .max(1) as f32;
    let l_scale = (l_img_rect[2] / tex_oriented_w).max(1.0);
    let u_loupe = Uniforms::from_diag(
        l_img_rect,
        l_local[2],
        l_local[3],
        2.0,
        loupe_orient,
        bg,
        placeholder,
        l_scale,
        diag,
    )
    .with_loupe_border();
    queue.write_buffer(loupe_buf, 0, bytemuck::bytes_of(&u_loupe));
    let bind = make_bind_group(device, pipeline, loupe_buf, sampler, loupe_tex);
    Some(PreparedLoupe {
        sub_rect: [sub_vp[0] + l_local[0], sub_vp[1] + l_local[1], l_local[2], l_local[3]],
        bind,
    })
}

impl ViewerRenderer {
    /// Waits for any in-flight 3×3 pointer readback to complete and publishes the
    /// result into [`Self::pointer_sample_slot`] (for deterministic tests).
    pub fn flush_pointer_sample(&mut self) -> Option<PointerSample> {
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        self.harvest_pointer_readbacks();
        self.pointer_sample_slot.latest()
    }

    /// Samples a tiny 3×3 neighborhood directly from the zero-copy GPU video frame
    /// using `VideoRenderer` into a 3×3 probe texture (9 pixels instead of a 4K full-frame
    /// copy + `DevelopEngine` reload). Must be called before preparing the display bind group.
    pub(super) fn enqueue_video_zero_copy_pointer_sample(
        &mut self,
        uv: [f32; 2],
        video_dims: (u32, u32),
        hook: &ColorHookParams,
    ) {
        let slot_idx = self.pointer_next_slot;
        if self.pointer_readbacks[slot_idx].state != ReadbackState::Idle {
            return;
        }
        let Some(vf) = self.active_video_frame.as_ref() else { return };
        let vw_u = video_dims.0.max(1);
        let vh_u = video_dims.1.max(1);
        let vw = vw_u as f32;
        let vh = vh_u as f32;
        let u = uv[0].clamp(0.0, 1.0);
        let v = uv[1].clamp(0.0, 1.0);
        // Clamp the 3×3 probe center pixel to [1, vw-2] / [1, vh-2] (when >= 3) so
        // hovering near image edges never blends out-of-bounds background pixels.
        let cx = if vw_u >= 3 {
            ((u * vw).floor() as u32).clamp(1, vw_u.saturating_sub(2)) as f32 + 0.5
        } else {
            vw * 0.5
        };
        let cy = if vh_u >= 3 {
            ((v * vh).floor() as u32).clamp(1, vh_u.saturating_sub(2)) as f32 + 0.5
        } else {
            vh * 0.5
        };
        let probe_rect = [1.5 - cx, 1.5 - cy, vw, vh];
        let probe_bind = self.video.prepare_bind_group(vf, hook, (3, 3), Some(probe_rect));

        let fmt = self.surface_format;
        let probe_tex = self.video_probe_tex.get_or_insert_with(|| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("viewer video 3x3 pointer probe"),
                size: wgpu::Extent3d { width: 3, height: 3, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: fmt,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        });
        let probe_view = probe_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let rb = &mut self.pointer_readbacks[slot_idx];
        rb.tex_format = PointerTexFormat::from_wgpu(fmt);
        rb.width = 3;
        rb.height = 3;
        rb.ready.store(false, Ordering::Release);
        rb.ok.store(false, Ordering::Release);

        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("viewer video 3x3 pointer probe"),
        });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("viewer video 3x3 pointer probe"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &probe_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            self.video.draw(&mut pass, &probe_bind);
        }
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: probe_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &rb.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(READBACK_ROW_BYTES),
                    rows_per_image: Some(3),
                },
            },
            wgpu::Extent3d { width: 3, height: 3, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);

        let ready = Arc::clone(&rb.ready);
        let ok = Arc::clone(&rb.ok);
        rb.buffer.slice(..).map_async(wgpu::MapMode::Read, move |res| {
            ok.store(res.is_ok(), Ordering::Release);
            ready.store(true, Ordering::Release);
        });
        rb.state = ReadbackState::Mapping;
        self.pointer_next_slot = (slot_idx + 1) % self.pointer_readbacks.len();
    }

    pub(super) fn enqueue_pointer_sample(
        &mut self,
        uv: [f32; 2],
        orient: u16,
        origin: TextureOrigin,
        use_dev: bool,
    ) {
        let slot_idx = self.pointer_next_slot;
        if self.pointer_readbacks[slot_idx].state != ReadbackState::Idle {
            return;
        }
        let (tex, tex_orient) = if use_dev {
            let Some(dev) = self.developed_cache.as_ref() else { return };
            (&dev.texture, 1u16)
        } else {
            match origin {
                TextureOrigin::Still(rkey) => {
                    let Some(e) = self.gpu_cache.get(&rkey) else { return };
                    (&e.texture, orient)
                }
                TextureOrigin::StandIn(rkey) => {
                    let Some(e) = self.standin_cache.get(&rkey) else { return };
                    (&e.texture, orient)
                }
                TextureOrigin::RawBase => {
                    let Some(b) = self.raw_base_cache.as_ref() else { return };
                    (&b.texture, 1u16)
                }
                TextureOrigin::VideoLinear => {
                    let Some(v) = self.video_linear_cache.as_ref() else { return };
                    (&v.texture, 1u16)
                }
            }
        };
        let tex_format = PointerTexFormat::from_wgpu(tex.format());
        let size = tex.size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let suv = orient_uv_cpu(uv, tex_orient);
        let cx = ((suv[0] * size.width as f32).floor() as i32).clamp(0, size.width as i32 - 1);
        let cy = ((suv[1] * size.height as f32).floor() as i32).clamp(0, size.height as i32 - 1);
        let x0 = (cx - 1).clamp(0, size.width as i32 - 1) as u32;
        let y0 = (cy - 1).clamp(0, size.height as i32 - 1) as u32;
        let copy_w = (size.width - x0).clamp(1, 3);
        let copy_h = (size.height - y0).clamp(1, 3);

        let rb = &mut self.pointer_readbacks[slot_idx];
        rb.tex_format = tex_format;
        rb.width = copy_w;
        rb.height = copy_h;
        rb.ready.store(false, Ordering::Release);
        rb.ok.store(false, Ordering::Release);

        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("viewer pointer 3x3 readback"),
        });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x: x0, y: y0, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &rb.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(READBACK_ROW_BYTES),
                    rows_per_image: Some(copy_h),
                },
            },
            wgpu::Extent3d { width: copy_w, height: copy_h, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);

        let ready = Arc::clone(&rb.ready);
        let ok = Arc::clone(&rb.ok);
        rb.buffer.slice(..).map_async(wgpu::MapMode::Read, move |res| {
            ok.store(res.is_ok(), Ordering::Release);
            ready.store(true, Ordering::Release);
        });
        rb.state = ReadbackState::Mapping;
        self.pointer_next_slot = (slot_idx + 1) % self.pointer_readbacks.len();
    }

    pub(super) fn harvest_pointer_readbacks(&mut self) {
        for rb in &mut self.pointer_readbacks {
            if rb.state == ReadbackState::Mapping && rb.ready.load(Ordering::Acquire) {
                if rb.ok.load(Ordering::Acquire) {
                    if let Ok(view) = rb.buffer.slice(..).get_mapped_range() {
                        let mut sum = [0.0f64; 3];
                        let mut count = 0u32;
                        for y in 0..rb.height {
                            let row = (y * READBACK_ROW_BYTES) as usize;
                            for x in 0..rb.width {
                                match rb.tex_format {
                                    PointerTexFormat::Rgba16Float => {
                                        let i = row + (x * 8) as usize;
                                        sum[0] += f64::from(f16_to_f32(u16::from_le_bytes([view[i], view[i + 1]])));
                                        sum[1] += f64::from(f16_to_f32(u16::from_le_bytes([view[i + 2], view[i + 3]])));
                                        sum[2] += f64::from(f16_to_f32(u16::from_le_bytes([view[i + 4], view[i + 5]])));
                                    }
                                    PointerTexFormat::Rgba8Srgb => {
                                        let i = row + (x * 4) as usize;
                                        sum[0] += f64::from(srgb_u8_to_linear(view[i]));
                                        sum[1] += f64::from(srgb_u8_to_linear(view[i + 1]));
                                        sum[2] += f64::from(srgb_u8_to_linear(view[i + 2]));
                                    }
                                    PointerTexFormat::Bgra8Srgb => {
                                        let i = row + (x * 4) as usize;
                                        sum[0] += f64::from(srgb_u8_to_linear(view[i + 2]));
                                        sum[1] += f64::from(srgb_u8_to_linear(view[i + 1]));
                                        sum[2] += f64::from(srgb_u8_to_linear(view[i]));
                                    }
                                }
                                count += 1;
                            }
                        }
                        drop(view);
                        if count > 0 {
                            let inv = 1.0 / f64::from(count);
                            let avg = [(sum[0] * inv) as f32, (sum[1] * inv) as f32, (sum[2] * inv) as f32];
                            self.pointer_sample_slot.set(Some(PointerSample::from_linear_rgb(avg)));
                        }
                    }
                    rb.buffer.unmap();
                }
                rb.state = ReadbackState::Idle;
                rb.ready.store(false, Ordering::Release);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn enqueue_developed_thumb_capture(
        &mut self,
        item_id: i64,
        recipe_hash: String,
        full_raw: bool,
        out_w: u32,
        out_h: u32,
        eff_recipe: &mirume_develop::EditRecipe,
        view: &ViewerView,
    ) {
        if self.thumb_readback.state != ReadbackState::Idle {
            return;
        }
        let Some(eng) = self.develop.as_mut() else { return };
        let long = out_w.max(out_h).max(1);
        let (tw, th) = if long > DEVELOPED_THUMB_MAX_EDGE {
            let s = f64::from(DEVELOPED_THUMB_MAX_EDGE) / f64::from(long);
            (
                ((f64::from(out_w) * s).round() as u32).clamp(1, DEVELOPED_THUMB_MAX_EDGE),
                ((f64::from(out_h) * s).round() as u32).clamp(1, DEVELOPED_THUMB_MAX_EDGE),
            )
        } else {
            (out_w.max(1), out_h.max(1))
        };

        let reuse_tex = self
            .thumb_readback
            .texture
            .as_ref()
            .is_some_and(|(w, h, _)| *w == tw && *h == th);
        if !reuse_tex {
            let tex = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("viewer developed thumb srgb"),
                size: wgpu::Extent3d { width: tw, height: th, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            self.thumb_readback.texture = Some((tw, th, tex));
        }

        let Some((_, _, ref tex)) = self.thumb_readback.texture else { return };
        let tv = tex.create_view(&wgpu::TextureViewDescriptor::default());

        // Render without mask-overlay tint so Grid/Filmstrip thumbnails show the clean edit.
        eng.set_mask_overlay(mirume_develop::compositor::MaskOverlayConfig::default());
        eng.render_into_view(
            &tv,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            (tw, th),
            mirume_develop::DevelopView::Fit,
            eff_recipe,
            mirume_develop::MomentsQuality::Full,
        );
        eng.set_mask_overlay(mask_overlay_config_for_view(view));

        let unpadded_row = tw * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let bytes_per_row = unpadded_row.div_ceil(align) * align;
        let required_bytes = u64::from(bytes_per_row) * u64::from(th);

        let reuse_buf = self
            .thumb_readback
            .buffer
            .as_ref()
            .is_some_and(|(cap, _)| *cap >= required_bytes);
        if !reuse_buf {
            let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("viewer developed thumb readback"),
                size: required_bytes,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            self.thumb_readback.buffer = Some((required_bytes, buf));
        }
        let Some((_, ref buf)) = self.thumb_readback.buffer else { return };

        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("viewer developed thumb copy"),
        });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(th),
                },
            },
            wgpu::Extent3d { width: tw, height: th, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);

        self.thumb_readback.width = tw;
        self.thumb_readback.height = th;
        self.thumb_readback.bytes_per_row = bytes_per_row;
        self.thumb_readback.item_id = item_id;
        self.thumb_readback.recipe_hash = recipe_hash;
        self.thumb_readback.full_raw = full_raw;
        self.thumb_readback.ready.store(false, Ordering::Release);
        self.thumb_readback.ok.store(false, Ordering::Release);

        let ready = Arc::clone(&self.thumb_readback.ready);
        let ok = Arc::clone(&self.thumb_readback.ok);
        buf.slice(0..required_bytes).map_async(wgpu::MapMode::Read, move |res| {
            ok.store(res.is_ok(), Ordering::Release);
            ready.store(true, Ordering::Release);
        });
        self.thumb_readback.state = ReadbackState::Mapping;
    }

    pub(super) fn harvest_thumb_readback(&mut self) {
        if self.thumb_readback.state != ReadbackState::Mapping {
            return;
        }
        if !self.thumb_readback.ready.load(Ordering::Acquire) {
            return;
        }
        let ok = self.thumb_readback.ok.load(Ordering::Acquire);
        if ok
            && let Some((_, ref buf)) = self.thumb_readback.buffer
        {
            let w = self.thumb_readback.width as usize;
            let h = self.thumb_readback.height as usize;
            let stride = self.thumb_readback.bytes_per_row as usize;
            let required = (stride * h) as u64;
            if let Ok(mapped) = buf.slice(0..required).get_mapped_range() {
                let row_bytes = w * 4;
                let mut rgba = Vec::with_capacity(row_bytes * h);
                for y in 0..h {
                    let start = y * stride;
                    rgba.extend_from_slice(&mapped[start..start + row_bytes]);
                }
                drop(mapped);
                if let Some(slot) = &self.developed_thumb_slot {
                    slot.set(DevelopedThumbCapture {
                        item_id: self.thumb_readback.item_id,
                        recipe_hash: std::mem::take(&mut self.thumb_readback.recipe_hash),
                        full_raw: self.thumb_readback.full_raw,
                        width: self.thumb_readback.width,
                        height: self.thumb_readback.height,
                        rgba: Arc::from(rgba),
                    });
                }
            }
            buf.unmap();
        }
        self.thumb_readback.state = ReadbackState::Idle;
        self.thumb_readback.ready.store(false, Ordering::Release);
    }
}
