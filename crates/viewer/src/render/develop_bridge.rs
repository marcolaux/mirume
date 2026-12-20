//! `DevelopEngine` lifecycle, preview/RAW/stand-in GPU cache management,
//! cache invalidation, and async double-buffered histogram integration.

use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mirume_develop::optics::GeometryMath;
use mirume_develop::{
    DevelopEngine, DevelopPlan, DevelopView, EditRecipe, LogInterpretation, MomentsQuality,
};
use mirume_media::log_color::LogProfile;
use mirume_raw::{CfaPattern, RawMeta};
use mirume_video::ColorHookParams;

use crate::model::{RenditionKey, ViewerItem, ViewerView};

use super::ViewerRenderer;
use super::readback::ReadbackState;
use super::uniforms::upload_texture;

/// Minimum interval between GPU histogram dispatches while a video is actively playing (~12.5 Hz).
const VIDEO_HISTOGRAM_MIN_INTERVAL: Duration = Duration::from_millis(80);

pub(super) struct GpuEntry {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) orientation: u16,
    pub(super) full_raw: bool,
    pub(super) as_shot_wb: Option<(f64, f64)>,
    pub(super) dng_warp: Option<mirume_raw::DngWarpRectilinear>,
    pub(super) dng_vignette: Option<mirume_raw::DngFixVignetteRadial>,
    /// The file's own base curve (DNG `ProfileToneCurve`), for the develop engine.
    pub(super) base_curve: Option<mirume_develop::base_curve::BaseLut>,
    /// A monochrome sensor's RAW: the develop engine runs no default noise reduction.
    pub(super) monochrome_sensor: bool,
    /// A decoded picture whose pixels carry no colour (`DecodedImage::is_monochrome`).
    /// Says nothing about a RAW when this entry is its embedded preview.
    pub(super) colourless: bool,
    pub(super) texture: wgpu::Texture,
    pub(super) touch: u64,
}

pub(super) struct StandInEntry {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) is_edited: bool,
    pub(super) edited_from_flag: bool,
    pub(super) texture: wgpu::Texture,
    pub(super) touch: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DevelopSourceKey {
    pub(super) item_id: i64,
    pub(super) rendition_hash: u64,
    pub(super) is_raw: bool,
    pub(super) full_raw: bool,
    pub(super) video_seq: u64,
    pub(super) log_profile: Option<LogProfile>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DevelopedKey {
    pub(super) source: DevelopSourceKey,
    pub(super) recipe_hash: u64,
    pub(super) wb_dragging: bool,
}

pub(super) struct DevelopedOutput {
    pub(super) key: DevelopedKey,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) texture: wgpu::Texture,
}

pub(super) struct VideoLinearCache {
    pub(super) item_id: i64,
    pub(super) seq: u64,
    pub(super) log_profile: Option<LogProfile>,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) texture: wgpu::Texture,
}

#[derive(Clone, Copy)]
pub(super) enum TextureOrigin {
    Still(RenditionKey),
    StandIn(RenditionKey),
    RawBase,
    VideoLinear,
}

impl ViewerRenderer {
    pub(super) fn ensure_video_linear_texture(&mut self, item_id: i64, log_profile: Option<LogProfile>) {
        let up_to_date = self.video_linear_cache.as_ref().is_some_and(|c| {
            c.item_id == item_id && c.seq == self.video_frame_seq && c.log_profile == log_profile
        });
        if up_to_date {
            return;
        }
        let Some(vframe) = self.active_video_frame.as_ref() else { return };
        let hook = ColorHookParams { log_profile, tone_map_sdr: false, ..Default::default() };
        let src_tex = self.video.render_to_linear_texture(&self.device, &self.queue, vframe, hook);
        let size = src_tex.size();
        let reuse = self
            .video_linear_cache
            .as_ref()
            .is_some_and(|c| c.width == size.width && c.height == size.height);
        let copy_tex = if reuse {
            self.video_linear_cache.take().expect("checked reuse").texture
        } else {
            self.video_linear_allocations += 1;
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("viewer video linear copy"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("viewer video linear copy"),
        });
        enc.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: src_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &copy_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            size,
        );
        self.queue.submit([enc.finish()]);
        self.video_linear_cache = Some(VideoLinearCache {
            item_id,
            seq: self.video_frame_seq,
            log_profile,
            width: size.width,
            height: size.height,
            texture: copy_tex,
        });
    }

    pub(super) fn invalidate_in_flight_histogram(&mut self) {
        self.hist_min_valid_tag = self.hist_next_tag.wrapping_add(1).max(1);
        self.hist_in_flight.clear();
        self.histogram_key = None;
    }

    pub(super) fn harvest_histogram_readback(&mut self) {
        let Some(eng) = self.develop.as_mut() else { return };
        if let Some((tag, hist)) = eng.poll_histogram_readback() {
            let matched_key = self
                .hist_in_flight
                .iter()
                .find(|(t, _)| *t == tag)
                .map(|(_, k)| *k);
            self.hist_in_flight.retain(|(t, _)| *t > tag);
            if tag >= self.hist_min_valid_tag
                && tag > self.hist_published_tag
                && let Some(key) = matched_key
            {
                self.histogram.set(Some(Arc::new(hist)));
                self.histogram_key = Some(key);
                self.hist_published_tag = tag;
                self.histogram_computes += 1;
            }
        }
        if !eng.has_pending_histogram_readback() {
            self.hist_in_flight.clear();
        }
    }

    pub(super) fn ensure_developed_for_video(
        &mut self,
        source_key: DevelopSourceKey,
        view: &ViewerView,
        eff_recipe: &EditRecipe,
        need_develop: bool,
    ) -> bool {
        let rhash = view_develop_hash(view, eff_recipe);
        let hhash = view_histogram_hash(view, eff_recipe);
        let hist_key = if view.want_histogram && !view.wb_dragging {
            Some((source_key, hhash))
        } else {
            None
        };
        let hist_in_flight = hist_key.is_some_and(|k| self.hist_in_flight.iter().any(|(_, fk)| *fk == k));
        let video_hist_due = !self.video_playing
            || self.histogram.latest().is_none()
            || self
                .last_video_histogram_at
                .is_none_or(|t| t.elapsed() >= VIDEO_HISTOGRAM_MIN_INTERVAL);
        let need_histogram = hist_key.is_some()
            && !hist_in_flight
            && video_hist_due
            && (hist_key != self.histogram_key || self.histogram.latest().is_none());
        let dev_key = DevelopedKey { source: source_key, recipe_hash: rhash, wb_dragging: view.wb_dragging };
        let cache_hit = self.developed_cache.as_ref().is_some_and(|d| d.key == dev_key);
        if (!need_develop || cache_hit) && !need_histogram {
            return cache_hit;
        }
        let Some(vcache) = self.video_linear_cache.as_ref() else { return false };
        let (tw, th) = (vcache.width, vcache.height);
        let eng = self
            .develop
            .get_or_insert_with(|| DevelopEngine::new(self.device.clone(), self.queue.clone()));
        sync_engine_view_context(eng, view, &mut self.last_lut_serial, &mut self.last_masks_serial);
        eng.set_is_raw(false);
        eng.set_monochrome_sensor(false);
        eng.set_as_shot_wb(None);
        eng.set_base_curve(None);
        if self.develop_loaded != Some(source_key) {
            eng.load_from_rgba16f_texture(&vcache.texture, tw, th, 1);
            eng.set_dng_opcodes(None, None);
            update_develop_loaded(
                &mut self.develop_loaded,
                &mut self.hist_min_valid_tag,
                self.hist_next_tag,
                &mut self.hist_in_flight,
                &mut self.histogram_key,
                source_key,
            );
        }
        if !eng.has_image() {
            return false;
        }
        if need_histogram
            && let Some(key) = hist_key
        {
            // Non-blocking double-buffered histogram readback on the clean developed frame.
            let tag = self.hist_next_tag.wrapping_add(1).max(1);
            eng.set_mask_overlay(mirume_develop::compositor::MaskOverlayConfig::default());
            let started = eng.begin_histogram_readback(eff_recipe, tag);
            eng.set_mask_overlay(mask_overlay_config_for_view(view));
            if started {
                self.hist_next_tag = tag;
                self.hist_in_flight.push((tag, key));
                self.last_video_histogram_at = Some(Instant::now());
            }
        }
        if need_develop && !cache_hit {
            let (out_w, out_h) = GeometryMath::output_size(eff_recipe.geometry.as_ref(), (tw, th));
            self.render_develop_cache(dev_key, out_w, out_h, eff_recipe, view.wb_dragging);
        }
        self.developed_cache.as_ref().is_some_and(|d| d.key == dev_key)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn ensure_developed_for_still(
        &mut self,
        source_key: DevelopSourceKey,
        rkey: RenditionKey,
        active_item: &ViewerItem,
        ew: u32,
        eh: u32,
        orient: u16,
        view: &ViewerView,
        eff_recipe: &EditRecipe,
        need_develop: bool,
    ) -> (bool, bool) {
        let rhash = view_develop_hash(view, eff_recipe);
        let hhash = view_histogram_hash(view, eff_recipe);
        let hist_key = if view.want_histogram && !view.wb_dragging {
            Some((source_key, hhash))
        } else {
            None
        };
        let hist_in_flight = hist_key.is_some_and(|k| self.hist_in_flight.iter().any(|(_, fk)| *fk == k));
        let need_histogram = hist_key.is_some()
            && !hist_in_flight
            && (hist_key != self.histogram_key || self.histogram.latest().is_none());
        let dev_key = DevelopedKey { source: source_key, recipe_hash: rhash, wb_dragging: view.wb_dragging };
        let cache_hit = self.developed_cache.as_ref().is_some_and(|d| d.key == dev_key);
        let want_thumb_capture = self.developed_thumb_slot.is_some()
            && need_develop
            && !view.wb_dragging
            && !view.crop_editing
            && !eff_recipe.is_visually_neutral()
            && self.thumb_readback.state == ReadbackState::Idle
            && self.thumb_captured_dev_key != Some(dev_key)
            && (!source_key.is_raw
                || source_key.full_raw
                || self.raw_loader.as_ref().is_none_or(|rl| rl.is_failed_rendition(rkey)));
        if (!need_develop || cache_hit) && !need_histogram && !want_thumb_capture {
            return (cache_hit, false);
        }

        let eng = self
            .develop
            .get_or_insert_with(|| DevelopEngine::new(self.device.clone(), self.queue.clone()));
        let (dng_warp, dng_vig, as_shot_wb, base_curve, monochrome_sensor) = self
            .gpu_cache
            .get(&rkey)
            .map(|e| (e.dng_warp.clone(), e.dng_vignette.clone(), e.as_shot_wb, e.base_curve.clone(), e.monochrome_sensor))
            .unwrap_or((None, None, None, None, false));
        eng.set_is_raw(source_key.full_raw);
        eng.set_monochrome_sensor(source_key.full_raw && monochrome_sensor);
        eng.set_as_shot_wb(if source_key.full_raw { as_shot_wb } else { None });
        eng.set_base_curve(if source_key.full_raw { base_curve } else { None });
        if self.develop_loaded != Some(source_key) {
            let mut loaded_now = false;
            if source_key.full_raw {
                if let Some(entry) = self.gpu_cache.get(&rkey) {
                    eng.load_from_rgba16f_texture(&entry.texture, ew, eh, orient);
                    eng.set_dng_opcodes(dng_warp, dng_vig);
                    loaded_now = true;
                }
            } else if let Some(entry) = self.gpu_cache.get(&rkey) {
                // Zero-CPU-copy GPU sRGB -> linear Rgba16Float load directly from the resident preview texture!
                eng.load_from_rgba8_srgb_texture(&entry.texture, ew, eh, orient);
                eng.set_dng_opcodes(dng_warp, dng_vig);
                loaded_now = true;
            } else if let Some(loaded) = self.loader.get_rendition(rkey) {
                eng.load_rgba8_srgb(loaded.image.width, loaded.image.height, &loaded.image.rgba, orient);
                eng.set_dng_opcodes(dng_warp, dng_vig);
                loaded_now = true;
            } else {
                self.loader.request_priority(active_item.clone());
                let waiting = !self.loader.is_failed_rendition(rkey);
                return (false, waiting);
            }
            if loaded_now {
                update_develop_loaded(
                    &mut self.develop_loaded,
                    &mut self.hist_min_valid_tag,
                    self.hist_next_tag,
                    &mut self.hist_in_flight,
                    &mut self.histogram_key,
                    source_key,
                );
            }
        }
        sync_engine_view_context(eng, view, &mut self.last_lut_serial, &mut self.last_masks_serial);
        if !eng.has_image() || self.develop_loaded != Some(source_key) {
            return (false, false);
        }
        if need_histogram
            && let Some(key) = hist_key
        {
            // Non-blocking double-buffered histogram readback on the clean developed photo.
            let tag = self.hist_next_tag.wrapping_add(1).max(1);
            eng.set_mask_overlay(mirume_develop::compositor::MaskOverlayConfig::default());
            let started = eng.begin_histogram_readback(eff_recipe, tag);
            eng.set_mask_overlay(mask_overlay_config_for_view(view));
            if started {
                self.hist_next_tag = tag;
                self.hist_in_flight.push((tag, key));
            }
        }
        let (dw, dh) = if matches!(orient, 5..=8) { (eh, ew) } else { (ew, eh) };
        let (out_dw, out_dh) = GeometryMath::output_size(eff_recipe.geometry.as_ref(), (dw, dh));
        if need_develop && !cache_hit {
            self.render_develop_cache(dev_key, out_dw, out_dh, eff_recipe, view.wb_dragging);
        }
        let ready = self.developed_cache.as_ref().is_some_and(|d| d.key == dev_key);
        if ready && want_thumb_capture {
            let cap_hash = eff_recipe.content_hash();
            self.enqueue_developed_thumb_capture(
                active_item.id,
                cap_hash,
                source_key.full_raw,
                out_dw,
                out_dh,
                eff_recipe,
                view,
            );
            self.thumb_captured_dev_key = Some(dev_key);
        }
        (ready, false)
    }

    fn render_develop_cache(
        &mut self,
        dev_key: DevelopedKey,
        dw: u32,
        dh: u32,
        recipe: &EditRecipe,
        wb_dragging: bool,
    ) {
        let Some(eng) = self.develop.as_mut() else { return };
        let max_dim = self.device.limits().max_texture_dimension_2d.min(4096);
        let long = dw.max(dh).max(1);
        let (tw, th) = if long > max_dim {
            let s = f64::from(max_dim) / f64::from(long);
            (
                ((f64::from(dw) * s).round() as u32).clamp(1, max_dim),
                ((f64::from(dh) * s).round() as u32).clamp(1, max_dim),
            )
        } else {
            (dw.max(1), dh.max(1))
        };

        let reuse = self
            .developed_cache
            .as_ref()
            .is_some_and(|d| d.width == tw && d.height == th);
        let tex = if reuse {
            self.developed_cache.take().expect("checked reuse").texture
        } else {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("viewer developed rgba16f"),
                size: wgpu::Extent3d { width: tw, height: th, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let tv = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let quality = if wb_dragging { MomentsQuality::Drag } else { MomentsQuality::Full };
        eng.render_into_view(&tv, wgpu::TextureFormat::Rgba16Float, (tw, th), DevelopView::Fit, recipe, quality);
        self.develop_renders += 1;
        self.developed_cache = Some(DevelopedOutput { key: dev_key, width: tw, height: th, texture: tex });
    }

    pub(super) fn ensure_raw_base_for_still(
        &mut self,
        source_key: DevelopSourceKey,
        rkey: RenditionKey,
        ew: u32,
        eh: u32,
        orient: u16,
        view: &ViewerView,
    ) -> bool {
        let base_key = DevelopedKey { source: source_key, recipe_hash: 0, wb_dragging: false };
        if self.raw_base_cache.as_ref().is_some_and(|d| d.key == base_key) {
            return true;
        }
        let eng = self
            .develop
            .get_or_insert_with(|| DevelopEngine::new(self.device.clone(), self.queue.clone()));
        let (dng_warp, dng_vig, as_shot_wb, base_curve, monochrome_sensor) = self
            .gpu_cache
            .get(&rkey)
            .map(|e| (e.dng_warp.clone(), e.dng_vignette.clone(), e.as_shot_wb, e.base_curve.clone(), e.monochrome_sensor))
            .unwrap_or((None, None, None, None, false));
        eng.set_is_raw(true);
        eng.set_monochrome_sensor(monochrome_sensor);
        eng.set_as_shot_wb(as_shot_wb);
        eng.set_base_curve(base_curve);
        if self.develop_loaded != Some(source_key)
            && let Some(entry) = self.gpu_cache.get(&rkey)
        {
            eng.load_from_rgba16f_texture(&entry.texture, ew, eh, orient);
            eng.set_dng_opcodes(dng_warp, dng_vig);
            update_develop_loaded(
                &mut self.develop_loaded,
                &mut self.hist_min_valid_tag,
                self.hist_next_tag,
                &mut self.hist_in_flight,
                &mut self.histogram_key,
                source_key,
            );
        }
        if !eng.has_image() || self.develop_loaded != Some(source_key) {
            return false;
        }
        let (dw, dh) = if matches!(orient, 5..=8) { (eh, ew) } else { (ew, eh) };
        let max_dim = self.device.limits().max_texture_dimension_2d.min(4096);
        let long = dw.max(dh).max(1);
        let (tw, th) = if long > max_dim {
            let s = f64::from(max_dim) / f64::from(long);
            (
                ((f64::from(dw) * s).round() as u32).clamp(1, max_dim),
                ((f64::from(dh) * s).round() as u32).clamp(1, max_dim),
            )
        } else {
            (dw.max(1), dh.max(1))
        };
        let reuse = self
            .raw_base_cache
            .as_ref()
            .is_some_and(|d| d.width == tw && d.height == th);
        let tex = if reuse {
            self.raw_base_cache.take().expect("checked reuse").texture
        } else {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("viewer raw base rgba16f"),
                size: wgpu::Extent3d { width: tw, height: th, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let tv = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let base_recipe = EditRecipe::default();
        eng.set_mask_overlay(mirume_develop::compositor::MaskOverlayConfig::default());
        eng.render_into_view(
            &tv,
            wgpu::TextureFormat::Rgba16Float,
            (tw, th),
            DevelopView::Fit,
            &base_recipe,
            MomentsQuality::Full,
        );
        eng.set_mask_overlay(mask_overlay_config_for_view(view));
        self.raw_base_cache = Some(DevelopedOutput { key: base_key, width: tw, height: th, texture: tex });
        true
    }

    pub(super) fn upload_entry(&mut self, rkey: RenditionKey, img: &mirume_media::DecodedImage) {
        self.upload_entry_protected(rkey, img, &HashSet::new(), 0);
    }

    pub(super) fn upload_entry_protected(
        &mut self,
        rkey: RenditionKey,
        img: &mirume_media::DecodedImage,
        protected: &HashSet<RenditionKey>,
        min_cap: usize,
    ) {
        let max_dim = self.device.limits().max_texture_dimension_2d;
        if img.width == 0 || img.height == 0 || img.width > max_dim || img.height > max_dim {
            return;
        }
        let tex = upload_texture(&self.device, &self.queue, img.width, img.height, &img.rgba);
        self.gpu_cache.insert(
            rkey,
            GpuEntry {
                width: img.width,
                height: img.height,
                orientation: 1,
                full_raw: false,
                as_shot_wb: None,
                dng_warp: None,
                dng_vignette: None,
                base_curve: None,
                monochrome_sensor: false,
                colourless: img.is_monochrome(),
                texture: tex,
                touch: self.clock,
            },
        );
        self.uploads += 1;
        self.evict_gpu_cache_with_protected(rkey, protected, min_cap);
    }

    pub(super) fn upload_standin(&mut self, rkey: RenditionKey, img: &mirume_media::DecodedImage) {
        self.upload_standin_protected(rkey, img, false, false, &HashSet::new(), 0);
    }

    pub(super) fn upload_standin_protected(
        &mut self,
        rkey: RenditionKey,
        img: &mirume_media::DecodedImage,
        is_edited: bool,
        edited_from_flag: bool,
        protected: &HashSet<RenditionKey>,
        min_cap: usize,
    ) {
        let max_dim = self.device.limits().max_texture_dimension_2d;
        if img.width == 0
            || img.height == 0
            || img.width > max_dim
            || img.height > max_dim
            || img.rgba.len() != (img.width as usize) * (img.height as usize) * 4
        {
            return;
        }
        let tex = upload_texture(&self.device, &self.queue, img.width, img.height, &img.rgba);
        self.standin_cache.insert(
            rkey,
            StandInEntry {
                width: img.width,
                height: img.height,
                is_edited,
                edited_from_flag,
                texture: tex,
                touch: self.clock,
            },
        );
        self.evict_standin_cache_with_protected(rkey, protected, min_cap);
    }

    pub(super) fn evict_gpu_cache(&mut self, keep_key: RenditionKey) {
        self.evict_gpu_cache_with_protected(keep_key, &HashSet::new(), 0);
    }

    pub(super) fn evict_gpu_cache_with_protected(
        &mut self,
        keep_key: RenditionKey,
        protected: &HashSet<RenditionKey>,
        min_cap: usize,
    ) {
        let cap = self.options.gpu_cache_slots.max(1).max(min_cap);
        while self.gpu_cache.len() > cap {
            let victim = self
                .gpu_cache
                .iter()
                .filter(|&(&k, _)| Some(k) != self.active_rkey && k != keep_key && !protected.contains(&k))
                .min_by_key(|(_, e)| e.touch)
                .map(|(&k, _)| k);
            let Some(k) = victim else { break };
            self.gpu_cache.remove(&k);
        }
    }

    pub(super) fn evict_standin_cache_with_protected(
        &mut self,
        keep_key: RenditionKey,
        protected: &HashSet<RenditionKey>,
        min_cap: usize,
    ) {
        const STANDIN_CAP: usize = 8;
        let cap = STANDIN_CAP.max(min_cap);
        while self.standin_cache.len() > cap {
            let victim = self
                .standin_cache
                .iter()
                .filter(|&(&k, _)| Some(k) != self.active_rkey && k != keep_key && !protected.contains(&k))
                .min_by_key(|(_, e)| e.touch)
                .map(|(&k, _)| k);
            let Some(k) = victim else { break };
            self.standin_cache.remove(&k);
        }
    }
}

pub(super) fn effective_still_recipe(view: &ViewerView) -> EditRecipe {
    let mut r = view.recipe.clone();
    if view.crop_editing
        && let Some(mut geom) = r.geometry
    {
        // While crop/straighten editing is active, render the full uncropped,
        // un-straightened (but EXIF-oriented, quarter-turned, flipped, keystone-corrected)
        // frame and let `viewer.wgsl` apply live rotation + dimmed out-of-crop silhouette
        // at 120 Hz without clipping rotated corners or re-developing per angle tick.
        geom.crop = None;
        geom.angle = 0.0;
        r.geometry = if geom.is_default() { None } else { Some(geom) };
    }
    r
}

pub(super) fn effective_video_log_profile(view: &ViewerView) -> Option<LogProfile> {
    match view.recipe.base.map(|b| b.log_interpretation) {
        Some(LogInterpretation::AsRecorded) => None,
        Some(LogInterpretation::Automatic | LogInterpretation::Corrected) | None => view.log_profile,
    }
}

pub(super) fn effective_video_recipe(view: &ViewerView) -> EditRecipe {
    let mut r = effective_still_recipe(view);
    r.base = None;
    r
}

pub(super) fn raw_as_shot_kelvin_tint(meta: &RawMeta) -> Option<(f64, f64)> {
    if let Some(k) = meta.as_shot_kelvin {
        let t = meta.as_shot_tint.unwrap_or(0.0);
        return Some((f64::from(k), f64::from(t)));
    }
    if matches!(meta.cfa, CfaPattern::Monochrome) {
        return None;
    }
    mirume_raw::color::cct_tint_from_matrix(meta.as_shot_wb, mirume_raw::color::XYZ_D65_TO_SRGB.0)
        .map(|(k, t)| (f64::from(k), f64::from(t)))
}

fn update_develop_loaded(
    develop_loaded: &mut Option<DevelopSourceKey>,
    hist_min_valid_tag: &mut u64,
    hist_next_tag: u64,
    hist_in_flight: &mut Vec<(u64, (DevelopSourceKey, u64))>,
    histogram_key: &mut Option<(DevelopSourceKey, u64)>,
    source_key: DevelopSourceKey,
) {
    let photo_changed = develop_loaded.is_some_and(|prev| {
        prev.item_id != source_key.item_id
            || prev.rendition_hash != source_key.rendition_hash
            || prev.is_raw != source_key.is_raw
            || prev.full_raw != source_key.full_raw
            || prev.log_profile != source_key.log_profile
    });
    if photo_changed {
        *hist_min_valid_tag = hist_next_tag.wrapping_add(1).max(1);
        hist_in_flight.clear();
        *histogram_key = None;
    }
    *develop_loaded = Some(source_key);
}

fn view_histogram_hash(view: &ViewerView, eff_recipe: &EditRecipe) -> u64 {
    let mut h = DefaultHasher::new();
    eff_recipe.content_hash().hash(&mut h);
    view.crop_editing.hash(&mut h);
    let plan = DevelopPlan::from_recipe(eff_recipe);
    plan.moments_key().hash(&mut h);
    plan.guided_key().hash(&mut h);
    plan.llap_key().hash(&mut h);
    plan.llap_active.hash(&mut h);
    bytemuck::bytes_of(&plan.uniforms).hash(&mut h);
    view.external_masks_serial.hash(&mut h);
    view.lut_resolver_serial.hash(&mut h);
    h.finish()
}

fn view_develop_hash(view: &ViewerView, eff_recipe: &EditRecipe) -> u64 {
    let mut h = DefaultHasher::new();
    view_histogram_hash(view, eff_recipe).hash(&mut h);
    view.mask_overlay_layer.hash(&mut h);
    view.mask_overlay_style.hash(&mut h);
    view.mask_overlay_alpha_pct.hash(&mut h);
    h.finish()
}

pub(super) fn mask_overlay_config_for_view(view: &ViewerView) -> mirume_develop::compositor::MaskOverlayConfig {
    let alpha = (f32::from(view.mask_overlay_alpha_pct) / 100.0).clamp(0.0, 1.0);
    let (color, display) = match view.mask_overlay_style {
        crate::model::ViewerMaskOverlayStyle::Red => (
            [1.0, 0.15, 0.10, alpha],
            mirume_develop::compositor::MaskOverlayDisplay::Tint,
        ),
        crate::model::ViewerMaskOverlayStyle::Green => (
            [0.15, 0.90, 0.32, alpha],
            mirume_develop::compositor::MaskOverlayDisplay::Tint,
        ),
        crate::model::ViewerMaskOverlayStyle::BlackAndWhite => (
            [1.0, 1.0, 1.0, 1.0],
            mirume_develop::compositor::MaskOverlayDisplay::BlackAndWhite,
        ),
    };
    mirume_develop::compositor::MaskOverlayConfig {
        active_layer_index: view.mask_overlay_layer,
        color,
        display,
    }
}

fn sync_engine_view_context(
    eng: &mut DevelopEngine,
    view: &ViewerView,
    last_lut_serial: &mut u64,
    last_masks_serial: &mut u64,
) {
    eng.set_active_layer_index(view.active_layer_index);
    eng.set_mask_overlay(mask_overlay_config_for_view(view));
    if view.lut_resolver_serial != *last_lut_serial {
        eng.set_lut_resolver(view.lut_resolver.clone());
        *last_lut_serial = view.lut_resolver_serial;
    }
    if view.external_masks_serial != *last_masks_serial {
        eng.set_external_masks(view.external_masks.clone());
        *last_masks_serial = view.external_masks_serial;
    }
}
