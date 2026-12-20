//! Frame preparation, render pass encoding, and selection-ring fade animations.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use crate::cache::{cells_per_page, class_for};
use crate::layout::Placed;
use crate::loader::{Request, lock};
use crate::model::View;

use super::uniforms::{Uniforms, build_view_instances, make_instance_buffer, ms};
use super::{FrameStats, GridRenderer};

impl GridRenderer {
    /// All CPU work for one frame: what is visible, instance data, and the
    /// next wanted list. `viewport_px` is the size of the target area.
    pub fn prepare(&mut self, view: &View, viewport_px: (f32, f32)) -> FrameStats {
        let started = Instant::now();
        let mut stats = FrameStats::default();
        // Before reading the cache: anything settling after this point
        // makes `needs_frame` ask for one more frame.
        self.settled_seen = self.loader.settled_count();
        let uploads = self.loader.upload_count();
        self.frame += 1;
        self.clock.store(self.frame, Ordering::Release);
        let base = self.frame * 4;
        let layout = &*view.layout;
        let items = &*view.items;

        if !self.items_seen.as_ref().is_some_and(|seen| Arc::ptr_eq(seen, &view.items)) {
            // New items: thumbnails missing before may exist now.
            self.loader.clear_failed();
            self.items_seen = Some(view.items.clone());
        }
        let current = lock(&self.cache).class;
        let class = class_for(layout.tile * view.scale, Some(current));
        if class != current {
            self.set_class(class);
        }

        let len = layout.viewport_len();
        let (from, to) = (view.scroll, view.scroll + len);
        let delta = view.scroll - self.last_scroll;
        if delta.abs() > 0.5 {
            self.direction = delta.signum();
        }
        self.last_scroll = view.scroll;

        // What is on screen, and the prefetch region around it, nearest first.
        self.visible.clear();
        let visible = &mut self.visible;
        layout.visit(from, to, |p| visible.push(p));
        self.region.clear();
        let region = &mut self.region;
        for p in &self.visible {
            if let Placed::Tile { index, .. } = p {
                region.push((*index, 3));
            }
        }
        let visible_tiles = region.len();
        let ahead = self.options.ahead * len;
        let behind = self.options.behind * len;
        let (ahead_range, behind_range) = if self.direction >= 0.0 {
            ((to, to + ahead), (from - behind, from))
        } else {
            ((from - ahead, from), (to, to + behind))
        };
        let mark = region.len();
        layout.visit(ahead_range.0, ahead_range.1, |p| {
            if let Placed::Tile { index, .. } = p {
                region.push((index, 2));
            }
        });
        if self.direction < 0.0 {
            region[mark..].reverse();
        }
        let mark = region.len();
        layout.visit(behind_range.0, behind_range.1, |p| {
            if let Placed::Tile { index, .. } = p {
                region.push((index, 1));
            }
        });
        if self.direction >= 0.0 {
            region[mark..].reverse();
        }
        stats.region_ms = ms(started);

        let mut cache = lock(&self.cache);
        let pool = &mut cache.pool;
        let show_original = view.show_original;
        // Never want more than the cache holds.
        let capacity = (pool.page_count() * cells_per_page(class)) as usize;
        let limit = (capacity * 9 / 10).max(visible_tiles);
        self.region.truncate(limit);
        for &(index, priority) in &self.region {
            if let Some(it) = items.get(index as usize) {
                pool.touch_variant(it.id, class, show_original, base + priority as u64);
            }
        }

        // Instances.
        let instances_started = Instant::now();
        self.instances.clear();
        self.rings.begin_frame();
        build_view_instances(
            0,
            &mut self.rings,
            view,
            viewport_px,
            &self.visible,
            class,
            base,
            self.options.colors,
            pool,
            &self.loader,
            &mut self.last_aspect,
            &mut self.instances,
            &mut stats,
        );
        self.rings.end_frame();
        stats.instances_ms = ms(instances_started);

        // The next wanted list.
        let wants_started = Instant::now();
        self.wants.clear();
        for &(index, priority) in &self.region {
            if let Some(it) = items.get(index as usize)
                && !pool.has_variant(it.id, class, show_original)
            {
                self.wants.push(Request { id: it.id, class, priority, original: show_original });
            }
        }
        drop(cache);
        stats.wanted = self.wants.len() as u32;
        self.loader.set_wanted(&self.wants);
        stats.wants_ms = ms(wants_started);

        // GPU data for `draw`.
        let u = Uniforms { size: [viewport_px.0.max(1.0), viewport_px.1.max(1.0)], _pad: [0.0; 2] };
        self.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&u));
        if self.instances.len() > self.instance_capacity {
            self.instance_capacity = self.instances.len().next_power_of_two();
            self.instance_buffer = make_instance_buffer(&self.device, self.instance_capacity);
        }
        self.queue.write_buffer(&self.instance_buffer, 0, bytemuck::cast_slice(&self.instances));
        self.drawn = self.instances.len() as u32;

        stats.uploads = (uploads - self.uploads_seen) as u32;
        self.uploads_seen = uploads;
        stats.class = class;
        // Keep drawing while something on screen is still coming.
        self.pending = (stats.missing > 0 || stats.stale > 0) && self.loader.busy();
        stats.prepare_ms = ms(started);
        self.stats = stats;
        stats
    }

    /// Prepares multiple independent grid panes in one frame, giving each pane
    /// its own uniform + instance GPU buffers while sharing the single GPU
    /// thumbnail texture-array cache and loader worker pool.
    ///
    /// Visible and prefetch windows across all panes are unioned when feeding
    /// the loader, with the first (focused) pane given the highest priority.
    pub fn prepare_viewports(&mut self, viewports: &[(u64, &View, mirume_gpu::PxRect)]) -> FrameStats {
        let started = Instant::now();
        let mut stats = FrameStats::default();
        self.settled_seen = self.loader.settled_count();
        let uploads = self.loader.upload_count();
        self.frame += 1;
        self.clock.store(self.frame, Ordering::Release);
        let base = self.frame * 4;

        if viewports.is_empty() {
            self.loader.set_wanted(&[]);
            self.pending = false;
            stats.prepare_ms = ms(started);
            self.stats = stats;
            return stats;
        }

        // Choose the sharpest size class needed by any active pane.
        let current = lock(&self.cache).class;
        let mut class = 2u8;
        for (_, view, rect) in viewports {
            if !rect.is_empty() {
                let c = class_for(view.layout.tile * view.scale, Some(current));
                class = class.min(c);
            }
        }
        if class != current {
            self.set_class(class);
        }

        // Collect per-pane visible lists and unioned wanted priorities.
        let mut per_pane_visible: Vec<Vec<Placed>> = Vec::with_capacity(viewports.len());
        let mut union_wants: Vec<(i64, bool, u8)> = Vec::new();
        let mut seen_want: HashMap<(i64, bool), usize> = HashMap::new();

        for (pane_idx, (vp_id, view, rect)) in viewports.iter().enumerate() {
            if rect.is_empty() {
                per_pane_visible.push(Vec::new());
                continue;
            }
            if pane_idx == 0 && !self.items_seen.as_ref().is_some_and(|seen| Arc::ptr_eq(seen, &view.items)) {
                self.loader.clear_failed();
                self.items_seen = Some(view.items.clone());
            }
            let layout = &*view.layout;
            let items = &*view.items;
            let len = layout.viewport_len();
            let (from, to) = (view.scroll, view.scroll + len);
            let direction = {
                let st = self.viewports.get_mut(vp_id);
                if let Some(vp) = st {
                    let delta = view.scroll - vp.last_scroll;
                    if delta.abs() > 0.5 {
                        vp.direction = delta.signum();
                    }
                    vp.last_scroll = view.scroll;
                    vp.direction
                } else {
                    1.0
                }
            };

            let mut vis = Vec::new();
            layout.visit(from, to, |p| vis.push(p));

            let vis_prio = if pane_idx == 0 { 3u8 } else { 2u8 };
            let ahead_prio = if pane_idx == 0 { 2u8 } else { 1u8 };
            let behind_prio = 1u8;
            let orig = view.show_original;

            let mut add_want = |index: u32, prio: u8| {
                if let Some(it) = items.get(index as usize) {
                    let key = (it.id, orig);
                    if let Some(&pos) = seen_want.get(&key) {
                        if prio > union_wants[pos].2 {
                            union_wants[pos].2 = prio;
                        }
                    } else {
                        seen_want.insert(key, union_wants.len());
                        union_wants.push((it.id, orig, prio));
                    }
                }
            };

            for p in &vis {
                if let Placed::Tile { index, .. } = *p {
                    add_want(index, vis_prio);
                }
            }
            let ahead = self.options.ahead * len;
            let behind = self.options.behind * len;
            let (ahead_range, behind_range) = if direction >= 0.0 {
                ((to, to + ahead), (from - behind, from))
            } else {
                ((from - ahead, from), (to, to + behind))
            };
            let mut tmp = Vec::new();
            layout.visit(ahead_range.0, ahead_range.1, |p| {
                if let Placed::Tile { index, .. } = p {
                    tmp.push(index);
                }
            });
            if direction < 0.0 {
                tmp.reverse();
            }
            for index in tmp.drain(..) {
                add_want(index, ahead_prio);
            }
            layout.visit(behind_range.0, behind_range.1, |p| {
                if let Placed::Tile { index, .. } = p {
                    tmp.push(index);
                }
            });
            if direction >= 0.0 {
                tmp.reverse();
            }
            for index in tmp {
                add_want(index, behind_prio);
            }
            per_pane_visible.push(vis);
        }
        // Highest priority first, preserving insertion order within each tier.
        union_wants.sort_by_key(|a| std::cmp::Reverse(a.2));
        stats.region_ms = ms(started);

        let cache_arc = self.cache.clone();
        let mut cache = lock(&cache_arc);
        let cache_gen = cache.pool.generation;
        let capacity = (cache.pool.page_count() * cells_per_page(class)) as usize;
        let min_visible: usize = per_pane_visible.iter().map(Vec::len).sum();
        union_wants.truncate((capacity * 9 / 10).max(min_visible));
        for &(id, orig, prio) in &union_wants {
            cache.pool.touch_variant(id, class, orig, base + prio as u64);
        }

        // Build and upload each pane's own uniform & instance buffers.
        let instances_started = Instant::now();
        self.rings.begin_frame();
        for (pane_idx, (vp_id, view, rect)) in viewports.iter().enumerate() {
            let is_empty = rect.is_empty();
            if is_empty {
                let vp = self.ensure_viewport_state(*vp_id, *rect, view.scroll, cache_gen, &cache.texture);
                vp.drawn = 0;
                continue;
            }
            self.instances.clear();
            build_view_instances(
                *vp_id,
                &mut self.rings,
                view,
                (rect.w, rect.h),
                &per_pane_visible[pane_idx],
                class,
                base,
                self.options.colors,
                &mut cache.pool,
                &self.loader,
                &mut self.last_aspect,
                &mut self.instances,
                &mut stats,
            );
            let instance_len = self.instances.len();
            let u = Uniforms { size: [rect.w.max(1.0), rect.h.max(1.0)], _pad: [0.0; 2] };
            let _ = self.ensure_viewport_state(*vp_id, *rect, view.scroll, cache_gen, &cache.texture);
            let vp = self.viewports.get_mut(vp_id).expect("viewport state just ensured");
            self.queue.write_buffer(&vp.uniforms, 0, bytemuck::bytes_of(&u));
            if instance_len > vp.instance_capacity {
                vp.instance_capacity = instance_len.next_power_of_two();
                vp.instance_buffer = make_instance_buffer(&self.device, vp.instance_capacity);
            }
            self.queue.write_buffer(&vp.instance_buffer, 0, bytemuck::cast_slice(&self.instances));
            vp.drawn = instance_len as u32;
        }
        self.rings.end_frame();
        stats.instances_ms = ms(instances_started);

        let wants_started = Instant::now();
        self.wants.clear();
        for &(id, orig, priority) in &union_wants {
            if !cache.pool.has_variant(id, class, orig) {
                self.wants.push(Request { id, class, priority, original: orig });
            }
        }
        drop(cache);
        stats.wanted = self.wants.len() as u32;
        self.loader.set_wanted(&self.wants);
        stats.wants_ms = ms(wants_started);

        stats.uploads = (uploads - self.uploads_seen) as u32;
        self.uploads_seen = uploads;
        stats.class = class;
        self.pending = (stats.missing > 0 || stats.stale > 0) && self.loader.busy();
        stats.prepare_ms = ms(started);
        self.stats = stats;
        stats
    }

    /// Draws the prepared frame into a pass whose viewport is the grid's area.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        if self.drawn == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, self.instance_buffer.slice(..));
        pass.draw(0..4, 0..self.drawn);
    }

    /// Draws a single pane prepared via [`Self::prepare_viewports`] into `pass`,
    /// setting and then restoring viewport and scissor rectangles against `full_size`.
    pub fn draw_viewport(&self, pass: &mut wgpu::RenderPass<'_>, id: u64, full_size: (u32, u32)) {
        let Some(vp) = self.viewports.get(&id) else { return };
        if vp.drawn == 0 || vp.rect.is_empty() || full_size.0 == 0 || full_size.1 == 0 {
            return;
        }
        let fw = full_size.0 as f32;
        let fh = full_size.1 as f32;
        let x0 = vp.rect.x.clamp(0.0, fw).floor();
        let y0 = vp.rect.y.clamp(0.0, fh).floor();
        let x1 = (vp.rect.x + vp.rect.w).clamp(x0, fw).floor();
        let y1 = (vp.rect.y + vp.rect.h).clamp(y0, fh).floor();
        let w = (x1 - x0).max(0.0);
        let h = (y1 - y0).max(0.0);
        if w < 1.0 || h < 1.0 {
            return;
        }
        pass.set_viewport(x0, y0, w, h, 0.0, 1.0);
        pass.set_scissor_rect(x0 as u32, y0 as u32, w as u32, h as u32);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &vp.bind_group, &[]);
        pass.set_vertex_buffer(0, vp.instance_buffer.slice(..));
        pass.draw(0..4, 0..vp.drawn);
        pass.set_viewport(0.0, 0.0, fw, fh, 0.0, 1.0);
        pass.set_scissor_rect(0, 0, full_size.0, full_size.1);
    }
}

/// Seconds a selection ring takes to fade in or out.
const RING_FADE_SECS: f32 = 0.12;

/// Eases selection rings in and out instead of snapping them.
///
/// Rings of tiles that *become* selected or deselected while on screen fade;
/// a selected tile that merely scrolls into view appears fully drawn.
#[derive(Default)]
pub(super) struct RingFade {
    pub(super) levels: HashMap<(u64, u32), (f32, u64)>,
    selections: HashMap<u64, usize>,
    last: Option<Instant>,
    pub(super) dt: f32,
    generation: u64,
    /// A fade is still running (keeps the render thread drawing).
    pub(super) active: bool,
    running: bool,
}

impl RingFade {
    pub(super) fn begin_frame(&mut self) {
        let now = Instant::now();
        self.dt = self
            .last
            .map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f32().clamp(0.0, 0.05));
        self.last = Some(now);
        self.generation += 1;
        self.running = false;
    }

    pub(super) fn end_frame(&mut self) {
        let generation = self.generation;
        self.levels.retain(|_, (_, seen)| *seen == generation);
        self.active = self.running;
        if !self.active {
            // Idle: the next frame must not inherit a long gap as `dt`.
            self.last = None;
        }
    }

    /// Notes this scope's selection identity; `true` when it changed since last frame.
    pub(super) fn begin_scope(&mut self, scope: u64, selection_id: usize) -> bool {
        self.selections
            .insert(scope, selection_id)
            .is_some_and(|prev| prev != selection_id)
    }

    /// Ring opacity `0..=1` for one tile this frame.
    pub(super) fn level(&mut self, scope: u64, index: u32, want: bool, sel_changed: bool) -> f32 {
        let target = if want { 1.0 } else { 0.0 };
        let generation = self.generation;
        let step = self.dt / RING_FADE_SECS;
        match self.levels.get_mut(&(scope, index)) {
            Some((level, seen)) => {
                *seen = generation;
                if *level < target {
                    *level = (*level + step).min(target);
                } else if *level > target {
                    *level = (*level - step).max(target);
                }
                let l = *level;
                if l != target {
                    self.running = true;
                }
                if l <= 0.0 && !want {
                    self.levels.remove(&(scope, index));
                }
                // Ease-out so the ring lands softly.
                1.0 - (1.0 - l) * (1.0 - l)
            }
            None if want => {
                let start = if sel_changed { 0.0 } else { 1.0 };
                self.levels.insert((scope, index), (start, generation));
                if start < 1.0 {
                    self.running = true;
                }
                1.0 - (1.0 - start) * (1.0 - start)
            }
            None => 0.0,
        }
    }
}
