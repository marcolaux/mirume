//! Frame preparation, hero transitions, compare split/side-by-side layout,
//! diagnostic overlays, and render pass encoding.

use std::sync::Arc;

use mirume_core::MediaKind;
use mirume_develop::optics::GeometryMath;
use mirume_develop::params::StageFlags;
use mirume_raw::{CfaPattern, RawRenderParams};
use mirume_video::ColorHookParams;

use crate::loader::wanted_window;
use crate::model::{
    CompareMode, MAX_COMPARE_SPLIT, MIN_COMPARE_SPLIT, ViewerDiagnostics, ViewerItem, ViewerView,
    ZoomMode, image_rect, interpolate_hero_transition,
};
use crate::raw_loader::RawLoader;

use super::develop_bridge::{
    DevelopSourceKey, GpuEntry, TextureOrigin, effective_still_recipe, effective_video_log_profile,
    effective_video_recipe, raw_as_shot_kelvin_tint,
};
use super::readback::build_loupe;
use super::uniforms::{
    PreparedPane, Uniforms, make_bind_group, make_pane_slot, viewport_scissor,
};
use super::{TransitionSpec, ViewerFrameStats, ViewerRenderer};

impl ViewerRenderer {
    pub(super) fn prepare_viewport_inner(
        &mut self,
        pane_id: u64,
        view: &ViewerView,
        viewport_rect: [f32; 4],
        is_primary: bool,
        transition: Option<TransitionSpec>,
    ) -> ViewerFrameStats {
        // Before harvesting any completed histogram readback, invalidate stale in-flight
        // histograms if the primary pane has switched to a different active photo.
        if is_primary {
            let next_rkey = if view.multi_items.len() >= 2 {
                None
            } else {
                view.current
                    .and_then(|i| view.items.get(i))
                    .map(ViewerItem::rendition_key)
            };
            if self.active_rkey.is_some() && next_rkey != self.active_rkey {
                self.invalidate_in_flight_histogram();
            }
        }

        // Non-blocking harvest of any completed 3×3 pointer, histogram, or thumbnail readback.
        let _ = self.device.poll(wgpu::PollType::Poll);
        self.harvest_pointer_readbacks();
        self.harvest_histogram_readback();
        self.harvest_thumb_readback();

        if is_primary {
            self.settled_seen = self.loader.settled_count();
            self.raw_settled_seen = self.raw_loader.as_ref().map_or(0, RawLoader::settled_count);
        }
        self.clock += 1;

        let vp_w = viewport_rect[2].max(1.0);
        let vp_h = viewport_rect[3].max(1.0);
        let bg = view.background.linear_rgba();
        let compare = view.compare.clamped();
        let diag = view.diagnostics;
        self.video.set_background(bg);

        if !self.panes.contains_key(&pane_id) {
            let slot = make_pane_slot(&self.device, &self.pipeline, &self.sampler, &self.fallback_tex);
            self.panes.insert(pane_id, slot);
        }

        if is_primary && !self.items_seen.as_ref().is_some_and(|seen| Arc::ptr_eq(seen, &view.items)) {
            self.loader.clear_failed();
            if let Some(rl) = &self.raw_loader {
                rl.clear_failed();
            }
            self.standin_misses.clear();
            self.edited_thumb_checked.clear();
            self.items_seen = Some(Arc::clone(&view.items));
        }

        // Multi-image comparison mode when 2+ items are supplied.
        if view.multi_items.len() >= 2 {
            return self.prepare_multi_pane(pane_id, view, viewport_rect, is_primary, bg);
        }

        let Some(cur_idx) = view.current.filter(|&i| i < view.items.len()) else {
            if is_primary {
                self.active_id = None;
                self.active_rkey = None;
                self.active_video_id = None;
                self.active_video_frame = None;
                self.video_linear_cache = None;
                self.video_playing = false;
                self.pending = false;
                self.hist_min_valid_tag = self.hist_next_tag.wrapping_add(1);
                self.hist_in_flight.clear();
                self.last_video_histogram_at = None;
                if self.histogram_key.take().is_some() {
                    self.histogram.set(None);
                }
                self.loader.set_wanted(&[]);
                if let Some(rl) = &self.raw_loader {
                    rl.set_active(None);
                }
                self.image_size_slot.set(None);
                self.pointer_sample_slot.set(None);
                self.as_shot_wb_slot.set(None);
                self.monochrome_slot.set(None);
            }
            let (backdrop_alpha, _) = resolve_transition(transition, (vp_w, vp_h), view.zoom, viewport_rect);
            self.write_pane_bg(pane_id, vp_w, vp_h, bg, backdrop_alpha);
            let u = Uniforms::from_diag([0.0; 4], vp_w, vp_h, 0.0, 1, bg, self.options.colors.placeholder, 1.0, diag)
                .with_backdrop_alpha(backdrop_alpha);
            self.store_simple_pane(pane_id, viewport_rect, compare, u, None, None);
            let st = ViewerFrameStats {
                active_id: None,
                ready: false,
                full_raw: false,
                video_active: false,
                image_size: None,
                gpu_cached: self.gpu_cache.len(),
                uploads: self.uploads,
                histogram_computes: self.histogram_computes,
            };
            if is_primary {
                self.stats = st;
            }
            return st;
        };

        let wanted = wanted_window(
            &view.items,
            cur_idx,
            view.direction,
            self.options.loader.prefetch_ahead,
            self.options.loader.prefetch_behind,
        );
        if is_primary {
            self.loader.set_wanted(&wanted);
        }

        let active_item = &view.items[cur_idx];
        let active_id = active_item.id;
        let active_rkey = active_item.rendition_key();
        if is_primary {
            self.active_id = Some(active_id);
            self.active_rkey = Some(active_rkey);
        }

        // Live video path (supports zero-copy direct draw OR Rgba16Float -> DevelopEngine live grading).
        if active_item.kind == MediaKind::Video {
            if is_primary {
                self.as_shot_wb_slot.set(None);
                self.monochrome_slot.set(None);
            }
            if let Some(src) = &view.video_source {
                if self.active_video_id != Some(active_id) {
                    self.active_video_id = Some(active_id);
                    self.active_video_frame = None;
                    self.video_linear_cache = None;
                }
                if let Some(new_frame) = self.video.poll_source(src) {
                    self.active_video_frame = Some(new_frame);
                    self.video_frame_seq = self.video_frame_seq.wrapping_add(1).max(1);
                    self.uploads += 1;
                }
                if is_primary {
                    self.video_playing = src.needs_poll();
                }
            } else if is_primary {
                self.video_playing = false;
            }

            if self.active_video_id == Some(active_id) && self.active_video_frame.is_some() {
                let (vw, vh) = {
                    let vf = self.active_video_frame.as_ref().expect("video frame present");
                    let (dw, dh) = vf.display_dimensions();
                    (dw.max(1), dh.max(1))
                };
                let effective_log = effective_video_log_profile(view);
                let eff_recipe = effective_video_recipe(view);
                let need_develop = (!eff_recipe.is_visually_neutral() || view.mask_overlay_layer.is_some())
                    && compare != CompareMode::Before;
                // Preserve zero-copy direct video playback on mouse hover (`view.pointer_uv.is_some()`):
                // pointer readouts sample a tiny 3×3 probe directly instead of forcing a 4K linear copy
                // and `DevelopEngine` reload.
                let need_linear = need_develop
                    || view.crop_editing
                    || transition.is_some()
                    || diag.any_overlay_active()
                    || diag.loupe_enabled
                    || view.magnifier.is_some()
                    || matches!(compare, CompareMode::Split { .. } | CompareMode::SideBySide)
                    || view.want_histogram;

                let out_video_size = if !need_linear {
                    self.write_pane_bg(pane_id, vp_w, vp_h, bg, 1.0);
                    let rect = image_rect(vw as f32, vh as f32, vp_w, vp_h, view.zoom);
                    let hook = ColorHookParams { log_profile: effective_log, ..Default::default() };
                    // Submit the tiny 3×3 zero-copy video pointer probe BEFORE updating
                    // `VideoRenderer`'s shared uniform buffer for the main display bind group.
                    if is_primary {
                        if let Some(puv) = view.pointer_uv {
                            self.enqueue_video_zero_copy_pointer_sample(puv, (vw, vh), &hook);
                        } else {
                            self.pointer_sample_slot.set(None);
                        }
                    }
                    let vbind = {
                        let vf = self.active_video_frame.as_ref().expect("video frame present");
                        self.video.prepare_bind_group(
                            vf,
                            &hook,
                            (vp_w.round() as u32, vp_h.round() as u32),
                            Some(rect),
                        )
                    };
                    let u = Uniforms::from_diag(
                        rect,
                        vp_w,
                        vp_h,
                        0.0,
                        1,
                        bg,
                        self.options.colors.placeholder,
                        rect[2] / (vw as f32),
                        diag,
                    );
                    self.store_simple_pane(pane_id, viewport_rect, compare, u, None, Some(vbind));
                    (vw, vh)
                } else {
                    // Render current video frame into a cached Rgba16Float linear texture.
                    self.ensure_video_linear_texture(active_id, effective_log);
                    let (tw, th) = self
                        .video_linear_cache
                        .as_ref()
                        .map_or((vw, vh), |c| (c.width, c.height));
                    let source_key = DevelopSourceKey {
                        item_id: active_id,
                        rendition_hash: active_rkey.hash64(),
                        is_raw: false,
                        full_raw: false,
                        video_seq: self.video_frame_seq,
                        log_profile: effective_log,
                    };
                    let has_dev = self.ensure_developed_for_video(source_key, view, &eff_recipe, need_develop);
                    let use_dev = need_develop && has_dev;
                    let after_dims = if use_dev {
                        GeometryMath::output_size(eff_recipe.geometry.as_ref(), (tw, th))
                    } else {
                        (tw, th)
                    };
                    let reported = if use_dev {
                        GeometryMath::output_size(eff_recipe.geometry.as_ref(), (vw, vh))
                    } else {
                        (vw, vh)
                    };
                    let (backdrop_alpha, hero_rect_local) = resolve_transition(
                        transition,
                        (after_dims.0 as f32, after_dims.1 as f32),
                        view.zoom,
                        viewport_rect,
                    );
                    self.write_pane_bg(pane_id, vp_w, vp_h, bg, backdrop_alpha);
                    let pane_compare = if hero_rect_local.is_some()
                        && matches!(compare, CompareMode::Split { .. } | CompareMode::SideBySide)
                    {
                        CompareMode::Off
                    } else {
                        compare
                    };
                    let pane_diag = if hero_rect_local.is_some() {
                        ViewerDiagnostics { loupe_enabled: false, ..diag }
                    } else {
                        diag
                    };
                    self.prepare_textured_pane(
                        pane_id,
                        viewport_rect,
                        (tw, th),
                        after_dims,
                        1,
                        view,
                        pane_compare,
                        bg,
                        pane_diag,
                        TextureOrigin::VideoLinear,
                        use_dev,
                        backdrop_alpha,
                        hero_rect_local,
                        true,
                    );
                    if is_primary {
                        if let Some(puv) = view.pointer_uv {
                            self.enqueue_pointer_sample(
                                puv,
                                1,
                                TextureOrigin::VideoLinear,
                                use_dev && compare != CompareMode::Before,
                            );
                        } else {
                            self.pointer_sample_slot.set(None);
                        }
                    }
                    reported
                };

                if is_primary {
                    self.pending = false;
                    if let Some(rl) = &self.raw_loader {
                        rl.set_active(None);
                    }
                    self.image_size_slot.set(Some(out_video_size));
                }
                let st = ViewerFrameStats {
                    active_id: Some(active_id),
                    ready: true,
                    full_raw: false,
                    video_active: true,
                    image_size: Some(out_video_size),
                    gpu_cached: self.gpu_cache.len(),
                    uploads: self.uploads,
                    histogram_computes: self.histogram_computes,
                };
                if is_primary {
                    self.stats = st;
                }
                return st;
            }
        } else if is_primary {
            self.active_video_id = None;
            self.active_video_frame = None;
            self.video_linear_cache = None;
            self.video_playing = false;
        }

        // Still / RAW progressive path: upload embedded/decoded preview immediately.
        if !self.gpu_cache.contains_key(&active_rkey)
            && let Some(loaded) = self.loader.get_rendition(active_rkey)
        {
            self.upload_entry(active_rkey, &loaded.image);
            self.standin_cache.remove(&active_rkey);
        }

        // Progressive RAW full-render upgrade for the active RAW rendition only
        // (never overwrites a companion Image rendition sharing the same `id`).
        if let Some(rl) = &self.raw_loader {
            if is_primary {
                rl.set_active(Some(active_item));
            }
            let already_full = self.gpu_cache.get(&active_rkey).is_some_and(|e| e.full_raw);
            if !already_full
                && active_item.kind == MediaKind::Raw
                && let Some(loaded_raw) = rl.take_or_get_loaded_rendition(active_rkey)
                && let Some(pipe) = &self.raw_pipe
                && let Ok(tex) = pipe.render_with_device_and_guide(
                    &self.device,
                    &self.queue,
                    &loaded_raw.frame,
                    &RawRenderParams::from_meta(&loaded_raw.frame.meta),
                    Some(&loaded_raw.highlight_guide),
                )
            {
                let raw_frame = &loaded_raw.frame;
                let (rw, rh) = raw_frame.meta.output_size();
                let orient = if (2..=8).contains(&raw_frame.meta.orientation) {
                    raw_frame.meta.orientation
                } else {
                    active_item.orientation.unwrap_or(1).clamp(1, 8)
                };
                let as_shot_wb = raw_as_shot_kelvin_tint(&raw_frame.meta);
                self.gpu_cache.insert(
                    active_rkey,
                    GpuEntry {
                        width: rw,
                        height: rh,
                        orientation: orient,
                        full_raw: true,
                        as_shot_wb,
                        dng_warp: raw_frame.meta.dng_warp.clone(),
                        dng_vignette: raw_frame.meta.dng_vignette.clone(),
                        base_curve: raw_frame
                            .meta
                            .profile_tone_curve
                            .as_deref()
                            .and_then(mirume_develop::base_curve::from_profile_points),
                        monochrome_sensor: matches!(raw_frame.meta.cfa, CfaPattern::Monochrome),
                        colourless: false,
                        texture: tex,
                        touch: self.clock,
                    },
                );
                self.standin_cache.remove(&active_rkey);
                self.uploads += 1;
                self.evict_gpu_cache(active_rkey);
            }
        }

        if is_primary {
            let entry = self.gpu_cache.get(&active_rkey);
            if active_item.kind == MediaKind::Raw {
                self.as_shot_wb_slot.set(entry.and_then(|e| e.as_shot_wb));
                // Only the unpacked RAW knows its sensor; its embedded preview does not.
                let mono = entry.filter(|e| e.full_raw).map(|e| e.monochrome_sensor);
                self.monochrome_slot.set(mono.map(|m| (active_id, MediaKind::Raw, m)));
            } else {
                self.as_shot_wb_slot.set(None);
                self.monochrome_slot.set(entry.map(|e| (active_id, active_item.kind, e.colourless)));
            }
        }

        // Warm at most one ready neighbour preview per frame into the GPU cache.
        if is_primary {
            for neighbor in wanted.iter().skip(1) {
                let nrkey = neighbor.rendition_key();
                if !self.gpu_cache.contains_key(&nrkey)
                    && let Some(loaded) = self.loader.get_rendition(nrkey)
                {
                    self.upload_entry(nrkey, &loaded.image);
                    self.standin_cache.remove(&nrkey);
                    break;
                }
            }
        }

        // If the real preview/RAW isn't in `gpu_cache` yet, try the fast thumbnail
        // stand-in provider once per rendition so frame 0 shows the photo instead of
        // a blank grey 3:2 box.
        if !self.gpu_cache.contains_key(&active_rkey)
            && !self.standin_cache.contains_key(&active_rkey)
            && !self.standin_misses.contains(&active_rkey)
            && let Some(provider) = self.standin_provider.clone()
        {
            if let Some(thumb) = provider.load_thumb(active_item) {
                self.upload_standin(active_rkey, &thumb);
            } else {
                if self.standin_misses.len() >= 128 {
                    self.standin_misses.clear();
                }
                self.standin_misses.insert(active_rkey);
            }
        }

        let (ready, full_raw, image_size, develop_pending) = if let Some(entry) = self.gpu_cache.get_mut(&active_rkey) {
            entry.touch = self.clock;
            let orient = entry.orientation;
            let (dw, dh) = if matches!(orient, 5..=8) {
                (entry.height, entry.width)
            } else {
                (entry.width, entry.height)
            };
            let is_full = entry.full_raw;
            let is_mono = entry.monochrome_sensor;
            let has_dng = entry.dng_warp.is_some() || entry.dng_vignette.is_some();
            let (ew, eh) = (entry.width, entry.height);

            let eff_recipe = effective_still_recipe(view);
            // Scene-linear full RAW frames always run through `DevelopEngine` when
            // `BaseCharacteristics` (default `BaseToneCurve::Auto`) or DNG optics apply,
            // matching export parity and avoiding a sudden jump on the first slider move.
            let raw_needs_base = is_full
                && StageFlags::from_recipe_with_source(&eff_recipe, has_dng, true, is_mono).uses_extended_pipeline();
            let need_develop = (!eff_recipe.is_visually_neutral() || raw_needs_base || view.mask_overlay_layer.is_some())
                && compare != CompareMode::Before;
            let source_key = DevelopSourceKey {
                item_id: active_id,
                rendition_hash: active_rkey.hash64(),
                is_raw: active_item.kind == MediaKind::Raw,
                full_raw: is_full,
                video_seq: 0,
                log_profile: None,
            };
            let (has_dev, dev_pending) = self.ensure_developed_for_still(
                source_key,
                active_rkey,
                active_item,
                ew,
                eh,
                orient,
                view,
                &eff_recipe,
                need_develop,
            );
            let use_dev = need_develop && has_dev;
            // In Before / Split / Side-by-Side compare modes on a full RAW, render the
            // unedited default base (`BaseToneCurve::Auto` + DNG optics) once so "Before"
            // shows the unedited developed RAW rather than un-curved raw sensor linear data.
            let need_raw_before = is_full
                && matches!(compare, CompareMode::Before | CompareMode::Split { .. } | CompareMode::SideBySide);
            let use_raw_before = need_raw_before
                && self.ensure_raw_base_for_still(source_key, active_rkey, ew, eh, orient, view);
            let (before_origin, before_orient) = if use_raw_before {
                (TextureOrigin::RawBase, 1)
            } else {
                (TextureOrigin::Still(active_rkey), orient)
            };
            let after_dims = if use_dev {
                GeometryMath::output_size(eff_recipe.geometry.as_ref(), (dw, dh))
            } else {
                (dw, dh)
            };

            let (backdrop_alpha, hero_rect_local) = resolve_transition(
                transition,
                (after_dims.0 as f32, after_dims.1 as f32),
                view.zoom,
                viewport_rect,
            );
            self.write_pane_bg(pane_id, vp_w, vp_h, bg, backdrop_alpha);
            let pane_compare = if hero_rect_local.is_some()
                && matches!(compare, CompareMode::Split { .. } | CompareMode::SideBySide)
            {
                CompareMode::Off
            } else {
                compare
            };
            let pane_diag = if hero_rect_local.is_some() {
                ViewerDiagnostics { loupe_enabled: false, ..diag }
            } else {
                diag
            };

            self.prepare_textured_pane(
                pane_id,
                viewport_rect,
                (dw, dh),
                after_dims,
                before_orient,
                view,
                pane_compare,
                bg,
                pane_diag,
                before_origin,
                use_dev,
                backdrop_alpha,
                hero_rect_local,
                true,
            );

            if is_primary {
                if let Some(puv) = view.pointer_uv {
                    self.enqueue_pointer_sample(
                        puv,
                        before_orient,
                        before_origin,
                        use_dev && compare != CompareMode::Before,
                    );
                } else {
                    self.pointer_sample_slot.set(None);
                }
            }

            (true, is_full, Some(after_dims), dev_pending)
        } else if let Some(standin) = self.standin_cache.get_mut(&active_rkey) {
            standin.touch = self.clock;
            let (sw, sh) = (standin.width, standin.height);
            let (backdrop_alpha, hero_rect_local) = resolve_transition(
                transition,
                (sw as f32, sh as f32),
                ZoomMode::Fit,
                viewport_rect,
            );
            self.write_pane_bg(pane_id, vp_w, vp_h, bg, backdrop_alpha);
            if !is_primary && !self.loader.is_failed_rendition(active_rkey) {
                self.loader.request_priority(active_item.clone());
            }
            self.prepare_textured_pane(
                pane_id,
                viewport_rect,
                (sw, sh),
                (sw, sh),
                1,
                view,
                CompareMode::Off,
                bg,
                ViewerDiagnostics::default(),
                TextureOrigin::StandIn(active_rkey),
                false,
                backdrop_alpha,
                hero_rect_local,
                false,
            );
            (false, false, None, false)
        } else {
            let fallback_dims = match transition {
                Some(TransitionSpec::Hero(p)) => (p.from_rect_px[2].max(1.0), p.from_rect_px[3].max(1.0)),
                _ => (3.0, 2.0),
            };
            let (backdrop_alpha, hero_rect_local) =
                resolve_transition(transition, fallback_dims, ZoomMode::Fit, viewport_rect);
            self.write_pane_bg(pane_id, vp_w, vp_h, bg, backdrop_alpha);
            let rect = hero_rect_local.unwrap_or_else(|| {
                let pw = (vp_w * 0.5).min(vp_h * 0.75);
                let ph = pw * (2.0 / 3.0);
                [(vp_w - pw) * 0.5, (vp_h - ph) * 0.5, pw, ph]
            });
            let u = Uniforms::from_diag(rect, vp_w, vp_h, 1.0, 1, bg, self.options.colors.placeholder, 1.0, diag)
                .with_backdrop_alpha(backdrop_alpha);
            self.store_simple_pane(pane_id, viewport_rect, compare, u, None, None);
            if !is_primary && !self.loader.is_failed_rendition(active_rkey) {
                self.loader.request_priority(active_item.clone());
            }
            (false, false, None, false)
        };

        let raw_pending = active_item.kind == MediaKind::Raw
            && !full_raw
            && self.raw_loader.as_ref().is_some_and(|r| r.is_pending_rendition(active_rkey));
        let preview_failed = self.loader.is_failed_rendition(active_rkey);
        if is_primary {
            self.pending = ((!ready || develop_pending) && !preview_failed) || raw_pending;
            self.image_size_slot.set(image_size);
        } else if (!ready && !preview_failed) || develop_pending {
            self.pending = true;
        }
        let st = ViewerFrameStats {
            active_id: Some(active_id),
            ready,
            full_raw,
            video_active: false,
            image_size,
            gpu_cached: self.gpu_cache.len(),
            uploads: self.uploads,
            histogram_computes: self.histogram_computes,
        };
        if is_primary {
            self.stats = st;
        }
        st
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_textured_pane(
        &mut self,
        pane_id: u64,
        viewport_rect: [f32; 4],
        before_dims: (u32, u32),
        after_dims: (u32, u32),
        before_orient: u16,
        view: &ViewerView,
        compare: CompareMode,
        bg: [f32; 4],
        diag: ViewerDiagnostics,
        origin: TextureOrigin,
        use_dev: bool,
        backdrop_alpha: f32,
        hero_rect_local: Option<[f32; 4]>,
        allow_loupe: bool,
    ) {
        let vp_w = viewport_rect[2].max(1.0);
        let vp_h = viewport_rect[3].max(1.0);
        let (bw, bh) = (before_dims.0.max(1) as f32, before_dims.1.max(1) as f32);
        let (aw, ah) = if use_dev {
            (after_dims.0.max(1) as f32, after_dims.1.max(1) as f32)
        } else {
            (bw, bh)
        };
        let is_standin = matches!(origin, TextureOrigin::StandIn(_));
        let placeholder = self.options.colors.placeholder;

        let before_tex = match origin {
            TextureOrigin::Still(rkey) => self.gpu_cache.get(&rkey).map(|e| &e.texture).unwrap_or(&self.fallback_tex),
            TextureOrigin::StandIn(rkey) => {
                self.standin_cache.get(&rkey).map(|e| &e.texture).unwrap_or(&self.fallback_tex)
            }
            TextureOrigin::RawBase => {
                self.raw_base_cache.as_ref().map(|d| &d.texture).unwrap_or(&self.fallback_tex)
            }
            TextureOrigin::VideoLinear => {
                self.video_linear_cache.as_ref().map(|c| &c.texture).unwrap_or(&self.fallback_tex)
            }
        };
        let after_tex = if use_dev {
            self.developed_cache.as_ref().map(|d| &d.texture).unwrap_or(before_tex)
        } else {
            before_tex
        };
        let after_orient = if use_dev { 1 } else { before_orient };

        let slot = self.panes.get_mut(&pane_id).expect("pane allocated");
        let crop_preview = if view.crop_editing {
            let g = view.recipe.geometry.unwrap_or_default();
            let turned = (f64::from(after_dims.0.max(1)), f64::from(after_dims.1.max(1)));
            let crop = GeometryMath::effective_crop(&g, turned);
            let theta = (-g.angle).to_radians();
            Some((
                [theta.cos() as f32, theta.sin() as f32, 1.0, 0.28],
                [
                    crop.x as f32,
                    crop.y as f32,
                    (crop.x + crop.width) as f32,
                    (crop.y + crop.height) as f32,
                ],
            ))
        } else {
            None
        };

        match compare {
            CompareMode::SideBySide => {
                let gap = if vp_w >= 8.0 { 2.0 } else { 0.0 };
                let left_w = ((vp_w - gap) * 0.5).floor().max(1.0);
                let right_w = (vp_w - gap - left_w).max(1.0);
                let left_rect = image_rect(bw, bh, left_w, vp_h, view.zoom);
                let right_rect = image_rect(aw, ah, right_w, vp_h, view.zoom);
                let left_scale = if is_standin { (left_rect[2] / bw).min(0.5) } else { left_rect[2] / bw };
                let right_scale = if is_standin { (right_rect[2] / aw).min(0.5) } else { right_rect[2] / aw };

                // Diagnostics (Peaking, Clipping, Zones) annotate After only, never Before.
                let u_left = Uniforms::from_diag(
                    left_rect,
                    left_w,
                    vp_h,
                    2.0,
                    before_orient,
                    bg,
                    placeholder,
                    left_scale,
                    ViewerDiagnostics::default(),
                )
                .with_backdrop_alpha(backdrop_alpha);
                let u_right = Uniforms::from_diag(
                    right_rect,
                    right_w,
                    vp_h,
                    2.0,
                    after_orient,
                    bg,
                    placeholder,
                    right_scale,
                    diag,
                )
                .with_backdrop_alpha(backdrop_alpha)
                .with_crop_preview(crop_preview);
                self.queue.write_buffer(&slot.primary_uniforms, 0, bytemuck::bytes_of(&u_left));
                self.queue.write_buffer(&slot.after_uniforms, 0, bytemuck::bytes_of(&u_right));

                let primary_bind = make_bind_group(
                    &self.device,
                    &self.pipeline,
                    &slot.primary_uniforms,
                    &self.sampler,
                    before_tex,
                );
                let after_bind = make_bind_group(
                    &self.device,
                    &self.pipeline,
                    &slot.after_uniforms,
                    &self.sampler,
                    after_tex,
                );
                let sub_left = [viewport_rect[0], viewport_rect[1], left_w, vp_h];
                let sub_right = [viewport_rect[0] + left_w + gap, viewport_rect[1], right_w, vp_h];
                let mag_on_left = view.magnifier.is_some_and(|m| m.center_px[0] < sub_right[0]);
                let loupe = if mag_on_left {
                    build_loupe(
                        &self.device,
                        &self.queue,
                        &self.pipeline,
                        &self.sampler,
                        view,
                        diag,
                        bg,
                        placeholder,
                        allow_loupe,
                        hero_rect_local,
                        &slot.loupe_uniforms,
                        before_tex,
                        before_orient,
                        bw,
                        bh,
                        sub_left,
                        left_rect,
                    )
                } else {
                    build_loupe(
                        &self.device,
                        &self.queue,
                        &self.pipeline,
                        &self.sampler,
                        view,
                        diag,
                        bg,
                        placeholder,
                        allow_loupe,
                        hero_rect_local,
                        &slot.loupe_uniforms,
                        after_tex,
                        after_orient,
                        aw,
                        ah,
                        sub_right,
                        right_rect,
                    )
                };
                slot.prepared = Some(PreparedPane {
                    viewport_rect,
                    compare,
                    split_x_local_px: None,
                    primary_bind,
                    after_bind: Some(after_bind),
                    video_bind: None,
                    side_by_side_rects: Some((sub_left, sub_right)),
                    loupe,
                    multi_tiles: Vec::new(),
                });
            }
            CompareMode::Split { position } => {
                let before_rect = hero_rect_local.unwrap_or_else(|| image_rect(bw, bh, vp_w, vp_h, view.zoom));
                let after_rect = hero_rect_local.unwrap_or_else(|| image_rect(aw, ah, vp_w, vp_h, view.zoom));
                let before_scale = if is_standin { (before_rect[2] / bw).min(0.5) } else { before_rect[2] / bw };
                let after_scale = if is_standin { (after_rect[2] / aw).min(0.5) } else { after_rect[2] / aw };
                // Diagnostics (Peaking, Clipping, Zones) annotate After only, never Before.
                let u_before = Uniforms::from_diag(
                    before_rect,
                    vp_w,
                    vp_h,
                    2.0,
                    before_orient,
                    bg,
                    placeholder,
                    before_scale,
                    ViewerDiagnostics::default(),
                )
                .with_backdrop_alpha(backdrop_alpha);
                let u_after = Uniforms::from_diag(
                    after_rect,
                    vp_w,
                    vp_h,
                    2.0,
                    after_orient,
                    bg,
                    placeholder,
                    after_scale,
                    diag,
                )
                .with_backdrop_alpha(backdrop_alpha)
                .with_crop_preview(crop_preview);
                self.queue.write_buffer(&slot.primary_uniforms, 0, bytemuck::bytes_of(&u_before));
                self.queue.write_buffer(&slot.after_uniforms, 0, bytemuck::bytes_of(&u_after));
                let primary_bind = make_bind_group(
                    &self.device,
                    &self.pipeline,
                    &slot.primary_uniforms,
                    &self.sampler,
                    before_tex,
                );
                let after_bind = make_bind_group(
                    &self.device,
                    &self.pipeline,
                    &slot.after_uniforms,
                    &self.sampler,
                    after_tex,
                );
                // Split in image space so panning/zooming keeps the divider glued to the photo.
                let split_x_local = after_rect[0] + after_rect[2] * position.clamp(MIN_COMPARE_SPLIT, MAX_COMPARE_SPLIT);
                let split_x = viewport_rect[0] + split_x_local;
                let mag_on_before = view.magnifier.is_some_and(|m| m.center_px[0] < split_x);
                let loupe = if mag_on_before {
                    build_loupe(
                        &self.device,
                        &self.queue,
                        &self.pipeline,
                        &self.sampler,
                        view,
                        diag,
                        bg,
                        placeholder,
                        allow_loupe,
                        hero_rect_local,
                        &slot.loupe_uniforms,
                        before_tex,
                        before_orient,
                        bw,
                        bh,
                        viewport_rect,
                        before_rect,
                    )
                } else {
                    build_loupe(
                        &self.device,
                        &self.queue,
                        &self.pipeline,
                        &self.sampler,
                        view,
                        diag,
                        bg,
                        placeholder,
                        allow_loupe,
                        hero_rect_local,
                        &slot.loupe_uniforms,
                        after_tex,
                        after_orient,
                        aw,
                        ah,
                        viewport_rect,
                        after_rect,
                    )
                };
                slot.prepared = Some(PreparedPane {
                    viewport_rect,
                    compare,
                    split_x_local_px: Some(split_x_local),
                    primary_bind,
                    after_bind: Some(after_bind),
                    video_bind: None,
                    side_by_side_rects: None,
                    loupe,
                    multi_tiles: Vec::new(),
                });
            }
            CompareMode::Before => {
                let rect = hero_rect_local.unwrap_or_else(|| image_rect(bw, bh, vp_w, vp_h, view.zoom));
                let zoom_scale = if is_standin { (rect[2] / bw).min(0.5) } else { rect[2] / bw };
                let u = Uniforms::from_diag(
                    rect,
                    vp_w,
                    vp_h,
                    2.0,
                    before_orient,
                    bg,
                    placeholder,
                    zoom_scale,
                    ViewerDiagnostics::default(),
                )
                .with_backdrop_alpha(backdrop_alpha);
                self.queue.write_buffer(&slot.primary_uniforms, 0, bytemuck::bytes_of(&u));
                let primary_bind = make_bind_group(
                    &self.device,
                    &self.pipeline,
                    &slot.primary_uniforms,
                    &self.sampler,
                    before_tex,
                );
                let loupe = build_loupe(
                    &self.device,
                    &self.queue,
                    &self.pipeline,
                    &self.sampler,
                    view,
                    diag,
                    bg,
                    placeholder,
                    allow_loupe,
                    hero_rect_local,
                    &slot.loupe_uniforms,
                    before_tex,
                    before_orient,
                    bw,
                    bh,
                    viewport_rect,
                    rect,
                );
                slot.prepared = Some(PreparedPane {
                    viewport_rect,
                    compare,
                    split_x_local_px: None,
                    primary_bind,
                    after_bind: None,
                    video_bind: None,
                    side_by_side_rects: None,
                    loupe,
                    multi_tiles: Vec::new(),
                });
            }
            CompareMode::Off => {
                let rect = hero_rect_local.unwrap_or_else(|| image_rect(aw, ah, vp_w, vp_h, view.zoom));
                let zoom_scale = if is_standin { (rect[2] / aw).min(0.5) } else { rect[2] / aw };
                let u = Uniforms::from_diag(rect, vp_w, vp_h, 2.0, after_orient, bg, placeholder, zoom_scale, diag)
                    .with_backdrop_alpha(backdrop_alpha)
                    .with_crop_preview(crop_preview);
                self.queue.write_buffer(&slot.primary_uniforms, 0, bytemuck::bytes_of(&u));
                let primary_bind = make_bind_group(
                    &self.device,
                    &self.pipeline,
                    &slot.primary_uniforms,
                    &self.sampler,
                    after_tex,
                );
                let loupe = build_loupe(
                    &self.device,
                    &self.queue,
                    &self.pipeline,
                    &self.sampler,
                    view,
                    diag,
                    bg,
                    placeholder,
                    allow_loupe,
                    hero_rect_local,
                    &slot.loupe_uniforms,
                    after_tex,
                    after_orient,
                    aw,
                    ah,
                    viewport_rect,
                    rect,
                );
                slot.prepared = Some(PreparedPane {
                    viewport_rect,
                    compare,
                    split_x_local_px: None,
                    primary_bind,
                    after_bind: None,
                    video_bind: None,
                    side_by_side_rects: None,
                    loupe,
                    multi_tiles: Vec::new(),
                });
            }
        }
    }

    pub(super) fn store_simple_pane(
        &mut self,
        pane_id: u64,
        viewport_rect: [f32; 4],
        compare: CompareMode,
        u: Uniforms,
        tex: Option<&wgpu::Texture>,
        video_bind: Option<wgpu::BindGroup>,
    ) {
        let slot = self.panes.get_mut(&pane_id).expect("pane allocated");
        self.queue.write_buffer(&slot.primary_uniforms, 0, bytemuck::bytes_of(&u));
        let primary_bind = make_bind_group(
            &self.device,
            &self.pipeline,
            &slot.primary_uniforms,
            &self.sampler,
            tex.unwrap_or(&self.fallback_tex),
        );
        slot.prepared = Some(PreparedPane {
            viewport_rect,
            compare,
            split_x_local_px: None,
            primary_bind,
            after_bind: None,
            video_bind,
            side_by_side_rects: None,
            loupe: None,
            multi_tiles: Vec::new(),
        });
    }

    pub(super) fn write_pane_bg(
        &self,
        pane_id: u64,
        vp_w: f32,
        vp_h: f32,
        background: [f32; 4],
        backdrop_alpha: f32,
    ) {
        let Some(slot) = self.panes.get(&pane_id) else { return };
        let u = Uniforms::from_diag(
            [0.0; 4],
            vp_w,
            vp_h,
            0.0,
            1,
            background,
            self.options.colors.placeholder,
            1.0,
            ViewerDiagnostics::default(),
        )
        .with_backdrop_alpha(backdrop_alpha);
        self.queue.write_buffer(&slot.bg_uniforms, 0, bytemuck::bytes_of(&u));
    }

    /// Draws the primary viewer pane (`id = 0`) into `pass`.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.draw_pane_inner(pass, 0, None);
    }

    /// Draws viewer pane `id` (primary `0` or secondary prepared via
    /// [`Self::prepare_secondary_viewport`]) into `pass`, setting and restoring
    /// viewport and scissor rectangles against `full_size`.
    pub fn draw_viewport(&self, pass: &mut wgpu::RenderPass<'_>, id: u64, full_size: (u32, u32)) {
        self.draw_pane_inner(pass, id, Some(full_size));
    }

    fn draw_pane_inner(&self, pass: &mut wgpu::RenderPass<'_>, id: u64, full_size: Option<(u32, u32)>) {
        let Some(slot) = self.panes.get(&id) else { return };
        let Some(prep) = &slot.prepared else { return };
        let vp = viewport_scissor(prep.viewport_rect);
        if vp.2 == 0 || vp.3 == 0 {
            return;
        }

        if let Some((fw, fh)) = full_size {
            if fw == 0 || fh == 0 {
                return;
            }
            let x0 = vp.0.min(fw);
            let y0 = vp.1.min(fh);
            let w = vp.2.min(fw.saturating_sub(x0));
            let h = vp.3.min(fh.saturating_sub(y0));
            if w == 0 || h == 0 {
                return;
            }
            pass.set_viewport(x0 as f32, y0 as f32, w as f32, h as f32, 0.0, 1.0);
            pass.set_scissor_rect(x0, y0, w, h);
        }

        if !prep.multi_tiles.is_empty() {
            self.draw_multi_tiles(pass, slot, prep, vp, full_size);
        } else if let Some(vbind) = &prep.video_bind {
            self.video.draw(pass, vbind);
        } else {
            match prep.compare {
                CompareMode::Split { position } => {
                    let pos = position.clamp(MIN_COMPARE_SPLIT, MAX_COMPARE_SPLIT);
                    let raw_split = prep.split_x_local_px.unwrap_or((vp.2 as f32) * pos);
                    let split_w = raw_split.round().clamp(0.0, vp.2 as f32) as u32;
                    let right_w = vp.2.saturating_sub(split_w);
                    if split_w > 0 {
                        pass.set_scissor_rect(vp.0, vp.1, split_w, vp.3);
                        pass.set_pipeline(&self.pipeline);
                        pass.set_bind_group(0, &prep.primary_bind, &[]);
                        pass.draw(0..3, 0..1);
                    }
                    if right_w > 0 {
                        pass.set_scissor_rect(vp.0 + split_w, vp.1, right_w, vp.3);
                        pass.set_pipeline(&self.pipeline);
                        let after = prep.after_bind.as_ref().unwrap_or(&prep.primary_bind);
                        pass.set_bind_group(0, after, &[]);
                        pass.draw(0..3, 0..1);
                    }
                    pass.set_scissor_rect(vp.0, vp.1, vp.2, vp.3);
                }
                CompareMode::SideBySide => {
                    // Fill full pane with surround background (covers the center divider gap).
                    pass.set_pipeline(&self.pipeline);
                    pass.set_bind_group(0, &slot.bg_bind, &[]);
                    pass.draw(0..3, 0..1);

                    if let Some((left_r, right_r)) = prep.side_by_side_rects {
                        let ls = viewport_scissor(left_r);
                        if ls.2 > 0 && ls.3 > 0 {
                            pass.set_viewport(ls.0 as f32, ls.1 as f32, ls.2 as f32, ls.3 as f32, 0.0, 1.0);
                            pass.set_scissor_rect(ls.0, ls.1, ls.2, ls.3);
                            pass.set_pipeline(&self.pipeline);
                            pass.set_bind_group(0, &prep.primary_bind, &[]);
                            pass.draw(0..3, 0..1);
                        }
                        let rs = viewport_scissor(right_r);
                        if rs.2 > 0 && rs.3 > 0 {
                            pass.set_viewport(rs.0 as f32, rs.1 as f32, rs.2 as f32, rs.3 as f32, 0.0, 1.0);
                            pass.set_scissor_rect(rs.0, rs.1, rs.2, rs.3);
                            pass.set_pipeline(&self.pipeline);
                            let after = prep.after_bind.as_ref().unwrap_or(&prep.primary_bind);
                            pass.set_bind_group(0, after, &[]);
                            pass.draw(0..3, 0..1);
                        }
                        pass.set_viewport(vp.0 as f32, vp.1 as f32, vp.2 as f32, vp.3 as f32, 0.0, 1.0);
                        pass.set_scissor_rect(vp.0, vp.1, vp.2, vp.3);
                    }
                }
                CompareMode::Off | CompareMode::Before => {
                    pass.set_pipeline(&self.pipeline);
                    pass.set_bind_group(0, &prep.primary_bind, &[]);
                    pass.draw(0..3, 0..1);
                }
            }

            if let Some(loupe) = &prep.loupe {
                let ls = viewport_scissor(loupe.sub_rect);
                let bound_x1 = full_size.map_or(vp.0.saturating_add(vp.2), |(fw, _)| (vp.0 + vp.2).min(fw));
                let bound_y1 = full_size.map_or(vp.1.saturating_add(vp.3), |(_, fh)| (vp.1 + vp.3).min(fh));
                let x0 = ls.0.max(vp.0).min(bound_x1);
                let y0 = ls.1.max(vp.1).min(bound_y1);
                let x1 = ls.0.saturating_add(ls.2).min(bound_x1);
                let y1 = ls.1.saturating_add(ls.3).min(bound_y1);
                if x1 > x0 && y1 > y0 && ls.2 > 0 && ls.3 > 0 {
                    pass.set_viewport(ls.0 as f32, ls.1 as f32, ls.2 as f32, ls.3 as f32, 0.0, 1.0);
                    pass.set_scissor_rect(x0, y0, x1 - x0, y1 - y0);
                    pass.set_pipeline(&self.pipeline);
                    pass.set_bind_group(0, &loupe.bind, &[]);
                    pass.draw(0..3, 0..1);
                    pass.set_viewport(vp.0 as f32, vp.1 as f32, vp.2 as f32, vp.3 as f32, 0.0, 1.0);
                    pass.set_scissor_rect(vp.0, vp.1, vp.2, vp.3);
                }
            }
        }

        if let Some((fw, fh)) = full_size {
            pass.set_viewport(0.0, 0.0, fw as f32, fh as f32, 0.0, 1.0);
            pass.set_scissor_rect(0, 0, fw, fh);
        }
    }
}

fn resolve_transition(
    spec: Option<TransitionSpec>,
    img_dims: (f32, f32),
    zoom: ZoomMode,
    draw_viewport_px: [f32; 4],
) -> (f32, Option<[f32; 4]>) {
    match spec {
        None => (1.0, None),
        Some(TransitionSpec::Override(ov)) => {
            let alpha = if ov.backdrop_alpha.is_finite() {
                ov.backdrop_alpha.clamp(0.0, 1.0)
            } else {
                1.0
            };
            (alpha, ov.hero_rect_px)
        }
        Some(TransitionSpec::Hero(params)) => {
            let tvp = params.target_viewport_px;
            let tw = tvp[2].max(1.0);
            let th = tvp[3].max(1.0);
            let local_target = image_rect(img_dims.0.max(1.0), img_dims.1.max(1.0), tw, th, zoom);
            let target_win = [
                tvp[0] + local_target[0],
                tvp[1] + local_target[1],
                local_target[2],
                local_target[3],
            ];
            let (hero_win, alpha) = interpolate_hero_transition(
                params.from_rect_px,
                target_win,
                params.progress,
                params.entering_viewer,
            );
            let hero_local = [
                hero_win[0] - draw_viewport_px[0],
                hero_win[1] - draw_viewport_px[1],
                hero_win[2],
                hero_win[3],
            ];
            (alpha, Some(hero_local))
        }
    }
}
