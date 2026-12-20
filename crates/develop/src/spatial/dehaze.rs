//! Dark-channel Dehaze (CPU & GPU) with top-0.1% atmospheric airlight and caching.

use mirume_gpu::wgpu;

use crate::params::LUMA;
use crate::pointwise::{decode_display3, encode_display_scalar, encode_display3};
use crate::recipe::Dehaze;

use super::detail::{box_blur_cpu, erode_x_cpu};
use super::gpu_pass::{SpatialGpuPass, make_storage_tex, make_storage_tex_fmt, make_uniform_buf, view};
use super::{SpatialUniforms, dot3, downsample_rgba_cpu, proxy_dims, sample_bilin_rgba};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DehazeAirlightKey {
    pub(super) input_key: [u8; 32],
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) gain_bits: u32,
}

pub(super) struct DehazeAirlightEntry {
    pub(super) key: DehazeAirlightKey,
    pub(super) a_disp: [f32; 3],
    pub(super) dark_eroded: wgpu::Texture,
}

/// Resolves the top-0.1% atmospheric airlight `[Ar, Ag, Ab]` (display-encoded, clamped to `[0.35, 1.2]`)
/// from the 256-bin fixed-point accumulator `[sum_r, sum_g, sum_b, count] * 256`.
pub fn resolve_airlight_from_bins(bins: &[u32; 1024], total_pixels: u32) -> [f32; 3] {
    let target = ((f64::from(total_pixels) * 0.001).ceil() as u64).max(1);
    let mut acc_r = 0u64;
    let mut acc_g = 0u64;
    let mut acc_b = 0u64;
    let mut acc_n = 0u64;
    for b in (0..256).rev() {
        let base = b * 4;
        let cnt = u64::from(bins[base + 3]);
        if cnt == 0 {
            continue;
        }
        acc_r += u64::from(bins[base]);
        acc_g += u64::from(bins[base + 1]);
        acc_b += u64::from(bins[base + 2]);
        acc_n += cnt;
        if acc_n >= target {
            break;
        }
    }
    if acc_n == 0 {
        return [0.75, 0.75, 0.75];
    }
    let inv = 1.0 / (acc_n as f64 * 1024.0);
    let lin = [(acc_r as f64 * inv) as f32, (acc_g as f64 * inv) as f32, (acc_b as f64 * inv) as f32];
    let disp = encode_display3([lin[0].max(0.0), lin[1].max(0.0), lin[2].max(0.0)]);
    [disp[0].clamp(0.35, 1.2), disp[1].clamp(0.35, 1.2), disp[2].clamp(0.35, 1.2)]
}

// ---- Dehaze (CPU) ---------------------------------------------------------------

/// `gain` is `params::dehaze_scene_gain`: the picture is taken that much
/// brighter throughout and handed back at its own level.
pub fn apply_dehaze_cpu(src: &[[f32; 4]], width: u32, height: u32, dehaze: &Dehaze, gain: f32) -> Vec<[f32; 4]> {
    if dehaze.is_identity() || width == 0 || height == 0 {
        return src.to_vec();
    }
    let amount = (dehaze.amount / 100.0).clamp(-1.0, 1.0) as f32;
    let (pw, ph) = proxy_dims(width, height, 512);
    let mut proxy = downsample_rgba_cpu(src, width, height, pw, ph);
    for p in &mut proxy {
        *p = [p[0] * gain, p[1] * gain, p[2] * gain, p[3]];
    }
    let long = pw.max(ph) as f32;

    // 1. Dark channel + display luma on proxy.
    let dark: Vec<[f32; 4]> = proxy
        .iter()
        .map(|p| {
            let rgb = [p[0].max(0.0), p[1].max(0.0), p[2].max(0.0)];
            let e = encode_display3(rgb);
            let d = e[0].min(e[1]).min(e[2]);
            let y = encode_display_scalar(dot3(rgb, LUMA));
            [d, y, 0.0, 1.0]
        })
        .collect();
    let erode_r = (long * 0.007).round().max(1.0) as i32;
    // The smallest value over a patch, then the largest over the same patch
    // of that: what is dark for less than a patch's width (a bright speck in
    // foliage) is gone, and a dark object keeps its own outline instead of
    // growing a band of "clear" sky around it, which showed as a bright fringe.
    let dark_eroded = erode_x_cpu(&erode_x_cpu(&dark, pw, ph, erode_r, false), pw, ph, erode_r, true);

    // 2. Top-0.1% atmospheric airlight via exact same 256-bin fixed-point accumulator as GPU.
    let mut bins = [0u32; 1024];
    for (p, de) in proxy.iter().zip(&dark_eroded) {
        let d = de[0].clamp(0.0, 1.0);
        let bin = ((d * 255.0 + 0.5) as usize).min(255);
        let base = bin * 4;
        bins[base] = bins[base].wrapping_add((p[0].clamp(0.0, 4.0) * 1024.0 + 0.5) as u32);
        bins[base + 1] = bins[base + 1].wrapping_add((p[1].clamp(0.0, 4.0) * 1024.0 + 0.5) as u32);
        bins[base + 2] = bins[base + 2].wrapping_add((p[2].clamp(0.0, 4.0) * 1024.0 + 0.5) as u32);
        bins[base + 3] = bins[base + 3].wrapping_add(1);
    }
    let a_disp = resolve_airlight_from_bins(&bins, pw * ph);
    let a_mean = ((a_disp[0] + a_disp[1] + a_disp[2]) / 3.0).max(0.3);

    // 3. Self-guided transmission refinement on proxy (positive amount only).
    let guided_ab = if amount >= 0.0 {
        let moments: Vec<[f32; 4]> = dark_eroded
            .iter()
            .map(|dy| {
                let d_norm = dy[0] / a_mean;
                let t_raw = (1.0 - 0.85 * amount * d_norm).clamp(0.25, 1.0);
                let i_g = dy[1];
                [i_g, t_raw, i_g * i_g, i_g * t_raw]
            })
            .collect();
        let gr = (long * 0.015).round().max(2.0) as i32;
        let mean_m = box_blur_cpu(&moments, pw, ph, gr);
        let coef: Vec<[f32; 4]> = mean_m
            .iter()
            .map(|m| {
                let var_i = (m[2] - m[0] * m[0]).max(0.0);
                let cov_it = m[3] - m[0] * m[1];
                let a = cov_it / (var_i + 0.01);
                let b = m[1] - a * m[0];
                [a, b, 0.0, 1.0]
            })
            .collect();
        box_blur_cpu(&coef, pw, ph, gr)
    } else {
        vec![[0.0, 1.0, 0.0, 1.0]; pw as usize * ph as usize]
    };

    // 4. Full-res dehaze apply.
    let mut out = Vec::with_capacity(src.len());
    for y in 0..height {
        for x in 0..width {
            let px = src[y as usize * width as usize + x as usize];
            let rgb = [px[0].max(0.0) * gain, px[1].max(0.0) * gain, px[2].max(0.0) * gain];
            let i_disp = encode_display3(rgb);
            let j = if amount >= 0.0 {
                let ab = sample_bilin_rgba(&guided_ab, pw, ph, [x as f32 + 0.5, y as f32 + 0.5], [width as f32, height as f32]);
                let i_g = encode_display_scalar(dot3(rgb, LUMA));
                let t = (ab[0] * i_g + ab[1]).clamp(0.25, 1.0);
                [
                    (i_disp[0] - a_disp[0]) / t + a_disp[0],
                    (i_disp[1] - a_disp[1]) / t + a_disp[1],
                    (i_disp[2] - a_disp[2]) / t + a_disp[2],
                ]
            } else {
                let t = 1.0 + 0.6 * amount;
                [
                    i_disp[0] * t + a_disp[0] * (1.0 - t),
                    i_disp[1] * t + a_disp[1] * (1.0 - t),
                    i_disp[2] * t + a_disp[2] * (1.0 - t),
                ]
            };
            let o = decode_display3([j[0].max(0.0), j[1].max(0.0), j[2].max(0.0)]);
            out.push([o[0] / gain, o[1] / gain, o[2] / gain, px[3]]);
        }
    }
    out
}

// ---- Dehaze (GPU) ---------------------------------------------------------------

impl SpatialGpuPass {
    /// GPU dark-channel Dehaze with top-0.1% atmospheric airlight and self-guided transmission.
    #[allow(clippy::too_many_arguments)]
    pub fn run_dehaze(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        src_view: &wgpu::TextureView,
        w: u32,
        h: u32,
        dehaze: &Dehaze,
        gain: f32,
    ) -> wgpu::Texture {
        self.run_dehaze_cached(device, queue, src_view, w, h, dehaze, gain, None)
    }

    /// GPU dark-channel Dehaze with optional airlight & eroded dark-channel caching keyed by
    /// `(input_key, w, h, gain.to_bits())` so dragging the Dehaze slider performs 0 readbacks.
    #[allow(clippy::too_many_arguments)]
    pub fn run_dehaze_cached(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        src_view: &wgpu::TextureView,
        w: u32,
        h: u32,
        dehaze: &Dehaze,
        gain: f32,
        cache_key: Option<[u8; 32]>,
    ) -> wgpu::Texture {
        let amount = (dehaze.amount / 100.0).clamp(-1.0, 1.0) as f32;
        let (pw, ph) = proxy_dims(w, h, 512);
        let long = pw.max(ph) as f32;

        let want_key = cache_key.map(|input_key| DehazeAirlightKey {
            input_key,
            width: w,
            height: h,
            gain_bits: gain.to_bits(),
        });

        let cached_stage_a: Option<([f32; 3], wgpu::TextureView)> = want_key.and_then(|k| {
            let guard = self.dehaze_cache.lock().ok()?;
            let entry = guard.as_ref().filter(|e| e.key == k)?;
            Some((entry.a_disp, view(&entry.dark_eroded)))
        });

        let (a_disp, owned_dark_eroded, cached_er_dv) = if let Some((a_disp, er_dv)) = cached_stage_a {
            if let Ok(mut st) = self.cache_stats.lock() {
                st.dehaze_airlight_hits += 1;
            }
            (a_disp, None, Some(er_dv))
        } else {
            if want_key.is_some()
                && let Ok(mut st) = self.cache_stats.lock()
            {
                st.dehaze_airlight_misses += 1;
            }
            // Stage A: compute proxy, dark channel, erode, and 256-bin airlight histogram.
            let bins_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("dehaze airlight bins"),
                size: 1024 * 4,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bins_read = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("dehaze airlight readback"),
                size: 1024 * 4,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });

            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("dehaze stage A") });
            enc.clear_buffer(&bins_buf, 0, None);
            let proxy = self.run_downsample(device, queue, &mut enc, src_view, w, h, pw, ph);
            let proxy_v = view(&proxy);
            let dark = make_storage_tex(device, "dehaze dark", pw, ph, wgpu::TextureUsages::empty());
            let dark_v = view(&dark);
            let u_p = SpatialUniforms {
                dims: [pw as f32, ph as f32, pw as f32, ph as f32],
                p0: [gain, 0.0, 0.0, 0.0],
                ..Default::default()
            };
            Self::dispatch(device, queue, &mut enc, &self.dark_channel, &u_p, &[(1, &proxy_v)], &dark_v, pw, ph);

            let erode_r = (long * 0.007).round().max(1.0) as i32;
            let er_tmp = make_storage_tex(device, "dehaze er tmp", pw, ph, wgpu::TextureUsages::empty());
            let dark_eroded = make_storage_tex(device, "dehaze er dst", pw, ph, wgpu::TextureUsages::empty());
            let er_tv = view(&er_tmp);
            let er_dv = view(&dark_eroded);
            let u_er = SpatialUniforms {
                dims: [pw as f32, ph as f32, pw as f32, ph as f32],
                p0: [erode_r as f32, 0.0, 0.0, 0.0],
                ..Default::default()
            };
            // Smallest over the patch, then largest over the same patch (see `apply_dehaze_cpu`).
            let er_mid = make_storage_tex(device, "dehaze er mid", pw, ph, wgpu::TextureUsages::empty());
            let er_mv = view(&er_mid);
            let u_grow = SpatialUniforms { p0: [erode_r as f32, 1.0, 0.0, 0.0], ..u_er };
            Self::dispatch(device, queue, &mut enc, &self.erode_h, &u_er, &[(1, &dark_v)], &er_tv, pw, ph);
            Self::dispatch(device, queue, &mut enc, &self.erode_v, &u_er, &[(1, &er_tv)], &er_mv, pw, ph);
            Self::dispatch(device, queue, &mut enc, &self.erode_h, &u_grow, &[(1, &er_mv)], &er_tv, pw, ph);
            Self::dispatch(device, queue, &mut enc, &self.erode_v, &u_grow, &[(1, &er_tv)], &er_dv, pw, ph);

            // Airlight bins pass
            let ubuf = make_uniform_buf(device, queue, &u_p);
            let bg_bins = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("dehaze bins bg"),
                layout: &self.dehaze_airlight_bins.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&proxy_v) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&er_dv) },
                    wgpu::BindGroupEntry { binding: 7, resource: bins_buf.as_entire_binding() },
                ],
            });
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
                pass.set_pipeline(&self.dehaze_airlight_bins);
                pass.set_bind_group(0, &bg_bins, &[]);
                pass.dispatch_workgroups(pw.div_ceil(16), ph.div_ceil(16), 1);
            }
            enc.copy_buffer_to_buffer(&bins_buf, 0, &bins_read, 0, 1024 * 4);
            queue.submit([enc.finish()]);

            let slice = bins_read.slice(..);
            slice.map_async(wgpu::MapMode::Read, |r| r.expect("map dehaze bins"));
            let _ = device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
            let mut bins = [0u32; 1024];
            {
                let mapped = slice.get_mapped_range().expect("mapped dehaze bins");
                bins.copy_from_slice(bytemuck::cast_slice(&mapped));
            }
            bins_read.unmap();

            let a_disp = resolve_airlight_from_bins(&bins, pw * ph);
            if let Some(k) = want_key
                && let Ok(mut guard) = self.dehaze_cache.lock()
            {
                *guard = Some(DehazeAirlightEntry { key: k, a_disp, dark_eroded });
                (a_disp, None, Some(er_dv))
            } else {
                drop(er_dv);
                (a_disp, Some(dark_eroded), None)
            }
        };

        let a_mean = ((a_disp[0] + a_disp[1] + a_disp[2]) / 3.0).max(0.3);
        let owned_er_dv = owned_dark_eroded.as_ref().map(view);
        let er_dv_ref = cached_er_dv.as_ref().or(owned_er_dv.as_ref()).expect("dark_eroded view");

        // Stage B: self-guided transmission refinement + full-res apply (0 readbacks!).
        let mut enc2 = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("dehaze stage B") });
        let guided_ab = if amount >= 0.0 {
            let mom = make_storage_tex(device, "dehaze mom", pw, ph, wgpu::TextureUsages::empty());
            let mom_v = view(&mom);
            let u_mom = SpatialUniforms {
                dims: [pw as f32, ph as f32, pw as f32, ph as f32],
                p0: [amount, a_mean, 0.0, 0.0],
                ..Default::default()
            };
            Self::dispatch(device, queue, &mut enc2, &self.dehaze_guide_moments, &u_mom, &[(1, er_dv_ref)], &mom_v, pw, ph);
            let gr = (long * 0.015).round().max(2.0) as i32;
            let mean_m = self.run_box(device, queue, &mut enc2, &mom_v, pw, ph, gr);
            let mean_mv = view(&mean_m);
            let coef = make_storage_tex(device, "dehaze coef", pw, ph, wgpu::TextureUsages::empty());
            let coef_v = view(&coef);
            let u_c = SpatialUniforms {
                dims: [pw as f32, ph as f32, pw as f32, ph as f32],
                p0: [0.01, 0.0, 0.0, 0.0],
                ..Default::default()
            };
            Self::dispatch(device, queue, &mut enc2, &self.dehaze_guide_coef, &u_c, &[(1, &mean_mv)], &coef_v, pw, ph);
            self.run_box(device, queue, &mut enc2, &coef_v, pw, ph, gr)
        } else {
            make_storage_tex(device, "dehaze dummy ab", 1, 1, wgpu::TextureUsages::empty())
        };
        let ab_v = view(&guided_ab);
        let out = make_storage_tex_fmt(
            device,
            "dehaze out",
            w,
            h,
            wgpu::TextureFormat::Rgba16Float,
            wgpu::TextureUsages::COPY_SRC,
        );
        let out_v = view(&out);
        let u_app = SpatialUniforms {
            dims: [w as f32, h as f32, w as f32, h as f32],
            p0: [amount, a_disp[0], a_disp[1], a_disp[2]],
            p1: [gain, 0.0, 0.0, 0.0],
            ..Default::default()
        };
        Self::dispatch(device, queue, &mut enc2, &self.dehaze_apply_f16, &u_app, &[(1, src_view), (2, &ab_v)], &out_v, w, h);
        queue.submit([enc2.finish()]);
        out
    }
}
