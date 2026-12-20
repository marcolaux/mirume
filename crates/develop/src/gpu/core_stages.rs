//! Core Stages 1–3 GPU develop passes: mip chain, proxy moments, self-guided filter,
//! Fast Local Laplacian clarity, optics, Stage 3 pointwise + tonality extremes, and Stage 5 finish.

use std::mem::offset_of;

use mirume_gpu::wgpu;

use super::pipelines::{TONALITY_PROXY_MAX, TonalityReduceUniforms, bind, groups, storage_tex, view_of};
use super::{
    DevelopEngine, ExtCoreCache, GuidedResources, LaplacianResources, LoadedImage, MomentsPass,
    PrepareStats, StageCacheSlot,
};
use crate::cpu::{MomentsQuality, choose_proxy_level, llap_levels, mip_size};
use crate::optics::OpticsUniforms;
use crate::params::{
    DevelopPlan, DevelopUniforms, GuidedUniforms, LLAP_MAX_LOG, LLAP_MIN_LOG, LLAP_SAMPLES,
    LaplacianUniforms,
};
use crate::pointwise::{PointwiseUniforms, Stage3Plan};

impl DevelopEngine {
    pub(super) fn build_guided(
        &self,
        source: &wgpu::Texture,
        width: u32,
        height: u32,
        proxy_level: u32,
        mip_levels: u32,
    ) -> GuidedResources {
        let proxy_size = mip_size(width, height, proxy_level);
        let textures = [
            storage_tex(&self.device, "guided 0", proxy_size, wgpu::TextureFormat::Rgba32Float, wgpu::TextureUsages::empty()),
            storage_tex(&self.device, "guided 1", proxy_size, wgpu::TextureFormat::Rgba32Float, wgpu::TextureUsages::empty()),
            storage_tex(&self.device, "guided ab", proxy_size, wgpu::TextureFormat::Rgba32Float, wgpu::TextureUsages::COPY_SRC),
            storage_tex(&self.device, "guided moments", proxy_size, wgpu::TextureFormat::Rgba32Float, wgpu::TextureUsages::empty()),
        ];
        let views: Vec<wgpu::TextureView> = textures.iter().map(view_of).collect();
        let uniform = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("guided uniform"),
            size: std::mem::size_of::<GuidedUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let make_moments = |src_mip: u32| -> MomentsPass {
            let input = source.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: src_mip,
                mip_level_count: Some(1),
                ..Default::default()
            });
            if proxy_level > 2 && src_mip < 2 {
                let stage_size = mip_size(width, height, 2);
                let stage_tex = storage_tex(
                    &self.device,
                    "moments stage",
                    stage_size,
                    wgpu::TextureFormat::Rgba32Float,
                    wgpu::TextureUsages::empty(),
                );
                let stage_view = view_of(&stage_tex);
                let prep = bind(
                    &self.device,
                    &self.pipes.guided_prep_full.get_bind_group_layout(0),
                    &[
                        (0, uniform.as_entire_binding()),
                        (1, wgpu::BindingResource::TextureView(&input)),
                        (2, wgpu::BindingResource::TextureView(&stage_view)),
                    ],
                );
                let reduce = bind(
                    &self.device,
                    &self.pipes.guided_reduce.get_bind_group_layout(0),
                    &[
                        (1, wgpu::BindingResource::TextureView(&stage_view)),
                        (2, wgpu::BindingResource::TextureView(&views[3])),
                    ],
                );
                MomentsPass::TwoStage { stage_size, _stage_tex: stage_tex, prep, reduce }
            } else if proxy_level == 0 {
                let b = bind(
                    &self.device,
                    &self.pipes.guided_prep.get_bind_group_layout(0),
                    &[
                        (0, uniform.as_entire_binding()),
                        (1, wgpu::BindingResource::TextureView(&input)),
                        (2, wgpu::BindingResource::TextureView(&views[3])),
                    ],
                );
                MomentsPass::Direct { pipe_full: false, bind: b }
            } else {
                let b = bind(
                    &self.device,
                    &self.pipes.guided_prep_full.get_bind_group_layout(0),
                    &[
                        (0, uniform.as_entire_binding()),
                        (1, wgpu::BindingResource::TextureView(&input)),
                        (2, wgpu::BindingResource::TextureView(&views[3])),
                    ],
                );
                MomentsPass::Direct { pipe_full: true, bind: b }
            }
        };

        let moments_full = make_moments(0);
        let drag_mip = if proxy_level >= 1 && mip_levels > 1 { 1 } else { 0 };
        let moments_drag = make_moments(drag_mip);

        let steps = [
            bind(
                &self.device,
                &self.pipes.guided_box_h.get_bind_group_layout(0),
                &[
                    (0, uniform.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&views[3])),
                    (2, wgpu::BindingResource::TextureView(&views[1])),
                ],
            ),
            bind(
                &self.device,
                &self.pipes.guided_box_v.get_bind_group_layout(0),
                &[
                    (0, uniform.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&views[1])),
                    (2, wgpu::BindingResource::TextureView(&views[2])),
                ],
            ),
            bind(
                &self.device,
                &self.pipes.guided_coef.get_bind_group_layout(0),
                &[
                    (0, uniform.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&views[2])),
                    (2, wgpu::BindingResource::TextureView(&views[0])),
                ],
            ),
            bind(
                &self.device,
                &self.pipes.guided_box_h.get_bind_group_layout(0),
                &[
                    (0, uniform.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&views[0])),
                    (2, wgpu::BindingResource::TextureView(&views[1])),
                ],
            ),
            bind(
                &self.device,
                &self.pipes.guided_box_v.get_bind_group_layout(0),
                &[
                    (0, uniform.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&views[1])),
                    (2, wgpu::BindingResource::TextureView(&views[2])),
                ],
            ),
        ];

        GuidedResources { proxy_size, proxy_level, textures, uniform, moments_full, moments_drag, steps }
    }

    pub(super) fn build_laplacian(&self, moments_tex: &wgpu::Texture, proxy_size: (u32, u32)) -> LaplacianResources {
        let n_levels = llap_levels(proxy_size.0, proxy_size.1);
        let mut sizes = Vec::with_capacity(n_levels);
        let (mut w, mut h) = proxy_size;
        for _ in 0..n_levels {
            sizes.push((w, h));
            w = (w >> 1).max(1);
            h = (h >> 1).max(1);
        }

        let k_uniforms = std::array::from_fn(|k| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("llap k={k}")),
                size: std::mem::size_of::<LaplacianUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });

        let make_pyr = |name: &str| -> Vec<wgpu::Texture> {
            sizes
                .iter()
                .enumerate()
                .map(|(l, &sz)| {
                    storage_tex(
                        &self.device,
                        &format!("{name} {l}"),
                        sz,
                        wgpu::TextureFormat::Rgba32Float,
                        wgpu::TextureUsages::empty(),
                    )
                })
                .collect()
        };

        // g_pyr[0] is moments_tex itself (channel .x = mean_I), so we only allocate levels 1..n_levels!
        let g_pyr: Vec<wgpu::Texture> = sizes
            .iter()
            .skip(1)
            .enumerate()
            .map(|(i, &sz)| {
                storage_tex(
                    &self.device,
                    &format!("llap g {}", i + 1),
                    sz,
                    wgpu::TextureFormat::Rgba32Float,
                    wgpu::TextureUsages::empty(),
                )
            })
            .collect();
        let r_pyr = make_pyr("llap r");
        let acc_a = make_pyr("llap acc_a");
        let acc_b = make_pyr("llap acc_b");
        let collapse_pyr = make_pyr("llap collapse");

        let moments_v = view_of(moments_tex);
        let g_views: Vec<wgpu::TextureView> =
            std::iter::once(moments_v).chain(g_pyr.iter().map(view_of)).collect();
        let r_views: Vec<wgpu::TextureView> = r_pyr.iter().map(view_of).collect();
        let acc_a_views: Vec<wgpu::TextureView> = acc_a.iter().map(view_of).collect();
        let acc_b_views: Vec<wgpu::TextureView> = acc_b.iter().map(view_of).collect();
        let col_views: Vec<wgpu::TextureView> = collapse_pyr.iter().map(view_of).collect();

        let g_down_binds: Vec<wgpu::BindGroup> = (0..n_levels.saturating_sub(1))
            .map(|l| {
                bind(
                    &self.device,
                    &self.pipes.llap_down.get_bind_group_layout(0),
                    &[
                        (1, wgpu::BindingResource::TextureView(&g_views[l])),
                        (4, wgpu::BindingResource::TextureView(&g_views[l + 1])),
                    ],
                )
            })
            .collect();

        let clear_acc_binds: Vec<wgpu::BindGroup> = (0..n_levels.saturating_sub(1))
            .map(|l| {
                bind(
                    &self.device,
                    &self.pipes.llap_clear.get_bind_group_layout(0),
                    &[(4, wgpu::BindingResource::TextureView(&acc_a_views[l]))],
                )
            })
            .collect();

        let clear_coarsest_bind = bind(
            &self.device,
            &self.pipes.llap_clear.get_bind_group_layout(0),
            &[(4, wgpu::BindingResource::TextureView(&col_views[n_levels - 1]))],
        );

        let remap_binds: Vec<wgpu::BindGroup> = (0..LLAP_SAMPLES)
            .map(|k| {
                bind(
                    &self.device,
                    &self.pipes.llap_remap.get_bind_group_layout(0),
                    &[
                        (0, k_uniforms[k].as_entire_binding()),
                        (1, wgpu::BindingResource::TextureView(&g_views[0])),
                        (4, wgpu::BindingResource::TextureView(&r_views[0])),
                    ],
                )
            })
            .collect();

        let r_down_binds: Vec<wgpu::BindGroup> = (0..n_levels.saturating_sub(1))
            .map(|l| {
                bind(
                    &self.device,
                    &self.pipes.llap_down.get_bind_group_layout(0),
                    &[
                        (1, wgpu::BindingResource::TextureView(&r_views[l])),
                        (4, wgpu::BindingResource::TextureView(&r_views[l + 1])),
                    ],
                )
            })
            .collect();

        let mut accum_binds = Vec::with_capacity(LLAP_SAMPLES);
        for (k, k_buf) in k_uniforms.iter().enumerate() {
            let mut per_level = Vec::with_capacity(n_levels.saturating_sub(1));
            for l in 0..n_levels.saturating_sub(1) {
                let (prev_v, dst_v) = if k % 2 == 0 {
                    (&acc_a_views[l], &acc_b_views[l])
                } else {
                    (&acc_b_views[l], &acc_a_views[l])
                };
                per_level.push(bind(
                    &self.device,
                    &self.pipes.llap_accum.get_bind_group_layout(0),
                    &[
                        (0, k_buf.as_entire_binding()),
                        (1, wgpu::BindingResource::TextureView(&g_views[l])),
                        (2, wgpu::BindingResource::TextureView(&r_views[l])),
                        (3, wgpu::BindingResource::TextureView(&r_views[l + 1])),
                        (4, wgpu::BindingResource::TextureView(dst_v)),
                        (5, wgpu::BindingResource::TextureView(prev_v)),
                    ],
                ));
            }
            accum_binds.push(per_level);
        }

        // After LLAP_SAMPLES = 9 (k = 0..8, last k = 8 is even), final accumulated bands are in acc_b!
        let final_acc_views = if LLAP_SAMPLES % 2 == 1 { &acc_b_views } else { &acc_a_views };
        let collapse_binds: Vec<wgpu::BindGroup> = (0..n_levels.saturating_sub(1))
            .map(|l| {
                bind(
                    &self.device,
                    &self.pipes.llap_collapse.get_bind_group_layout(0),
                    &[
                        (1, wgpu::BindingResource::TextureView(&final_acc_views[l])),
                        (2, wgpu::BindingResource::TextureView(&col_views[l + 1])),
                        (4, wgpu::BindingResource::TextureView(&col_views[l])),
                    ],
                )
            })
            .collect();

        LaplacianResources {
            n_levels,
            sizes,
            k_uniforms,
            _g_pyr: g_pyr,
            _r_pyr: r_pyr,
            _acc_a: acc_a,
            _acc_b: acc_b,
            collapse_pyr,
            g_down_binds,
            clear_acc_binds,
            clear_coarsest_bind,
            remap_binds,
            r_down_binds,
            accum_binds,
            collapse_binds,
        }
    }

    pub(super) fn encode_texture_mips(
        &self,
        enc: &mut wgpu::CommandEncoder,
        tex: &wgpu::Texture,
        width: u32,
        height: u32,
        mip_levels: u32,
    ) {
        if mip_levels <= 1 {
            return;
        }
        let views: Vec<wgpu::TextureView> = (0..mip_levels)
            .map(|l| {
                tex.create_view(&wgpu::TextureViewDescriptor {
                    base_mip_level: l,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("develop mips"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipes.mip);
        for l in 1..mip_levels {
            let bg = bind(
                &self.device,
                &self.pipes.mip.get_bind_group_layout(0),
                &[
                    (0, wgpu::BindingResource::TextureView(&views[l as usize - 1])),
                    (1, wgpu::BindingResource::TextureView(&views[l as usize])),
                ],
            );
            pass.set_bind_group(0, &bg, &[]);
            let (w, h) = mip_size(width, height, l);
            let (gx, gy) = groups(w, h);
            pass.dispatch_workgroups(gx, gy, 1);
        }
    }

    pub(super) fn encode_mips(&self, enc: &mut wgpu::CommandEncoder, loaded: &LoadedImage) {
        self.encode_texture_mips(enc, &loaded.source, loaded.width, loaded.height, loaded.mip_levels);
    }

    /// Updates cached compute stages (moments, guided filter, Local Laplacian) as
    /// needed for `plan` and `quality`.
    pub(super) fn update_stages(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        plan: &DevelopPlan,
        requested_quality: MomentsQuality,
    ) -> PrepareStats {
        let Some(loaded) = self.active.as_mut() else {
            return PrepareStats::default();
        };
        let m_key = plan.moments_key();
        // Never downgrade an already-exact Full moments cache to Drag for the same WB.
        let effective_quality = match loaded.moments_cache {
            Some((cached_k, MomentsQuality::Full)) if cached_k == m_key => MomentsQuality::Full,
            _ => requested_quality,
        };
        let need_moments = match loaded.moments_cache {
            Some((k, q)) => k != m_key || (effective_quality == MomentsQuality::Full && q != MomentsQuality::Full),
            None => true,
        };

        let g_key = plan.guided_key();
        let need_guided = need_moments
            || match loaded.guided_cache {
                Some((k, q)) => k != g_key || q != effective_quality,
                None => true,
            };

        let l_key = plan.llap_key();
        let need_llap = plan.llap_active
            && (need_moments
                || match loaded.llap_cache {
                    Some((k, q)) => k != l_key || q != effective_quality,
                    None => true,
                });

        let (pw, ph) = loaded.guided.proxy_size;
        let (gx, gy) = groups(pw, ph);

        if need_moments || need_guided {
            let scale = pw as f32 / loaded.width as f32;
            let gu = GuidedUniforms {
                wb: [plan.wb[0], plan.wb[1], plan.wb[2], 0.0],
                cfg: [
                    (plan.guided_radius * scale).round().max(1.0),
                    plan.guided_eps,
                    if plan.plain_blur { 1.0 } else { 0.0 },
                    (1u32 << loaded.guided.proxy_level) as f32,
                ],
            };
            self.queue.write_buffer(&loaded.guided.uniform, 0, bytemuck::bytes_of(&gu));
        }

        if need_moments {
            let mp = match effective_quality {
                MomentsQuality::Full => &loaded.guided.moments_full,
                MomentsQuality::Drag => &loaded.guided.moments_drag,
            };
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("develop moments"),
                timestamp_writes: None,
            });
            match mp {
                MomentsPass::Direct { pipe_full, bind } => {
                    pass.set_pipeline(if *pipe_full { &self.pipes.guided_prep_full } else { &self.pipes.guided_prep });
                    pass.set_bind_group(0, bind, &[]);
                    pass.dispatch_workgroups(gx, gy, 1);
                }
                MomentsPass::TwoStage { stage_size, prep, reduce, .. } => {
                    let (sx, sy) = groups(stage_size.0, stage_size.1);
                    pass.set_pipeline(&self.pipes.guided_prep_full);
                    pass.set_bind_group(0, prep, &[]);
                    pass.dispatch_workgroups(sx, sy, 1);
                    pass.set_pipeline(&self.pipes.guided_reduce);
                    pass.set_bind_group(0, reduce, &[]);
                    pass.dispatch_workgroups(gx, gy, 1);
                }
            }
            loaded.moments_cache = Some((m_key, effective_quality));
        }

        if need_guided {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("develop guided"),
                timestamp_writes: None,
            });
            // box_h -> box_v -> coef -> box_h -> box_v
            let pipes = [
                &self.pipes.guided_box_h,
                &self.pipes.guided_box_v,
                &self.pipes.guided_coef,
                &self.pipes.guided_box_h,
                &self.pipes.guided_box_v,
            ];
            for (step, pipe) in pipes.iter().enumerate() {
                pass.set_pipeline(pipe);
                pass.set_bind_group(0, &loaded.guided.steps[step], &[]);
                match step {
                    0 | 3 => pass.dispatch_workgroups(pw.div_ceil(256), ph, 1),
                    1 | 4 => pass.dispatch_workgroups(ph.div_ceil(256), pw, 1),
                    _ => pass.dispatch_workgroups(gx, gy, 1),
                }
            }
            loaded.guided_cache = Some((g_key, effective_quality));
        }

        if need_llap {
            let ll = &loaded.llap;
            if ll.n_levels >= 2 {
                let step = (LLAP_MAX_LOG - LLAP_MIN_LOG) / (LLAP_SAMPLES - 1) as f32;
                for (k, k_buf) in ll.k_uniforms.iter().enumerate() {
                    let lu = LaplacianUniforms {
                        p0: [LLAP_MIN_LOG + k as f32 * step, plan.llap_sigma_r, LLAP_MIN_LOG, LLAP_MAX_LOG],
                        p1: [k as f32, LLAP_SAMPLES as f32, 0.0, 0.0],
                    };
                    self.queue.write_buffer(k_buf, 0, bytemuck::bytes_of(&lu));
                }
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("develop local laplacian"),
                    timestamp_writes: None,
                });
                // 1. Gaussian pyramid of input proxy log2 luminance.
                pass.set_pipeline(&self.pipes.llap_down);
                for (l, b) in ll.g_down_binds.iter().enumerate() {
                    let (dw, dh) = ll.sizes[l + 1];
                    let (dgx, dgy) = groups(dw, dh);
                    pass.set_bind_group(0, b, &[]);
                    pass.dispatch_workgroups(dgx, dgy, 1);
                }
                // 2. Clear accumulators and coarsest collapse level.
                pass.set_pipeline(&self.pipes.llap_clear);
                for (l, b) in ll.clear_acc_binds.iter().enumerate() {
                    let (lw, lh) = ll.sizes[l];
                    let (lgx, lgy) = groups(lw, lh);
                    pass.set_bind_group(0, b, &[]);
                    pass.dispatch_workgroups(lgx, lgy, 1);
                }
                {
                    let (cw, ch) = ll.sizes[ll.n_levels - 1];
                    let (cgx, cgy) = groups(cw, ch);
                    pass.set_bind_group(0, &ll.clear_coarsest_bind, &[]);
                    pass.dispatch_workgroups(cgx, cgy, 1);
                }
                // 3. Remap and accumulate for each reference intensity g_k.
                for k in 0..LLAP_SAMPLES {
                    pass.set_pipeline(&self.pipes.llap_remap);
                    pass.set_bind_group(0, &ll.remap_binds[k], &[]);
                    pass.dispatch_workgroups(gx, gy, 1);

                    pass.set_pipeline(&self.pipes.llap_down);
                    for (l, b) in ll.r_down_binds.iter().enumerate() {
                        let (dw, dh) = ll.sizes[l + 1];
                        let (dgx, dgy) = groups(dw, dh);
                        pass.set_bind_group(0, b, &[]);
                        pass.dispatch_workgroups(dgx, dgy, 1);
                    }

                    pass.set_pipeline(&self.pipes.llap_accum);
                    for (l, b) in ll.accum_binds[k].iter().enumerate() {
                        let (lw, lh) = ll.sizes[l];
                        let (lgx, lgy) = groups(lw, lh);
                        pass.set_bind_group(0, b, &[]);
                        pass.dispatch_workgroups(lgx, lgy, 1);
                    }
                }
                // 4. Collapse from coarsest detail level down to level 0.
                pass.set_pipeline(&self.pipes.llap_collapse);
                for l in (0..ll.n_levels - 1).rev() {
                    let (lw, lh) = ll.sizes[l];
                    let (lgx, lgy) = groups(lw, lh);
                    pass.set_bind_group(0, &ll.collapse_binds[l], &[]);
                    pass.dispatch_workgroups(lgx, lgy, 1);
                }
            }
            loaded.llap_cache = Some((l_key, effective_quality));
        }

        PrepareStats {
            rebuilt_moments: need_moments,
            rebuilt_guided: need_guided,
            rebuilt_llap: need_llap,
            moments_quality: effective_quality,
        }
    }


    pub(super) fn encode_blit_f16_pipe(
        device: &wgpu::Device,
        pipe: &wgpu::ComputePipeline,
        enc: &mut wgpu::CommandEncoder,
        src_v: &wgpu::TextureView,
        dst_v: &wgpu::TextureView,
        w: u32,
        h: u32,
    ) {
        let bg = bind(
            device,
            &pipe.get_bind_group_layout(0),
            &[
                (0, wgpu::BindingResource::TextureView(src_v)),
                (1, wgpu::BindingResource::TextureView(dst_v)),
            ],
        );
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("develop blit f16"),
            timestamp_writes: None,
        });
        pass.set_pipeline(pipe);
        pass.set_bind_group(0, &bg, &[]);
        let (gx, gy) = groups(w, h);
        pass.dispatch_workgroups(gx, gy, 1);
    }

    pub(super) fn encode_blit_f16(
        &self,
        enc: &mut wgpu::CommandEncoder,
        src_v: &wgpu::TextureView,
        dst_v: &wgpu::TextureView,
        w: u32,
        h: u32,
    ) {
        Self::encode_blit_f16_pipe(&self.device, &self.pipes.blit_f16, enc, src_v, dst_v, w, h);
    }

    pub(super) fn blit_to_pooled_f16(&mut self, src: &wgpu::Texture, w: u32, h: u32, label: &str) -> wgpu::Texture {
        let dst = self.tex_pool.acquire(&self.device, label, (w, h), wgpu::TextureFormat::Rgba16Float);
        let sv = view_of(src);
        let dv = view_of(&dst);
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some(label),
        });
        self.encode_blit_f16(&mut enc, &sv, &dv, w, h);
        self.queue.submit([enc.finish()]);
        dst
    }

    pub(super) fn encode_optics_lens_f16(
        &self,
        enc: &mut wgpu::CommandEncoder,
        src_v: &wgpu::TextureView,
        dst_v: &wgpu::TextureView,
        w: u32,
        h: u32,
        lu: &OpticsUniforms,
    ) {
        self.queue.write_buffer(&self.optics_lens_u_buf, 0, bytemuck::bytes_of(lu));
        let bg = bind(
            &self.device,
            &self.pipes.optics_lens_f16.get_bind_group_layout(0),
            &[
                (0, self.optics_lens_u_buf.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(src_v)),
                (2, wgpu::BindingResource::TextureView(dst_v)),
            ],
        );
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("develop optics lens f16"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipes.optics_lens_f16);
        pass.set_bind_group(0, &bg, &[]);
        let (gx, gy) = groups(w, h);
        pass.dispatch_workgroups(gx, gy, 1);
    }

    pub(super) fn encode_optics_geom_f16(
        &self,
        enc: &mut wgpu::CommandEncoder,
        src_v: &wgpu::TextureView,
        dst_v: &wgpu::TextureView,
        out_w: u32,
        out_h: u32,
        gu: &OpticsUniforms,
    ) {
        self.queue.write_buffer(&self.optics_geom_u_buf, 0, bytemuck::bytes_of(gu));
        let bg = bind(
            &self.device,
            &self.pipes.optics_geom_f16.get_bind_group_layout(0),
            &[
                (0, self.optics_geom_u_buf.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(src_v)),
                (2, wgpu::BindingResource::TextureView(dst_v)),
            ],
        );
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("develop optics geom f16"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipes.optics_geom_f16);
        pass.set_bind_group(0, &bg, &[]);
        let (gx, gy) = groups(out_w, out_h);
        pass.dispatch_workgroups(gx, gy, 1);
    }

    /// Encodes Stage 3 pointwise pass (including pure-GPU 2-pass `TonalityProtection`
    /// extremes reduction + GPU-side `copy_buffer_to_buffer` uniform patch, with ZERO
    /// CPU readback!) into `enc`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode_stage3_f16(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        src_v: &wgpu::TextureView,
        extremes_src_v: Option<&wgpu::TextureView>,
        dst_v: &wgpu::TextureView,
        w: u32,
        h: u32,
        stage3: &Stage3Plan,
    ) {
        let mut u = stage3.uniforms;
        u.dims[0] = w as f32;
        u.dims[1] = h as f32;
        self.queue.write_buffer(&self.stage3_u_buf, 0, bytemuck::bytes_of(&u));
        self.queue
            .write_buffer(&self.tone_lut_buf, 0, bytemuck::cast_slice(&stage3.tone_lut.data));
        self.queue
            .write_buffer(&self.base_lut_buf, 0, bytemuck::cast_slice(&stage3.base_lut[..]));
        self.queue
            .write_buffer(&self.color_lut_buf, 0, bytemuck::cast_slice(&stage3.color_lut.data));

        // Reuse 3D LUT storage buffer and skip redundant uploads when LUT stack is unchanged.
        let lut_key = stage3.lut_stack.cache_key();
        if self.lut_cache_key.as_ref() != Some(&lut_key) {
            let lut_bytes: &[u8] = bytemuck::cast_slice(&stage3.lut_gpu_data);
            let needed = lut_bytes.len().max(16);
            if needed > self.lut_data_cap {
                self.lut_data_cap = needed.next_power_of_two();
                self.lut_data_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("develop 3d lut data"),
                    size: self.lut_data_cap as u64,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
            }
            self.queue.write_buffer(&self.lut_data_buf, 0, lut_bytes);
            self.lut_cache_key = Some(lut_key);
        }

        // Pure-GPU TonalityProtection extremes reduction (NO blocking CPU readback!):
        // evaluates full pre-protection Stage 3 (including B&W 6-hue mixer & ColorEditor/Balance)
        // on a <=192 px proxy of `extremes_src_v` (pre-AdaptiveTone/Structure), matching Swift.
        if stage3.uniforms.flags1[1] > 0.5 {
            let (pw, ph) = crate::spatial::proxy_dims(w, h, TONALITY_PROXY_MAX);
            let ex_src = extremes_src_v.unwrap_or(src_v);
            let proxy_in = self
                .pipes
                .spatial
                .run_downsample(&self.device, &self.queue, enc, ex_src, w, h, pw, ph);
            let proxy_in_v = view_of(&proxy_in);
            let proxy_toned = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("develop tonality stage3 proxy"),
                size: wgpu::Extent3d { width: pw, height: ph, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let proxy_toned_v = view_of(&proxy_toned);

            let mut pu_proxy = u;
            pu_proxy.dims[0] = pw as f32;
            pu_proxy.dims[1] = ph as f32;
            pu_proxy.flags1[1] = 0.0; // disable protection during extremes pass
            pu_proxy.flags1[2] = 0.0; // disable 3D LUTs (Swift extremes runs before LUT/toning)
            pu_proxy.flags1[3] = 0.0; // disable toning
            let proxy_u_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("develop tonality stage3 proxy u"),
                size: std::mem::size_of::<PointwiseUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.queue.write_buffer(&proxy_u_buf, 0, bytemuck::bytes_of(&pu_proxy));

            let proxy_bg = bind(
                &self.device,
                &self.pipes.stage3_f16.get_bind_group_layout(0),
                &[
                    (0, proxy_u_buf.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&proxy_in_v)),
                    (2, wgpu::BindingResource::TextureView(&proxy_toned_v)),
                    (3, self.tone_lut_buf.as_entire_binding()),
                    (4, self.color_lut_buf.as_entire_binding()),
                    (5, self.lut_data_buf.as_entire_binding()),
                    (6, self.base_lut_buf.as_entire_binding()),
                ],
            );
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("develop tonality stage3 proxy"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pipes.stage3_f16);
                pass.set_bind_group(0, &proxy_bg, &[]);
                let (gx, gy) = groups(pw, ph);
                pass.dispatch_workgroups(gx, gy, 1);
            }

            let tru = TonalityReduceUniforms {
                dims: [pw, ph, pw, ph],
                cfg: [1.0, 0.0, 0.0, 0.0],
                knees: [u.protection[0], u.protection[1], 0.0, 0.0],
            };
            self.queue.write_buffer(&self.tonality_u_buf, 0, bytemuck::bytes_of(&tru));

            let luma_bg = bind(
                &self.device,
                &self.pipes.tonality_luma_proxy.get_bind_group_layout(0),
                &[
                    (0, self.tonality_u_buf.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&proxy_toned_v)),
                    (3, self.tonality_luma_buf.as_entire_binding()),
                ],
            );
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("develop tonality luma proxy"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pipes.tonality_luma_proxy);
                pass.set_bind_group(0, &luma_bg, &[]);
                let (gx, gy) = groups(pw, ph);
                pass.dispatch_workgroups(gx, gy, 1);
            }

            let red_bg = bind(
                &self.device,
                &self.pipes.tonality_reduce_extremes.get_bind_group_layout(0),
                &[
                    (0, self.tonality_u_buf.as_entire_binding()),
                    (3, self.tonality_luma_buf.as_entire_binding()),
                    (4, self.tonality_extremes_buf.as_entire_binding()),
                ],
            );
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("develop tonality reduce extremes"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pipes.tonality_reduce_extremes);
                pass.set_bind_group(0, &red_bg, &[]);
                pass.dispatch_workgroups(1, 1, 1);
            }

            // Patch `PointwiseUniforms.protection` directly on the GPU before `stage3_color`!
            enc.copy_buffer_to_buffer(
                &self.tonality_extremes_buf,
                0,
                &self.stage3_u_buf,
                offset_of!(PointwiseUniforms, protection) as u64,
                16,
            );
        }

        let bg = bind(
            &self.device,
            &self.pipes.stage3_f16.get_bind_group_layout(0),
            &[
                (0, self.stage3_u_buf.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(src_v)),
                (2, wgpu::BindingResource::TextureView(dst_v)),
                (3, self.tone_lut_buf.as_entire_binding()),
                (4, self.color_lut_buf.as_entire_binding()),
                (5, self.lut_data_buf.as_entire_binding()),
                    (6, self.base_lut_buf.as_entire_binding()),
            ],
        );
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("develop stage3 f16"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipes.stage3_f16);
        pass.set_bind_group(0, &bg, &[]);
        let (gx, gy) = groups(w, h);
        pass.dispatch_workgroups(gx, gy, 1);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn encode_finish_f16(
        &self,
        enc: &mut wgpu::CommandEncoder,
        src_v: &wgpu::TextureView,
        dst_v: &wgpu::TextureView,
        w: u32,
        h: u32,
        stage3: &Stage3Plan,
        render_scale: f32,
    ) {
        let mut u = stage3.uniforms;
        u.fin_frame[0] = w as f32;
        u.fin_frame[1] = h as f32;
        u.fin_frame[2] = render_scale;
        self.queue.write_buffer(&self.finish_u_buf, 0, bytemuck::bytes_of(&u));
        let bg = bind(
            &self.device,
            &self.pipes.finish_f16.get_bind_group_layout(0),
            &[
                (0, self.finish_u_buf.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(src_v)),
                (2, wgpu::BindingResource::TextureView(dst_v)),
            ],
        );
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("develop finish f16"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipes.finish_f16);
        pass.set_bind_group(0, &bg, &[]);
        let (gx, gy) = groups(w, h);
        pass.dispatch_workgroups(gx, gy, 1);
    }

    /// Runs Guided / Local-Laplacian / `develop()` on a cached pre-core texture,
    /// reusing `ExtCoreCache` so dragging Exposure/HDR/Clarity with active NR/Moiré/Lens
    /// skips Moments/Guided/Local-Laplacian rebuilds and allocates 0 GPU objects.
    pub(super) fn run_core_on_cached_slot(
        &mut self,
        slot: StageCacheSlot,
        input_key: [u8; 32],
        w: u32,
        h: u32,
        plan: &DevelopPlan,
        core_u: DevelopUniforms,
    ) -> Option<wgpu::Texture> {
        let need_rebuild_res = self
            .active
            .as_ref()?
            .stage_caches
            .ext_core
            .as_ref()
            .is_none_or(|c| c.input_key != input_key || c.width != w || c.height != h);

        if need_rebuild_res {
            let proxy_level = choose_proxy_level(w, h);
            let (guided, llap) = {
                let loaded = self.active.as_ref()?;
                let src_tex = loaded.stage_caches.get_tex(slot)?;
                let guided = self.build_guided(src_tex, w, h, proxy_level, 1);
                let llap = self.build_laplacian(&guided.textures[3], guided.proxy_size);
                (guided, llap)
            };
            let uniforms_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("develop ext core u"),
                size: std::mem::size_of::<DevelopUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let loaded = self.active.as_mut()?;
            loaded.stage_caches.ext_core = Some(ExtCoreCache {
                input_key,
                width: w,
                height: h,
                guided,
                llap,
                moments_cache: None,
                guided_cache: None,
                llap_cache: None,
                uniforms_buf,
            });
        }

        let out = self
            .tex_pool
            .acquire(&self.device, "develop ext core out", (w, h), wgpu::TextureFormat::Rgba16Float);

        let loaded = self.active.as_mut()?;
        let ec = loaded.stage_caches.ext_core.as_mut()?;
        let (pw, ph) = ec.guided.proxy_size;
        let (gx, gy) = groups(pw, ph);

        let m_key = plan.moments_key();
        let need_moments = ec.moments_cache != Some((m_key, MomentsQuality::Full));
        let g_key = plan.guided_key();
        let need_guided = need_moments || ec.guided_cache != Some((g_key, MomentsQuality::Full));
        let l_key = plan.llap_key();
        let need_llap = plan.llap_active && (need_moments || ec.llap_cache != Some((l_key, MomentsQuality::Full)));

        if need_moments || need_guided {
            let scale = pw as f32 / w as f32;
            let gu = GuidedUniforms {
                wb: [plan.wb[0], plan.wb[1], plan.wb[2], 0.0],
                cfg: [
                    (plan.guided_radius * scale).round().max(1.0),
                    plan.guided_eps,
                    if plan.plain_blur { 1.0 } else { 0.0 },
                    (1u32 << ec.guided.proxy_level) as f32,
                ],
            };
            self.queue.write_buffer(&ec.guided.uniform, 0, bytemuck::bytes_of(&gu));
        }
        if need_llap && ec.llap.n_levels >= 2 {
            let step = (LLAP_MAX_LOG - LLAP_MIN_LOG) / (LLAP_SAMPLES - 1) as f32;
            for (k, k_buf) in ec.llap.k_uniforms.iter().enumerate() {
                let lu = LaplacianUniforms {
                    p0: [LLAP_MIN_LOG + k as f32 * step, plan.llap_sigma_r, LLAP_MIN_LOG, LLAP_MAX_LOG],
                    p1: [k as f32, LLAP_SAMPLES as f32, 0.0, 0.0],
                };
                self.queue.write_buffer(k_buf, 0, bytemuck::bytes_of(&lu));
            }
        }

        let mut u = core_u;
        u.sizes = [w as f32, h as f32, pw as f32, ph as f32];
        u.view = [0.0, 0.0, 1.0, 0.0];
        u.dest = [w as f32, h as f32, 1.0, 1.0];
        self.queue.write_buffer(&ec.uniforms_buf, 0, bytemuck::bytes_of(&u));

        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("develop ext core cached"),
        });

        if need_moments {
            let mut pass = enc.begin_compute_pass(&Default::default());
            match &ec.guided.moments_full {
                MomentsPass::Direct { pipe_full, bind } => {
                    pass.set_pipeline(if *pipe_full { &self.pipes.guided_prep_full } else { &self.pipes.guided_prep });
                    pass.set_bind_group(0, bind, &[]);
                    pass.dispatch_workgroups(gx, gy, 1);
                }
                MomentsPass::TwoStage { stage_size, prep, reduce, .. } => {
                    let (sx, sy) = groups(stage_size.0, stage_size.1);
                    pass.set_pipeline(&self.pipes.guided_prep_full);
                    pass.set_bind_group(0, prep, &[]);
                    pass.dispatch_workgroups(sx, sy, 1);
                    pass.set_pipeline(&self.pipes.guided_reduce);
                    pass.set_bind_group(0, reduce, &[]);
                    pass.dispatch_workgroups(gx, gy, 1);
                }
            }
            ec.moments_cache = Some((m_key, MomentsQuality::Full));
        }

        if need_guided {
            let mut pass = enc.begin_compute_pass(&Default::default());
            let pipes = [
                &self.pipes.guided_box_h,
                &self.pipes.guided_box_v,
                &self.pipes.guided_coef,
                &self.pipes.guided_box_h,
                &self.pipes.guided_box_v,
            ];
            for (step, pipe) in pipes.iter().enumerate() {
                pass.set_pipeline(pipe);
                pass.set_bind_group(0, &ec.guided.steps[step], &[]);
                match step {
                    0 | 3 => pass.dispatch_workgroups(pw.div_ceil(256), ph, 1),
                    1 | 4 => pass.dispatch_workgroups(ph.div_ceil(256), pw, 1),
                    _ => pass.dispatch_workgroups(gx, gy, 1),
                }
            }
            ec.guided_cache = Some((g_key, MomentsQuality::Full));
        }

        if need_llap {
            if ec.llap.n_levels >= 2 {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.pipes.llap_down);
                for (l, b) in ec.llap.g_down_binds.iter().enumerate() {
                    let (dw, dh) = ec.llap.sizes[l + 1];
                    let (dgx, dgy) = groups(dw, dh);
                    pass.set_bind_group(0, b, &[]);
                    pass.dispatch_workgroups(dgx, dgy, 1);
                }
                pass.set_pipeline(&self.pipes.llap_clear);
                for (l, b) in ec.llap.clear_acc_binds.iter().enumerate() {
                    let (lw, lh) = ec.llap.sizes[l];
                    let (lgx, lgy) = groups(lw, lh);
                    pass.set_bind_group(0, b, &[]);
                    pass.dispatch_workgroups(lgx, lgy, 1);
                }
                {
                    let (cw, ch) = ec.llap.sizes[ec.llap.n_levels - 1];
                    let (cgx, cgy) = groups(cw, ch);
                    pass.set_bind_group(0, &ec.llap.clear_coarsest_bind, &[]);
                    pass.dispatch_workgroups(cgx, cgy, 1);
                }
                for k in 0..LLAP_SAMPLES {
                    pass.set_pipeline(&self.pipes.llap_remap);
                    pass.set_bind_group(0, &ec.llap.remap_binds[k], &[]);
                    pass.dispatch_workgroups(gx, gy, 1);
                    pass.set_pipeline(&self.pipes.llap_down);
                    for (l, b) in ec.llap.r_down_binds.iter().enumerate() {
                        let (dw, dh) = ec.llap.sizes[l + 1];
                        let (dgx, dgy) = groups(dw, dh);
                        pass.set_bind_group(0, b, &[]);
                        pass.dispatch_workgroups(dgx, dgy, 1);
                    }
                    pass.set_pipeline(&self.pipes.llap_accum);
                    for (l, b) in ec.llap.accum_binds[k].iter().enumerate() {
                        let (lw, lh) = ec.llap.sizes[l];
                        let (lgx, lgy) = groups(lw, lh);
                        pass.set_bind_group(0, b, &[]);
                        pass.dispatch_workgroups(lgx, lgy, 1);
                    }
                }
                pass.set_pipeline(&self.pipes.llap_collapse);
                for l in (0..ec.llap.n_levels - 1).rev() {
                    let (lw, lh) = ec.llap.sizes[l];
                    let (lgx, lgy) = groups(lw, lh);
                    pass.set_bind_group(0, &ec.llap.collapse_binds[l], &[]);
                    pass.dispatch_workgroups(lgx, lgy, 1);
                }
            }
            ec.llap_cache = Some((l_key, MomentsQuality::Full));
        }

        let src_tex = loaded.stage_caches.get_tex(slot)?;
        let ec_ref = loaded.stage_caches.ext_core.as_ref()?;
        let src_v = src_tex.create_view(&wgpu::TextureViewDescriptor {
            base_mip_level: 0,
            mip_level_count: Some(1),
            ..Default::default()
        });
        let ab_v = view_of(&ec_ref.guided.textures[2]);
        let llap_v = view_of(&ec_ref.llap.collapse_pyr[0]);
        let out_v = view_of(&out);
        let bg = bind(
            &self.device,
            &self.pipes.export_f16.get_bind_group_layout(0),
            &[
                (0, ec_ref.uniforms_buf.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(&src_v)),
                (2, wgpu::BindingResource::TextureView(&ab_v)),
                (3, wgpu::BindingResource::TextureView(&llap_v)),
                (4, wgpu::BindingResource::TextureView(&out_v)),
            ],
        );
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipes.export_f16);
            pass.set_bind_group(0, &bg, &[]);
            let (fgx, fgy) = groups(w, h);
            pass.dispatch_workgroups(fgx, fgy, 1);
        }
        self.queue.submit([enc.finish()]);
        Some(out)
    }

}
