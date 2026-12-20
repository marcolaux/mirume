//! Survey View multi-image grid and split-pane secondary viewport rendering.

use std::collections::HashSet;

use crate::model::{
    CompareMode, RenditionKey, ViewerDiagnostics, ViewerItem, ViewerView, ZoomMode, image_rect,
    multi_grid_rects,
};

use super::uniforms::{
    PaneSlot, PreparedMultiTile, PreparedPane, Uniforms, make_bind_group, make_uniform_buffer,
    viewport_scissor,
};
use super::{ViewerFrameStats, ViewerRenderer};

impl ViewerRenderer {
    /// Prepares a secondary viewer pane (`id != 0`, e.g. synchronized 100% detail
    /// pane or picture-in-picture loupe) in the same 120 Hz frame.
    ///
    /// Shares the preview/RAW GPU cache and the developed `Rgba16Float` output
    /// texture with the primary pane so [`DevelopEngine`](mirume_develop::DevelopEngine)
    /// only runs once when multiple panes view the same
    /// `(item_id, rendition_hash, recipe_hash)`.
    pub fn prepare_secondary_viewport(
        &mut self,
        id: u64,
        view: &ViewerView,
        viewport_rect: [f32; 4],
    ) -> ViewerFrameStats {
        self.prepare_viewport_inner(id, view, viewport_rect, false, None)
    }

    pub(super) fn prepare_multi_pane(
        &mut self,
        pane_id: u64,
        view: &ViewerView,
        viewport_rect: [f32; 4],
        is_primary: bool,
        bg: [f32; 4],
    ) -> ViewerFrameStats {
        const MAX_MULTI_UPLOADS_PER_FRAME: usize = 4;
        const MAX_MULTI_STANDINS_PER_FRAME: usize = 8;

        let vp_w = viewport_rect[2].max(1.0);
        let vp_h = viewport_rect[3].max(1.0);
        let pane_x0 = viewport_rect[0];
        let pane_y0 = viewport_rect[1];
        let pane_x1 = pane_x0 + vp_w;
        let pane_y1 = pane_y0 + vp_h;

        let layout = multi_grid_rects(
            view.multi_items.len(),
            viewport_rect,
            view.multi_pad_top_px,
            view.multi_pad_bottom_px,
            view.multi_pad_side_px,
            view.multi_gap_px,
            view.multi_min_cell_px,
            view.multi_scroll_px,
        );

        let mut visible: Vec<(usize, [f32; 4], [f32; 4])> = Vec::new();
        for (idx, &cell) in layout.cells.iter().enumerate() {
            if cell[1] + cell[3] <= pane_y0
                || cell[1] >= pane_y1
                || cell[0] + cell[2] <= pane_x0
                || cell[0] >= pane_x1
            {
                continue;
            }
            let vx0 = cell[0].max(pane_x0).floor();
            let vy0 = cell[1].max(pane_y0).floor();
            let vx1 = (cell[0] + cell[2]).min(pane_x1).ceil();
            let vy1 = (cell[1] + cell[3]).min(pane_y1).ceil();
            let vw = (vx1 - vx0).max(0.0);
            let vh = (vy1 - vy0).max(0.0);
            if vw < 1.0 || vh < 1.0 {
                continue;
            }
            visible.push((idx, cell, [vx0, vy0, vw, vh]));
        }

        let mut protected_rkeys: HashSet<RenditionKey> = HashSet::with_capacity(visible.len());
        for &(idx, _, _) in &visible {
            let rkey = view.multi_items[idx].rendition_key();
            protected_rkeys.insert(rkey);
            if let Some(e) = self.gpu_cache.get_mut(&rkey) {
                e.touch = self.clock;
            }
            if let Some(s) = self.standin_cache.get_mut(&rkey) {
                s.touch = self.clock;
            }
        }
        let gpu_floor = visible.len().min(32).max(self.options.gpu_cache_slots);
        let standin_floor = 8usize.max(visible.len().min(64));

        if is_primary {
            self.active_id = view.multi_items.first().map(|i| i.id);
            self.active_rkey = view.multi_items.first().map(ViewerItem::rendition_key);
            self.active_video_id = None;
            self.active_video_frame = None;
            self.video_linear_cache = None;
            self.video_playing = false;
            self.hist_min_valid_tag = self.hist_next_tag.wrapping_add(1);
            self.hist_in_flight.clear();
            self.last_video_histogram_at = None;
            if self.histogram_key.take().is_some() {
                self.histogram.set(None);
            }
            if let Some(rl) = &self.raw_loader {
                rl.set_active(None);
            }
            self.image_size_slot.set(None);
            self.pointer_sample_slot.set(None);
            self.as_shot_wb_slot.set(None);
            self.monochrome_slot.set(None);
        }

        let mut wanted_for_loader: Vec<ViewerItem> = Vec::new();
        let mut preview_uploads = 0usize;
        let mut standin_uploads = 0usize;
        let mut gpu_eligible_used = 0usize;
        let mut any_waiting_preview = false;
        let mut any_more_standins = false;
        let mut ready_count = 0usize;

        for &(idx, _, _) in &visible {
            let item = &view.multi_items[idx];
            let rkey = item.rendition_key();
            let flagged_edited = view.multi_edited_ids.contains(&item.id);

            // If an entry was cached as edited solely via `multi_edited_ids` and that flag
            // was cleared (e.g. edits reset), drop it so the unedited preview takes over.
            if !flagged_edited
                && self
                    .standin_cache
                    .get(&rkey)
                    .is_some_and(|s| s.is_edited && s.edited_from_flag)
            {
                self.standin_cache.remove(&rkey);
            }

            let mut has_edited_standin = self.standin_cache.get(&rkey).is_some_and(|s| s.is_edited);
            if !has_edited_standin && let Some(provider) = self.standin_provider.clone() {
                if flagged_edited {
                    if !self.standin_misses.contains(&rkey) {
                        if standin_uploads < MAX_MULTI_STANDINS_PER_FRAME {
                            let img = provider.load_edited_thumb(item).or_else(|| provider.load_thumb(item));
                            if let Some(thumb) = img {
                                self.upload_standin_protected(
                                    rkey,
                                    &thumb,
                                    true,
                                    true,
                                    &protected_rkeys,
                                    standin_floor,
                                );
                                standin_uploads += 1;
                                has_edited_standin =
                                    self.standin_cache.get(&rkey).is_some_and(|s| s.is_edited);
                            } else {
                                if self.standin_misses.len() >= 256 {
                                    self.standin_misses.clear();
                                }
                                self.standin_misses.insert(rkey);
                            }
                        } else {
                            any_more_standins = true;
                        }
                    }
                } else if !self.edited_thumb_checked.contains(&rkey) {
                    if standin_uploads < MAX_MULTI_STANDINS_PER_FRAME {
                        if let Some(thumb) = provider.load_edited_thumb(item) {
                            self.upload_standin_protected(
                                rkey,
                                &thumb,
                                true,
                                false,
                                &protected_rkeys,
                                standin_floor,
                            );
                            standin_uploads += 1;
                            has_edited_standin =
                                self.standin_cache.get(&rkey).is_some_and(|s| s.is_edited);
                        }
                        if self.edited_thumb_checked.len() >= 512 {
                            self.edited_thumb_checked.clear();
                        }
                        self.edited_thumb_checked.insert(rkey);
                    } else {
                        any_more_standins = true;
                    }
                }
            }

            if has_edited_standin {
                ready_count += 1;
                continue;
            }

            if self.gpu_cache.contains_key(&rkey) {
                gpu_eligible_used += 1;
                ready_count += 1;
                continue;
            }

            if gpu_eligible_used < gpu_floor {
                gpu_eligible_used += 1;
                if let Some(loaded) = self.loader.get_rendition(rkey) {
                    if preview_uploads < MAX_MULTI_UPLOADS_PER_FRAME {
                        self.upload_entry_protected(rkey, &loaded.image, &protected_rkeys, gpu_floor);
                        self.standin_cache.remove(&rkey);
                        preview_uploads += 1;
                        ready_count += 1;
                        continue;
                    }
                    any_waiting_preview = true;
                } else if !self.loader.is_failed_rendition(rkey) {
                    wanted_for_loader.push(item.clone());
                    any_waiting_preview = true;
                }
            }

            // Fast stand-in thumbnail while PreviewLoader decodes (or beyond gpu_floor).
            if !self.standin_cache.contains_key(&rkey)
                && !self.standin_misses.contains(&rkey)
                && let Some(provider) = self.standin_provider.clone()
            {
                if standin_uploads < MAX_MULTI_STANDINS_PER_FRAME {
                    if let Some(thumb) = provider.load_thumb(item) {
                        self.upload_standin_protected(
                            rkey,
                            &thumb,
                            false,
                            false,
                            &protected_rkeys,
                            standin_floor,
                        );
                        standin_uploads += 1;
                    } else {
                        if self.standin_misses.len() >= 256 {
                            self.standin_misses.clear();
                        }
                        self.standin_misses.insert(rkey);
                    }
                } else {
                    any_more_standins = true;
                }
            }
        }

        if is_primary {
            self.loader.set_wanted(&wanted_for_loader);
        }

        self.write_pane_bg(pane_id, vp_w, vp_h, bg, 1.0);
        let placeholder_col = self.options.colors.placeholder;

        let slot = self.panes.get_mut(&pane_id).expect("pane allocated");
        while slot.multi_uniforms.len() < visible.len() {
            slot.multi_uniforms.push(make_uniform_buffer(&self.device, "viewer multi tile uniforms"));
        }

        let mut multi_tiles = Vec::with_capacity(visible.len());
        for (tile_i, &(idx, cell, vis_rect)) in visible.iter().enumerate() {
            let rkey = view.multi_items[idx].rendition_key();
            let (tex, img_w, img_h, orient, mode) =
                if let Some(s) = self.standin_cache.get(&rkey).filter(|s| s.is_edited) {
                    (&s.texture, s.width.max(1) as f32, s.height.max(1) as f32, 1u16, 2.0f32)
                } else if let Some(e) = self.gpu_cache.get(&rkey) {
                    let (dw, dh) = if matches!(e.orientation, 5..=8) {
                        (e.height, e.width)
                    } else {
                        (e.width, e.height)
                    };
                    (&e.texture, dw.max(1) as f32, dh.max(1) as f32, e.orientation, 2.0f32)
                } else if let Some(s) = self.standin_cache.get(&rkey) {
                    (&s.texture, s.width.max(1) as f32, s.height.max(1) as f32, 1u16, 2.0f32)
                } else {
                    (&self.fallback_tex, 3.0f32, 2.0f32, 1u16, 1.0f32)
                };

            let local_img = image_rect(img_w, img_h, cell[2], cell[3], ZoomMode::Fit);
            let rect_in_vis = [
                cell[0] + local_img[0] - vis_rect[0],
                cell[1] + local_img[1] - vis_rect[1],
                local_img[2],
                local_img[3],
            ];
            let zoom_scale = (local_img[2] / img_w).min(0.5);
            let u = Uniforms::from_diag(
                rect_in_vis,
                vis_rect[2],
                vis_rect[3],
                mode,
                orient,
                bg,
                placeholder_col,
                zoom_scale,
                ViewerDiagnostics::default(),
            );
            let ubuf = &slot.multi_uniforms[tile_i];
            self.queue.write_buffer(ubuf, 0, bytemuck::bytes_of(&u));
            let bind = make_bind_group(&self.device, &self.pipeline, ubuf, &self.sampler, tex);
            multi_tiles.push(PreparedMultiTile { sub_rect: vis_rect, bind });
        }

        // Fallback background uniform if `visible` was empty.
        let u_bg = Uniforms::from_diag(
            [0.0; 4],
            vp_w,
            vp_h,
            0.0,
            1,
            bg,
            placeholder_col,
            1.0,
            ViewerDiagnostics::default(),
        );
        self.queue.write_buffer(&slot.primary_uniforms, 0, bytemuck::bytes_of(&u_bg));
        let primary_bind = make_bind_group(
            &self.device,
            &self.pipeline,
            &slot.primary_uniforms,
            &self.sampler,
            &self.fallback_tex,
        );
        slot.prepared = Some(PreparedPane {
            viewport_rect,
            compare: CompareMode::Off,
            split_x_local_px: None,
            primary_bind,
            after_bind: None,
            video_bind: None,
            side_by_side_rects: None,
            loupe: None,
            multi_tiles,
        });

        let still_loading = any_waiting_preview || any_more_standins;
        if is_primary {
            self.pending = still_loading;
        } else if still_loading {
            self.pending = true;
        }
        let st = ViewerFrameStats {
            active_id: view.multi_items.first().map(|i| i.id),
            ready: !visible.is_empty() && ready_count == visible.len(),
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
        st
    }

    pub(super) fn draw_multi_tiles(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        slot: &PaneSlot,
        prep: &PreparedPane,
        vp: (u32, u32, u32, u32),
        full_size: Option<(u32, u32)>,
    ) {
        // Fill the full pane surround background once, then draw each visible tile.
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &slot.bg_bind, &[]);
        pass.draw(0..3, 0..1);

        let bound_x1 = full_size.map_or(vp.0.saturating_add(vp.2), |(fw, _)| (vp.0 + vp.2).min(fw));
        let bound_y1 = full_size.map_or(vp.1.saturating_add(vp.3), |(_, fh)| (vp.1 + vp.3).min(fh));
        for tile in &prep.multi_tiles {
            let ts = viewport_scissor(tile.sub_rect);
            let x0 = ts.0.max(vp.0).min(bound_x1);
            let y0 = ts.1.max(vp.1).min(bound_y1);
            let x1 = ts.0.saturating_add(ts.2).min(bound_x1);
            let y1 = ts.1.saturating_add(ts.3).min(bound_y1);
            let tw = ts.2.min(bound_x1.saturating_sub(ts.0));
            let th = ts.3.min(bound_y1.saturating_sub(ts.1));
            if x1 > x0 && y1 > y0 && tw > 0 && th > 0 {
                pass.set_viewport(ts.0 as f32, ts.1 as f32, tw as f32, th as f32, 0.0, 1.0);
                pass.set_scissor_rect(x0, y0, x1 - x0, y1 - y0);
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &tile.bind, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        let restore_w = bound_x1.saturating_sub(vp.0);
        let restore_h = bound_y1.saturating_sub(vp.1);
        if restore_w > 0 && restore_h > 0 {
            pass.set_viewport(vp.0 as f32, vp.1 as f32, restore_w as f32, restore_h as f32, 0.0, 1.0);
            pass.set_scissor_rect(vp.0, vp.1, restore_w, restore_h);
        }
    }
}
