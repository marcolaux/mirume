//! Extended GPU develop graph: stage-specific sub-hash caching, NR/dehaze/monochrome/detail,
//! layer masks & compositor, LookMatch, and live viewport preparation/drawing.

use std::sync::Arc;

use mirume_gpu::wgpu;
use sha2::{Digest, Sha256};

use super::pipelines::{bind, groups, view_of};
use super::{
    DevelopEngine, DevelopView, ExtendedCache, PrepareStats, StageCacheSlot, WorkingTex,
};
use crate::cpu::{MomentsQuality, mip_level_count};
use crate::optics::OpticsUniforms;
use crate::params::{
    DevelopPlan, DevelopUniforms, StageFlags, effective_base_characteristics,
};
use crate::pointwise::Stage3Plan;
use crate::recipe::EditRecipe;

impl DevelopEngine {
    fn hash_stage1_lens(
        &self,
        w: u32,
        h: u32,
        has_pre_lens: bool,
        lu: Option<&OpticsUniforms>,
    ) -> [u8; 32] {
        let mut hsh = Sha256::new();
        hsh.update(b"s1_lens");
        hsh.update(self.source_tag.to_le_bytes());
        hsh.update(w.to_le_bytes());
        hsh.update(h.to_le_bytes());
        hsh.update([u8::from(has_pre_lens)]);
        if let Some(u) = lu {
            hsh.update(bytemuck::bytes_of(u));
        }
        hsh.finalize().into()
    }

    fn hash_stage2a_nr_moire(stage1_key: &[u8; 32], flags: StageFlags, norm: &EditRecipe) -> [u8; 32] {
        let mut hsh = Sha256::new();
        hsh.update(b"s2a_nr_moire");
        hsh.update(stage1_key);
        hsh.update([u8::from(flags.has_noise_reduction), u8::from(flags.has_moire)]);
        if flags.has_noise_reduction
            && let Some(nr) = norm.noise_reduction
        {
            for opt in [nr.luminance, nr.color, nr.detail] {
                match opt {
                    Some(v) => {
                        hsh.update([1u8]);
                        hsh.update(v.to_bits().to_le_bytes());
                    }
                    None => hsh.update([0u8]),
                }
            }
        }
        if flags.has_moire
            && let Some(m) = norm.moire
        {
            match m.amount {
                Some(v) => {
                    hsh.update([1u8]);
                    hsh.update(v.to_bits().to_le_bytes());
                }
                None => hsh.update([0u8]),
            }
        }
        hsh.finalize().into()
    }

    fn hash_stage2b_pre_core(stage2a_key: &[u8; 32], flags: StageFlags, norm: &EditRecipe, dehaze_gain: f32) -> [u8; 32] {
        let mut hsh = Sha256::new();
        hsh.update(b"s2b_pre_core");
        hsh.update(stage2a_key);
        hsh.update([u8::from(flags.has_dehaze)]);
        if flags.has_dehaze
            && let Some(dh) = norm.dehaze
        {
            hsh.update(dh.amount.to_bits().to_le_bytes());
            hsh.update(dehaze_gain.to_bits().to_le_bytes());
        }
        hsh.finalize().into()
    }

    fn hash_stage2c_core(stage2b_key: &[u8; 32], plan: &DevelopPlan, core_u: &DevelopUniforms) -> [u8; 32] {
        // Zero fields that Core does not read when handled by downstream stages (Stage 3, Finish,
        // or LayerCompositor) so editing layers/vignette/grain/Stage-3 never busts s2c_key or s3b_key!
        let mut u = *core_u;
        if u.grain_layers[3] == 0.0 {
            u.layers = bytemuck::Zeroable::zeroed();
        }
        if u.vignette[0] == 0.0 {
            u.vignette = [0.0; 4];
        }
        if u.grain_layers[0] == 0.0 {
            u.grain_layers[0] = 0.0;
            u.grain_layers[1] = 0.0;
            u.grain_layers[2] = 0.0;
        }
        if u.levels1[1] == 0.0 && u.levels1[2] == 0.0 {
            u.tone_lut = [[0.0; 4]; crate::params::CURVE_LUT_LEN];
        }
        if u.levels1[3] == 0.0 {
            u.bw0 = [0.0; 4];
            u.bw1 = [0.0; 4];
            u.bw_tint[0] = 0.0;
            u.bw_tint[1] = 0.0;
            u.bw_tint[2] = 0.0;
        }
        let mut hsh = Sha256::new();
        hsh.update(b"s2c_core");
        hsh.update(stage2b_key);
        hsh.update(bytemuck::bytes_of(&u));
        hsh.update(plan.guided_radius.to_bits().to_le_bytes());
        hsh.update(plan.guided_eps.to_bits().to_le_bytes());
        hsh.update([u8::from(plan.plain_blur), u8::from(plan.llap_active)]);
        hsh.update(plan.llap_sigma_r.to_bits().to_le_bytes());
        hsh.finalize().into()
    }

    fn hash_stage3b_pre_compositor(
        core_key: &[u8; 32],
        flags: StageFlags,
        norm: &EditRecipe,
        stage3: &Stage3Plan,
        orientation: u16,
    ) -> [u8; 32] {
        let mut hsh = Sha256::new();
        hsh.update(b"s3b_pre_compositor");
        hsh.update(core_key);
        hsh.update([
            u8::from(flags.has_adaptive_tone),
            u8::from(flags.has_monochrome_structure),
            u8::from(stage3.stage3_active),
            u8::from(flags.has_smoothing),
        ]);
        hsh.update(orientation.to_le_bytes());
        if flags.has_adaptive_tone
            && let Some(at) = norm.adaptive_tone
        {
            for v in [at.dynamic_brightness, at.amplify_whites, at.amplify_blacks, at.soft_contrast] {
                hsh.update(v.to_bits().to_le_bytes());
            }
        }
        if flags.has_monochrome_structure
            && let Some(m) = norm.monochrome
        {
            for v in [
                m.structure,
                m.structure_shadows,
                m.structure_midtones,
                m.structure_highlights,
                m.fine_structure,
            ] {
                hsh.update(v.to_bits().to_le_bytes());
            }
        }
        if stage3.stage3_active {
            let mut u = stage3.uniforms;
            u.fin_frame = [0.0; 4];
            u.fin_vig = [0.0; 4];
            u.fin_cg = [0.0; 4];
            u.fin_grain = [0.0; 4];
            u.burn_strength = [0.0; 4];
            u.burn_low = [0.0; 4];
            u.burn_high = [0.0; 4];
            hsh.update(bytemuck::bytes_of(&u));
            hsh.update(bytemuck::cast_slice(&stage3.tone_lut.data));
            hsh.update(bytemuck::cast_slice(&stage3.base_lut[..]));
            hsh.update(bytemuck::cast_slice(&stage3.color_lut.data));
            for (d, dom, int_bits) in stage3.lut_stack.cache_key() {
                hsh.update(d.as_bytes());
                hsh.update(dom.to_le_bytes());
                hsh.update(int_bits.to_le_bytes());
            }
        }
        if flags.has_smoothing
            && let Some(sm) = norm.smoothing
        {
            hsh.update(sm.amount.to_bits().to_le_bytes());
            hsh.update(sm.texture.to_bits().to_le_bytes());
        }
        hsh.finalize().into()
    }

    #[allow(clippy::too_many_arguments)]
    fn hash_stage4c_pre_finish(
        &self,
        core_key: &[u8; 32],
        flags: StageFlags,
        norm: &EditRecipe,
        stage3: &Stage3Plan,
        orientation: u16,
    ) -> [u8; 32] {
        let mut hsh = Sha256::new();
        hsh.update(b"s4c_pre_finish");
        hsh.update(core_key);
        hsh.update([
            u8::from(flags.has_adaptive_tone),
            u8::from(flags.has_monochrome_structure),
            u8::from(stage3.stage3_active),
            u8::from(flags.has_smoothing),
            u8::from(flags.has_compositor_layers),
            u8::from(flags.has_sharpening),
            u8::from(flags.has_purple_fringe),
            u8::from(flags.has_geometry),
        ]);
        hsh.update(orientation.to_le_bytes());
        if flags.has_adaptive_tone
            && let Some(at) = norm.adaptive_tone
        {
            for v in [at.dynamic_brightness, at.amplify_whites, at.amplify_blacks, at.soft_contrast] {
                hsh.update(v.to_bits().to_le_bytes());
            }
        }
        if flags.has_monochrome_structure
            && let Some(m) = norm.monochrome
        {
            for v in [
                m.structure,
                m.structure_shadows,
                m.structure_midtones,
                m.structure_highlights,
                m.fine_structure,
            ] {
                hsh.update(v.to_bits().to_le_bytes());
            }
        }
        if stage3.stage3_active {
            // Hash Stage 3 uniforms with Finish fields zeroed so Vignette/BurnEdges/Grain drags hit this cache!
            let mut u = stage3.uniforms;
            u.fin_frame = [0.0; 4];
            u.fin_vig = [0.0; 4];
            u.fin_cg = [0.0; 4];
            u.fin_grain = [0.0; 4];
            u.burn_strength = [0.0; 4];
            u.burn_low = [0.0; 4];
            u.burn_high = [0.0; 4];
            hsh.update(bytemuck::bytes_of(&u));
            hsh.update(bytemuck::cast_slice(&stage3.tone_lut.data));
            hsh.update(bytemuck::cast_slice(&stage3.base_lut[..]));
            hsh.update(bytemuck::cast_slice(&stage3.color_lut.data));
            for (d, dom, int_bits) in stage3.lut_stack.cache_key() {
                hsh.update(d.as_bytes());
                hsh.update(dom.to_le_bytes());
                hsh.update(int_bits.to_le_bytes());
            }
        }
        if flags.has_smoothing
            && let Some(sm) = norm.smoothing
        {
            hsh.update(sm.amount.to_bits().to_le_bytes());
            hsh.update(sm.texture.to_bits().to_le_bytes());
        }
        if flags.has_compositor_layers || self.mask_overlay.active_layer_index.is_some() {
            hsh.update(self.external_masks_tag.to_le_bytes());
            if let Ok(bytes) = serde_json::to_vec(&norm.effective_mask_layers()) {
                hsh.update(&bytes);
            }
            if let Some(idx) = self.mask_overlay.active_layer_index {
                hsh.update([1u8]);
                hsh.update((idx as u64).to_le_bytes());
                for c in self.mask_overlay.color {
                    hsh.update(c.to_bits().to_le_bytes());
                }
            } else {
                hsh.update([0u8]);
            }
        }
        if flags.has_sharpening {
            let structure = crate::params::structure_amount(norm).unwrap_or(0.0);
            hsh.update(structure.to_bits().to_le_bytes());
            let (fine, range_sigma) = crate::params::clarity_fine_band(norm).unwrap_or((0.0, 0.0));
            hsh.update(fine.to_bits().to_le_bytes());
            hsh.update(range_sigma.to_bits().to_le_bytes());
            if let Some(sh) = norm.sharpening {
                for v in [sh.amount, sh.radius, sh.threshold, sh.halo_suppression] {
                    hsh.update(v.to_bits().to_le_bytes());
                }
            }
        }
        if flags.has_purple_fringe
            && let Some(pf) = norm.purple_fringe
        {
            hsh.update(pf.amount.to_bits().to_le_bytes());
        }
        if flags.has_geometry {
            if let Some(g) = norm.geometry
                && let Ok(bytes) = serde_json::to_vec(&g)
            {
                hsh.update(&bytes);
            }
            if let Some(k) = norm.keystone
                && let Ok(bytes) = serde_json::to_vec(&k)
            {
                hsh.update(&bytes);
            }
        }
        hsh.finalize().into()
    }

    fn release_working(&mut self, wt: WorkingTex) {
        if let WorkingTex::Owned(tex) = wt {
            // Only pool Rgba16Float intermediates; temporary Rgba32Float spatial outputs drop immediately.
            if tex.format() == wgpu::TextureFormat::Rgba16Float {
                self.tex_pool.release(tex);
            }
        }
    }

    fn working_view(&self, wt: &WorkingTex) -> Option<wgpu::TextureView> {
        let loaded = self.active.as_ref()?;
        match wt {
            WorkingTex::Source => Some(loaded.source.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: 0,
                mip_level_count: Some(1),
                ..Default::default()
            })),
            WorkingTex::Cached(slot) => loaded.stage_caches.get_tex(*slot).map(view_of),
            WorkingTex::Owned(tex) => Some(view_of(tex)),
        }
    }

    fn store_in_stage_cache(
        &mut self,
        slot: StageCacheSlot,
        key: [u8; 32],
        dims: (u32, u32),
        wt: WorkingTex,
    ) -> WorkingTex {
        let tex_f16 = match wt {
            WorkingTex::Owned(tex) if tex.format() == wgpu::TextureFormat::Rgba16Float => tex,
            WorkingTex::Owned(tex) => {
                // Convert Rgba32Float spatial/compositor output to half-VRAM Rgba16Float for caching.
                let f16 = self.blit_to_pooled_f16(&tex, dims.0, dims.1, "stage cache f16");
                drop(tex);
                f16
            }
            other => return other,
        };
        if let Some(loaded) = self.active.as_mut() {
            let old = match slot {
                StageCacheSlot::Stage1Lens => loaded.stage_caches.stage1_lens.replace((key, tex_f16)).map(|(_, t)| t),
                StageCacheSlot::Stage2aNrMoire => {
                    loaded.stage_caches.stage2a_nr_moire.replace((key, tex_f16)).map(|(_, t)| t)
                }
                StageCacheSlot::Stage2bPreCore => {
                    loaded.stage_caches.stage2b_pre_core.replace((key, tex_f16)).map(|(_, t)| t)
                }
                StageCacheSlot::Stage2cCore => {
                    loaded.stage_caches.stage2c_core.replace((key, tex_f16)).map(|(_, t)| t)
                }
                StageCacheSlot::Stage3bPreCompositor => loaded
                    .stage_caches
                    .stage3b_pre_compositor
                    .replace((key, dims, tex_f16))
                    .map(|(_, _, t)| t),
                StageCacheSlot::Stage4cPreFinish => loaded
                    .stage_caches
                    .stage4c_pre_finish
                    .replace((key, dims, tex_f16))
                    .map(|(_, _, t)| t),
            };
            if let Some(old_tex) = old {
                self.tex_pool.release(old_tex);
            }
            return WorkingTex::Cached(slot);
        }
        WorkingTex::Owned(tex_f16)
    }

    /// Executes the full GPU Stage 1 -> Stage 2A/2B -> Core -> Stage 3 -> Detail -> Geometry -> Finish
    /// pipeline matching `cpu::render_cpu_with_context` instruction-for-instruction, using pooled
    /// `Rgba16Float` intermediates, stage-specific sub-hash caching, and pure-GPU TonalityProtection.
    pub(super) fn run_extended_gpu(&mut self, recipe: &EditRecipe) -> Option<(wgpu::Texture, u32, u32)> {
        let norm = crate::params::normalized_for_source(recipe, self.is_raw, self.monochrome_sensor);
        let has_dng = self.dng_optics.as_ref().is_some_and(|d| !d.is_empty());
        let flags = StageFlags::from_recipe_with_source(recipe, has_dng, self.is_raw, self.monochrome_sensor);
        let plan = DevelopPlan::from_recipe_with_source(recipe, self.is_raw, self.as_shot_wb);

        let (src_w, src_h, orientation) = {
            let loaded = self.active.as_ref()?;
            (loaded.width, loaded.height, loaded.orientation)
        };
        let px_count = u64::from(src_w) * u64::from(src_h);
        // Keep steady-state VRAM well below 3 GB even on 100 MP frames (>50 MP caches at most 1 checkpoint).
        let allow_fine_caches = px_count <= 25_000_000;
        let allow_mid_caches = px_count <= 50_000_000;

        let (_, _, _, vendor_lens) = effective_base_characteristics(recipe, self.is_raw);
        let lens_uniforms = if flags.has_pre_lens {
            let lu = OpticsUniforms::for_lens(src_w, src_h, norm.lens.as_ref(), self.dng_optics.as_ref(), vendor_lens);
            lu.is_lens_active().then_some(lu)
        } else {
            None
        };
        let has_pre_lens_active = lens_uniforms.is_some();
        let has_stage2a_active = flags.has_noise_reduction || flags.has_moire;
        let has_stage2b_active = flags.has_dehaze;
        let has_any_pre_core = has_pre_lens_active || has_stage2a_active || has_stage2b_active;

        let core_u = plan.uniforms_for_extended_core(flags);
        let mut stage3 = Stage3Plan::from_recipe_with_source(
            recipe,
            self.lut_resolver.as_deref(),
            flags.stage3_handles_tone_lut(),
            flags.stage3_handles_bw(),
            flags.has_extended_finish,
            self.is_raw,
        );
        if let Some(curve) = &self.base_curve {
            stage3.base_lut = Arc::clone(curve);
        }

        let has_layers = flags.has_compositor_layers || self.mask_overlay.active_layer_index.is_some();
        let s1_key = self.hash_stage1_lens(src_w, src_h, has_pre_lens_active, lens_uniforms.as_ref());
        let s2a_key = Self::hash_stage2a_nr_moire(&s1_key, flags, &norm);
        let dehaze_gain = crate::params::dehaze_scene_gain(recipe, self.is_raw);
        let s2b_key = Self::hash_stage2b_pre_core(&s2a_key, flags, &norm, dehaze_gain);
        let s2c_key = Self::hash_stage2c_core(&s2b_key, &plan, &core_u);
        let s3b_key = Self::hash_stage3b_pre_compositor(&s2c_key, flags, &norm, &stage3, orientation);
        let s4c_key = self.hash_stage4c_pre_finish(&s2c_key, flags, &norm, &stage3, orientation);

        // Fast-path: check downstream-most cached checkpoints first so Stage 3/4 drags skip upstream stages!
        if stage3.finish_active
            && let Some((cw, ch)) = self
                .active
                .as_ref()
                .and_then(|a| a.stage_caches.stage4c_pre_finish.as_ref())
                .filter(|(k, _, _)| *k == s4c_key)
                .map(|(_, dims, _)| *dims)
        {
            self.stage_cache_stats.stage4c_pre_finish_hits += 1;
            let dst = self
                .tex_pool
                .acquire(&self.device, "ext finish", (cw, ch), wgpu::TextureFormat::Rgba16Float);
            let sv = self.working_view(&WorkingTex::Cached(StageCacheSlot::Stage4cPreFinish))?;
            let dv = view_of(&dst);
            let mut enc = self.device.create_command_encoder(&Default::default());
            self.encode_finish_f16(&mut enc, &sv, &dv, cw, ch, &stage3, 1.0);
            self.queue.submit([enc.finish()]);
            return Some((dst, cw, ch));
        }

        let mut cur_w = src_w;
        let mut cur_h = src_h;
        let mut cur = WorkingTex::Source;
        let mut remaining_orientation = orientation;

        // Pre-Compositor cache hit: skips Stage 1, 2a, 2b, Core, Stage 3, pre-layer EXIF orient,
        // and global smoothing completely on every layer slider drag tick (even on >50 MP frames)!
        let s3b_hit_dims = has_layers
            .then(|| {
                self.active
                    .as_ref()
                    .and_then(|a| a.stage_caches.stage3b_pre_compositor.as_ref())
                    .filter(|(k, _, _)| *k == s3b_key)
                    .map(|(_, dims, _)| *dims)
            })
            .flatten();

        if let Some((cw, ch)) = s3b_hit_dims {
            self.stage_cache_stats.stage3b_pre_compositor_hits += 1;
            if has_pre_lens_active {
                self.stage_cache_stats.stage1_lens_hits += 1;
            }
            if has_stage2a_active {
                self.stage_cache_stats.stage2a_nr_moire_hits += 1;
            }
            if has_any_pre_core {
                self.stage_cache_stats.stage2b_pre_core_hits += 1;
            }
            self.stage_cache_stats.stage2c_core_hits += 1;
            cur = WorkingTex::Cached(StageCacheSlot::Stage3bPreCompositor);
            cur_w = cw;
            cur_h = ch;
            remaining_orientation = 1;
        } else {
        let s2c_hit = self
            .active
            .as_ref()
            .and_then(|a| a.stage_caches.stage2c_core.as_ref())
            .is_some_and(|(k, _)| *k == s2c_key);

        if s2c_hit {
            self.stage_cache_stats.stage2c_core_hits += 1;
            if has_pre_lens_active {
                self.stage_cache_stats.stage1_lens_hits += 1;
            }
            if has_stage2a_active {
                self.stage_cache_stats.stage2a_nr_moire_hits += 1;
            }
            if has_any_pre_core {
                self.stage_cache_stats.stage2b_pre_core_hits += 1;
            }
            cur = WorkingTex::Cached(StageCacheSlot::Stage2cCore);
        } else {
            let s2b_hit = has_any_pre_core
                && self
                    .active
                    .as_ref()
                    .and_then(|a| a.stage_caches.stage2b_pre_core.as_ref())
                    .is_some_and(|(k, _)| *k == s2b_key);

            if s2b_hit {
                self.stage_cache_stats.stage2b_pre_core_hits += 1;
                if has_pre_lens_active {
                    self.stage_cache_stats.stage1_lens_hits += 1;
                }
                if has_stage2a_active {
                    self.stage_cache_stats.stage2a_nr_moire_hits += 1;
                }
                cur = WorkingTex::Cached(StageCacheSlot::Stage2bPreCore);
            } else {
                let s2a_hit = has_stage2a_active
                    && self
                        .active
                        .as_ref()
                        .and_then(|a| a.stage_caches.stage2a_nr_moire.as_ref())
                        .is_some_and(|(k, _)| *k == s2a_key);

                if s2a_hit {
                    self.stage_cache_stats.stage2a_nr_moire_hits += 1;
                    if has_pre_lens_active {
                        self.stage_cache_stats.stage1_lens_hits += 1;
                    }
                    cur = WorkingTex::Cached(StageCacheSlot::Stage2aNrMoire);
                } else {
                    // 1. Pre-tone Lens Correction (DNG + manual).
                    if let Some(lu) = lens_uniforms.as_ref() {
                        let s1_hit = self
                            .active
                            .as_ref()
                            .and_then(|a| a.stage_caches.stage1_lens.as_ref())
                            .is_some_and(|(k, _)| *k == s1_key);
                        if s1_hit {
                            self.stage_cache_stats.stage1_lens_hits += 1;
                            cur = WorkingTex::Cached(StageCacheSlot::Stage1Lens);
                        } else {
                            let src_v = self.working_view(&cur)?;
                            let dst = self.tex_pool.acquire(
                                &self.device,
                                "ext lens",
                                (cur_w, cur_h),
                                wgpu::TextureFormat::Rgba16Float,
                            );
                            let dst_v = view_of(&dst);
                            let mut enc = self.device.create_command_encoder(&Default::default());
                            self.encode_optics_lens_f16(&mut enc, &src_v, &dst_v, cur_w, cur_h, lu);
                            self.queue.submit([enc.finish()]);
                            self.release_working(cur);
                            cur = WorkingTex::Owned(dst);
                            if allow_fine_caches {
                                cur = self.store_in_stage_cache(StageCacheSlot::Stage1Lens, s1_key, (cur_w, cur_h), cur);
                            }
                        }
                    }

                    // 2a. Pre-tone Spatial Passes: NoiseReduction & Moire.
                    let mut ran_2a = false;
                    if flags.has_noise_reduction
                        && let Some(nr) = norm.noise_reduction.as_ref()
                    {
                        let sv = self.working_view(&cur)?;
                        let mut enc = self.device.create_command_encoder(&Default::default());
                        if let Some(next) = self.pipes.spatial.encode_noise_reduction_cached(
                            &self.device,
                            &self.queue,
                            &mut enc,
                            &sv,
                            cur_w,
                            cur_h,
                            nr,
                            Some(s1_key),
                        ) {
                            self.queue.submit([enc.finish()]);
                            self.release_working(cur);
                            cur = WorkingTex::Owned(next);
                            ran_2a = true;
                        }
                    }
                    if flags.has_moire
                        && let Some(moire) = norm.moire.as_ref()
                    {
                        let sv = self.working_view(&cur)?;
                        let mut enc = self.device.create_command_encoder(&Default::default());
                        let next = self.pipes.spatial.encode_moire(
                            &self.device,
                            &self.queue,
                            &mut enc,
                            &sv,
                            cur_w,
                            cur_h,
                            moire,
                        );
                        self.queue.submit([enc.finish()]);
                        self.release_working(cur);
                        cur = WorkingTex::Owned(next);
                        ran_2a = true;
                    }
                    if ran_2a && allow_fine_caches {
                        cur = self.store_in_stage_cache(StageCacheSlot::Stage2aNrMoire, s2a_key, (cur_w, cur_h), cur);
                    }
                }

                // 2b. Pre-tone Spatial Pass: Dehaze.
                if flags.has_dehaze
                    && let Some(dh) = norm.dehaze.as_ref()
                {
                    let sv = self.working_view(&cur)?;
                    let next = self.pipes.spatial.run_dehaze_cached(
                        &self.device,
                        &self.queue,
                        &sv,
                        cur_w,
                        cur_h,
                        dh,
                        dehaze_gain,
                        Some(s2a_key),
                    );
                    self.release_working(cur);
                    cur = WorkingTex::Owned(next);
                }

                // Cache the pre-core checkpoint (even on 100 MP frames, this single Rgba16Float checkpoint
                // lets Exposure/Curves/LUT drags skip Lens + NR + Moire + Dehaze completely!).
                if has_any_pre_core && matches!(cur, WorkingTex::Owned(_)) {
                    cur = self.store_in_stage_cache(StageCacheSlot::Stage2bPreCore, s2b_key, (cur_w, cur_h), cur);
                }
            }

            // 3. Core Guided/Local-Laplacian Tone/HDR/Clarity/Layers pass.
            let core_out = match cur {
                WorkingTex::Cached(slot) => {
                    self.run_core_on_cached_slot(slot, s2b_key, cur_w, cur_h, &plan, core_u)?
                }
                WorkingTex::Owned(tex) => {
                    let cached = self.store_in_stage_cache(
                        StageCacheSlot::Stage2bPreCore,
                        s2b_key,
                        (cur_w, cur_h),
                        WorkingTex::Owned(tex),
                    );
                    match cached {
                        WorkingTex::Cached(slot) => {
                            self.run_core_on_cached_slot(slot, s2b_key, cur_w, cur_h, &plan, core_u)?
                        }
                        _ => return None,
                    }
                }
                WorkingTex::Source => {
                    let mut enc = self.device.create_command_encoder(&Default::default());
                    self.update_stages(&mut enc, &plan, MomentsQuality::Full);
                    self.queue.submit([enc.finish()]);

                    let out = self.tex_pool.acquire(
                        &self.device,
                        "ext core cached",
                        (cur_w, cur_h),
                        wgpu::TextureFormat::Rgba16Float,
                    );
                    let loaded = self.active.as_ref()?;
                    let mut u = core_u;
                    u.sizes = [
                        cur_w as f32,
                        cur_h as f32,
                        loaded.guided.proxy_size.0 as f32,
                        loaded.guided.proxy_size.1 as f32,
                    ];
                    u.view = [0.0, 0.0, 1.0, 0.0];
                    u.dest = [cur_w as f32, cur_h as f32, 1.0, 1.0];
                    self.queue.write_buffer(&self.uniforms_buf, 0, bytemuck::bytes_of(&u));

                    let ab_v = view_of(&loaded.guided.textures[2]);
                    let llap_v = view_of(&loaded.llap.collapse_pyr[0]);
                    let out_v = view_of(&out);
                    let bg = bind(
                        &self.device,
                        &self.pipes.export_f16.get_bind_group_layout(0),
                        &[
                            (0, self.uniforms_buf.as_entire_binding()),
                            (1, wgpu::BindingResource::TextureView(&loaded.source_all)),
                            (2, wgpu::BindingResource::TextureView(&ab_v)),
                            (3, wgpu::BindingResource::TextureView(&llap_v)),
                            (4, wgpu::BindingResource::TextureView(&out_v)),
                        ],
                    );
                    let mut enc2 = self.device.create_command_encoder(&Default::default());
                    {
                        let mut pass = enc2.begin_compute_pass(&Default::default());
                        pass.set_pipeline(&self.pipes.export_f16);
                        pass.set_bind_group(0, &bg, &[]);
                        let (fgx, fgy) = groups(cur_w, cur_h);
                        pass.dispatch_workgroups(fgx, fgy, 1);
                    }
                    self.queue.submit([enc2.finish()]);
                    out
                }
            };
            cur = WorkingTex::Owned(core_out);

            let has_downstream = flags.has_adaptive_tone
                || flags.has_monochrome_structure
                || stage3.stage3_active
                || flags.has_smoothing
                || flags.has_compositor_layers
                || self.mask_overlay.active_layer_index.is_some()
                || flags.has_sharpening
                || flags.has_purple_fringe
                || flags.has_geometry
                || orientation != 1
                || stage3.finish_active;
            // Cache Core output when budget allows (<= 50 MP, or > 50 MP when no pre-core checkpoint is held).
            if has_downstream && (allow_mid_caches || !has_any_pre_core) {
                cur = self.store_in_stage_cache(StageCacheSlot::Stage2cCore, s2c_key, (cur_w, cur_h), cur);
            }
        }

        // 3b. Monochrome AdaptiveTone + Structure (display-referred local stages):
        // On RAW sources with `BaseToneCurve::Auto`, apply the filmic curve first so AdaptiveTone
        // and MonochromeStructure see display-referred luminance (matching Swift's `CIRAWFilter`
        // order). Both stages and `TonalityProtection` extremes share `pre_mono_origin`.
        let mut pre_mono_origin: Option<WorkingTex> = None;
        if flags.has_adaptive_tone || flags.has_monochrome_structure {
            if stage3.uniforms.dims[2] > 0.5 {
                let mut base_plan = Stage3Plan::base_curve_only(stage3.uniforms.dims[2]);
                base_plan.base_lut = Arc::clone(&stage3.base_lut);
                let next = self.tex_pool.acquire(
                    &self.device,
                    "ext base curve",
                    (cur_w, cur_h),
                    wgpu::TextureFormat::Rgba16Float,
                );
                let sv = self.working_view(&cur)?;
                let dv = view_of(&next);
                let mut enc = self.device.create_command_encoder(&Default::default());
                self.encode_stage3_f16(&mut enc, &sv, None, &dv, cur_w, cur_h, &base_plan);
                self.queue.submit([enc.finish()]);
                self.release_working(cur);
                cur = WorkingTex::Owned(next);
                stage3.uniforms.dims[2] = 0.0;
            }
            let origin_tex = cur;
            let origin_v = self.working_view(&origin_tex)?;
            let mut next_cur: Option<WorkingTex> = None;
            if flags.has_adaptive_tone
                && let Some(at) = norm.adaptive_tone.as_ref()
            {
                let mut enc = self.device.create_command_encoder(&Default::default());
                let ad = self.pipes.spatial.encode_adaptive_tone(
                    &self.device,
                    &self.queue,
                    &mut enc,
                    &origin_v,
                    Some(&origin_v),
                    cur_w,
                    cur_h,
                    at,
                );
                self.queue.submit([enc.finish()]);
                next_cur = Some(WorkingTex::Owned(ad));
            }
            if flags.has_monochrome_structure
                && let Some(mono) = norm.monochrome.as_ref()
            {
                let sv = match &next_cur {
                    Some(wt) => self.working_view(wt)?,
                    None => self.working_view(&origin_tex)?,
                };
                let mut enc = self.device.create_command_encoder(&Default::default());
                let st = self.pipes.spatial.encode_monochrome_structure(
                    &self.device,
                    &self.queue,
                    &mut enc,
                    &sv,
                    Some(&origin_v),
                    cur_w,
                    cur_h,
                    mono,
                );
                self.queue.submit([enc.finish()]);
                if let Some(prev) = next_cur.take() {
                    self.release_working(prev);
                }
                next_cur = Some(WorkingTex::Owned(st));
            }
            drop(origin_v);
            match next_cur {
                Some(nc) => {
                    pre_mono_origin = Some(origin_tex);
                    cur = nc;
                }
                None => {
                    cur = origin_tex;
                }
            }
        }

        // 4. Stage 3 Pointwise (Base, ToneLut1024, ColorLut361, ColorBalance, Protection, LutStack, Toning).
        if stage3.stage3_active {
            let next = self.tex_pool.acquire(
                &self.device,
                "ext stage3",
                (cur_w, cur_h),
                wgpu::TextureFormat::Rgba16Float,
            );
            let sv = self.working_view(&cur)?;
            let ev = pre_mono_origin.as_ref().and_then(|o| self.working_view(o));
            let dv = view_of(&next);
            let mut enc = self.device.create_command_encoder(&Default::default());
            self.encode_stage3_f16(&mut enc, &sv, ev.as_ref(), &dv, cur_w, cur_h, &stage3);
            self.queue.submit([enc.finish()]);
            drop(ev);
            if let Some(orig) = pre_mono_origin.take() {
                self.release_working(orig);
            }
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
        } else if let Some(orig) = pre_mono_origin.take() {
            self.release_working(orig);
        }

        // 4b. Global 3-Band Skin Smoothing + Unlimited-Layer Compositor (upright EXIF-oriented space).
        if remaining_orientation != 1 && has_layers {
            let (gu, out_w, out_h) = OpticsUniforms::for_geometry(cur_w, cur_h, remaining_orientation, None, None);
            let next = self.tex_pool.acquire(
                &self.device,
                "ext pre-layer orient",
                (out_w, out_h),
                wgpu::TextureFormat::Rgba16Float,
            );
            let sv = self.working_view(&cur)?;
            let dv = view_of(&next);
            let mut enc = self.device.create_command_encoder(&Default::default());
            self.encode_optics_geom_f16(&mut enc, &sv, &dv, out_w, out_h, &gu);
            self.queue.submit([enc.finish()]);
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
            cur_w = out_w;
            cur_h = out_h;
            remaining_orientation = 1;
        }
        if flags.has_smoothing
            && let Some(sm) = norm.smoothing
        {
            let next = match &cur {
                WorkingTex::Source => {
                    let loaded = self.active.as_ref()?;
                    self.retouch_gpu
                        .apply_smoothing(&self.device, &self.queue, &loaded.source, cur_w, cur_h, sm)
                }
                WorkingTex::Cached(slot) => {
                    let loaded = self.active.as_ref()?;
                    let tex_ref = loaded.stage_caches.get_tex(*slot)?;
                    self.retouch_gpu
                        .apply_smoothing(&self.device, &self.queue, tex_ref, cur_w, cur_h, sm)
                }
                WorkingTex::Owned(tex) => {
                    self.retouch_gpu
                        .apply_smoothing(&self.device, &self.queue, tex, cur_w, cur_h, sm)
                }
            };
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
        }

        // Cache the pre-compositor Rgba16Float checkpoint even on >50 MP images when layers are active!
        if has_layers {
            match cur {
                WorkingTex::Owned(_) => {
                    cur = self.store_in_stage_cache(
                        StageCacheSlot::Stage3bPreCompositor,
                        s3b_key,
                        (cur_w, cur_h),
                        cur,
                    );
                }
                WorkingTex::Cached(StageCacheSlot::Stage3bPreCompositor) => {}
                WorkingTex::Source | WorkingTex::Cached(_) => {
                    if let Some(sv) = self.working_view(&cur) {
                        let dst = self.tex_pool.acquire(
                            &self.device,
                            "ext pre-compositor cache",
                            (cur_w, cur_h),
                            wgpu::TextureFormat::Rgba16Float,
                        );
                        let dv = view_of(&dst);
                        let mut enc = self.device.create_command_encoder(&Default::default());
                        self.encode_blit_f16(&mut enc, &sv, &dv, cur_w, cur_h);
                        self.queue.submit([enc.finish()]);
                        cur = self.store_in_stage_cache(
                            StageCacheSlot::Stage3bPreCompositor,
                            s3b_key,
                            (cur_w, cur_h),
                            WorkingTex::Owned(dst),
                        );
                    }
                }
            }
        }
        } // end `if s3b_hit_dims { ... } else { ... }`

        if has_layers {
            let mask_layers = norm.effective_mask_layers();
            if !mask_layers.is_empty() {
                let dst = {
                    let loaded_ref = self.active.as_ref()?;
                    let base_tex_ref: &wgpu::Texture = match &cur {
                        WorkingTex::Source => &loaded_ref.source,
                        WorkingTex::Cached(slot) => loaded_ref.stage_caches.get_tex(*slot)?,
                        WorkingTex::Owned(tex) => tex,
                    };
                    // Supply pre-Stage-3 color texture (before B&W / darkroom toning) whenever
                    // its dimensions match upright `(cur_w, cur_h)` so Control Point Color
                    // Selectivity and `ColorRange` sample original hues on B&W edits.
                    let orig_tex_ref: Option<&wgpu::Texture> = loaded_ref
                        .stage_caches
                        .get_tex(StageCacheSlot::Stage2cCore)
                        .or(Some(&loaded_ref.source))
                        .filter(|t| {
                            let sz = t.size();
                            sz.width == cur_w && sz.height == cur_h && !std::ptr::eq(*t, base_tex_ref)
                        });
                    let (layered_ref, stats) = self.compositor.composite_layers_from_gpu_texture(
                        &self.device,
                        &self.queue,
                        base_tex_ref,
                        orig_tex_ref,
                        cur_w,
                        cur_h,
                        self.source_tag,
                        s3b_key,
                        self.external_masks_tag,
                        &mask_layers,
                        self.external_masks.as_deref(),
                        self.active_layer_index,
                        self.mask_overlay,
                    );
                    self.last_compositor_stats = Some(stats);
                    let dst = self.tex_pool.acquire(
                        &self.device,
                        "ext layered f16",
                        (cur_w, cur_h),
                        wgpu::TextureFormat::Rgba16Float,
                    );
                    let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("ext layered f16"),
                    });
                    if layered_ref.format() == wgpu::TextureFormat::Rgba16Float {
                        enc.copy_texture_to_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: layered_ref,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            wgpu::TexelCopyTextureInfo {
                                texture: &dst,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            wgpu::Extent3d { width: cur_w, height: cur_h, depth_or_array_layers: 1 },
                        );
                    } else {
                        let sv = view_of(layered_ref);
                        let dv = view_of(&dst);
                        Self::encode_blit_f16_pipe(
                            &self.device,
                            &self.pipes.blit_f16,
                            &mut enc,
                            &sv,
                            &dv,
                            cur_w,
                            cur_h,
                        );
                    }
                    self.queue.submit([enc.finish()]);
                    dst
                };
                self.release_working(cur);
                cur = WorkingTex::Owned(dst);
            }
        }

        // 5. Post-pointwise Detail Passes (Sharpening, PurpleFringe).
        if flags.has_sharpening
            && let Some((amount, range_sigma)) = crate::params::clarity_fine_band(&norm)
        {
            let (sigma, fade) = crate::params::clarity_fine_sigma(cur_w, cur_h);
            let sv = self.working_view(&cur)?;
            let mut enc = self.device.create_command_encoder(&Default::default());
            let next = self.pipes.spatial.encode_structure(
                &self.device,
                &self.queue,
                &mut enc,
                &sv,
                cur_w,
                cur_h,
                amount * fade,
                sigma,
                range_sigma,
            );
            self.queue.submit([enc.finish()]);
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
        }
        if flags.has_sharpening
            && let Some(amount) = crate::params::structure_amount(&norm)
        {
            let sv = self.working_view(&cur)?;
            let mut enc = self.device.create_command_encoder(&Default::default());
            let next = self.pipes.spatial.encode_structure(
                &self.device,
                &self.queue,
                &mut enc,
                &sv,
                cur_w,
                cur_h,
                amount,
                crate::params::STRUCTURE_SIGMA_PX,
                0.0,
            );
            self.queue.submit([enc.finish()]);
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
        }
        if flags.has_sharpening
            && let Some(sh) = norm.sharpening.as_ref()
        {
            let sv = self.working_view(&cur)?;
            let mut enc = self.device.create_command_encoder(&Default::default());
            let next = self.pipes.spatial.encode_sharpening(
                &self.device,
                &self.queue,
                &mut enc,
                &sv,
                cur_w,
                cur_h,
                sh,
            );
            self.queue.submit([enc.finish()]);
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
        }
        if flags.has_purple_fringe
            && let Some(pf) = norm.purple_fringe.as_ref()
        {
            let sv = self.working_view(&cur)?;
            let mut enc = self.device.create_command_encoder(&Default::default());
            let next = self.pipes.spatial.encode_purple_fringe(
                &self.device,
                &self.queue,
                &mut enc,
                &sv,
                cur_w,
                cur_h,
                pf,
            );
            self.queue.submit([enc.finish()]);
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
        }

        // 6. Stage 1 Geometry & remaining EXIF Orientation.
        if flags.has_geometry || remaining_orientation != 1 {
            let (gu, out_w, out_h) = OpticsUniforms::for_geometry(
                cur_w,
                cur_h,
                remaining_orientation,
                norm.geometry.as_ref(),
                norm.keystone.as_ref(),
            );
            let next = self.tex_pool.acquire(
                &self.device,
                "ext geom",
                (out_w, out_h),
                wgpu::TextureFormat::Rgba16Float,
            );
            let sv = self.working_view(&cur)?;
            let dv = view_of(&next);
            let mut enc = self.device.create_command_encoder(&Default::default());
            self.encode_optics_geom_f16(&mut enc, &sv, &dv, out_w, out_h, &gu);
            self.queue.submit([enc.finish()]);
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
            cur_w = out_w;
            cur_h = out_h;
        }

        // 7. Finish Pass on final output frame (VignetteFull, BurnEdges, 4-Style GrainFull).
        if stage3.finish_active {
            if allow_fine_caches && matches!(cur, WorkingTex::Owned(_)) {
                cur = self.store_in_stage_cache(StageCacheSlot::Stage4cPreFinish, s4c_key, (cur_w, cur_h), cur);
            }
            let next = self.tex_pool.acquire(
                &self.device,
                "ext finish",
                (cur_w, cur_h),
                wgpu::TextureFormat::Rgba16Float,
            );
            let sv = self.working_view(&cur)?;
            let dv = view_of(&next);
            let mut enc = self.device.create_command_encoder(&Default::default());
            self.encode_finish_f16(&mut enc, &sv, &dv, cur_w, cur_h, &stage3, 1.0);
            self.queue.submit([enc.finish()]);
            self.release_working(cur);
            cur = WorkingTex::Owned(next);
        }

        // Materialize an owned Rgba16Float texture for the caller (`ExtendedCache` or `export_tiled`).
        let final_tex = match cur {
            WorkingTex::Owned(tex) if tex.format() == wgpu::TextureFormat::Rgba16Float => tex,
            WorkingTex::Owned(tex) => {
                let f16 = self.blit_to_pooled_f16(&tex, cur_w, cur_h, "ext final f16");
                drop(tex);
                f16
            }
            WorkingTex::Cached(slot) => {
                let dst = self.tex_pool.acquire(
                    &self.device,
                    "ext final copy",
                    (cur_w, cur_h),
                    wgpu::TextureFormat::Rgba16Float,
                );
                let sv = self.working_view(&WorkingTex::Cached(slot))?;
                let dv = view_of(&dst);
                let mut enc = self.device.create_command_encoder(&Default::default());
                self.encode_blit_f16(&mut enc, &sv, &dv, cur_w, cur_h);
                self.queue.submit([enc.finish()]);
                dst
            }
            WorkingTex::Source => {
                let dst = self.tex_pool.acquire(
                    &self.device,
                    "ext final src copy",
                    (cur_w, cur_h),
                    wgpu::TextureFormat::Rgba16Float,
                );
                let sv = self.working_view(&WorkingTex::Source)?;
                let dv = view_of(&dst);
                let mut enc = self.device.create_command_encoder(&Default::default());
                self.encode_blit_f16(&mut enc, &sv, &dv, cur_w, cur_h);
                self.queue.submit([enc.finish()]);
                dst
            }
        };

        Some((final_tex, cur_w, cur_h))
    }

    fn extended_recipe_hash(&self, recipe: &EditRecipe) -> String {
        let wb_key = self.as_shot_wb.map(|(k, t)| (k.to_bits(), t.to_bits()));
        format!(
            "{}:{}:{:?}:{:?}:{:?}:{:?}",
            recipe.content_hash(),
            u8::from(self.is_raw) | (u8::from(self.monochrome_sensor) << 1),
            wb_key,
            self.mask_overlay.active_layer_index,
            self.mask_overlay.color.map(f32::to_bits),
            self.mask_overlay.display,
        )
    }

    pub(super) fn ensure_extended_cache(&mut self, recipe: &EditRecipe) -> bool {
        let recipe_hash = self.extended_recipe_hash(recipe);
        let need_rebuild = self
            .active
            .as_ref()
            .and_then(|a| a.extended_cache.as_ref())
            .is_none_or(|c| c.recipe_hash != recipe_hash);
        if need_rebuild {
            // Keep any existing mipmapped output texture to reuse in-place when dimensions match
            // (zero allocation during slider drags!).
            let prev = self.active.as_mut().and_then(|a| a.extended_cache.take());
            if let Some((tex, ow, oh)) = self.run_extended_gpu(recipe) {
                let mip_levels = mip_level_count(ow, oh);
                let (mip_tex, view_binds) = match prev {
                    Some(p) if p.out_size == (ow, oh) && p.mip_levels == mip_levels => (p.texture, p.view_binds),
                    _ => (
                        self.device.create_texture(&wgpu::TextureDescriptor {
                            label: Some("develop extended mipped"),
                            size: wgpu::Extent3d { width: ow, height: oh, depth_or_array_layers: 1 },
                            mip_level_count: mip_levels,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: wgpu::TextureFormat::Rgba16Float,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING
                                | wgpu::TextureUsages::STORAGE_BINDING
                                | wgpu::TextureUsages::COPY_DST
                                | wgpu::TextureUsages::COPY_SRC,
                            view_formats: &[],
                        }),
                        Vec::new(),
                    ),
                };
                let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("develop extended mips"),
                });
                enc.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyTextureInfo {
                        texture: &mip_tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::Extent3d { width: ow, height: oh, depth_or_array_layers: 1 },
                );
                self.encode_texture_mips(&mut enc, &mip_tex, ow, oh, mip_levels);
                self.queue.submit([enc.finish()]);
                self.tex_pool.release(tex);

                if let Some(loaded) = self.active.as_mut() {
                    loaded.extended_cache = Some(ExtendedCache {
                        recipe_hash,
                        out_size: (ow, oh),
                        mip_levels,
                        texture: mip_tex,
                        view_binds,
                    });
                }
            }
        }
        need_rebuild
    }

    /// Prepares GPU compute stages and uniforms for rendering the active image into
    /// a `format` render pass of `viewport_px`. Submits any needed compute passes.
    pub fn prepare_view(
        &mut self,
        format: wgpu::TextureFormat,
        viewport_px: (u32, u32),
        view: DevelopView,
        recipe: &EditRecipe,
        quality: MomentsQuality,
    ) -> PrepareStats {
        let Some(_) = self.active else {
            return PrepareStats::default();
        };
        let has_dng = self.dng_optics.as_ref().is_some_and(|d| !d.is_empty());
        let flags = StageFlags::from_recipe_with_source(recipe, has_dng, self.is_raw, self.monochrome_sensor);
        let pipe_idx = self.ensure_view_pipeline(format);

        if flags.uses_extended_pipeline() || self.mask_overlay.active_layer_index.is_some() {
            let need_rebuild = self.ensure_extended_cache(recipe);
            let loaded = self.active.as_mut().expect("active checked");
            loaded.use_extended_view = true;
            if let Some(ext) = loaded.extended_cache.as_mut() {
                let (vw, vh) = (viewport_px.0.max(1) as f32, viewport_px.1.max(1) as f32);
                let (dw, dh) = (ext.out_size.0 as f32, ext.out_size.1 as f32);
                let (origin, scale) = match view {
                    DevelopView::Fit => {
                        let scale = (dw / vw).max(dh / vh);
                        ([-(vw * scale - dw) * 0.5, -(vh * scale - dh) * 0.5], scale)
                    }
                    DevelopView::Rect { rect, .. } => {
                        let scale = dw / rect[2].max(1e-3);
                        ([-rect[0] * scale, -rect[1] * scale], scale)
                    }
                };
                let max_lod = ext.mip_levels.saturating_sub(1) as f32;
                let lod = scale.log2().clamp(0.0, max_lod);
                let u = DevelopUniforms {
                    sizes: [dw, dh, 1.0, 1.0],
                    view: [origin[0], origin[1], scale, lod],
                    dest: [vw, vh, 2.0, 1.0],
                    ..Default::default()
                };
                self.queue.write_buffer(&self.uniforms_buf, 0, bytemuck::bytes_of(&u));

                if !ext.view_binds.iter().any(|(f, _)| *f == format) {
                    let ext_v = view_of(&ext.texture);
                    let ab_v = view_of(&loaded.guided.textures[2]);
                    let llap_v = view_of(&loaded.llap.collapse_pyr[0]);
                    let bg = bind(
                        &self.device,
                        &self.view_pipelines[pipe_idx].1.get_bind_group_layout(0),
                        &[
                            (0, self.uniforms_buf.as_entire_binding()),
                            (1, wgpu::BindingResource::TextureView(&ext_v)),
                            (2, wgpu::BindingResource::Sampler(&self.pipes.sampler)),
                            (3, wgpu::BindingResource::TextureView(&ab_v)),
                            (4, wgpu::BindingResource::TextureView(&llap_v)),
                        ],
                    );
                    ext.view_binds.push((format, bg));
                }
            }
            return PrepareStats {
                rebuilt_moments: need_rebuild,
                rebuilt_guided: need_rebuild,
                rebuilt_llap: false,
                moments_quality: quality,
            };
        }

        let plan = DevelopPlan::from_recipe_with_source(recipe, self.is_raw, self.as_shot_wb);

        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("develop prepare"),
        });
        let stats = self.update_stages(&mut enc, &plan, quality);
        if stats.rebuilt_moments || stats.rebuilt_guided || stats.rebuilt_llap {
            self.queue.submit([enc.finish()]);
        }

        let loaded = self.active.as_mut().expect("active checked");
        loaded.use_extended_view = false;
        let (vw, vh) = (viewport_px.0.max(1) as f32, viewport_px.1.max(1) as f32);
        let (dw, dh) = if matches!(loaded.orientation, 5..=8) {
            (loaded.height as f32, loaded.width as f32)
        } else {
            (loaded.width as f32, loaded.height as f32)
        };
        let (origin, scale, actual) = match view {
            DevelopView::Fit => {
                let scale = (dw / vw).max(dh / vh);
                let ox = -(vw * scale - dw) * 0.5;
                let oy = -(vh * scale - dh) * 0.5;
                ([ox, oy], scale, false)
            }
            DevelopView::Rect { rect, actual_pixels } => {
                let rw = rect[2].max(1e-3);
                let scale = dw / rw;
                let ox = -rect[0] * scale;
                let oy = -rect[1] * scale;
                ([ox, oy], scale, actual_pixels)
            }
        };
        let max_lod = (loaded.mip_levels.saturating_sub(1)) as f32;
        let lod = scale.log2().clamp(0.0, max_lod);

        let mut u = plan.uniforms;
        u.sizes = [
            loaded.width as f32,
            loaded.height as f32,
            loaded.guided.proxy_size.0 as f32,
            loaded.guided.proxy_size.1 as f32,
        ];
        u.view = [origin[0], origin[1], scale, lod];
        u.dest = [vw, vh, if actual { 1.0 } else { 0.0 }, f32::from(loaded.orientation)];
        self.queue.write_buffer(&self.uniforms_buf, 0, bytemuck::bytes_of(&u));

        if !loaded.view_binds.iter().any(|(f, _)| *f == format) {
            let ab_v = view_of(&loaded.guided.textures[2]);
            let llap_v = view_of(&loaded.llap.collapse_pyr[0]);
            let bg = bind(
                &self.device,
                &self.view_pipelines[pipe_idx].1.get_bind_group_layout(0),
                &[
                    (0, self.uniforms_buf.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&loaded.source_all)),
                    (2, wgpu::BindingResource::Sampler(&self.pipes.sampler)),
                    (3, wgpu::BindingResource::TextureView(&ab_v)),
                    (4, wgpu::BindingResource::TextureView(&llap_v)),
                ],
            );
            loaded.view_binds.push((format, bg));
        }

        stats
    }

    /// Draws the prepared developed image into the active render pass (0.2–0.4 ms GPU).
    pub fn draw_view(&self, pass: &mut wgpu::RenderPass<'_>, format: wgpu::TextureFormat) {
        let Some(loaded) = &self.active else { return };
        let Some((_, pipe)) = self.view_pipelines.iter().find(|(f, _)| *f == format) else { return };
        let bg = if loaded.use_extended_view {
            loaded
                .extended_cache
                .as_ref()
                .and_then(|ext| ext.view_binds.iter().find(|(f, _)| *f == format).map(|(_, b)| b))
        } else {
            loaded.view_binds.iter().find(|(f, _)| *f == format).map(|(_, b)| b)
        };
        let Some(bg) = bg else { return };
        pass.set_pipeline(pipe);
        pass.set_bind_group(0, bg, &[]);
        pass.draw(0..3, 0..1);
    }

}
