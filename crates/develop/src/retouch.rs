//! Proxy-membrane normalized-convolution `Heal` & `Clone` retouch and 3-band
//! frequency-separation skin `Smoothing` (GPU + CPU parity).

use bytemuck::{Pod, Zeroable};
use mirume_gpu::wgpu;

use crate::masks::{
    build_gaussian_kernel, copy_tex_2d, decode_display_rgb, encode_display_rgb, make_rgba32f_tex,
    readback_rgba32f_texture, sstep,
};
use crate::recipe::{Retouch, RetouchMode, Smoothing};

pub(crate) const RETOUCH_WGSL: &str = include_str!("shaders/retouch.wgsl");

/// Proxy-scale cap for wide membrane / coarse blurs so GPU & CPU stay O(N) and match.
const PROXY_SIGMA_CAP: f64 = 6.0;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub(crate) struct RetouchUniforms {
    geom: [f32; 4],
    params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(crate) struct BlurUniforms {
    meta: [u32; 4],
    weights: [[f32; 4]; 17],
}

impl Default for BlurUniforms {
    fn default() -> Self {
        Self { meta: [0; 4], weights: [[0.0; 4]; 17] }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub(crate) struct ResampleUniforms {
    sizes: [u32; 4],
}

/// Computes `(proxy_w, proxy_h, proxy_sigma)` for a potentially wide Gaussian blur.
#[inline]
fn proxy_blur_dims(width: u32, height: u32, sigma: f64) -> (u32, u32, f64) {
    if sigma <= PROXY_SIGMA_CAP || width.max(height) <= 16 {
        return (width, height, sigma);
    }
    let scale = (PROXY_SIGMA_CAP / sigma).clamp(0.125, 1.0);
    let pw = ((f64::from(width) * scale).round() as u32).max(4).min(width);
    let ph = ((f64::from(height) * scale).round() as u32).max(4).min(height);
    let actual_scale = f64::from(pw.max(ph)) / f64::from(width.max(height));
    (pw, ph, (sigma * actual_scale).max(0.5))
}

#[inline]
fn sample_rgba_bilinear_cpu(src: &[[f32; 4]], width: u32, height: u32, fx: f32, fy: f32) -> [f32; 4] {
    let w = width as i32;
    let h = height as i32;
    let x0 = fx.floor() as i32;
    let y0 = fy.floor() as i32;
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    let get = |x: i32, y: i32| -> [f32; 4] {
        let cx = x.clamp(0, w - 1) as usize;
        let cy = y.clamp(0, h - 1) as usize;
        src[cy * width as usize + cx]
    };
    let c00 = get(x0, y0);
    let c10 = get(x0 + 1, y0);
    let c01 = get(x0, y0 + 1);
    let c11 = get(x0 + 1, y0 + 1);
    let mut out = [0.0f32; 4];
    for c in 0..4 {
        let top = c00[c] + (c10[c] - c00[c]) * tx;
        let bot = c01[c] + (c11[c] - c01[c]) * tx;
        out[c] = top + (bot - top) * ty;
    }
    out
}

fn resample_rgba_cpu(src: &[[f32; 4]], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<[f32; 4]> {
    if sw == dw && sh == dh {
        return src.to_vec();
    }
    let mut out = vec![[0.0f32; 4]; dw as usize * dh as usize];
    for y in 0..dh {
        let fy = (y as f32 + 0.5) * sh as f32 / dh as f32 - 0.5;
        let row = y as usize * dw as usize;
        for x in 0..dw {
            let fx = (x as f32 + 0.5) * sw as f32 / dw as f32 - 0.5;
            out[row + x as usize] = sample_rgba_bilinear_cpu(src, sw, sh, fx, fy);
        }
    }
    out
}

fn gaussian_blur_rgba_direct_cpu(src: &[[f32; 4]], width: u32, height: u32, sigma: f64) -> Vec<[f32; 4]> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || sigma <= 1e-4 {
        return src.to_vec();
    }
    let (radius, weights) = build_gaussian_kernel(sigma);
    if radius == 0 {
        return src.to_vec();
    }
    let mut tmp = vec![[0.0f32; 4]; w * h];
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let c0 = src[row + x];
            let mut sum = [c0[0] * weights[0], c0[1] * weights[0], c0[2] * weights[0], c0[3] * weights[0]];
            for (k, &wt) in weights.iter().enumerate().skip(1) {
                let l = src[row + x.saturating_sub(k)];
                let r = src[row + (x + k).min(w - 1)];
                for ch in 0..4 {
                    sum[ch] += (l[ch] + r[ch]) * wt;
                }
            }
            tmp[row + x] = sum;
        }
    }
    let mut out = vec![[0.0f32; 4]; w * h];
    for y in 0..h {
        for x in 0..w {
            let c0 = tmp[y * w + x];
            let mut sum = [c0[0] * weights[0], c0[1] * weights[0], c0[2] * weights[0], c0[3] * weights[0]];
            for (k, &wt) in weights.iter().enumerate().skip(1) {
                let u = tmp[y.saturating_sub(k) * w + x];
                let d = tmp[(y + k).min(h - 1) * w + x];
                for ch in 0..4 {
                    sum[ch] += (u[ch] + d[ch]) * wt;
                }
            }
            out[y * w + x] = sum;
        }
    }
    out
}

pub(crate) fn gaussian_blur_rgba_proxy_cpu(src: &[[f32; 4]], width: u32, height: u32, sigma: f64) -> Vec<[f32; 4]> {
    let (pw, ph, p_sigma) = proxy_blur_dims(width, height, sigma);
    if pw == width && ph == height {
        return gaussian_blur_rgba_direct_cpu(src, width, height, sigma);
    }
    let down = resample_rgba_cpu(src, width, height, pw, ph);
    let blurred = gaussian_blur_rgba_direct_cpu(&down, pw, ph, p_sigma);
    resample_rgba_cpu(&blurred, pw, ph, width, height)
}

// ---- CPU Retouch (Clone & Heal) and 3-Band Smoothing -----------------------------

/// Applies `Clone` or proxy-membrane normalized-convolution `Heal` on CPU,
/// returning the full shifted/healed image (to be blended through `mask * opacity`).
pub fn apply_retouch_cpu(
    image: &[[f32; 4]],
    mask: &[f32],
    width: u32,
    height: u32,
    retouch: Retouch,
) -> Vec<[f32; 4]> {
    let w = width as usize;
    let h = height as usize;
    let n = w * h;
    if n == 0 {
        return Vec::new();
    }
    let dx = (retouch.offset.x * f64::from(width)) as f32;
    let dy = (retouch.offset.y * f64::from(height)) as f32;

    let mut shifted = vec![[0.0f32; 4]; n];
    for y in 0..height {
        let row = y as usize * w;
        for x in 0..width {
            shifted[row + x as usize] = sample_rgba_bilinear_cpu(image, width, height, x as f32 + dx, y as f32 + dy);
        }
    }
    if retouch.mode == RetouchMode::Clone {
        return shifted;
    }

    // Heal: 2-scale normalized convolution proxy membrane matching Swift
    // `DevelopEngine+Layers.swift` / `KernelLibrary.healCompose` at blemish scale
    // while seamlessly bridging wider patches via the coarse proxy scale.
    let long = f64::from(width.max(height));
    let sigma1 = (long * 0.02).max(1.0);
    let sigma2 = (long * 0.08).max(4.0);
    let mut weighted_outside = vec![[0.0f32; 4]; n];
    for i in 0..n {
        let outside = 1.0 - mask[i].clamp(0.0, 1.0);
        let p = image[i];
        weighted_outside[i] = [p[0] * outside, p[1] * outside, p[2] * outside, outside];
    }

    let sl1_buf = gaussian_blur_rgba_proxy_cpu(&shifted, width, height, sigma1);
    let nd1_buf = gaussian_blur_rgba_proxy_cpu(&weighted_outside, width, height, sigma1);
    let sl2_buf = gaussian_blur_rgba_proxy_cpu(&shifted, width, height, sigma2);
    let nd2_buf = gaussian_blur_rgba_proxy_cpu(&weighted_outside, width, height, sigma2);

    let mut out = vec![[0.0f32; 4]; n];
    for i in 0..n {
        let s = shifted[i];
        let sl1 = sl1_buf[i];
        let nd1 = nd1_buf[i];
        let sl2 = sl2_buf[i];
        let nd2 = nd2_buf[i];
        let w1 = sstep(0.05, 0.25, nd1[3]);
        let w2 = sstep(0.02, 0.20, nd2[3]);
        let inv_d1 = 1.0 / nd1[3].max(1e-4);
        let inv_d2 = 1.0 / nd2[3].max(1e-4);
        let mut rgb = [0.0f32; 3];
        for c in 0..3 {
            let t_low2 = sl2[c] + (nd2[c] * inv_d2 - sl2[c]) * w2;
            let t_low1 = nd1[c] * inv_d1;
            let target_low = t_low2 + (t_low1 - t_low2) * w1;
            let source_low = sl2[c] + (sl1[c] - sl2[c]) * w1;
            rgb[c] = (target_low + (s[c] - source_low)).max(0.0);
        }
        out[i] = [rgb[0], rgb[1], rgb[2], s[3]];
    }
    out
}

/// Convenience helper that applies `Clone`/`Heal` and blends the result over `image`
/// through `clamp(mask * opacity, 0, 1)`.
pub fn apply_retouch_blended_cpu(
    image: &[[f32; 4]],
    mask: &[f32],
    width: u32,
    height: u32,
    retouch: Retouch,
    opacity: f32,
) -> Vec<[f32; 4]> {
    let content = apply_retouch_cpu(image, mask, width, height, retouch);
    let op = opacity.clamp(0.0, 1.0);
    image
        .iter()
        .zip(&content)
        .zip(mask)
        .map(|((&base, &ret), &m)| {
            let a = (m * op).clamp(0.0, 1.0);
            [
                base[0] + (ret[0] - base[0]) * a,
                base[1] + (ret[1] - base[1]) * a,
                base[2] + (ret[2] - base[2]) * a,
                base[3],
            ]
        })
        .collect()
}

/// Applies 3-band frequency-separation skin `Smoothing` on CPU (scene-linear in/out),
/// matching Swift `DevelopEngine.smooth` and `KernelLibrary.smoothing`.
pub fn apply_smoothing_cpu(
    image: &[[f32; 4]],
    width: u32,
    height: u32,
    smoothing: Smoothing,
) -> Vec<[f32; 4]> {
    let n = width as usize * height as usize;
    if n == 0 || smoothing.is_identity() {
        return image.to_vec();
    }
    let long = f64::from(width.max(height));
    let fine_sigma = (long * 0.0007).max(0.4);
    let coarse_sigma = (long * 0.0045).max(1.0);

    let fine = gaussian_blur_rgba_proxy_cpu(image, width, height, fine_sigma);
    let coarse = gaussian_blur_rgba_proxy_cpu(image, width, height, coarse_sigma);

    let amt = (smoothing.amount / 100.0).clamp(0.0, 1.0) as f32;
    let tex = (smoothing.texture / 100.0).clamp(0.0, 1.0) as f32;
    let mid_keep = 1.0 - amt;
    let fine_keep = 1.0 - amt * (1.0 - tex);

    let mut out = vec![[0.0f32; 4]; n];
    for i in 0..n {
        let s = image[i];
        let c = encode_display_rgb([s[0], s[1], s[2]]);
        let f = encode_display_rgb([fine[i][0], fine[i][1], fine[i][2]]);
        let k = encode_display_rgb([coarse[i][0], coarse[i][1], coarse[i][2]]);
        let o = [
            k[0] + (f[0] - k[0]) * mid_keep + (c[0] - f[0]) * fine_keep,
            k[1] + (f[1] - k[1]) * mid_keep + (c[1] - f[1]) * fine_keep,
            k[2] + (f[2] - k[2]) * mid_keep + (c[2] - f[2]) * fine_keep,
        ];
        let lin = decode_display_rgb(o);
        out[i] = [lin[0], lin[1], lin[2], s[3]];
    }
    out
}

// ---- GPU Retouch & Smoothing Processor -------------------------------------------

/// GPU `wgpu` compute processor for `Clone`, normalized-convolution `Heal`,
/// and 3-band frequency-separation skin `Smoothing`.
pub struct RetouchGpuProcessor {
    clone_pipe: wgpu::ComputePipeline,
    heal_prep_pipe: wgpu::ComputePipeline,
    heal_compose_pipe: wgpu::ComputePipeline,
    smooth_pipe: wgpu::ComputePipeline,
    resample_pipe: wgpu::ComputePipeline,
    blur_h_pipe: wgpu::ComputePipeline,
    blur_v_pipe: wgpu::ComputePipeline,
    retouch_buf: wgpu::Buffer,
    blur_buf: wgpu::Buffer,
    resample_buf: wgpu::Buffer,
}

impl RetouchGpuProcessor {
    pub fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("retouch.wgsl"),
            source: wgpu::ShaderSource::Wgsl(RETOUCH_WGSL.into()),
        });
        let mk = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let retouch_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("retouch uniforms"),
            size: std::mem::size_of::<RetouchUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let blur_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("retouch blur uniforms"),
            size: std::mem::size_of::<BlurUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let resample_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("retouch resample uniforms"),
            size: std::mem::size_of::<ResampleUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            clone_pipe: mk("clone_shift"),
            heal_prep_pipe: mk("heal_prep"),
            heal_compose_pipe: mk("heal_compose"),
            smooth_pipe: mk("smooth_3band"),
            resample_pipe: mk("resample_rgba"),
            blur_h_pipe: mk("blur_rgba_h"),
            blur_v_pipe: mk("blur_rgba_v"),
            retouch_buf,
            blur_buf,
            resample_buf,
        }
    }

    /// Runs `Clone` or `Heal` on GPU, returning a fresh `Rgba32Float` texture.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_retouch(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        image: &wgpu::Texture,
        mask: &wgpu::Texture,
        width: u32,
        height: u32,
        retouch: Retouch,
    ) -> wgpu::Texture {
        let w = width.max(1);
        let h = height.max(1);
        let dx = (retouch.offset.x * f64::from(w)) as f32;
        let dy = (retouch.offset.y * f64::from(h)) as f32;
        let ru = RetouchUniforms { geom: [w as f32, h as f32, dx, dy], params: [0.0; 4] };
        queue.write_buffer(&self.retouch_buf, 0, bytemuck::bytes_of(&ru));

        let shifted = make_rgba32f_tex(device, "retouch shifted", w, h);
        let img_v = image.create_view(&wgpu::TextureViewDescriptor::default());
        let shifted_v = shifted.create_view(&wgpu::TextureViewDescriptor::default());

        if retouch.mode == RetouchMode::Clone {
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("clone bg"),
                layout: &self.clone_pipe.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: self.retouch_buf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&img_v) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&shifted_v) },
                ],
            });
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("clone") });
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("clone"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.clone_pipe);
                pass.set_bind_group(0, &bg, &[]);
                pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
            }
            queue.submit([enc.finish()]);
            return shifted;
        }

        // Heal path
        let weighted = make_rgba32f_tex(device, "heal weighted", w, h);
        let mask_v = mask.create_view(&wgpu::TextureViewDescriptor::default());
        let weighted_v = weighted.create_view(&wgpu::TextureViewDescriptor::default());
        let bg_prep = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("heal prep bg"),
            layout: &self.heal_prep_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.retouch_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&img_v) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&mask_v) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&shifted_v) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&weighted_v) },
            ],
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("heal prep") });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("heal prep"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.heal_prep_pipe);
            pass.set_bind_group(0, &bg_prep, &[]);
            pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
        }
        queue.submit([enc.finish()]);

        let long = f64::from(w.max(h));
        let sigma1 = (long * 0.02).max(1.0);
        let sigma2 = (long * 0.08).max(4.0);
        let shifted_low1 = self.blur_rgba_proxy(device, queue, &shifted, w, h, sigma1);
        let num_den1 = self.blur_rgba_proxy(device, queue, &weighted, w, h, sigma1);
        let shifted_low2 = self.blur_rgba_proxy(device, queue, &shifted, w, h, sigma2);
        let num_den2 = self.blur_rgba_proxy(device, queue, &weighted, w, h, sigma2);

        let out = make_rgba32f_tex(device, "heal out", w, h);
        let sl1_v = shifted_low1.create_view(&wgpu::TextureViewDescriptor::default());
        let nd1_v = num_den1.create_view(&wgpu::TextureViewDescriptor::default());
        let sl2_v = shifted_low2.create_view(&wgpu::TextureViewDescriptor::default());
        let nd2_v = num_den2.create_view(&wgpu::TextureViewDescriptor::default());
        let out_v = out.create_view(&wgpu::TextureViewDescriptor::default());
        let bg_comp = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("heal compose bg"),
            layout: &self.heal_compose_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.retouch_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&shifted_v) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&sl1_v) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&nd1_v) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&sl2_v) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&nd2_v) },
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&out_v) },
            ],
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("heal compose") });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("heal compose"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.heal_compose_pipe);
            pass.set_bind_group(0, &bg_comp, &[]);
            pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
        }
        queue.submit([enc.finish()]);
        out
    }

    /// Runs 3-band frequency-separation skin `Smoothing` on GPU, returning a fresh `Rgba32Float` texture.
    pub fn apply_smoothing(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        image: &wgpu::Texture,
        width: u32,
        height: u32,
        smoothing: Smoothing,
    ) -> wgpu::Texture {
        let w = width.max(1);
        let h = height.max(1);
        let out = make_rgba32f_tex(device, "smoothing out", w, h);
        if smoothing.is_identity() {
            copy_tex_2d(device, queue, image, &out, w, h);
            return out;
        }
        let long = f64::from(w.max(h));
        let fine_sigma = (long * 0.0007).max(0.4);
        let coarse_sigma = (long * 0.0045).max(1.0);
        let fine = self.blur_rgba_proxy(device, queue, image, w, h, fine_sigma);
        let coarse = self.blur_rgba_proxy(device, queue, image, w, h, coarse_sigma);

        let ru = RetouchUniforms {
            geom: [w as f32, h as f32, 0.0, 0.0],
            params: [
                (smoothing.amount / 100.0).clamp(0.0, 1.0) as f32,
                (smoothing.texture / 100.0).clamp(0.0, 1.0) as f32,
                1.0,
                0.0,
            ],
        };
        queue.write_buffer(&self.retouch_buf, 0, bytemuck::bytes_of(&ru));

        let src_v = image.create_view(&wgpu::TextureViewDescriptor::default());
        let fine_v = fine.create_view(&wgpu::TextureViewDescriptor::default());
        let coarse_v = coarse.create_view(&wgpu::TextureViewDescriptor::default());
        let out_v = out.create_view(&wgpu::TextureViewDescriptor::default());
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("smooth 3band bg"),
            layout: &self.smooth_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.retouch_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&src_v) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&fine_v) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&coarse_v) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&out_v) },
            ],
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("smooth 3band") });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("smooth 3band"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.smooth_pipe);
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
        }
        queue.submit([enc.finish()]);
        out
    }

    fn resample(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        src: &wgpu::Texture,
        src_size: (u32, u32),
        dst_size: (u32, u32),
    ) -> wgpu::Texture {
        let (sw, sh) = src_size;
        let (dw, dh) = dst_size;
        let dst = make_rgba32f_tex(device, "retouch resample", dw, dh);
        let u = ResampleUniforms { sizes: [sw, sh, dw, dh] };
        queue.write_buffer(&self.resample_buf, 0, bytemuck::bytes_of(&u));
        let src_v = src.create_view(&wgpu::TextureViewDescriptor::default());
        let dst_v = dst.create_view(&wgpu::TextureViewDescriptor::default());
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("resample bg"),
            layout: &self.resample_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.resample_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&src_v) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&dst_v) },
            ],
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("resample") });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("resample"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.resample_pipe);
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups(dw.div_ceil(16), dh.div_ceil(16), 1);
        }
        queue.submit([enc.finish()]);
        dst
    }

    fn blur_rgba_direct(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        src: &wgpu::Texture,
        w: u32,
        h: u32,
        sigma: f64,
    ) -> wgpu::Texture {
        let (radius, weights) = build_gaussian_kernel(sigma);
        let dst = make_rgba32f_tex(device, "retouch blur dst", w, h);
        if radius == 0 {
            copy_tex_2d(device, queue, src, &dst, w, h);
            return dst;
        }
        let tmp = make_rgba32f_tex(device, "retouch blur tmp", w, h);
        let mut bu = BlurUniforms { meta: [w, h, radius as u32, 0], weights: [[0.0; 4]; 17] };
        for (i, &wt) in weights.iter().enumerate() {
            bu.weights[i >> 2][i & 3] = wt;
        }
        queue.write_buffer(&self.blur_buf, 0, bytemuck::bytes_of(&bu));

        let src_v = src.create_view(&wgpu::TextureViewDescriptor::default());
        let tmp_v = tmp.create_view(&wgpu::TextureViewDescriptor::default());
        let dst_v = dst.create_view(&wgpu::TextureViewDescriptor::default());
        let bg_h = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blur h bg"),
            layout: &self.blur_h_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.blur_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&src_v) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&tmp_v) },
            ],
        });
        let bg_v = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blur v bg"),
            layout: &self.blur_v_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.blur_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&tmp_v) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&dst_v) },
            ],
        });

        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("blur rgba") });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("blur rgba h"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.blur_h_pipe);
            pass.set_bind_group(0, &bg_h, &[]);
            pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
        }
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("blur rgba v"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.blur_v_pipe);
            pass.set_bind_group(0, &bg_v, &[]);
            pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
        }
        queue.submit([enc.finish()]);
        dst
    }

    pub(crate) fn blur_rgba_proxy(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        src: &wgpu::Texture,
        w: u32,
        h: u32,
        sigma: f64,
    ) -> wgpu::Texture {
        let (pw, ph, p_sigma) = proxy_blur_dims(w, h, sigma);
        if pw == w && ph == h {
            return self.blur_rgba_direct(device, queue, src, w, h, sigma);
        }
        let down = self.resample(device, queue, src, (w, h), (pw, ph));
        let blurred = self.blur_rgba_direct(device, queue, &down, pw, ph, p_sigma);
        self.resample(device, queue, &blurred, (pw, ph), (w, h))
    }

    pub fn readback_rgba(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tex: &wgpu::Texture,
        w: u32,
        h: u32,
    ) -> Vec<[f32; 4]> {
        readback_rgba32f_texture(device, queue, tex, w, h)
    }
}
