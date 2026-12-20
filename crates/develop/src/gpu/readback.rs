//! Image texture loading & reload-in-place, synchronous/double-buffered async histograms,
//! tiled export readback, and offscreen RGBA16F rendering.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use mirume_gpu::wgpu;
use rayon::prelude::*;

use super::pipelines::{bind, groups, storage_tex, view_of};
use super::{
    AsyncHistSlot, DevelopEngine, DevelopView, ExportStats, ExtendedStageCaches, LoadedImage,
    PrepareStats, f32_to_f16,
};
use crate::cpu::{Histogram, MomentsQuality, choose_proxy_level, mip_level_count};
use crate::optics::GeometryMath;
use crate::params::{DevelopPlan, DevelopUniforms, StageFlags};
use crate::recipe::EditRecipe;
use crate::tiles::{RgbaTile, TILE_SIZE, TileImage};

pub(super) fn make_async_hist_slot(device: &wgpu::Device, label: &str) -> AsyncHistSlot {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: 1024 * 4,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    AsyncHistSlot {
        buffer,
        mapping: false,
        ready: Arc::new(AtomicBool::new(false)),
        ok: Arc::new(AtomicBool::new(false)),
        tag: 0,
    }
}


impl DevelopEngine {
    /// Uploads a scene-linear `Rgba32Float` image into `Rgba16Float` with GPU mips.
    pub fn load_rgba_f32(&mut self, width: u32, height: u32, pixels: &[[f32; 4]], orientation: u16) {
        assert_eq!(pixels.len(), width as usize * height as usize);
        let mut f16_data = vec![0u16; pixels.len() * 4];
        f16_data
            .par_chunks_mut(4096)
            .enumerate()
            .for_each(|(chunk_idx, dst_chunk)| {
                let px_start = chunk_idx * 1024;
                let px_count = dst_chunk.len() / 4;
                let src_slice = &pixels[px_start..px_start + px_count];
                for (p, dst) in src_slice.iter().zip(dst_chunk.as_chunks_mut::<4>().0.iter_mut()) {
                    dst[0] = f32_to_f16(p[0]);
                    dst[1] = f32_to_f16(p[1]);
                    dst[2] = f32_to_f16(p[2]);
                    dst[3] = f32_to_f16(p[3]);
                }
            });
        self.load_rgba16f_bytes(width, height, bytemuck::cast_slice(&f16_data), orientation);
    }

    /// Uploads an 8-bit sRGB RGBA image (decoded preview / JPEG) into linear `Rgba16Float` with mips
    /// via a hardware `Rgba8UnormSrgb` upload + GPU `blit_f16` compute pass (zero CPU `powf` loop).
    pub fn load_rgba8_srgb(&mut self, width: u32, height: u32, rgba: &[u8], orientation: u16) {
        assert_eq!(rgba.len(), width as usize * height as usize * 4);
        let staging = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("develop srgb8 upload"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &staging,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        self.load_from_rgba8_srgb_texture(&staging, width, height, orientation);
    }

    /// Zero-CPU-copy load from an existing GPU `Rgba8UnormSrgb` texture (hardware sRGB -> linear
    /// decode inside a single GPU compute pass + mipmap generation).
    pub fn load_from_rgba8_srgb_texture(
        &mut self,
        src_tex: &wgpu::Texture,
        width: u32,
        height: u32,
        orientation: u16,
    ) {
        let mut loaded = self.alloc_image(width, height, orientation);
        let src_v = src_tex.create_view(&wgpu::TextureViewDescriptor {
            base_mip_level: 0,
            mip_level_count: Some(1),
            ..Default::default()
        });
        let dst_v = loaded.source.create_view(&wgpu::TextureViewDescriptor {
            base_mip_level: 0,
            mip_level_count: Some(1),
            ..Default::default()
        });
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("develop srgb8->f16+mips"),
        });
        self.encode_blit_f16(&mut enc, &src_v, &dst_v, width, height);
        self.encode_mips(&mut enc, &loaded);
        self.queue.submit([enc.finish()]);
        loaded.moments_cache = None;
        loaded.guided_cache = None;
        loaded.llap_cache = None;
        self.source_tag = self.source_tag.wrapping_add(1);
        self.compositor.invalidate_cache();
        self.replace_active_image(loaded);
    }

    /// Zero-CPU-copy load from an existing GPU `Rgba16Float` texture (e.g. `mirume-raw`
    /// output or decoded video frame).
    ///
    /// Automatically reuses the active `source`, mip chain, guided-filter, and Local
    /// Laplacian textures in-place whenever `(width, height)` matches the currently loaded
    /// image (avoiding ~25 GPU texture reallocations per video frame or burst still).
    pub fn load_from_rgba16f_texture(
        &mut self,
        src_tex: &wgpu::Texture,
        width: u32,
        height: u32,
        orientation: u16,
    ) {
        self.reload_rgba16f_texture_in_place(src_tex, width, height, orientation);
    }

    /// Reuses existing `source`, mip, guided-filter, and Local Laplacian GPU textures in-place
    /// when `(width, height)` matches the active image, falling back to fresh allocation only
    /// on first load or resolution change.
    pub fn reload_rgba16f_texture_in_place(
        &mut self,
        src_tex: &wgpu::Texture,
        width: u32,
        height: u32,
        orientation: u16,
    ) {
        let clamped_orient = orientation.clamp(1, 8);
        let reuse_in_place = self
            .active
            .as_ref()
            .is_some_and(|a| a.width == width && a.height == height);

        if reuse_in_place {
            let mut loaded = self.active.take().expect("active checked");
            loaded.orientation = clamped_orient;
            if let Some(prev) = loaded.extended_cache.take() {
                self.tex_pool.release(prev.texture);
            }
            loaded.stage_caches.clear_into_pool(&mut self.tex_pool);
            loaded.moments_cache = None;
            loaded.guided_cache = None;
            loaded.llap_cache = None;
            loaded.use_extended_view = false;

            let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("develop reload copy+mips"),
            });
            enc.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: src_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &loaded.source,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            );
            self.encode_mips(&mut enc, &loaded);
            self.queue.submit([enc.finish()]);

            self.pipes.spatial.clear_caches();
            self.source_tag = self.source_tag.wrapping_add(1);
            self.compositor.invalidate_cache();
            self.active = Some(loaded);
            return;
        }

        let mut loaded = self.alloc_image(width, height, clamped_orient);
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("develop copy+mips"),
        });
        enc.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: src_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &loaded.source,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        self.encode_mips(&mut enc, &loaded);
        self.queue.submit([enc.finish()]);
        loaded.moments_cache = None;
        loaded.guided_cache = None;
        loaded.llap_cache = None;
        self.source_tag = self.source_tag.wrapping_add(1);
        self.compositor.invalidate_cache();
        self.replace_active_image(loaded);
    }

    /// Generates the synthetic scene-linear target directly on the GPU (supports 100 MP).
    pub fn load_synthetic_debug(&mut self, width: u32, height: u32) {
        let loaded = self.alloc_image(width, height, 1);
        let mip0 = loaded.source.create_view(&wgpu::TextureViewDescriptor {
            base_mip_level: 0,
            mip_level_count: Some(1),
            ..Default::default()
        });
        let bg = bind(
            &self.device,
            &self.pipes.debug.get_bind_group_layout(0),
            &[(0, wgpu::BindingResource::TextureView(&mip0))],
        );
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("develop synthetic"),
        });
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipes.debug);
            pass.set_bind_group(0, &bg, &[]);
            let (gx, gy) = groups(width, height);
            pass.dispatch_workgroups(gx, gy, 1);
        }
        self.encode_mips(&mut enc, &loaded);
        self.queue.submit([enc.finish()]);
        self.source_tag = self.source_tag.wrapping_add(1);
        self.compositor.invalidate_cache();
        self.replace_active_image(loaded);
    }

    fn load_rgba16f_bytes(&mut self, width: u32, height: u32, bytes: &[u8], orientation: u16) {
        let clamped_orient = orientation.clamp(1, 8);
        self.source_tag = self.source_tag.wrapping_add(1);
        self.compositor.invalidate_cache();

        let reuse_in_place = self
            .active
            .as_ref()
            .is_some_and(|a| a.width == width && a.height == height);
        if reuse_in_place {
            let mut loaded = self.active.take().expect("active checked");
            loaded.orientation = clamped_orient;
            if let Some(prev) = loaded.extended_cache.take() {
                self.tex_pool.release(prev.texture);
            }
            loaded.stage_caches.clear_into_pool(&mut self.tex_pool);
            loaded.moments_cache = None;
            loaded.guided_cache = None;
            loaded.llap_cache = None;
            loaded.use_extended_view = false;

            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &loaded.source,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width * 8),
                    rows_per_image: Some(height),
                },
                wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            );
            let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("develop reload mips"),
            });
            self.encode_mips(&mut enc, &loaded);
            self.queue.submit([enc.finish()]);
            self.pipes.spatial.clear_caches();
            self.active = Some(loaded);
            return;
        }

        let loaded = self.alloc_image(width, height, clamped_orient);
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &loaded.source,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 8),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("develop mips"),
        });
        self.encode_mips(&mut enc, &loaded);
        self.queue.submit([enc.finish()]);
        self.replace_active_image(loaded);
    }

    fn replace_active_image(&mut self, loaded: LoadedImage) {
        let (w, h) = (loaded.width, loaded.height);
        if let Some(mut old) = self.active.replace(loaded) {
            if let Some(prev) = old.extended_cache.take() {
                self.tex_pool.release(prev.texture);
            }
            old.stage_caches.clear_into_pool(&mut self.tex_pool);
        }
        self.pipes.spatial.clear_caches();
        self.tex_pool.evict_other_dimensions(w, h);
    }

    fn alloc_image(&self, width: u32, height: u32, orientation: u16) -> LoadedImage {
        let mip_levels = mip_level_count(width, height);
        let proxy_level = choose_proxy_level(width, height).min(mip_levels - 1);
        let source = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("develop source"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: mip_levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let source_all = view_of(&source);
        let guided = self.build_guided(&source, width, height, proxy_level, mip_levels);
        let llap = self.build_laplacian(&guided.textures[3], guided.proxy_size);
        LoadedImage {
            width,
            height,
            orientation: orientation.clamp(1, 8),
            mip_levels,
            source,
            source_all,
            guided,
            llap,
            moments_cache: None,
            guided_cache: None,
            llap_cache: None,
            view_binds: Vec::new(),
            extended_cache: None,
            stage_caches: ExtendedStageCaches::default(),
            use_extended_view: false,
        }
    }


    pub(super) fn readback_texture_rgba_f32(&self, tex: &wgpu::Texture, w: u32, h: u32) -> Option<Vec<[f32; 4]>> {
        let bpp: u32 = match tex.format() {
            wgpu::TextureFormat::Rgba16Float => 8,
            wgpu::TextureFormat::Rgba32Float => 16,
            _ => return None,
        };
        if w == 0 || h == 0 {
            return Some(Vec::new());
        }
        let unpadded = w * bpp;
        let row_bytes = unpadded.div_ceil(256) * 256;
        // Double-buffered horizontal strip readback capped at ~64 MiB per staging buffer
        // so large 60–100 MP exports overlap GPU copy with multi-core CPU f16->f32 decode
        // and avoid single 480–960 MB staging allocations.
        const TARGET_STRIP_BYTES: u64 = 64 * 1024 * 1024;
        let strip_h = (TARGET_STRIP_BYTES / u64::from(row_bytes)).clamp(1, u64::from(h)) as u32;
        let mut strips: Vec<(u32, u32)> = Vec::new();
        let mut y0 = 0u32;
        while y0 < h {
            let sh = (h - y0).min(strip_h);
            strips.push((y0, sh));
            y0 += sh;
        }
        let slot_count = strips.len().min(2);
        let max_strip_bytes = u64::from(row_bytes) * u64::from(strip_h);
        let staging: Vec<wgpu::Buffer> = (0..slot_count)
            .map(|i| {
                self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(if i == 0 { "develop readback strip 0" } else { "develop readback strip 1" }),
                    size: max_strip_bytes,
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
            .collect();

        let submit_strip =
            |slot: usize, sy: u32, sh: u32| -> (usize, wgpu::SubmissionIndex, u64, std::sync::mpsc::Receiver<bool>) {
                let copy_bytes = u64::from(row_bytes) * u64::from(sh);
                let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("develop readback strip"),
                });
                enc.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture: tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d { x: 0, y: sy, z: 0 },
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyBufferInfo {
                        buffer: &staging[slot],
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(row_bytes),
                            rows_per_image: Some(sh),
                        },
                    },
                    wgpu::Extent3d { width: w, height: sh, depth_or_array_layers: 1 },
                );
                let sub = self.queue.submit([enc.finish()]);
                let (tx, rx) = std::sync::mpsc::channel();
                staging[slot].slice(0..copy_bytes).map_async(wgpu::MapMode::Read, move |res| {
                    let _ = tx.send(res.is_ok());
                });
                (slot, sub, copy_bytes, rx)
            };

        let wait_mapped_ok = |sub: wgpu::SubmissionIndex, rx: &std::sync::mpsc::Receiver<bool>| -> bool {
            let _ = self.device.poll(wgpu::PollType::Wait {
                submission_index: Some(sub),
                timeout: None,
            });
            match rx.try_recv() {
                Ok(ok) => ok,
                Err(_) => {
                    let _ = self.device.poll(wgpu::PollType::Wait {
                        submission_index: None,
                        timeout: None,
                    });
                    rx.try_recv().unwrap_or(false)
                }
            }
        };

        let cleanup_pending =
            |pending: Option<(usize, wgpu::SubmissionIndex, u64, std::sync::mpsc::Receiver<bool>)>| {
                if let Some((slot, sub, _, rx)) = pending
                    && wait_mapped_ok(sub, &rx)
                {
                    staging[slot].unmap();
                }
            };

        let mut pixels = vec![[0.0f32; 4]; w as usize * h as usize];
        let w_us = w as usize;

        let mut pending = Some(submit_strip(0, strips[0].0, strips[0].1));
        for i in 0..strips.len() {
            let (cur_y, cur_sh) = strips[i];
            let (cur_slot, cur_sub, cur_bytes, cur_rx) = pending.take().expect("strip submitted");

            // Submit the next strip BEFORE waiting for the current strip so GPU stays busy.
            if i + 1 < strips.len() {
                let next_slot = (i + 1) % slot_count;
                let (ny, nsh) = strips[i + 1];
                pending = Some(submit_strip(next_slot, ny, nsh));
            }

            if !wait_mapped_ok(cur_sub, &cur_rx) {
                cleanup_pending(pending);
                return None;
            }
            let slice = staging[cur_slot].slice(0..cur_bytes);
            let Ok(mapped) = slice.get_mapped_range() else {
                staging[cur_slot].unmap();
                cleanup_pending(pending);
                return None;
            };
            let dst_strip = &mut pixels[cur_y as usize * w_us..(cur_y + cur_sh) as usize * w_us];
            if bpp == 8 {
                let row_stride_u16 = (row_bytes / 2) as usize;
                let all: &[u16] = bytemuck::cast_slice(&mapped);
                dst_strip.par_chunks_mut(w_us).enumerate().for_each(|(ly, dst_row)| {
                    let row_start = ly * row_stride_u16;
                    let src_row = &all[row_start..row_start + w_us * 4];
                    for (dst_px, q) in dst_row.iter_mut().zip(src_row.as_chunks::<4>().0.iter()) {
                        *dst_px = [
                            half::f16::from_bits(q[0]).to_f32(),
                            half::f16::from_bits(q[1]).to_f32(),
                            half::f16::from_bits(q[2]).to_f32(),
                            half::f16::from_bits(q[3]).to_f32(),
                        ];
                    }
                });
            } else {
                let row_stride_px = (row_bytes / 16) as usize;
                let all: &[[f32; 4]] = bytemuck::cast_slice(&mapped);
                dst_strip.par_chunks_mut(w_us).enumerate().for_each(|(ly, dst_row)| {
                    let start = ly * row_stride_px;
                    dst_row.copy_from_slice(&all[start..start + w_us]);
                });
            }
            drop(mapped);
            staging[cur_slot].unmap();
        }
        Some(pixels)
    }


    fn encode_histogram_into(&mut self, recipe: &EditRecipe, async_slot: Option<usize>) -> bool {
        if self.active.is_none() {
            return false;
        }
        let has_dng = self.dng_optics.as_ref().is_some_and(|d| !d.is_empty());
        let flags = StageFlags::from_recipe_with_source(recipe, has_dng, self.is_raw, self.monochrome_sensor);

        if flags.uses_extended_pipeline() || self.mask_overlay.active_layer_index.is_some() {
            self.ensure_extended_cache(recipe);
            let Some(loaded) = self.active.as_ref() else {
                return false;
            };
            let Some(ext) = loaded.extended_cache.as_ref() else {
                return false;
            };
            let (ew, eh) = ext.out_size;
            let hist_level = choose_proxy_level(ew, eh);
            let stride = 1u32 << hist_level;
            let (sw, sh) = (ew.div_ceil(stride).max(1), eh.div_ceil(stride).max(1));
            let cfg: [u32; 4] = [stride, sw, sh, 0];
            self.queue.write_buffer(&self.hist_linear_u_buf, 0, bytemuck::bytes_of(&cfg));

            let ext_v = ext.texture.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: 0,
                mip_level_count: Some(1),
                ..Default::default()
            });
            let bg = bind(
                &self.device,
                &self.pipes.histogram_linear.get_bind_group_layout(0),
                &[
                    (1, wgpu::BindingResource::TextureView(&ext_v)),
                    (4, self.hist_buf.as_entire_binding()),
                    (5, self.hist_linear_u_buf.as_entire_binding()),
                ],
            );
            let dst_read = match async_slot {
                Some(idx) => &self.hist_async_slots[idx].buffer,
                None => &self.hist_read,
            };
            let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("develop histogram linear"),
            });
            enc.clear_buffer(&self.hist_buf, 0, None);
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("develop histogram linear"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pipes.histogram_linear);
                pass.set_bind_group(0, &bg, &[]);
                let (gx, gy) = groups(sw, sh);
                pass.dispatch_workgroups(gx, gy, 1);
            }
            enc.copy_buffer_to_buffer(&self.hist_buf, 0, dst_read, 0, 1024 * 4);
            self.queue.submit([enc.finish()]);
        } else {
            let plan = DevelopPlan::from_recipe_with_source(recipe, self.is_raw, self.as_shot_wb);
            let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("develop histogram"),
            });
            self.update_stages(&mut enc, &plan, MomentsQuality::Full);
            enc.clear_buffer(&self.hist_buf, 0, None);

            let loaded = self.active.as_ref().expect("active checked");
            let (pw, ph) = loaded.guided.proxy_size;
            let mut u = plan.uniforms;
            u.sizes = [loaded.width as f32, loaded.height as f32, pw as f32, ph as f32];
            self.queue.write_buffer(&self.uniforms_buf, 0, bytemuck::bytes_of(&u));

            let proxy_v = loaded.source.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: loaded.guided.proxy_level,
                mip_level_count: Some(1),
                ..Default::default()
            });
            let ab_v = view_of(&loaded.guided.textures[2]);
            let llap_v = view_of(&loaded.llap.collapse_pyr[0]);
            let bg = bind(
                &self.device,
                &self.pipes.histogram.get_bind_group_layout(0),
                &[
                    (0, self.uniforms_buf.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&proxy_v)),
                    (2, wgpu::BindingResource::TextureView(&ab_v)),
                    (3, wgpu::BindingResource::TextureView(&llap_v)),
                    (4, self.hist_buf.as_entire_binding()),
                ],
            );
            let dst_read = match async_slot {
                Some(idx) => &self.hist_async_slots[idx].buffer,
                None => &self.hist_read,
            };
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("develop histogram"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pipes.histogram);
                pass.set_bind_group(0, &bg, &[]);
                let (gx, gy) = groups(pw, ph);
                pass.dispatch_workgroups(gx, gy, 1);
            }
            enc.copy_buffer_to_buffer(&self.hist_buf, 0, dst_read, 0, 1024 * 4);
            self.queue.submit([enc.finish()]);
        }
        true
    }

    /// Computes a 256-bin R/G/B/Luma histogram on the GPU over the proxy level
    /// (or over the post-Stage-1..7 `extended_cache` texture when Stage 1–6 tools are active;
    /// workgroup-privatised atomics; reads back only 4 KiB).
    pub fn compute_histogram(&mut self, recipe: &EditRecipe) -> Option<Histogram> {
        if !self.encode_histogram_into(recipe, None) {
            return None;
        }
        let slice = self.hist_read.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res.is_ok());
        });
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        if !rx.try_recv().unwrap_or(false) {
            return None;
        }
        let Ok(data) = slice.get_mapped_range() else {
            self.hist_read.unmap();
            return None;
        };
        let raw: &[u32] = bytemuck::cast_slice(&data);
        let mut h = Histogram::default();
        h.r.copy_from_slice(&raw[0..256]);
        h.g.copy_from_slice(&raw[256..512]);
        h.b.copy_from_slice(&raw[512..768]);
        h.luma.copy_from_slice(&raw[768..1024]);
        drop(data);
        self.hist_read.unmap();
        Some(h)
    }

    /// Starts a non-blocking double-buffered GPU histogram readback tagged with `tag`.
    /// Returns `true` if a free readback slot was available and the GPU pass was submitted;
    /// returns `false` without blocking if both slots are currently in flight or no image is loaded.
    pub fn begin_histogram_readback(&mut self, recipe: &EditRecipe, tag: u64) -> bool {
        let first = self.hist_async_next;
        let second = (first + 1) % self.hist_async_slots.len();
        let slot_idx = if !self.hist_async_slots[first].mapping {
            first
        } else if !self.hist_async_slots[second].mapping {
            second
        } else {
            return false;
        };

        if !self.encode_histogram_into(recipe, Some(slot_idx)) {
            return false;
        }

        let slot = &mut self.hist_async_slots[slot_idx];
        slot.tag = tag;
        slot.ready.store(false, Ordering::Release);
        slot.ok.store(false, Ordering::Release);
        let ready = Arc::clone(&slot.ready);
        let ok = Arc::clone(&slot.ok);
        slot.buffer.slice(..).map_async(wgpu::MapMode::Read, move |res| {
            ok.store(res.is_ok(), Ordering::Release);
            ready.store(true, Ordering::Release);
        });
        slot.mapping = true;
        self.hist_async_next = (slot_idx + 1) % self.hist_async_slots.len();
        true
    }

    /// Polls the device non-blockingly (`PollType::Poll`) and harvests any completed
    /// async histogram readback, returning the newest completed `(tag, Histogram)`.
    pub fn poll_histogram_readback(&mut self) -> Option<(u64, Histogram)> {
        let _ = self.device.poll(wgpu::PollType::Poll);
        let mut newest: Option<(u64, Histogram)> = None;
        for slot in &mut self.hist_async_slots {
            if slot.mapping && slot.ready.load(Ordering::Acquire) {
                if slot.ok.load(Ordering::Acquire) {
                    if let Ok(data) = slot.buffer.slice(..).get_mapped_range() {
                        let raw: &[u32] = bytemuck::cast_slice(&data);
                        let mut h = Histogram::default();
                        h.r.copy_from_slice(&raw[0..256]);
                        h.g.copy_from_slice(&raw[256..512]);
                        h.b.copy_from_slice(&raw[512..768]);
                        h.luma.copy_from_slice(&raw[768..1024]);
                        drop(data);
                        if newest.as_ref().is_none_or(|(t, _)| slot.tag >= *t) {
                            newest = Some((slot.tag, h));
                        }
                    }
                    slot.buffer.unmap();
                }
                slot.mapping = false;
                slot.ready.store(false, Ordering::Release);
            }
        }
        newest
    }

    /// Returns `true` if at least one double-buffered async histogram readback is in flight.
    pub fn has_pending_histogram_readback(&self) -> bool {
        self.hist_async_slots.iter().any(|s| s.mapping)
    }

    /// Full-resolution tiled GPU export into a copy-on-write 256² [`TileImage`].
    /// Always uses [`MomentsQuality::Full`] and respects EXIF orientation (`1..=8`)
    /// plus all Stage 1–3 tools.
    pub fn export_tiled(&mut self, recipe: &EditRecipe) -> Option<(TileImage, ExportStats)> {
        let (width, height) = self.image_size()?;
        let started = Instant::now();

        let has_dng = self.dng_optics.as_ref().is_some_and(|d| !d.is_empty());
        let flags = StageFlags::from_recipe_with_source(recipe, has_dng, self.is_raw, self.monochrome_sensor);
        if flags.uses_extended_pipeline() {
            let (tex, out_w, out_h) = self.run_extended_gpu(recipe)?;
            let pixels = self.readback_texture_rgba_f32(&tex, out_w, out_h)?;
            self.tex_pool.release(tex);
            let out = TileImage::from_rgba_f32(out_w, out_h, &pixels);
            let tiles = out.tile_count() as u32;
            return Some((out, ExportStats { tiles, tile_size: TILE_SIZE, wall_ms: started.elapsed().as_secs_f64() * 1000.0 }));
        }

        let plan = DevelopPlan::from_recipe_with_source(recipe, self.is_raw, self.as_shot_wb);

        {
            let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("develop export prep"),
            });
            self.update_stages(&mut enc, &plan, MomentsQuality::Full);
            self.queue.submit([enc.finish()]);
        }

        let loaded = self.active.as_ref().expect("active checked");
        let orientation = loaded.orientation;
        let (out_w, out_h) = GeometryMath::exif_oriented_size(width, height, orientation);
        let ab_v = view_of(&loaded.guided.textures[2]);
        let llap_v = view_of(&loaded.llap.collapse_pyr[0]);

        // Double-buffered large-chunk readback (up to 2048² = 64 × 256² tiles per chunk),
        // replacing ~950 sequential 256² `device.poll(Wait)` stalls on 60 MP exports with
        // ~20 overlapped GPU/CPU chunks.
        const EXPORT_CHUNK_DIM: u32 = 2048; // exact multiple of TILE_SIZE (256)
        let max_chunk_w = out_w.min(EXPORT_CHUNK_DIM);
        let max_chunk_h = out_h.min(EXPORT_CHUNK_DIM);
        let row_bytes = (max_chunk_w * 16).div_ceil(256) * 256;

        #[derive(Clone, Copy)]
        struct ExportChunk {
            x0: u32,
            y0: u32,
            w: u32,
            h: u32,
        }
        let mut chunks = Vec::new();
        let mut cy = 0u32;
        while cy < out_h {
            let ch = (out_h - cy).min(EXPORT_CHUNK_DIM);
            let mut cx = 0u32;
            while cx < out_w {
                let cw = (out_w - cx).min(EXPORT_CHUNK_DIM);
                chunks.push(ExportChunk { x0: cx, y0: cy, w: cw, h: ch });
                cx += cw;
            }
            cy += ch;
        }

        struct ChunkSlot {
            tile_tex: wgpu::Texture,
            uniform_buf: wgpu::Buffer,
            readback: wgpu::Buffer,
            bg: wgpu::BindGroup,
        }

        let slot_count = chunks.len().min(2);
        let slots: Vec<ChunkSlot> = (0..slot_count)
            .map(|i| {
                let tile_tex = storage_tex(
                    &self.device,
                    if i == 0 { "develop export chunk 0" } else { "develop export chunk 1" },
                    (max_chunk_w, max_chunk_h),
                    wgpu::TextureFormat::Rgba32Float,
                    wgpu::TextureUsages::COPY_SRC,
                );
                let uniform_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("develop export chunk uniforms"),
                    size: std::mem::size_of::<DevelopUniforms>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("develop chunk readback"),
                    size: u64::from(row_bytes) * u64::from(max_chunk_h),
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let tile_v = view_of(&tile_tex);
                let bg = bind(
                    &self.device,
                    &self.pipes.export.get_bind_group_layout(0),
                    &[
                        (0, uniform_buf.as_entire_binding()),
                        (1, wgpu::BindingResource::TextureView(&loaded.source_all)),
                        (2, wgpu::BindingResource::TextureView(&ab_v)),
                        (3, wgpu::BindingResource::TextureView(&llap_v)),
                        (4, wgpu::BindingResource::TextureView(&tile_v)),
                    ],
                );
                ChunkSlot { tile_tex, uniform_buf, readback, bg }
            })
            .collect();

        let submit_chunk = |slot_idx: usize,
                            chunk: ExportChunk|
         -> (usize, wgpu::SubmissionIndex, u64, std::sync::mpsc::Receiver<bool>) {
            let slot = &slots[slot_idx];
            let mut u = plan.uniforms;
            u.sizes = [
                width as f32,
                height as f32,
                loaded.guided.proxy_size.0 as f32,
                loaded.guided.proxy_size.1 as f32,
            ];
            u.view = [chunk.x0 as f32, chunk.y0 as f32, 1.0, 0.0];
            u.dest = [max_chunk_w as f32, max_chunk_h as f32, 1.0, f32::from(orientation)];
            self.queue.write_buffer(&slot.uniform_buf, 0, bytemuck::bytes_of(&u));

            let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("develop export chunk"),
            });
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("develop export chunk"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pipes.export);
                pass.set_bind_group(0, &slot.bg, &[]);
                let (gx, gy) = groups(chunk.w, chunk.h);
                pass.dispatch_workgroups(gx, gy, 1);
            }
            let copy_bytes = u64::from(row_bytes) * u64::from(chunk.h);
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &slot.tile_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &slot.readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(row_bytes),
                        rows_per_image: Some(chunk.h),
                    },
                },
                wgpu::Extent3d { width: chunk.w, height: chunk.h, depth_or_array_layers: 1 },
            );
            let sub = self.queue.submit([enc.finish()]);
            let (tx, rx) = std::sync::mpsc::channel();
            slot.readback.slice(0..copy_bytes).map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res.is_ok());
            });
            (slot_idx, sub, copy_bytes, rx)
        };

        let wait_mapped_ok = |sub: wgpu::SubmissionIndex, rx: &std::sync::mpsc::Receiver<bool>| -> bool {
            let _ = self.device.poll(wgpu::PollType::Wait {
                submission_index: Some(sub),
                timeout: None,
            });
            match rx.try_recv() {
                Ok(ok) => ok,
                Err(_) => {
                    let _ = self.device.poll(wgpu::PollType::Wait {
                        submission_index: None,
                        timeout: None,
                    });
                    rx.try_recv().unwrap_or(false)
                }
            }
        };

        let cleanup_pending =
            |pending: Option<(usize, wgpu::SubmissionIndex, u64, std::sync::mpsc::Receiver<bool>)>| {
                if let Some((slot_idx, sub, _, rx)) = pending
                    && wait_mapped_ok(sub, &rx)
                {
                    slots[slot_idx].readback.unmap();
                }
            };

        let mut out = TileImage::new(out_w, out_h);
        let row_stride_px = (row_bytes / 16) as usize;
        let mut tiles_done = 0u32;

        if !chunks.is_empty() {
            let mut pending = Some(submit_chunk(0, chunks[0]));
            for i in 0..chunks.len() {
                let chunk = chunks[i];
                let (cur_slot, cur_sub, cur_bytes, cur_rx) = pending.take().expect("chunk submitted");

                // Queue next chunk onto the alternate staging slot before blocking on the current chunk.
                if i + 1 < chunks.len() {
                    let next_slot = (i + 1) % slot_count;
                    pending = Some(submit_chunk(next_slot, chunks[i + 1]));
                }

                if !wait_mapped_ok(cur_sub, &cur_rx) {
                    cleanup_pending(pending);
                    return None;
                }
                let slice = slots[cur_slot].readback.slice(0..cur_bytes);
                let Ok(mapped) = slice.get_mapped_range() else {
                    slots[cur_slot].readback.unmap();
                    cleanup_pending(pending);
                    return None;
                };
                let floats: &[[f32; 4]] = bytemuck::cast_slice(&mapped);

                let tx0 = chunk.x0 / TILE_SIZE;
                let tx1 = (chunk.x0 + chunk.w).div_ceil(TILE_SIZE);
                let ty0 = chunk.y0 / TILE_SIZE;
                let ty1 = (chunk.y0 + chunk.h).div_ceil(TILE_SIZE);
                let chunk_tiles_x = (tx1 - tx0) as usize;
                let chunk_tiles_y = (ty1 - ty0) as usize;
                let chunk_tile_count = chunk_tiles_x * chunk_tiles_y;

                let unpacked: Vec<(u32, u32, Arc<RgbaTile>)> = (0..chunk_tile_count)
                    .into_par_iter()
                    .map(|idx| {
                        let ty = ty0 + (idx / chunk_tiles_x) as u32;
                        let tx = tx0 + (idx % chunk_tiles_x) as u32;
                        let r = out.tile_rect(tx, ty);
                        let local_x0 = (r.x - chunk.x0) as usize;
                        let local_y0 = (r.y - chunk.y0) as usize;
                        let mut pixels = Vec::with_capacity(r.width as usize * r.height as usize);
                        for ly in 0..r.height as usize {
                            let start = (local_y0 + ly) * row_stride_px + local_x0;
                            pixels.extend_from_slice(&floats[start..start + r.width as usize]);
                        }
                        (tx, ty, Arc::new(RgbaTile { width: r.width, height: r.height, pixels }))
                    })
                    .collect();

                drop(mapped);
                slots[cur_slot].readback.unmap();

                for (tx, ty, tile) in unpacked {
                    out.replace_tile(tx, ty, tile);
                    tiles_done += 1;
                }
            }
        }

        Some((out, ExportStats { tiles: tiles_done, tile_size: TILE_SIZE, wall_ms: started.elapsed().as_secs_f64() * 1000.0 }))
    }

    /// Runs a GPU-only tiled apply over the whole image with `tile_size × tile_size`
    /// tiles (e.g. 2048² for throughput benchmarks without readback overhead).
    pub fn benchmark_tiled_apply(&mut self, recipe: &EditRecipe, tile_size: u32) -> Option<ExportStats> {
        let (width, height) = self.image_size()?;
        let plan = DevelopPlan::from_recipe_with_source(recipe, self.is_raw, self.as_shot_wb);
        {
            let mut enc = self.device.create_command_encoder(&Default::default());
            self.update_stages(&mut enc, &plan, MomentsQuality::Full);
            self.queue.submit([enc.finish()]);
            let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        }
        let tile_tex = storage_tex(
            &self.device,
            "develop bench tile",
            (tile_size, tile_size),
            wgpu::TextureFormat::Rgba32Float,
            wgpu::TextureUsages::empty(),
        );
        let loaded = self.active.as_ref().expect("active checked");
        let ab_v = view_of(&loaded.guided.textures[2]);
        let llap_v = view_of(&loaded.llap.collapse_pyr[0]);
        let tile_v = view_of(&tile_tex);
        let bg = bind(
            &self.device,
            &self.pipes.export.get_bind_group_layout(0),
            &[
                (0, self.uniforms_buf.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(&loaded.source_all)),
                (2, wgpu::BindingResource::TextureView(&ab_v)),
                (3, wgpu::BindingResource::TextureView(&llap_v)),
                (4, wgpu::BindingResource::TextureView(&tile_v)),
            ],
        );

        let started = Instant::now();
        let mut tiles = 0u32;
        for ty in 0..height.div_ceil(tile_size) {
            for tx in 0..width.div_ceil(tile_size) {
                let mut u = plan.uniforms;
                u.sizes = [
                    width as f32,
                    height as f32,
                    loaded.guided.proxy_size.0 as f32,
                    loaded.guided.proxy_size.1 as f32,
                ];
                u.view = [(tx * tile_size) as f32, (ty * tile_size) as f32, 1.0, 0.0];
                u.dest = [tile_size as f32, tile_size as f32, 1.0, 1.0];
                self.queue.write_buffer(&self.uniforms_buf, 0, bytemuck::bytes_of(&u));

                let mut enc = self.device.create_command_encoder(&Default::default());
                {
                    let mut pass = enc.begin_compute_pass(&Default::default());
                    pass.set_pipeline(&self.pipes.export);
                    pass.set_bind_group(0, &bg, &[]);
                    let (gx, gy) = groups(tile_size, tile_size);
                    pass.dispatch_workgroups(gx, gy, 1);
                }
                self.queue.submit([enc.finish()]);
                tiles += 1;
            }
        }
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        Some(ExportStats { tiles, tile_size, wall_ms: started.elapsed().as_secs_f64() * 1000.0 })
    }

    /// Renders one frame offscreen into `Rgba16Float` and waits for the GPU to finish
    /// (used for live drag latency benchmarks and offscreen verification).
    pub fn render_offscreen_rgba16f(
        &mut self,
        size: (u32, u32),
        view: DevelopView,
        recipe: &EditRecipe,
        quality: MomentsQuality,
    ) -> (PrepareStats, f64) {
        let started = Instant::now();
        let format = wgpu::TextureFormat::Rgba16Float;
        let target_size = (size.0.max(1), size.1.max(1));
        let stats = self.prepare_view(format, target_size, view, recipe, quality);
        if self.offscreen_target.as_ref().is_none_or(|(sz, _)| *sz != target_size) {
            let tex = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("develop offscreen"),
                size: wgpu::Extent3d { width: target_size.0, height: target_size.1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            self.offscreen_target = Some((target_size, tex));
        }
        let tv = view_of(&self.offscreen_target.as_ref().expect("offscreen target allocated").1);
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("develop offscreen"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &tv,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            self.draw_view(&mut pass, format);
        }
        self.queue.submit([enc.finish()]);
        let _ = self.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        (stats, started.elapsed().as_secs_f64() * 1000.0)
    }

    /// Renders the currently loaded image with `recipe` into the reusable offscreen
    /// `Rgba16Float` target (`COPY_SRC`) and returns a reference to it for GPU readback
    /// (used by full-recipe hardware video export). Does NOT perform a redundant sync
    /// `device.poll(Wait)` because the caller's subsequent `copy_texture_to_buffer`
    /// executes in strict queue order.
    pub fn render_graded_frame_rgba16f(
        &mut self,
        width: u32,
        height: u32,
        recipe: &EditRecipe,
        quality: MomentsQuality,
    ) -> Option<&wgpu::Texture> {
        let format = wgpu::TextureFormat::Rgba16Float;
        let target_size = (width.max(1), height.max(1));
        let _ = self.prepare_view(format, target_size, DevelopView::Fit, recipe, quality);
        if self.offscreen_target.as_ref().is_none_or(|(sz, _)| *sz != target_size) {
            let tex = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("develop offscreen"),
                size: wgpu::Extent3d { width: target_size.0, height: target_size.1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            self.offscreen_target = Some((target_size, tex));
        }
        let tv = view_of(&self.offscreen_target.as_ref().expect("offscreen target allocated").1);
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("develop offscreen"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &tv,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            self.draw_view(&mut pass, format);
        }
        self.queue.submit([enc.finish()]);
        self.offscreen_target.as_ref().map(|(_, tex)| tex)
    }

    /// Renders into a caller-owned offscreen texture (avoids per-frame texture allocation in benchmarks).
    pub fn render_into_view(
        &mut self,
        target_view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        size: (u32, u32),
        view: DevelopView,
        recipe: &EditRecipe,
        quality: MomentsQuality,
    ) -> PrepareStats {
        let stats = self.prepare_view(format, size, view, recipe, quality);
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("develop render"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            self.draw_view(&mut pass, format);
        }
        self.queue.submit([enc.finish()]);
        stats
    }

}
