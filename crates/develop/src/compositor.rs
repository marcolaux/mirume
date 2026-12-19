//! Unlimited-layer GPU & CPU compositor (`below_active_cache` + `MaskAtlas`
//! `D2Array` + dynamic storage buffers + `MaskBounds` scissor + on-GPU Red Mask Overlay `M`).

use bytemuck::{Pod, Zeroable};
use mirume_gpu::wgpu;
use sha2::{Digest, Sha256};

use crate::masks::{
    ExternalMaskProvider, MaskBounds, MaskGpuEvaluator, compute_analytical_mask_bounds, compute_mask_bounds,
    copy_tex_2d, decode_display_rgb, decode_display_scalar, encode_display_rgb, encode_display_scalar,
    evaluate_mask_cpu, linear_rgb_to_oklab, mask_depends_on_image, oklab_to_linear_rgb,
    readback_rgba32f_texture, sstep, upload_rgba32f_texture,
};
use crate::params::{CURVE_LUT_LEN, bake_tone_lut, wb_multipliers};
use crate::recipe::{ClarityMethod, ColorBalanceZone, ColorBand, MaskLayer, MaskShape, SwiftMask};
use crate::retouch::{
    RetouchGpuProcessor, apply_retouch_cpu, apply_smoothing_cpu, gaussian_blur_rgba_proxy_cpu,
};

pub(crate) const COMPOSITOR_WGSL: &str = include_str!("shaders/compositor.wgsl");

pub(crate) const BLIT_RGBA16F_WGSL: &str = r#"
@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var dst_tex: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(16, 16)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(dst_tex);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let px = textureLoad(src_tex, vec2<i32>(id.xy), 0);
    textureStore(dst_tex, vec2<i32>(id.xy), px);
}
"#;

pub(crate) const BLIT_MASK_TO_R16F_WGSL: &str = r#"
@group(0) @binding(0) var src_mask: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> @builtin(position) vec4<f32> {
    let x = f32((vid & 1u) * 4u) - 1.0;
    let y = f32((vid & 2u) * 2u) - 1.0;
    return vec4<f32>(x, y, 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let v = textureLoad(src_mask, vec2<i32>(i32(pos.x), i32(pos.y)), 0).r;
    return vec4<f32>(v, 0.0, 0.0, 1.0);
}
"#;

pub(crate) const BLIT_ATLAS_SLICE_TO_R32F_WGSL: &str = r#"
struct SliceUniform {
    slice: vec4<u32>,
};

@group(0) @binding(0) var<uniform> u: SliceUniform;
@group(0) @binding(1) var atlas: texture_2d_array<f32>;
@group(0) @binding(2) var dst_mask: texture_storage_2d<r32float, write>;

@compute @workgroup_size(16, 16)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(dst_mask);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let v = textureLoad(atlas, vec2<i32>(id.xy), i32(u.slice.x), 0).r;
    textureStore(dst_mask, vec2<i32>(id.xy), vec4<f32>(v, 0.0, 0.0, 1.0));
}
"#;

fn make_rgba16f_tex(device: &wgpu::Device, label: &str, w: u32, h: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// Display style for the on-GPU / CPU Mask Overlay (`M` shortcut).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MaskOverlayDisplay {
    /// Translucent display-sRGB rubylith tint blended over the developed image (Red/Green).
    #[default]
    Tint,
    /// Grayscale matte (`0` = black unmasked, `1` = white full mask), scaled by layer opacity.
    BlackAndWhite,
}

/// Configuration for the on-GPU / CPU Mask Overlay (`M` shortcut).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaskOverlayConfig {
    /// Index into the raw layer list whose mask should be visualized.
    pub active_layer_index: Option<usize>,
    /// Display-sRGB RGBA overlay colour (default Swift rubylith red `[1.0, 0.15, 0.10, 0.55]`).
    pub color: [f32; 4],
    /// Tint overlay vs grayscale B&W matte.
    pub display: MaskOverlayDisplay,
}

impl Default for MaskOverlayConfig {
    fn default() -> Self {
        Self {
            active_layer_index: None,
            color: [1.0, 0.15, 0.10, 0.55],
            display: MaskOverlayDisplay::Tint,
        }
    }
}

/// Execution telemetry returned by [`LayerCompositor`] and [`composite_layers_cpu`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompositorStats {
    pub layers_total: usize,
    pub layers_executed: usize,
    pub below_active_cache_hit: bool,
    pub mask_cache_hits: usize,
    pub mask_evaluations: usize,
    pub spatial_blur_cache_hits: usize,
    pub mask_bounds: Vec<Option<MaskBounds>>,
}

/// Maximum custom `ColorEditor.ranges` hue wedges evaluated per [`MaskLayer`].
pub const MAX_LAYER_CE_RANGES: usize = 8;

/// OKLCh centre hues (`0..360°`) for the 8 basic `ColorEditor` swatches (matches `ColorLut361`).
pub const CE_BAND_CENTRES: [f32; 8] = [29.0, 62.0, 110.0, 142.0, 195.0, 264.0, 300.0, 340.0];

#[inline]
fn wrap_pos_deg(deg: f32) -> f32 {
    deg.rem_euclid(360.0)
}

/// Asymmetric neighbor raised-cosine weight for basic `ColorEditor` swatch `band_idx` (`0..8`)
/// at OKLCh `hue_deg`, forming an exact partition of unity (`∑ w_i = 1.0`) matching `ColorLut361`.
#[inline]
pub fn ce_band_weight(hue_deg: f32, band_idx: usize) -> f32 {
    let i = band_idx & 7;
    let centre = CE_BAND_CENTRES[i];
    let prev_centre = CE_BAND_CENTRES[(i + 7) & 7];
    let next_centre = CE_BAND_CENTRES[(i + 1) & 7];
    let diff = wrap_pos_deg(hue_deg - centre + 180.0) - 180.0;
    let span = if diff >= 0.0 {
        wrap_pos_deg(next_centre - centre)
    } else {
        wrap_pos_deg(centre - prev_centre)
    };
    let d_abs = diff.abs();
    if span <= 0.0 || d_abs >= span {
        0.0
    } else {
        0.5 * (1.0 + (std::f32::consts::PI * d_abs / span).cos())
    }
}

/// Packed per-layer adjustment block stored in a dynamically sized GPU storage buffer
/// (shared identically between WGSL `compositor.wgsl` and CPU `composite_layers_cpu`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct GpuLayerAdjust {
    pub wb: [f32; 4],
    pub tone0: [f32; 4],
    pub hdr: [f32; 4],
    pub detail: [f32; 4],
    pub adaptive: [f32; 4],
    pub mono_struct: [f32; 4],
    pub flags0: [f32; 4],
    pub flags1: [f32; 4],
    pub skin_params: [f32; 4],
    pub skin_range: [f32; 4],
    pub cb_master: [f32; 4],
    pub cb_shadows: [f32; 4],
    pub cb_midtones: [f32; 4],
    pub cb_highlights: [f32; 4],
    pub ce_bands: [[f32; 4]; 8],
    pub ce_range_geom: [[f32; 4]; MAX_LAYER_CE_RANGES],
    pub ce_range_adj: [[f32; 4]; MAX_LAYER_CE_RANGES],
    pub tone_lut: [[f32; 4]; CURVE_LUT_LEN],
}

impl Default for GpuLayerAdjust {
    fn default() -> Self {
        let mut lut = [[0.0f32; 4]; CURVE_LUT_LEN];
        for (i, slot) in lut.iter_mut().enumerate() {
            let v = i as f32 / (CURVE_LUT_LEN - 1) as f32;
            *slot = [v, v, v, v];
        }
        Self {
            wb: [1.0, 1.0, 1.0, 1.0],
            tone0: [0.0; 4],
            hdr: [0.0; 4],
            detail: [0.0; 4],
            adaptive: [0.0; 4],
            mono_struct: [0.0; 4],
            flags0: [0.0; 4],
            flags1: [0.0; 4],
            skin_params: [0.0; 4],
            skin_range: [50.0, 20.0, 10.0, 0.0],
            cb_master: [0.0; 4],
            cb_shadows: [0.0; 4],
            cb_midtones: [0.0; 4],
            cb_highlights: [0.0; 4],
            ce_bands: [[0.0; 4]; 8],
            ce_range_geom: [[0.0; 4]; MAX_LAYER_CE_RANGES],
            ce_range_adj: [[0.0; 4]; MAX_LAYER_CE_RANGES],
            tone_lut: lut,
        }
    }
}

impl GpuLayerAdjust {
    /// Packs a [`MaskLayer`]'s 12 `Tool::LAYER_TOOLS` adjustments into the shared GPU/CPU block.
    pub fn from_mask_layer(layer: &MaskLayer) -> (Self, bool) {
        let adj = layer.adjustments.layer_adjustments();
        let mut out = Self::default();

        let wb = match adj.white_balance {
            Some(w) if w.temperature.is_some() || w.tint.is_some() => wb_multipliers(w.temperature, w.tint),
            _ => [1.0, 1.0, 1.0],
        };
        let opacity = (layer.opacity / 100.0).clamp(0.0, 1.0) as f32;
        out.wb = [wb[0], wb[1], wb[2], opacity];

        if let Some(exp) = adj.exposure {
            out.tone0 = [
                exp.exposure.clamp(-4.0, 4.0) as f32,
                (exp.contrast / 100.0).clamp(-1.0, 1.0) as f32,
                (exp.brightness / 100.0).clamp(-1.0, 1.0) as f32,
                (exp.saturation / 100.0).clamp(-1.0, 1.0) as f32,
            ];
        }

        let mut needs_spatial = false;

        if let Some(hdr) = adj.high_dynamic_range
            && !hdr.is_identity()
        {
            needs_spatial = true;
            out.hdr = [
                (hdr.highlights / 100.0).clamp(-1.0, 1.0) as f32,
                (hdr.shadows / 100.0).clamp(-1.0, 1.0) as f32,
                (hdr.whites / 100.0).clamp(-1.0, 1.0) as f32,
                (hdr.blacks / 100.0).clamp(-1.0, 1.0) as f32,
            ];
        }

        let clarity = adj.clarity.unwrap_or_default();
        let dehaze = adj.dehaze.unwrap_or_default();
        if !clarity.is_identity() || !dehaze.is_identity() {
            needs_spatial = true;
            let method = match clarity.method {
                ClarityMethod::Natural => 0.0,
                ClarityMethod::Punch => 1.0,
                ClarityMethod::Neutral => 2.0,
            };
            out.detail = [
                (clarity.amount / 100.0).clamp(-1.0, 1.0) as f32,
                (clarity.structure / 100.0).clamp(-1.0, 1.0) as f32,
                method,
                (dehaze.amount / 100.0).clamp(-1.0, 1.0) as f32,
            ];
        }

        if let Some(at) = adj.adaptive_tone
            && !at.is_identity()
        {
            needs_spatial = true;
            out.adaptive = [
                (at.dynamic_brightness / 100.0).clamp(-1.0, 1.0) as f32,
                (at.amplify_whites / 100.0).clamp(0.0, 1.0) as f32,
                (at.amplify_blacks / 100.0).clamp(0.0, 1.0) as f32,
                (at.soft_contrast / 100.0).clamp(-1.0, 1.0) as f32,
            ];
        }

        if let Some(mono) = adj.monochrome
            && mono.has_structure()
        {
            needs_spatial = true;
            out.mono_struct = [
                (mono.structure / 100.0).clamp(-1.0, 1.0) as f32,
                (mono.structure_shadows / 100.0).clamp(-1.0, 1.0) as f32,
                (mono.structure_midtones / 100.0).clamp(-1.0, 1.0) as f32,
                (mono.structure_highlights / 100.0).clamp(-1.0, 1.0) as f32,
            ];
            out.flags0[0] = (mono.fine_structure / 100.0).clamp(-1.0, 1.0) as f32;
        }

        let curves_all = adj.curves_all();
        let (tone_lut, rgb_on, luma_on) = bake_tone_lut(adj.levels.as_ref(), curves_all.as_ref());
        out.tone_lut = tone_lut;
        out.flags0[1] = if rgb_on { 1.0 } else { 0.0 };
        out.flags0[2] = if luma_on { 1.0 } else { 0.0 };

        if let Some(ref ce) = adj.color_editor
            && !ce.is_identity()
        {
            let mut any_band = false;
            for (bi, &band) in ColorBand::ALL.iter().enumerate() {
                let a = ce.band(band);
                if !a.is_identity() {
                    any_band = true;
                }
                out.ce_bands[bi] = [
                    a.hue as f32,
                    (a.saturation / 100.0) as f32,
                    (a.lightness / 100.0) as f32,
                    band.hue() as f32,
                ];
            }

            let mut range_count = 0usize;
            let mut push_range = |r: &crate::recipe::ColorEditorRange| {
                if !r.is_enabled || r.adjustment.is_identity() || range_count >= MAX_LAYER_CE_RANGES {
                    return;
                }
                let center = r.hue.rem_euclid(360.0) as f32;
                let half_core = (r.width.max(1.0) * 0.5) as f32;
                let feather = (r.width * r.smoothness / 100.0).max(0.5) as f32;
                out.ce_range_geom[range_count] = [center, half_core, feather, 1.0];
                out.ce_range_adj[range_count] = [
                    r.adjustment.hue as f32,
                    (r.adjustment.saturation / 100.0) as f32,
                    (r.adjustment.lightness / 100.0) as f32,
                    0.0,
                ];
                range_count += 1;
            };
            for r in &ce.ranges {
                push_range(r);
            }
            if let Some(ref st) = ce.skin_tone {
                push_range(&st.range);
            }

            if let Some(ref st) = ce.skin_tone
                && !st.is_identity()
            {
                out.flags1[1] = 1.0;
                out.flags1[2] = (st.range.hue as f32).to_radians();
                out.flags1[3] = (st.uniformity_hue / 100.0).clamp(0.0, 1.0) as f32;
                out.skin_params = [
                    (st.uniformity_saturation / 100.0).clamp(0.0, 1.0) as f32,
                    (st.uniformity_lightness / 100.0).clamp(0.0, 1.0) as f32,
                    st.target_chroma as f32,
                    st.target_lightness as f32,
                ];
                let core = (st.range.width as f32).max(1.0) * 0.5;
                let feather = (st.range.width as f32 * st.range.smoothness as f32 / 100.0).max(0.5);
                out.skin_range = [st.range.hue.rem_euclid(360.0) as f32, core, feather, range_count as f32];
            } else {
                out.skin_range[3] = range_count as f32;
            }
            out.flags0[3] = if any_band || range_count > 0 { 1.0 } else { 0.0 };
        }

        if let Some(cb) = adj.color_balance
            && !cb.is_identity()
        {
            out.flags1[0] = 1.0;
            let pack_zone = |z: ColorBalanceZone| -> [f32; 4] {
                let rad = (z.hue as f32).to_radians();
                let r = (z.amount as f32 / 100.0) * 0.06;
                [
                    r * rad.cos(),
                    r * rad.sin(),
                    (z.saturation / 100.0).clamp(-1.0, 1.0) as f32,
                    (z.lightness / 100.0).clamp(-1.0, 1.0) as f32,
                ]
            };
            out.cb_master = pack_zone(cb.master);
            out.cb_shadows = pack_zone(cb.shadows);
            out.cb_midtones = pack_zone(cb.midtones);
            out.cb_highlights = pack_zone(cb.highlights);
        }

        (out, needs_spatial)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct LayerDispatchUniforms {
    scissor: [u32; 4],
    meta: [u32; 4],
    overlay_color: [f32; 4],
}

// ---- CPU Layer Pixel Evaluation & Unlimited-Layer Compositor ---------------------

#[inline]
fn sample_layer_lut_cpu(lut: &[[f32; 4]; CURVE_LUT_LEN], x: f32) -> [f32; 4] {
    let t = x.clamp(0.0, 1.0) * (CURVE_LUT_LEN - 1) as f32;
    let i0 = (t.floor() as usize).min(CURVE_LUT_LEN - 1);
    let i1 = (i0 + 1).min(CURVE_LUT_LEN - 1);
    let f = t - i0 as f32;
    let a = lut[i0];
    let b = lut[i1];
    [
        a[0] + (b[0] - a[0]) * f,
        a[1] + (b[1] - a[1]) * f,
        a[2] + (b[2] - a[2]) * f,
        a[3] + (b[3] - a[3]) * f,
    ]
}

#[inline]
fn lut_eval_channel_cpu(lut: &[[f32; 4]; CURVE_LUT_LEN], x: f32, ch: usize) -> f32 {
    let t = x.clamp(0.0, 1.0);
    let v = sample_layer_lut_cpu(lut, t)[ch];
    v + (x - t)
}

#[inline]
fn eval_layer_pixel_cpu(
    base_px: [f32; 4],
    content_px: [f32; 4],
    coarse_px: [f32; 4],
    fine_px: [f32; 4],
    mask_val: f32,
    adj: &GpuLayerAdjust,
    has_spatial: bool,
) -> [f32; 4] {
    let alpha = (mask_val.clamp(0.0, 1.0) * adj.wb[3]).clamp(0.0, 1.0);
    if alpha <= 1e-6 {
        return base_px;
    }

    let mut c = [
        (content_px[0] * adj.wb[0]).max(0.0),
        (content_px[1] * adj.wb[1]).max(0.0),
        (content_px[2] * adj.wb[2]).max(0.0),
    ];

    if has_spatial {
        let coarse_rgb = [
            (coarse_px[0] * adj.wb[0]).max(0.0),
            (coarse_px[1] * adj.wb[1]).max(0.0),
            (coarse_px[2] * adj.wb[2]).max(0.0),
        ];
        let fine_rgb = [
            (fine_px[0] * adj.wb[0]).max(0.0),
            (fine_px[1] * adj.wb[1]).max(0.0),
            (fine_px[2] * adj.wb[2]).max(0.0),
        ];

        // 1. HDR
        let hdr = adj.hdr;
        if hdr[0].abs() > 1e-5 || hdr[1].abs() > 1e-5 || hdr[2].abs() > 1e-5 || hdr[3].abs() > 1e-5 {
            let b = (coarse_rgb[0] * LUMA[0] + coarse_rgb[1] * LUMA[1] + coarse_rgb[2] * LUMA[2]).max(1e-5);
            let lb = (b / 0.18).log2();
            let sh_w = 1.0 - sstep(-4.25, -0.25, lb);
            let hl_w = sstep(0.25, 3.75, lb);
            let l_cur = (c[0] * LUMA[0] + c[1] * LUMA[1] + c[2] * LUMA[2]).max(1e-5);
            let ll = (l_cur / 0.18).log2();
            let mut stops = 2.5 * hdr[1] * sh_w - 2.0 * hdr[0] * hl_w;
            stops += hdr[2] * sstep(-0.5, 2.5, ll);
            stops += 1.5 * hdr[3] * (1.0 - sstep(-6.0, -2.0, ll));
            let g = stops.exp2();
            c = [c[0] * g, c[1] * g, c[2] * g];
        }

        // 2. Dehaze
        let dh = adj.detail[3];
        if dh.abs() > 1e-5 {
            let i_disp = encode_display_rgb([c[0].max(0.0), c[1].max(0.0), c[2].max(0.0)]);
            let c_disp = encode_display_rgb([coarse_rgb[0].max(0.0), coarse_rgb[1].max(0.0), coarse_rgb[2].max(0.0)]);
            let dark = c_disp[0].min(c_disp[1]).min(c_disp[2]);
            let a_l = 0.92f32;
            let j = if dh >= 0.0 {
                let t = (1.0 - 0.85 * dh * (dark / a_l)).clamp(0.25, 1.0);
                [
                    (i_disp[0] - a_l) / t + a_l,
                    (i_disp[1] - a_l) / t + a_l,
                    (i_disp[2] - a_l) / t + a_l,
                ]
            } else {
                let t = 1.0 + 0.6 * dh;
                [
                    i_disp[0] * t + a_l * (1.0 - t),
                    i_disp[1] * t + a_l * (1.0 - t),
                    i_disp[2] * t + a_l * (1.0 - t),
                ]
            };
            c = decode_display_rgb([j[0].max(0.0), j[1].max(0.0), j[2].max(0.0)]);
        }

        // 3. Clarity & Structure
        let det = adj.detail;
        if det[0].abs() > 1e-5 || det[1].abs() > 1e-5 {
            let l_cur = (c[0] * LUMA[0] + c[1] * LUMA[1] + c[2] * LUMA[2]).max(1e-5);
            let ll = l_cur.log2();
            let l_coarse = (coarse_rgb[0] * LUMA[0] + coarse_rgb[1] * LUMA[1] + coarse_rgb[2] * LUMA[2]).max(1e-5);
            let l_fine = (fine_rgb[0] * LUMA[0] + fine_rgb[1] * LUMA[1] + fine_rgb[2] * LUMA[2]).max(1e-5);
            let d_large = ll - l_coarse.log2();
            let d_small = ll - l_fine.log2();
            let mid = (l_cur / 0.18).log2();
            let mid_w = (-(mid * mid) / 12.5).exp();
            let mut stops = (det[0] * d_large + det[1] * d_small) * 0.9 * mid_w;
            if det[2] > 1.5 {
                let edge = d_large.abs().max(d_small.abs());
                stops /= 1.0 + (edge * edge) / 2.25;
            }
            if det[2] > 0.5 && det[2] < 1.5 {
                stops *= 1.3;
            }
            stops = stops.clamp(-2.0, 2.0);
            let f = stops.exp2();
            c = [c[0] * f, c[1] * f, c[2] * f];
            if det[2] > 0.5 && det[2] < 1.5 {
                let lo = l_cur * f;
                let s = 1.0 + 0.5 * stops.clamp(-1.0, 1.0);
                c = [lo + (c[0] - lo) * s, lo + (c[1] - lo) * s, lo + (c[2] - lo) * s];
            }
        }

        // 4. Adaptive Tone
        let ad = adj.adaptive;
        if ad[0].abs() > 1e-5 || ad[1] > 1e-5 || ad[2] > 1e-5 || ad[3].abs() > 1e-5 {
            let l_cur = (c[0] * LUMA[0] + c[1] * LUMA[1] + c[2] * LUMA[2]).max(1e-5);
            let y_cur = encode_display_scalar(l_cur).clamp(0.0, 1.0);
            let y_base = encode_display_scalar(
                (coarse_rgb[0] * LUMA[0] + coarse_rgb[1] * LUMA[1] + coarse_rgb[2] * LUMA[2]).max(1e-5),
            )
            .clamp(0.0, 1.0);
            let mut ny = y_cur;
            ny += ad[0] * 0.25 * (1.0 - (2.0 * y_base - 1.0).abs());
            ny += ad[1] * 0.20 * sstep(0.55, 0.98, y_cur);
            ny -= ad[2] * 0.20 * (1.0 - sstep(0.02, 0.45, y_cur));
            ny += ad[3] * 0.35 * (y_cur - y_base) * 4.0 * y_cur * (1.0 - y_cur);
            let nl = decode_display_scalar(ny.clamp(0.0, 1.0));
            let s = (nl / l_cur).clamp(0.0, 8.0);
            c = [c[0] * s, c[1] * s, c[2] * s];
        }

        // 5. Monochrome 5-band structure
        let ms = adj.mono_struct;
        let mf = adj.flags0[0];
        if ms[0].abs() > 1e-5 || ms[1].abs() > 1e-5 || ms[2].abs() > 1e-5 || ms[3].abs() > 1e-5 || mf.abs() > 1e-5 {
            let l_cur = (c[0] * LUMA[0] + c[1] * LUMA[1] + c[2] * LUMA[2]).max(1e-5);
            let y_cur = encode_display_scalar(l_cur).clamp(0.0, 1.0);
            let y_coarse = encode_display_scalar(
                (coarse_rgb[0] * LUMA[0] + coarse_rgb[1] * LUMA[1] + coarse_rgb[2] * LUMA[2]).max(1e-5),
            )
            .clamp(0.0, 1.0);
            let y_fine = encode_display_scalar(
                (fine_rgb[0] * LUMA[0] + fine_rgb[1] * LUMA[1] + fine_rgb[2] * LUMA[2]).max(1e-5),
            )
            .clamp(0.0, 1.0);
            let ws = (1.0 - y_coarse) * (1.0 - y_coarse);
            let wh = y_coarse * y_coarse;
            let wm = 2.0 * y_coarse * (1.0 - y_coarse);
            let gain = ms[0] + ms[1] * ws + ms[2] * wm + ms[3] * wh;
            let ny = (y_cur + 0.65 * gain * (y_cur - y_coarse) + 0.55 * mf * (y_cur - y_fine)).clamp(0.0, 1.0);
            let nl = decode_display_scalar(ny);
            let s = (nl / l_cur).clamp(0.0, 8.0);
            c = [c[0] * s, c[1] * s, c[2] * s];
        }
    }

    // 6. Pointwise Tone (Exposure, Saturation, Contrast, Brightness, Levels & Curves LUT)
    let t0 = adj.tone0;
    let lut_rgb_on = adj.flags0[1] > 0.5;
    let lut_luma_on = adj.flags0[2] > 0.5;
    if t0[0].abs() > 1e-5
        || t0[1].abs() > 1e-5
        || t0[2].abs() > 1e-5
        || t0[3].abs() > 1e-5
        || lut_rgb_on
        || lut_luma_on
    {
        let ev_g = t0[0].exp2();
        c = [c[0] * ev_g, c[1] * ev_g, c[2] * ev_g];
        let l = c[0] * LUMA[0] + c[1] * LUMA[1] + c[2] * LUMA[2];
        let sat = 1.0 + t0[3];
        c = [l + (c[0] - l) * sat, l + (c[1] - l) * sat, l + (c[2] - l) * sat];
        if t0[1].abs() > 1e-5 && l > 1e-6 {
            let y = encode_display_scalar(l);
            let t = y.clamp(0.0, 1.0);
            let k = 0.5 * t0[1];
            let ny = y + k * (t - 0.5) * 4.0 * t * (1.0 - t);
            let sc = decode_display_scalar(ny) / l;
            c = [c[0] * sc, c[1] * sc, c[2] * sc];
        }
        let mut d = encode_display_rgb(c);
        if t0[2].abs() > 1e-5 {
            let g = (-t0[2]).exp2();
            for ch in &mut d {
                let a = ch.abs().clamp(0.0, 1.0);
                let sg = if *ch < 0.0 { -1.0 } else if *ch > 0.0 { 1.0 } else { 0.0 };
                let p = if a > 0.0 { a.max(1e-12).powf(g) } else { 0.0 };
                *ch = sg * (p + (ch.abs() - a));
            }
        }
        if lut_rgb_on {
            d = [
                lut_eval_channel_cpu(&adj.tone_lut, d[0], 0),
                lut_eval_channel_cpu(&adj.tone_lut, d[1], 1),
                lut_eval_channel_cpu(&adj.tone_lut, d[2], 2),
            ];
        }
        if lut_luma_on {
            let yd = d[0] * LUMA[0] + d[1] * LUMA[1] + d[2] * LUMA[2];
            if yd > 1e-5 {
                let s = lut_eval_channel_cpu(&adj.tone_lut, yd, 3) / yd;
                d = [d[0] * s, d[1] * s, d[2] * s];
            }
        }
        c = decode_display_rgb(d);
    }

    // 7. OKLab Colour (Color Editor + SkinTone uniformity + Color Balance)
    let has_ce = adj.flags0[3] > 0.5;
    let has_cb = adj.flags1[0] > 0.5;
    let has_skin = adj.flags1[1] > 0.5;
    if has_ce || has_cb || has_skin {
        let lab = linear_rgb_to_oklab(c);
        let mut l_val = lab[0];
        let mut c_val = (lab[1] * lab[1] + lab[2] * lab[2]).sqrt();
        let mut h = if c_val > 1e-6 { lab[2].atan2(lab[1]) } else { 0.0 };
        let mut h_deg = h * 57.295_78;
        if h_deg < 0.0 {
            h_deg += 360.0;
        }
        let cw = sstep(0.008, 0.05, c_val);

        if has_ce {
            let (mut dh_deg, mut ds, mut dl) = (0.0f32, 0.0f32, 0.0f32);
            for (bi, b) in adj.ce_bands.iter().enumerate() {
                if b[0].abs() < 1e-5 && b[1].abs() < 1e-5 && b[2].abs() < 1e-5 {
                    continue;
                }
                let w = ce_band_weight(h_deg, bi);
                if w > 0.0 {
                    dh_deg += w * b[0];
                    ds += w * b[1];
                    dl += w * b[2];
                }
            }
            let range_count = ((adj.skin_range[3] + 0.5) as usize).min(MAX_LAYER_CE_RANGES);
            for ri in 0..range_count {
                let rg = adj.ce_range_geom[ri];
                if rg[3] < 0.5 {
                    continue;
                }
                let ra = adj.ce_range_adj[ri];
                let d_ang = ((h_deg - rg[0] + 540.0).rem_euclid(360.0) - 180.0).abs();
                let w = if d_ang <= rg[1] {
                    1.0
                } else if d_ang < rg[1] + rg[2] {
                    0.5 * (1.0 + (std::f32::consts::PI * (d_ang - rg[1]) / rg[2]).cos())
                } else {
                    0.0
                };
                if w > 0.0 {
                    dh_deg += w * ra[0];
                    ds += w * ra[1];
                    dl += w * ra[2];
                }
            }
            dh_deg = dh_deg.clamp(-60.0, 60.0);
            ds = ds.clamp(-1.0, 1.0);
            dl = dl.clamp(-1.0, 1.0);
            h += dh_deg.to_radians() * cw;
            c_val *= (1.0 + ds * cw).max(0.0);
            l_val *= 1.0 + 0.35 * dl * cw;
        }

        if has_skin {
            let sr = adj.skin_range;
            let d_ang = ((h_deg - sr[0] + 540.0).rem_euclid(360.0) - 180.0).abs();
            let mut w_skin = if d_ang <= sr[1] {
                1.0
            } else if d_ang < sr[1] + sr[2] {
                0.5 * (1.0 + (std::f32::consts::PI * (d_ang - sr[1]) / sr[2]).cos())
            } else {
                0.0
            };
            w_skin *= cw;
            let skin_h = adj.flags1[2];
            let dh = (skin_h - h).sin().atan2((skin_h - h).cos());
            h += dh * w_skin * adj.flags1[3];
            let sp = adj.skin_params;
            c_val += (sp[2] - c_val) * (w_skin * sp[0]);
            l_val += (sp[3] - l_val) * (w_skin * sp[1] * 0.5);
        }

        let mut ab = [c_val * h.cos(), c_val * h.sin()];

        if has_cb {
            let l_c = l_val.clamp(0.0, 1.0);
            let ws = (1.0 - l_c) * (1.0 - l_c);
            let wh = l_c * l_c;
            let wm = 2.0 * l_c * (1.0 - l_c);
            let m = adj.cb_master;
            let sh = adj.cb_shadows;
            let md = adj.cb_midtones;
            let hi = adj.cb_highlights;
            let ta = m[0] + sh[0] * ws + md[0] * wm + hi[0] * wh;
            let tb = m[1] + sh[1] * ws + md[1] * wm + hi[1] * wh;
            let sat = (1.0 + m[2]) * (1.0 + sh[2] * ws) * (1.0 + md[2] * wm) * (1.0 + hi[2] * wh);
            ab[0] = ab[0] * sat.max(0.0) + ta;
            ab[1] = ab[1] * sat.max(0.0) + tb;
            l_val *= (0.6 * (m[3] + sh[3] * ws + md[3] * wm + hi[3] * wh)).exp2();
        }

        c = oklab_to_linear_rgb([l_val, ab[0], ab[1]]);
    }

    [
        base_px[0] + (c[0] - base_px[0]) * alpha,
        base_px[1] + (c[1] - base_px[1]) * alpha,
        base_px[2] + (c[2] - base_px[2]) * alpha,
        base_px[3],
    ]
}

/// Applies the translucent Tint or Black & White Mask Overlay (`M`) on CPU in display-sRGB space.
pub fn apply_mask_overlay_cpu(
    image: &[[f32; 4]],
    mask: &[f32],
    color: [f32; 4],
) -> Vec<[f32; 4]> {
    apply_mask_overlay_cpu_with_display(image, mask, color, MaskOverlayDisplay::Tint)
}

/// Applies the Tint or Black & White Mask Overlay (`M`) on CPU in display-sRGB space.
pub fn apply_mask_overlay_cpu_with_display(
    image: &[[f32; 4]],
    mask: &[f32],
    color: [f32; 4],
    display: MaskOverlayDisplay,
) -> Vec<[f32; 4]> {
    image
        .iter()
        .zip(mask)
        .map(|(&px, &m)| {
            if display == MaskOverlayDisplay::BlackAndWhite {
                let v = (m.clamp(0.0, 1.0) * color[3]).clamp(0.0, 1.0);
                let lin = decode_display_rgb([v, v, v]);
                return [lin[0], lin[1], lin[2], px[3]];
            }
            let a = (m.clamp(0.0, 1.0) * color[3]).clamp(0.0, 1.0);
            if a <= 1e-6 {
                return px;
            }
            let disp = encode_display_rgb([px[0].max(0.0), px[1].max(0.0), px[2].max(0.0)]);
            let mixed = [
                disp[0] + (color[0] - disp[0]) * a,
                disp[1] + (color[1] - disp[1]) * a,
                disp[2] + (color[2] - disp[2]) * a,
            ];
            let lin = decode_display_rgb(mixed);
            [lin[0], lin[1], lin[2], px[3]]
        })
        .collect()
}

/// Unlimited-layer CPU compositor (exact Design Rule 5 mirror of [`LayerCompositor`]).
#[allow(clippy::too_many_arguments)]
pub fn composite_layers_cpu(
    base_image: &[[f32; 4]],
    original_image: Option<&[[f32; 4]]>,
    width: u32,
    height: u32,
    layers: &[MaskLayer],
    external: Option<&ExternalMaskProvider>,
    overlay: MaskOverlayConfig,
) -> (Vec<[f32; 4]>, CompositorStats) {
    let effective_pairs: Vec<(usize, &MaskLayer)> =
        layers.iter().enumerate().filter(|(_, l)| l.is_effective()).collect();
    let effective: Vec<&MaskLayer> = effective_pairs.iter().map(|&(_, l)| l).collect();
    let mapped_overlay_eff = overlay
        .active_layer_index
        .and_then(|raw_ov| effective_pairs.iter().position(|&(orig_idx, _)| orig_idx == raw_ov));
    let mut stats = CompositorStats {
        layers_total: effective.len(),
        layers_executed: 0,
        below_active_cache_hit: false,
        mask_cache_hits: 0,
        mask_evaluations: 0,
        spatial_blur_cache_hits: 0,
        mask_bounds: Vec::with_capacity(effective.len()),
    };
    let mut running = base_image.to_vec();
    let w = width as usize;
    let long = f64::from(width.max(height));
    let mut overlay_mask: Option<Vec<f32>> = None;

    for (idx, layer) in effective.iter().enumerate() {
        let mask = evaluate_mask_cpu(
            &layer.mask,
            width,
            height,
            Some(&running),
            original_image.or(Some(base_image)),
            external,
            false,
        );
        stats.mask_evaluations += 1;
        if mapped_overlay_eff == Some(idx) {
            overlay_mask = Some(mask.clone());
        }
        let bounds = compute_mask_bounds(&mask, width, height);
        stats.mask_bounds.push(bounds);
        let Some(scissor) = bounds else {
            continue;
        };

        let mut content = if let Some(retouch) = layer.retouch {
            apply_retouch_cpu(&running, &mask, width, height, retouch)
        } else {
            running.clone()
        };
        if let Some(sm) = layer.adjustments.smoothing
            && !sm.is_identity()
        {
            content = apply_smoothing_cpu(&content, width, height, sm);
        }

        let (adj, needs_spatial) = GpuLayerAdjust::from_mask_layer(layer);
        let (coarse, fine) = if needs_spatial {
            let coarse_sigma = (long * 0.015).max(1.5);
            let fine_sigma = (long * 0.003).max(0.6);
            (
                Some(gaussian_blur_rgba_proxy_cpu(&content, width, height, coarse_sigma)),
                Some(gaussian_blur_rgba_proxy_cpu(&content, width, height, fine_sigma)),
            )
        } else {
            (None, None)
        };

        let mut next = running.clone();
        for y in scissor.y0..scissor.y1 {
            let row = y as usize * w;
            for x in scissor.x0..scissor.x1 {
                let i = row + x as usize;
                let c_px = coarse.as_ref().map_or(content[i], |v| v[i]);
                let f_px = fine.as_ref().map_or(content[i], |v| v[i]);
                next[i] = eval_layer_pixel_cpu(running[i], content[i], c_px, f_px, mask[i], &adj, needs_spatial);
            }
        }
        running = next;
        stats.layers_executed += 1;
    }

    if overlay_mask.is_none()
        && mapped_overlay_eff.is_none()
        && let Some(raw_ov) = overlay.active_layer_index
        && let Some(raw_layer) = layers.get(raw_ov)
        && !raw_layer.mask.components.is_empty()
    {
        overlay_mask = Some(evaluate_mask_cpu(
            &raw_layer.mask,
            width,
            height,
            Some(&running),
            original_image.or(Some(base_image)),
            external,
            false,
        ));
    }

    if let Some(m) = overlay_mask {
        let layer_opacity = overlay
            .active_layer_index
            .and_then(|raw_ov| layers.get(raw_ov))
            .map_or(1.0_f32, |l| (l.opacity / 100.0).clamp(0.0, 1.0) as f32);
        let mut eff_color = overlay.color;
        eff_color[3] = match overlay.display {
            MaskOverlayDisplay::Tint => (eff_color[3] * layer_opacity).clamp(0.0, 1.0),
            MaskOverlayDisplay::BlackAndWhite => layer_opacity,
        };
        running = apply_mask_overlay_cpu_with_display(&running, &m, eff_color, overlay.display);
    }

    (running, stats)
}

// ---- GPU Unlimited-Layer Compositor (`MaskAtlas` + `below_active_cache`) ---------

#[derive(Clone, Debug, PartialEq, Eq)]
struct BelowCacheKey {
    width: u32,
    height: u32,
    source_tag: u64,
    base_hash: [u8; 32],
    external_masks_tag: u64,
    active_index: usize,
    below_digest: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MaskCacheKey {
    width: u32,
    height: u32,
    mask_digest: [u8; 32],
    external_masks_tag: u64,
    image_dep_hash: Option<[u8; 32]>,
}

#[derive(Clone, Debug)]
struct MaskCacheSlot {
    key: MaskCacheKey,
    bounds: Option<MaskBounds>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SpatialBlurCacheKey {
    width: u32,
    height: u32,
    content_digest: [u8; 32],
}

struct SpatialBlurCache {
    key: SpatialBlurCacheKey,
    coarse: wgpu::Texture,
    fine: wgpu::Texture,
}

struct CompositorWorkTextures {
    w: u32,
    h: u32,
    running: wgpu::Texture,
    next: wgpu::Texture,
    base_f16: Option<wgpu::Texture>,
}

impl CompositorWorkTextures {
    fn new(device: &wgpu::Device, w: u32, h: u32) -> Self {
        Self {
            w,
            h,
            running: make_rgba16f_tex(device, "compositor running f16", w, h),
            next: make_rgba16f_tex(device, "compositor next f16", w, h),
            base_f16: None,
        }
    }
}

fn mask_has_selective_gradient(mask: &SwiftMask) -> bool {
    mask.components.iter().any(|c| match c.shape {
        MaskShape::Linear(g) => g.is_selective(),
        MaskShape::Radial(g) => g.is_selective(),
        _ => false,
    })
}

fn hash_mask(mask: &SwiftMask) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"mask");
    if let Ok(json) = serde_json::to_vec(mask) {
        hasher.update((json.len() as u64).to_le_bytes());
        hasher.update(&json);
    }
    hasher.finalize().into()
}

fn hash_layers_slice(layers: &[&MaskLayer]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for layer in layers {
        if let Ok(json) = serde_json::to_vec(layer) {
            hasher.update((json.len() as u64).to_le_bytes());
            hasher.update(&json);
        }
    }
    hasher.finalize().into()
}

fn hash_layer_input_state(
    source_tag: u64,
    base_hash: &[u8; 32],
    has_orig: bool,
    layers_before: &[&MaskLayer],
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"layer_in");
    hasher.update(source_tag.to_le_bytes());
    hasher.update(base_hash);
    hasher.update([u8::from(has_orig)]);
    hasher.update((layers_before.len() as u64).to_le_bytes());
    for layer in layers_before {
        if let Ok(json) = serde_json::to_vec(layer) {
            hasher.update((json.len() as u64).to_le_bytes());
            hasher.update(&json);
        }
    }
    hasher.finalize().into()
}

fn hash_spatial_content(
    layer_input_digest: &[u8; 32],
    mask_digest: &[u8; 32],
    layer: &MaskLayer,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"spatial_content");
    hasher.update(layer_input_digest);
    if let Some(r) = layer.retouch {
        hasher.update([1u8]);
        hasher.update(mask_digest);
        if let Ok(json) = serde_json::to_vec(&r) {
            hasher.update(&json);
        }
    } else {
        hasher.update([0u8]);
    }
    if let Some(sm) = layer.adjustments.smoothing
        && !sm.is_identity()
    {
        hasher.update([1u8]);
        hasher.update(sm.amount.to_bits().to_le_bytes());
        hasher.update(sm.texture.to_bits().to_le_bytes());
    } else {
        hasher.update([0u8]);
    }
    hasher.finalize().into()
}

fn hash_rgba32f_pixels(pixels: &[[f32; 4]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"rgba32f_base");
    hasher.update(bytemuck::cast_slice(pixels));
    hasher.finalize().into()
}

/// Dynamic `D2Array` `R16Float` mask atlas supporting arbitrary layer counts
/// (halves mask VRAM vs `R32Float` while preserving 11-bit mantissa precision).
struct MaskAtlas {
    texture: wgpu::Texture,
    width: u32,
    height: u32,
    capacity: u32,
}

impl MaskAtlas {
    fn new(device: &wgpu::Device, width: u32, height: u32, capacity: u32) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let cap = capacity.max(1);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("compositor mask atlas r16f"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: cap },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        Self { texture, width: w, height: h, capacity: cap }
    }

    /// Ensures the atlas covers `(width, height, needed)`. Returns `true` if reallocated.
    fn ensure(&mut self, device: &wgpu::Device, width: u32, height: u32, needed: u32) -> bool {
        let w = width.max(1);
        let h = height.max(1);
        let n = needed.max(1);
        if self.width == w && self.height == h && self.capacity >= n {
            return false;
        }
        let next_cap = n.next_power_of_two().max(4);
        *self = Self::new(device, w, h, next_cap);
        true
    }

    fn array_view(&self) -> wgpu::TextureView {
        self.texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("compositor mask atlas view"),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        })
    }

    fn slice_2d_view(&self, slice_index: u32) -> wgpu::TextureView {
        self.texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("compositor mask atlas slice view"),
            dimension: Some(wgpu::TextureViewDimension::D2),
            base_array_layer: slice_index,
            array_layer_count: Some(1),
            ..Default::default()
        })
    }
}

/// Unlimited-layer GPU compositor with dynamic `R16Float` `MaskAtlas` (`D2Array`),
/// `Rgba16Float` working buffers, per-slot mask cache, dynamic storage buffer for layer
/// adjustments, `below_active_cache` for O(1) active-layer slider drags, persistent working
/// textures, spatial blur cache, analytical `MaskBounds` scissor dispatch (zero full-image
/// copies per layer), and on-GPU Red Mask Overlay (`M`).
pub struct LayerCompositor {
    composite_pipe: wgpu::ComputePipeline,
    overlay_pipe: wgpu::ComputePipeline,
    blit_to_f16_pipe: wgpu::ComputePipeline,
    mask_to_r16f_pipe: wgpu::RenderPipeline,
    atlas_to_r32f_pipe: wgpu::ComputePipeline,
    dispatch_buf: wgpu::Buffer,
    slice_u_buf: wgpu::Buffer,
    layer_storage_buf: wgpu::Buffer,
    layer_storage_cap: usize,
    mask_eval: MaskGpuEvaluator,
    retouch_gpu: RetouchGpuProcessor,
    atlas: MaskAtlas,
    mask_cache_slots: Vec<Option<MaskCacheSlot>>,
    work_tex: Option<CompositorWorkTextures>,
    below_cache_tex: Option<(u32, u32, wgpu::Texture)>,
    below_cache_key: Option<BelowCacheKey>,
    spatial_blur_cache: Option<SpatialBlurCache>,
}

impl LayerCompositor {
    pub fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("compositor.wgsl"),
            source: wgpu::ShaderSource::Wgsl(COMPOSITOR_WGSL.into()),
        });
        let composite_pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("composite_layer"),
            layout: None,
            module: &module,
            entry_point: Some("composite_layer"),
            compilation_options: Default::default(),
            cache: None,
        });
        let overlay_pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("apply_mask_overlay"),
            layout: None,
            module: &module,
            entry_point: Some("apply_mask_overlay"),
            compilation_options: Default::default(),
            cache: None,
        });
        let blit_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("compositor blit rgba16f"),
            source: wgpu::ShaderSource::Wgsl(BLIT_RGBA16F_WGSL.into()),
        });
        let blit_to_f16_pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("blit_rgba16f"),
            layout: None,
            module: &blit_mod,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let mask_r16f_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("compositor mask r16f"),
            source: wgpu::ShaderSource::Wgsl(BLIT_MASK_TO_R16F_WGSL.into()),
        });
        let mask_to_r16f_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("compositor mask to r16f"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &mask_r16f_mod,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &mask_r16f_mod,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::R16Float,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let atlas_r32f_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("compositor atlas slice to r32f"),
            source: wgpu::ShaderSource::Wgsl(BLIT_ATLAS_SLICE_TO_R32F_WGSL.into()),
        });
        let atlas_to_r32f_pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("atlas_slice_to_r32f"),
            layout: None,
            module: &atlas_r32f_mod,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let dispatch_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("compositor dispatch uniforms"),
            size: std::mem::size_of::<LayerDispatchUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let slice_u_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("compositor atlas slice uniform"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layer_storage_cap = 16usize;
        let layer_storage_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("compositor layer storage"),
            size: (layer_storage_cap * std::mem::size_of::<GpuLayerAdjust>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            composite_pipe,
            overlay_pipe,
            blit_to_f16_pipe,
            mask_to_r16f_pipe,
            atlas_to_r32f_pipe,
            dispatch_buf,
            slice_u_buf,
            layer_storage_buf,
            layer_storage_cap,
            mask_eval: MaskGpuEvaluator::new(device),
            retouch_gpu: RetouchGpuProcessor::new(device),
            atlas: MaskAtlas::new(device, 64, 64, 8),
            mask_cache_slots: Vec::new(),
            work_tex: None,
            below_cache_tex: None,
            below_cache_key: None,
            spatial_blur_cache: None,
        }
    }

    /// Invalidates `below_active_cache`, mask atlas cache, and spatial blur cache
    /// (call when the base image or external masks change).
    pub fn invalidate_cache(&mut self) {
        self.below_cache_key = None;
        self.mask_cache_slots.clear();
        self.spatial_blur_cache = None;
    }

    fn take_or_alloc_work(&mut self, device: &wgpu::Device, w: u32, h: u32) -> CompositorWorkTextures {
        match self.work_tex.take() {
            Some(wt) if wt.w == w && wt.h == h => wt,
            _ => CompositorWorkTextures::new(device, w, h),
        }
    }

    fn copy_mask_to_atlas(
        pipe: &wgpu::RenderPipeline,
        atlas: &MaskAtlas,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        src: &wgpu::Texture,
        slice_index: u32,
    ) {
        let src_v = src.create_view(&wgpu::TextureViewDescriptor::default());
        let dst_v = atlas.slice_2d_view(slice_index);
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mask to r16f atlas bg"),
            layout: &pipe.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&src_v),
            }],
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("mask to r16f atlas"),
        });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mask to r16f atlas"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &dst_v,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, &bg, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit([enc.finish()]);
    }

    #[allow(clippy::too_many_arguments)]
    fn copy_atlas_slice_to_r32f(
        pipe: &wgpu::ComputePipeline,
        slice_u_buf: &wgpu::Buffer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        atlas_view: &wgpu::TextureView,
        slice_index: u32,
        dst: &wgpu::Texture,
        w: u32,
        h: u32,
    ) {
        let slice_data: [u32; 4] = [slice_index, 0, 0, 0];
        queue.write_buffer(slice_u_buf, 0, bytemuck::bytes_of(&slice_data));
        let dst_v = dst.create_view(&wgpu::TextureViewDescriptor::default());
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("atlas slice to r32f bg"),
            layout: &pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: slice_u_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(atlas_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&dst_v) },
            ],
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("atlas slice to r32f"),
        });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("atlas slice to r32f"),
                timestamp_writes: None,
            });
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
        }
        queue.submit([enc.finish()]);
    }

    fn copy_or_convert_to_f16(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        src: &wgpu::Texture,
        dst: &wgpu::Texture,
        w: u32,
        h: u32,
    ) {
        if src.format() == wgpu::TextureFormat::Rgba16Float && src.mip_level_count() == 1 {
            copy_tex_2d(device, queue, src, dst, w, h);
            return;
        }
        let src_v = src.create_view(&wgpu::TextureViewDescriptor {
            base_mip_level: 0,
            mip_level_count: Some(1),
            ..Default::default()
        });
        let dst_v = dst.create_view(&wgpu::TextureViewDescriptor::default());
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("compositor blit f16 bg"),
            layout: &self.blit_to_f16_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&src_v) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&dst_v) },
            ],
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("compositor blit f16"),
        });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("compositor blit f16"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.blit_to_f16_pipe);
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
        }
        queue.submit([enc.finish()]);
    }

    /// Zero-readback GPU-to-GPU compositor taking `base_tex` (`Rgba16Float` or `Rgba32Float`)
    /// directly on the GPU, reusing persistent `Rgba16Float` working and `R16Float` mask
    /// textures, and returning a borrow of the internal `Rgba16Float` output texture
    /// alongside [`CompositorStats`].
    #[allow(clippy::too_many_arguments)]
    pub fn composite_layers_from_gpu_texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        base_tex: &wgpu::Texture,
        original_tex: Option<&wgpu::Texture>,
        width: u32,
        height: u32,
        source_tag: u64,
        base_hash: [u8; 32],
        external_masks_tag: u64,
        layers: &[MaskLayer],
        external: Option<&ExternalMaskProvider>,
        active_layer_index: Option<usize>,
        overlay: MaskOverlayConfig,
    ) -> (&wgpu::Texture, CompositorStats) {
        let w = width.max(1);
        let h = height.max(1);
        let effective_pairs: Vec<(usize, &MaskLayer)> =
            layers.iter().enumerate().filter(|(_, l)| l.is_effective()).collect();
        let effective: Vec<&MaskLayer> = effective_pairs.iter().map(|&(_, l)| l).collect();
        let count = effective.len();

        // Map raw layer indices into the filtered `effective` index space.
        let mapped_active = active_layer_index
            .map(|raw_k| effective_pairs.iter().take_while(|&&(orig_idx, _)| orig_idx < raw_k).count());
        let mapped_overlay_eff = overlay
            .active_layer_index
            .and_then(|raw_ov| effective_pairs.iter().position(|&(orig_idx, _)| orig_idx == raw_ov));
        let fallback_overlay_layer = if mapped_overlay_eff.is_none() {
            overlay
                .active_layer_index
                .and_then(|raw_ov| layers.get(raw_ov))
                .filter(|l| !l.mask.components.is_empty())
        } else {
            None
        };

        let mut stats = CompositorStats {
            layers_total: count,
            layers_executed: 0,
            below_active_cache_hit: false,
            mask_cache_hits: 0,
            mask_evaluations: 0,
            spatial_blur_cache_hits: 0,
            mask_bounds: vec![None; count],
        };

        let mut work = self.take_or_alloc_work(device, w, h);

        if count == 0 && fallback_overlay_layer.is_none() {
            self.copy_or_convert_to_f16(device, queue, base_tex, &work.running, w, h);
            self.work_tex = Some(work);
            return (&self.work_tex.as_ref().expect("work stored").running, stats);
        }

        // Grow dynamic storage buffer and D2Array MaskAtlas as needed (unlimited layers!).
        let needed_slices = (count + usize::from(fallback_overlay_layer.is_some())).max(1);
        if count > self.layer_storage_cap {
            self.layer_storage_cap = count.next_power_of_two();
            self.layer_storage_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("compositor layer storage"),
                size: (self.layer_storage_cap * std::mem::size_of::<GpuLayerAdjust>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        if self.atlas.ensure(device, w, h, needed_slices as u32) {
            self.mask_cache_slots.clear();
        }
        if self.mask_cache_slots.len() < needed_slices {
            self.mask_cache_slots.resize(needed_slices, None);
        }

        let mut packed_layers = Vec::with_capacity(count);
        let mut spatial_flags = Vec::with_capacity(count);
        for layer in &effective {
            let (adj, needs_spatial) = GpuLayerAdjust::from_mask_layer(layer);
            packed_layers.push(adj);
            spatial_flags.push(needs_spatial);
        }
        if !packed_layers.is_empty() {
            queue.write_buffer(&self.layer_storage_buf, 0, bytemuck::cast_slice(&packed_layers));
        }

        // Check `below_active_cache` BEFORE converting/copying `base_tex` into `running`,
        // so editing layer `k > 0` skips converting `base_tex` completely!
        let desired_cache_key = mapped_active.filter(|&k| k > 0).map(|k| BelowCacheKey {
            width: w,
            height: h,
            source_tag,
            base_hash,
            external_masks_tag,
            active_index: k,
            below_digest: hash_layers_slice(&effective[..k]),
        });

        let mut base_f16_ready = false;
        let start_idx = if let (Some(want), Some(have), Some((cw, ch, cached_tex))) =
            (&desired_cache_key, &self.below_cache_key, &self.below_cache_tex)
            && want == have
            && *cw == w
            && *ch == h
        {
            copy_tex_2d(device, queue, cached_tex, &work.running, w, h);
            stats.below_active_cache_hit = true;
            want.active_index
        } else {
            self.copy_or_convert_to_f16(device, queue, base_tex, &work.running, w, h);
            0
        };

        let atlas_view = self.atlas.array_view();
        let long = f64::from(w.max(h));
        let has_orig = original_tex.is_some();

        // If overlay targets an effective layer below `start_idx`, ensure its mask slice is cached in `atlas`.
        if let Some(ov_idx) = mapped_overlay_eff
            && ov_idx < start_idx
            && ov_idx < count
        {
            let ov_mask = &effective[ov_idx].mask;
            let mask_digest = hash_mask(ov_mask);
            let image_dep_hash = mask_depends_on_image(ov_mask)
                .then(|| hash_layer_input_state(source_tag, &base_hash, has_orig, &effective[..ov_idx]));
            let want_key = MaskCacheKey {
                width: w,
                height: h,
                mask_digest,
                external_masks_tag,
                image_dep_hash,
            };
            let hit = self
                .mask_cache_slots
                .get(ov_idx)
                .and_then(|s| s.as_ref())
                .is_some_and(|s| s.key == want_key);
            if hit {
                stats.mask_cache_hits += 1;
            } else {
                let orig_for_mask = if original_tex.is_some() {
                    original_tex
                } else if mask_has_selective_gradient(ov_mask) {
                    if !base_f16_ready {
                        let bf16 = work
                            .base_f16
                            .get_or_insert_with(|| make_rgba16f_tex(device, "compositor base f16", w, h));
                        self.copy_or_convert_to_f16(device, queue, base_tex, bf16, w, h);
                        base_f16_ready = true;
                    }
                    work.base_f16.as_ref()
                } else {
                    None
                };
                let m_tex = self.mask_eval.evaluate_mask_ref(
                    device,
                    queue,
                    ov_mask,
                    w,
                    h,
                    Some(&work.running),
                    None,
                    orig_for_mask,
                    None,
                    external,
                    false,
                );
                Self::copy_mask_to_atlas(&self.mask_to_r16f_pipe, &self.atlas, device, queue, m_tex, ov_idx as u32);
                let b = compute_analytical_mask_bounds(ov_mask, w, h, external, false);
                self.mask_cache_slots[ov_idx] = Some(MaskCacheSlot { key: want_key, bounds: b });
                stats.mask_evaluations += 1;
            }
        }

        for idx in start_idx..count {
            // Snapshot `below_active_cache` right before executing `active_index`.
            if let Some(ref want) = desired_cache_key
                && idx == want.active_index
                && !stats.below_active_cache_hit
            {
                let need_alloc = self.below_cache_tex.as_ref().is_none_or(|(cw, ch, _)| *cw != w || *ch != h);
                if need_alloc {
                    let cache_tex = make_rgba16f_tex(device, "compositor below cache f16", w, h);
                    self.below_cache_tex = Some((w, h, cache_tex));
                }
                let cache_tex = &self.below_cache_tex.as_ref().expect("below cache allocated").2;
                copy_tex_2d(device, queue, &work.running, cache_tex, w, h);
                self.below_cache_key = Some(want.clone());
            }

            let layer = effective[idx];
            let mask_digest = hash_mask(&layer.mask);
            let needs_spatial = spatial_flags[idx];
            let img_dep = mask_depends_on_image(&layer.mask);
            let layer_input_digest = (img_dep || needs_spatial)
                .then(|| hash_layer_input_state(source_tag, &base_hash, has_orig, &effective[..idx]));
            let want_mask_key = MaskCacheKey {
                width: w,
                height: h,
                mask_digest,
                external_masks_tag,
                image_dep_hash: img_dep.then(|| layer_input_digest.expect("computed for img_dep")),
            };

            let (bounds, mask_hit) = if let Some(Some(slot)) = self.mask_cache_slots.get(idx)
                && slot.key == want_mask_key
            {
                stats.mask_cache_hits += 1;
                (slot.bounds, true)
            } else {
                let orig_for_mask = if original_tex.is_some() {
                    original_tex
                } else if mask_has_selective_gradient(&layer.mask) {
                    if !base_f16_ready {
                        let bf16 = work
                            .base_f16
                            .get_or_insert_with(|| make_rgba16f_tex(device, "compositor base f16", w, h));
                        self.copy_or_convert_to_f16(device, queue, base_tex, bf16, w, h);
                        base_f16_ready = true;
                    }
                    work.base_f16.as_ref()
                } else {
                    None
                };
                let mask_tex_ref = self.mask_eval.evaluate_mask_ref(
                    device,
                    queue,
                    &layer.mask,
                    w,
                    h,
                    Some(&work.running),
                    None,
                    orig_for_mask,
                    None,
                    external,
                    false,
                );
                Self::copy_mask_to_atlas(&self.mask_to_r16f_pipe, &self.atlas, device, queue, mask_tex_ref, idx as u32);
                let b = compute_analytical_mask_bounds(&layer.mask, w, h, external, false);
                self.mask_cache_slots[idx] = Some(MaskCacheSlot { key: want_mask_key, bounds: b });
                stats.mask_evaluations += 1;
                (b, false)
            };

            stats.mask_bounds[idx] = bounds;
            let Some(scissor) = bounds else {
                continue;
            };

            // Step A: Retouch (Heal / Clone)
            let retouched = layer.retouch.map(|r| {
                let mask_2d = self.mask_eval.ensure_scratch_r32f(device, w, h);
                if mask_hit || r.mode == crate::recipe::RetouchMode::Heal {
                    Self::copy_atlas_slice_to_r32f(
                        &self.atlas_to_r32f_pipe,
                        &self.slice_u_buf,
                        device,
                        queue,
                        &atlas_view,
                        idx as u32,
                        mask_2d,
                        w,
                        h,
                    );
                }
                self.retouch_gpu.apply_retouch(device, queue, &work.running, mask_2d, w, h, r)
            });
            let after_retouch = retouched.as_ref().unwrap_or(&work.running);

            // Step B: 3-Band Skin Smoothing
            let smoothed = layer
                .adjustments
                .smoothing
                .filter(|s| !s.is_identity())
                .map(|s| self.retouch_gpu.apply_smoothing(device, queue, after_retouch, w, h, s));
            let content_tex = smoothed.as_ref().unwrap_or(after_retouch);

            // Step C: Spatial bases (only when needed by HDR/Dehaze/Clarity/Adaptive/Monochrome),
            // cached by `(w, h, content_digest)` so dragging spatial sliders skips both blurs!
            let temp_spatial: Option<(wgpu::Texture, wgpu::Texture)>;
            let (coarse_ref, fine_ref): (Option<&wgpu::Texture>, Option<&wgpu::Texture>) = if needs_spatial {
                let content_digest =
                    hash_spatial_content(&layer_input_digest.expect("computed for needs_spatial"), &mask_digest, layer);
                let want_blur_key = SpatialBlurCacheKey { width: w, height: h, content_digest };
                if self.spatial_blur_cache.as_ref().is_some_and(|c| c.key == want_blur_key) {
                    stats.spatial_blur_cache_hits += 1;
                    let c = self.spatial_blur_cache.as_ref().expect("blur cache hit");
                    (Some(&c.coarse), Some(&c.fine))
                } else {
                    let coarse = self
                        .retouch_gpu
                        .blur_rgba_proxy(device, queue, content_tex, w, h, (long * 0.015).max(1.5));
                    let fine = self
                        .retouch_gpu
                        .blur_rgba_proxy(device, queue, content_tex, w, h, (long * 0.003).max(0.6));
                    let should_cache = mapped_active.is_none_or(|ak| ak == idx) || self.spatial_blur_cache.is_none();
                    if should_cache {
                        self.spatial_blur_cache = Some(SpatialBlurCache { key: want_blur_key, coarse, fine });
                        let c = self.spatial_blur_cache.as_ref().expect("blur cache stored");
                        (Some(&c.coarse), Some(&c.fine))
                    } else {
                        temp_spatial = Some((coarse, fine));
                        let (ref c, ref f) = *temp_spatial.as_ref().expect("temp spatial");
                        (Some(c), Some(f))
                    }
                }
            } else {
                (None, None)
            };

            // Avoid full-image copy per layer:
            // - Full-frame scissor: dispatch directly into `next` (overwriting 100% of pixels)
            //   and ping-pong swap `running <-> next` (0 bytes copied!).
            // - Sub-rect scissor: dispatch ONLY inside `scissor` into `next`, then copy ONLY
            //   the tight `scissor` sub-rect back into `running` in the same encoder!
            let is_full_frame = scissor.x0 == 0 && scissor.y0 == 0 && scissor.x1 == w && scissor.y1 == h;

            let du = LayerDispatchUniforms {
                scissor: [scissor.x0, scissor.y0, scissor.x1, scissor.y1],
                meta: [w, h, idx as u32, u32::from(needs_spatial)],
                overlay_color: [0.0; 4],
            };
            queue.write_buffer(&self.dispatch_buf, 0, bytemuck::bytes_of(&du));

            let base_v = work.running.create_view(&wgpu::TextureViewDescriptor::default());
            let content_v = content_tex.create_view(&wgpu::TextureViewDescriptor::default());
            let coarse_v = coarse_ref
                .unwrap_or(content_tex)
                .create_view(&wgpu::TextureViewDescriptor::default());
            let fine_v = fine_ref
                .unwrap_or(content_tex)
                .create_view(&wgpu::TextureViewDescriptor::default());
            let out_v = work.next.create_view(&wgpu::TextureViewDescriptor::default());

            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("composite layer bg"),
                layout: &self.composite_pipe.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: self.dispatch_buf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: self.layer_storage_buf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&base_v) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&content_v) },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&coarse_v) },
                    wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&fine_v) },
                    wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&atlas_view) },
                    wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(&out_v) },
                ],
            });
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("composite layer"),
            });
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("composite layer"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.composite_pipe);
                pass.set_bind_group(0, &bg, &[]);
                pass.dispatch_workgroups(scissor.width().div_ceil(16), scissor.height().div_ceil(16), 1);
            }
            if !is_full_frame {
                enc.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &work.next,
                        mip_level: 0,
                        origin: wgpu::Origin3d { x: scissor.x0, y: scissor.y0, z: 0 },
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyTextureInfo {
                        texture: &work.running,
                        mip_level: 0,
                        origin: wgpu::Origin3d { x: scissor.x0, y: scissor.y0, z: 0 },
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::Extent3d {
                        width: scissor.width(),
                        height: scissor.height(),
                        depth_or_array_layers: 1,
                    },
                );
            }
            queue.submit([enc.finish()]);
            if is_full_frame {
                std::mem::swap(&mut work.running, &mut work.next);
            }
            stats.layers_executed += 1;
        }

        // Snapshot cache when active_index == count (e.g., appending a new layer on top).
        if let Some(ref want) = desired_cache_key
            && want.active_index == count
            && !stats.below_active_cache_hit
        {
            let need_alloc = self.below_cache_tex.as_ref().is_none_or(|(cw, ch, _)| *cw != w || *ch != h);
            if need_alloc {
                let cache_tex = make_rgba16f_tex(device, "compositor below cache f16", w, h);
                self.below_cache_tex = Some((w, h, cache_tex));
            }
            let cache_tex = &self.below_cache_tex.as_ref().expect("below cache allocated").2;
            copy_tex_2d(device, queue, &work.running, cache_tex, w, h);
            self.below_cache_key = Some(want.clone());
        }

        // Optional On-GPU Red Mask Overlay (`M`).
        let overlay_slice = if let Some(ov_idx) = mapped_overlay_eff
            && ov_idx < count
        {
            Some(ov_idx)
        } else if let Some(raw_layer) = fallback_overlay_layer {
            let slot_idx = count;
            let mask_digest = hash_mask(&raw_layer.mask);
            let img_dep = mask_depends_on_image(&raw_layer.mask);
            let image_dep_hash =
                img_dep.then(|| hash_layer_input_state(source_tag, &base_hash, has_orig, &effective));
            let want_key = MaskCacheKey {
                width: w,
                height: h,
                mask_digest,
                external_masks_tag,
                image_dep_hash,
            };
            let hit = self
                .mask_cache_slots
                .get(slot_idx)
                .and_then(|s| s.as_ref())
                .is_some_and(|s| s.key == want_key);
            if hit {
                stats.mask_cache_hits += 1;
            } else {
                let orig_for_mask = if original_tex.is_some() {
                    original_tex
                } else if mask_has_selective_gradient(&raw_layer.mask) {
                    if !base_f16_ready {
                        let bf16 = work
                            .base_f16
                            .get_or_insert_with(|| make_rgba16f_tex(device, "compositor base f16", w, h));
                        self.copy_or_convert_to_f16(device, queue, base_tex, bf16, w, h);
                    }
                    work.base_f16.as_ref()
                } else {
                    None
                };
                let m_tex = self.mask_eval.evaluate_mask_ref(
                    device,
                    queue,
                    &raw_layer.mask,
                    w,
                    h,
                    Some(&work.running),
                    None,
                    orig_for_mask,
                    None,
                    external,
                    false,
                );
                Self::copy_mask_to_atlas(&self.mask_to_r16f_pipe, &self.atlas, device, queue, m_tex, slot_idx as u32);
                let b = compute_analytical_mask_bounds(&raw_layer.mask, w, h, external, false);
                self.mask_cache_slots[slot_idx] = Some(MaskCacheSlot { key: want_key, bounds: b });
                stats.mask_evaluations += 1;
            }
            Some(slot_idx)
        } else {
            None
        };

        if let Some(ov_slice) = overlay_slice {
            let layer_opacity = overlay
                .active_layer_index
                .and_then(|raw_ov| layers.get(raw_ov))
                .map_or(1.0_f32, |l| (l.opacity / 100.0).clamp(0.0, 1.0) as f32);
            let mut eff_color = overlay.color;
            let mode_flag = match overlay.display {
                MaskOverlayDisplay::Tint => {
                    eff_color[3] = (eff_color[3] * layer_opacity).clamp(0.0, 1.0);
                    0u32
                }
                MaskOverlayDisplay::BlackAndWhite => {
                    eff_color[3] = layer_opacity;
                    1u32
                }
            };
            let du = LayerDispatchUniforms {
                scissor: [0, 0, w, h],
                meta: [w, h, ov_slice as u32, mode_flag],
                overlay_color: eff_color,
            };
            queue.write_buffer(&self.dispatch_buf, 0, bytemuck::bytes_of(&du));
            let base_v = work.running.create_view(&wgpu::TextureViewDescriptor::default());
            let out_v = work.next.create_view(&wgpu::TextureViewDescriptor::default());
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("mask overlay bg"),
                layout: &self.overlay_pipe.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: self.dispatch_buf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&base_v) },
                    wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&atlas_view) },
                    wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(&out_v) },
                ],
            });
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("mask overlay"),
            });
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("mask overlay"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.overlay_pipe);
                pass.set_bind_group(0, &bg, &[]);
                pass.dispatch_workgroups(w.div_ceil(16), h.div_ceil(16), 1);
            }
            queue.submit([enc.finish()]);
            std::mem::swap(&mut work.running, &mut work.next);
        }

        self.work_tex = Some(work);
        (&self.work_tex.as_ref().expect("work stored").running, stats)
    }

    /// Thin CPU-slice wrapper around [`Self::composite_layers_from_gpu_texture`]
    /// (preserved for unit/parity tests).
    ///
    /// Pass `active_layer_index: Some(k)` when dragging Layer `k` so layers `0..k`
    /// are served from `below_active_cache` in O(1)!
    #[allow(clippy::too_many_arguments)]
    pub fn composite_layers(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        base_pixels: &[[f32; 4]],
        original_pixels: Option<&[[f32; 4]]>,
        width: u32,
        height: u32,
        source_tag: u64,
        layers: &[MaskLayer],
        external: Option<&ExternalMaskProvider>,
        active_layer_index: Option<usize>,
        overlay: MaskOverlayConfig,
    ) -> (wgpu::Texture, CompositorStats) {
        let w = width.max(1);
        let h = height.max(1);
        let base_tex = upload_rgba32f_texture(device, queue, "compositor base", w, h, base_pixels);
        let orig_tex = original_pixels
            .map(|px| upload_rgba32f_texture(device, queue, "compositor orig", w, h, px));
        let base_hash = hash_rgba32f_pixels(base_pixels);
        let (out_ref, stats) = self.composite_layers_from_gpu_texture(
            device,
            queue,
            &base_tex,
            orig_tex.as_ref(),
            w,
            h,
            source_tag,
            base_hash,
            0,
            layers,
            external,
            active_layer_index,
            overlay,
        );
        let out = make_rgba16f_tex(device, "compositor out f16", w, h);
        copy_tex_2d(device, queue, out_ref, &out, w, h);
        (out, stats)
    }

    pub fn readback_rgba(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tex: &wgpu::Texture,
        w: u32,
        h: u32,
    ) -> Vec<[f32; 4]> {
        if tex.format() == wgpu::TextureFormat::Rgba32Float {
            return readback_rgba32f_texture(device, queue, tex, w, h);
        }
        let unpadded_row = w * 8;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_row = unpadded_row.div_ceil(align) * align;
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rgba16f readback"),
            size: u64::from(padded_row) * u64::from(h),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("rgba16f readback"),
        });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        queue.submit([enc.finish()]);
        let slice = staging.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None });
        let mapped = match slice.get_mapped_range() {
            Ok(m) => m,
            Err(_) => return vec![[0.0; 4]; w as usize * h as usize],
        };
        let mut out = Vec::with_capacity(w as usize * h as usize);
        let row_stride_u16 = (padded_row / 2) as usize;
        let all_u16: &[u16] = bytemuck::cast_slice(&mapped);
        for y in 0..h as usize {
            let row_start = y * row_stride_u16;
            for x in 0..w as usize {
                let i = row_start + x * 4;
                out.push([
                    half::f16::from_bits(all_u16[i]).to_f32(),
                    half::f16::from_bits(all_u16[i + 1]).to_f32(),
                    half::f16::from_bits(all_u16[i + 2]).to_f32(),
                    half::f16::from_bits(all_u16[i + 3]).to_f32(),
                ]);
            }
        }
        drop(mapped);
        staging.unmap();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pointwise::ColorLut361;
    use crate::recipe::{ColorAdjustment, ColorEditor};

    #[test]
    fn local_color_editor_bands_form_partition_of_unity_matching_global_lut() {
        // 1. Strict partition of unity across 0..360° (0.25° increments + wrap boundaries).
        for step in 0..=1440 {
            let hue = (step as f32) * 0.25;
            let sum: f32 = (0..8).map(|bi| ce_band_weight(hue, bi)).sum();
            assert!(
                (sum - 1.0).abs() < 1e-5,
                "8-band weights must sum to 1.0 at hue {hue}°, got {sum}"
            );
        }

        // 2. Exact per-band match against global Stage 3 `ColorLut361`.
        for (bi, &band) in ColorBand::ALL.iter().enumerate() {
            let mut ce = ColorEditor::default();
            ce.set_band(band, ColorAdjustment::new(0.0, 100.0, 0.0));
            let global_lut = ColorLut361::bake(Some(&ce), None);
            for deg in 0..360 {
                let hue = deg as f32;
                let w_local = ce_band_weight(hue, bi);
                let w_global = global_lut.sample_row(hue, 0)[1];
                assert!(
                    (w_local - w_global).abs() < 1e-5,
                    "band {band:?} mismatch at {hue}°: local={w_local} vs global={w_global}"
                );
            }
        }
    }

    #[test]
    fn compositor_uses_half_float_vram_formats_and_subrect_scissor_without_full_copy() {
        let Ok(gpu) = mirume_gpu::GpuContext::new_headless() else {
            return;
        };
        let (w, h) = (96u32, 64u32);
        let base: Vec<[f32; 4]> = (0..(w * h) as usize)
            .map(|i| {
                let x = (i % w as usize) as f32 / w as f32;
                let y = (i / w as usize) as f32 / h as f32;
                [0.1 + 0.4 * x, 0.15 + 0.3 * y, 0.2, 1.0]
            })
            .collect();

        // Tight radial gradient covering only the top-left quadrant (triggers sub-rect scissor path).
        let mask = SwiftMask {
            components: vec![crate::recipe::MaskComponent {
                id: crate::recipe::new_swift_uuid(),
                mode: crate::recipe::MaskComponentMode::Add,
                shape: MaskShape::Radial(crate::recipe::RadialGradient {
                    center: crate::recipe::NormalizedPoint { x: 0.2, y: 0.25 },
                    radius_x: 0.12,
                    radius_y: 0.15,
                    angle: 0.0,
                    feather: 30.0,
                    falloff: crate::recipe::RadialFalloff::Plain,
                    tone: 0.0,
                    color: 0.0,
                }),
                feather: 0.0,
                is_inverted: false,
            }],
            feather: 0.0,
        };
        let layer = MaskLayer::new(
            "Radial Subrect",
            mask,
            crate::recipe::EditRecipe {
                exposure: Some(crate::recipe::Exposure {
                    exposure: 1.0,
                    ..Default::default()
                }),
                ..Default::default()
            },
        );

        let mut compositor = LayerCompositor::new(&gpu.device);
        let (gpu_tex, stats) = compositor.composite_layers(
            &gpu.device,
            &gpu.queue,
            &base,
            Some(&base),
            w,
            h,
            1,
            std::slice::from_ref(&layer),
            None,
            None,
            MaskOverlayConfig::default(),
        );
        assert_eq!(gpu_tex.format(), wgpu::TextureFormat::Rgba16Float);
        assert_eq!(compositor.atlas.texture.format(), wgpu::TextureFormat::R16Float);
        assert_eq!(stats.layers_executed, 1);

        let gpu_px = compositor.readback_rgba(&gpu.device, &gpu.queue, &gpu_tex, w, h);
        let (cpu_px, _) =
            composite_layers_cpu(&base, Some(&base), w, h, std::slice::from_ref(&layer), None, MaskOverlayConfig::default());
        let max_srgb_diff = gpu_px
            .iter()
            .zip(cpu_px.iter())
            .flat_map(|(g, c)| {
                (0..3).map(move |ch| {
                    let gs = (crate::tiles::linear_to_srgb(g[ch].clamp(0.0, 1.0)) * 255.0).round() as i32;
                    let cs = (crate::tiles::linear_to_srgb(c[ch].clamp(0.0, 1.0)) * 255.0).round() as i32;
                    (gs - cs).abs()
                })
            })
            .max()
            .unwrap_or(0);
        assert!(max_srgb_diff <= 1, "half-float sub-rect compositor max_srgb_diff={max_srgb_diff} > 1 LSB");
    }
}
