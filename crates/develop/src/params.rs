//! Shared GPU/CPU parameter structs and deterministic parameter baking
//! (Design Rule 5: one parameter struct per filter, shared by GPU and CPU).

use bytemuck::{Pod, Zeroable};

use crate::recipe::{
    BaseToneCurve, ClarityMethod, ClarityMode, CurvePoint, Curves, EditRecipe, Layer, Levels, LevelsChannel,
    LogInterpretation, Mask, MaskLayer, MaskShape, NoiseReduction, ProcessVersion, Sharpening, WhiteBalance,
    curve_points_are_identity,
};

/// Maximum local adjustment layers evaluated in one fused pass.
pub const MAX_LAYERS: usize = 8;
/// Number of samples in the baked 1D tone LUT (`256 * vec4<f32>` for `[R, G, B, Luma]`).
pub const CURVE_LUT_LEN: usize = 256;
/// Number of reference intensities `K` in Fast Local Laplacian (Aubry et al. 2014).
pub const LLAP_SAMPLES: usize = 9;
/// Fixed photographic log2-luminance domain for Fast Local Laplacian (`[-8, +4]` stops).
pub const LLAP_MIN_LOG: f32 = -8.0;
pub const LLAP_MAX_LOG: f32 = 4.0;
/// `log2(0.18)` mid-grey pivot.
pub const PIVOT: f32 = -2.473931;
/// Rec.709 / linear sRGB luminance weights.
pub const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// Packed local adjustment layer shared identically by WGSL and CPU.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct GpuLayer {
    /// `[mask_kind (0=off, 1=linear, 2=radial, 3=luma), opacity, invert (0/1), feather]`
    pub meta: [f32; 4],
    /// Linear: `[x0, y0, x1, y1]`; Radial: `[cx, cy, rx, ry]`; Luma: `[low, high, 0, 0]`.
    pub geom: [f32; 4],
    /// `[exposure_stops, contrast_scale, saturation_scale, clarity_gain]`
    pub adj0: [f32; 4],
    /// `[wb_r, wb_g, wb_b, 0.0]`
    pub adj1: [f32; 4],
}

/// How far the tonal zones of Highlights, Shadows, Whites and Blacks move up
/// on a RAW, in stops. A RAW arrives with sensor white at 1.0, which puts a
/// metered mid-grey below the 0.18 the zones are written around (near 0.12;
/// the base curve lifts it for display), so unshifted zones sit too high in
/// the picture: Shadows reaches into the midtones and Highlights misses the
/// lower highlights. Calibrated with `tools/quality` on the example RAWs so
/// both sliders move the midtones as little, and reach as far, as the v0.1.4
/// engine's did (0 gave 0.34 midtone movement per unit of shadow lift against
/// its 0.24, and 0.7× its highlight pull; the full 0.58 halved the lift).
pub const RAW_ZONE_OFFSET_STOPS: f32 = 0.3;

/// Complete pointwise uniform block shared identically by GPU (`common.wgsl`)
/// and CPU (`cpu::develop_pixel`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct DevelopUniforms {
    /// `[wb_r, wb_g, wb_b, process_version]`
    pub wb: [f32; 4],
    /// `[exposure_stops, clarity_guided, compress, saturation]`
    pub tone0: [f32; 4],
    /// `[contrast_scale, brightness, clarity_llap, dehaze]`
    pub tone1: [f32; 4],
    /// `[highlights, shadows, whites, blacks]` (each normalised `-1..=1`)
    pub hdr: [f32; 4],
    /// Reserved / master levels preview `[input_black, input_white, midtone_gamma, output_black]`
    pub levels0: [f32; 4],
    /// `[output_white, tone_lut_rgb_enabled (0/1), tone_lut_luma_enabled (0/1), bw_enabled (0/1)]`
    pub levels1: [f32; 4],
    /// `[red, yellow, green, cyan]` B&W channel tweaks (`-1..=1`)
    pub bw0: [f32; 4],
    /// `[blue, magenta, tone_strength (0..1), 0.0]`
    pub bw1: [f32; 4],
    /// `[tone_r, tone_g, tone_b, 0.0]`
    pub bw_tint: [f32; 4],
    /// `[vignette_amount (-1..1), midpoint (0..1), feather (0..1), tone_zone_offset_stops]`
    pub vignette: [f32; 4],
    /// `[grain_amount (0..1), grain_scale_px, grain_seed, layer_count]`
    pub grain_layers: [f32; 4],
    /// `[source_w, source_h, ab_w, ab_h]`
    pub sizes: [f32; 4],
    /// `[origin_x, origin_y, src_px_per_target_px, mip_lod]`
    pub view: [f32; 4],
    /// `[dest_w, dest_h, mode (0=fit/mip, 1=actual/level0), orientation (1..=8)]`
    pub dest: [f32; 4],
    /// Up to 8 local adjustment layers.
    pub layers: [GpuLayer; MAX_LAYERS],
    /// 256-entry 4-channel tone LUT (`[R, G, B, Luma]`) baking all 4 `Levels`
    /// channels (`rgb`, `red`, `green`, `blue`) and all 5 `Curves` channels
    /// (`rgb`, `luma`, `red`, `green`, `blue`).
    pub tone_lut: [[f32; 4]; CURVE_LUT_LEN],
}

impl Default for DevelopUniforms {
    fn default() -> Self {
        let mut lut = [[0.0f32; 4]; CURVE_LUT_LEN];
        for (i, slot) in lut.iter_mut().enumerate() {
            let v = i as f32 / (CURVE_LUT_LEN - 1) as f32;
            *slot = [v, v, v, v];
        }
        Self {
            wb: [1.0, 1.0, 1.0, ProcessVersion::CURRENT.as_u32() as f32],
            tone0: [0.0, 0.0, 0.0, 1.0],
            tone1: [1.0, 0.0, 0.0, 0.0],
            hdr: [0.0; 4],
            levels0: [0.0, 1.0, 1.0, 0.0],
            levels1: [1.0, 0.0, 0.0, 0.0],
            bw0: [0.0; 4],
            bw1: [0.0; 4],
            bw_tint: [1.0, 1.0, 1.0, 0.0],
            vignette: [0.0, 0.5, 0.5, 0.0],
            grain_layers: [0.0, 1.0, 0.0, 0.0],
            sizes: [1.0, 1.0, 1.0, 1.0],
            view: [0.0, 0.0, 1.0, 0.0],
            dest: [1.0, 1.0, 1.0, 1.0],
            layers: [GpuLayer::default(); MAX_LAYERS],
            tone_lut: lut,
        }
    }
}

/// Uniform block for the self-guided filter passes (`shaders/guided.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct GuidedUniforms {
    /// `[wb_r, wb_g, wb_b, 0.0]`
    pub wb: [f32; 4],
    /// `[radius_proxy_px, eps_stops2, plain_blur (0/1), scale_factor]`
    pub cfg: [f32; 4],
}

/// Uniform block for the Fast Local Laplacian passes (`shaders/laplacian.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct LaplacianUniforms {
    /// `[g_k (stops), sigma_r (stops), min_log, max_log]`
    pub p0: [f32; 4],
    /// `[sample_index_k, num_samples_K, 0.0, 0.0]`
    pub p1: [f32; 4],
}

/// Stage activation flags derived from an [`EditRecipe`] + optional DNG opcodes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StageFlags {
    pub has_pre_lens: bool,
    pub has_noise_reduction: bool,
    pub has_moire: bool,
    pub has_dehaze: bool,
    pub has_adaptive_tone: bool,
    pub has_monochrome_structure: bool,
    pub has_stage3: bool,
    pub has_smoothing: bool,
    pub has_compositor_layers: bool,
    pub has_sharpening: bool,
    pub has_purple_fringe: bool,
    pub has_geometry: bool,
    pub has_extended_finish: bool,
}

/// Colour noise reduction a RAW gets when its recipe does not say (`0..=100`).
/// A sensor's colour noise is there at every ISO once shadows are lifted, and
/// every RAW converter removes some by default; the v0.1.4 engine had the
/// system decoder's default for this. An explicit `0` turns it off. 50 is
/// where the shadows of the example RAWs carry about as much colour noise as
/// that engine left (`tools/quality`, 2026-12-16).
pub const RAW_DEFAULT_COLOR_NR: f64 = 50.0;

/// Luminance noise reduction a RAW gets when its recipe does not say
/// (`0..=100`, where 100 is [`crate::spatial::NR_SIGMAS_AT_100`] standard
/// deviations of the noise measured in the picture). Because the amount is
/// relative to the picture's own noise, one default serves every ISO: at base
/// ISO it removes next to nothing, at a high one what a RAW converter is
/// expected to. An explicit `0` turns it off.
pub const RAW_DEFAULT_LUMA_NR: f64 = 30.0;

/// Capture sharpening every RAW gets: it makes up for the softness of the
/// sensor's filter stack and of demosaicing, which the v0.1.4 engine had from
/// the system decoder. The Sharpening tool adds to it, as it did there. 150
/// brings edge sharpness at 100 % to 65–105 % of that engine's on the example
/// RAWs without its halos (`tools/quality`, 2026-12-16).
pub const RAW_CAPTURE_SHARPENING: Sharpening =
    Sharpening { amount: 150.0, radius: 0.8, threshold: 0.5, halo_suppression: 50.0 };

/// Structure's blur, in pixels: fine detail is what a blur this small removes.
/// The v0.1.4 engine's value.
pub const STRUCTURE_SIGMA_PX: f32 = 3.0;

/// The Structure slider as the engine applies it, −1…1, or `None` at rest.
pub fn structure_amount(norm: &EditRecipe) -> Option<f32> {
    let amount = (norm.clarity?.structure / 100.0).clamp(-1.0, 1.0) as f32;
    (amount.abs() > 1e-5).then_some(amount)
}

/// Clarity's fine band: `(amount, range sigma in stops)`, or `None` when
/// Clarity is at rest or not in its Local Laplacian mode. The Local Laplacian
/// runs on a proxy of at most 1024 pixels, so on its own it cannot raise
/// anything finer than a couple of proxy pixels (16 source pixels and up on a
/// 24 MP picture), and Clarity 100 gained a fifth of what the v0.1.4 engine
/// did. This band covers what lies below, at full resolution, with the same
/// range limiter (`d·exp(−d²/2σ²)`) that keeps the pyramid from haloing.
///
/// Its range is [`CLARITY_FINE_RANGE`] of the pyramid's: a single band has no
/// coarser levels to carry an edge, so what it takes for detail has to be
/// smaller. Measured on the example pictures (`tools/quality`, 2026-12-16):
/// at 0.4 Clarity 100 gained too little (1.15–1.4 times the midtone local
/// contrast, the v0.1.4 engine 1.6–1.8), at 1.0 it drew more halo than that
/// engine; at 0.7 it gains 1.3–1.6 times with the same halo measure. At the
/// default (0.84 stops) texture of ±0.3 stops gets 94 % of the gain.
pub const CLARITY_FINE_RANGE: f32 = 0.7;

pub fn clarity_fine_band(norm: &EditRecipe) -> Option<(f32, f32)> {
    let clarity = norm.clarity?;
    if clarity.mode != ClarityMode::LocalLaplacian {
        return None;
    }
    let mut amount = (clarity.amount / 100.0).clamp(-1.0, 1.0) as f32;
    if clarity.method == ClarityMethod::Punch {
        amount *= 1.3;
    }
    (amount.abs() > 1e-5).then_some((amount, clarity.sigma_r.clamp(0.2, 4.0) as f32 * CLARITY_FINE_RANGE))
}

/// The fine band's blur for a picture of this size, in pixels: about one
/// pixel of the Local Laplacian's proxy, so the two meet. Under 0.7 px there
/// is nothing left for it to work on and it fades out (second value, 0…1).
pub fn clarity_fine_sigma(width: u32, height: u32) -> (f32, f32) {
    let sigma = width.max(height) as f32 / 750.0;
    (sigma.max(0.35), (sigma / 0.7).min(1.0))
}

/// How much brighter the base curve makes a RAW's midtones (mid-grey goes
/// from about an eighth of sensor white to about a quarter of display white).
pub const DEHAZE_SCENE_GAIN: f32 = 2.0;

/// The gain Dehaze works under. Its dark-channel prior, the airlight limits
/// and the transmission floor are all tuned for a picture at display
/// brightness, which the v0.1.4 engine's RAW decoder delivered. A RAW reaches
/// Dehaze before its base curve, a stop darker: there the same formula pushed
/// the midtones under black channel by channel, and what was cut off came
/// out as a hue shift. So Dehaze lifts a RAW by the curve's midtone gain for
/// its own purposes and takes the lift out again afterwards.
pub fn dehaze_scene_gain(recipe: &EditRecipe, is_raw: bool) -> f32 {
    let (tone_curve, ..) = effective_base_characteristics(recipe, is_raw);
    if tone_curve == BaseToneCurve::Auto { DEHAZE_SCENE_GAIN } else { 1.0 }
}

/// The noise reduction the engine runs for `norm` (a normalised recipe): on a
/// RAW an unset colour amount is [`RAW_DEFAULT_COLOR_NR`] and an unset
/// luminance amount [`RAW_DEFAULT_LUMA_NR`]; everything the recipe sets,
/// including an explicit `0`, is taken as it is.
///
/// A monochrome sensor's RAW (`monochrome_sensor`) gets no default at all,
/// the owner's decision of 2026-12-16: it has no colour noise to remove, and
/// its fine luminance grain is what such a camera is bought for. Only what
/// the recipe sets runs.
pub fn effective_noise_reduction(norm: &EditRecipe, is_raw: bool, monochrome_sensor: bool) -> Option<NoiseReduction> {
    if !is_raw || monochrome_sensor {
        return norm.noise_reduction;
    }
    let mut nr = norm.noise_reduction.unwrap_or_default();
    nr.color.get_or_insert(RAW_DEFAULT_COLOR_NR);
    nr.luminance.get_or_insert(RAW_DEFAULT_LUMA_NR);
    Some(nr)
}

/// The sharpening the engine runs for `norm` (a normalised recipe): on a RAW
/// [`RAW_CAPTURE_SHARPENING`], with the tool's amount on top and the tool's
/// radius, threshold and halo suppression when it is in use.
pub fn effective_sharpening(norm: &EditRecipe, is_raw: bool) -> Option<Sharpening> {
    if !is_raw {
        return norm.sharpening;
    }
    Some(match norm.sharpening {
        Some(tool) if tool.amount > 0.0 => Sharpening { amount: tool.amount + RAW_CAPTURE_SHARPENING.amount, ..tool },
        _ => RAW_CAPTURE_SHARPENING,
    })
}

/// `recipe` normalised, with noise reduction and sharpening replaced by what
/// the engine runs for this kind of source ([`effective_noise_reduction`],
/// [`effective_sharpening`]). Every stage reads the recipe through this, so
/// flags, cache keys and passes agree.
pub fn normalized_for_source(recipe: &EditRecipe, is_raw: bool, monochrome_sensor: bool) -> EditRecipe {
    let mut norm = recipe.normalized();
    norm.noise_reduction = effective_noise_reduction(&norm, is_raw, monochrome_sensor);
    norm.sharpening = effective_sharpening(&norm, is_raw);
    norm
}

/// Resolves the effective `(tone_curve, highlight_recovery, high_dynamic_range, vendor_lens_correction)`
/// for `recipe` given whether the source asset is a scene-referred RAW (`is_raw = true`) or a
/// display-referred raster (`is_raw = false`).
///
/// - When `is_raw == true`: defaults (`recipe.base == None`, including after `recipe.normalized()`)
///   resolve to `BaseCharacteristics::default()` (`BaseToneCurve::Auto`, `highlight_recovery = true`,
///   `vendor_lens_correction = true`, `high_dynamic_range = false`), while explicit changes to
///   `BaseToneCurve::Linear` or `highlight_recovery = false` genuinely disable the filmic curve
///   or highlight desaturation rolloff.
/// - When `is_raw == false`: defaults (`recipe.base == None`) stay linear (`BaseToneCurve::Linear`,
///   `highlight_recovery = false`) so display-referred JPEGs/PNGs/HEICs never get a double filmic
///   S-curve, and toggling `vendor_lens_correction` or `log_interpretation` on a JPEG does NOT
///   accidentally turn on a RAW filmic S-curve, while explicit non-normalized unit tests setting
///   `BaseCharacteristics { tone_curve: Auto, .. }` continue to work unchanged.
pub fn effective_base_characteristics(recipe: &EditRecipe, is_raw: bool) -> (BaseToneCurve, bool, bool, bool) {
    if is_raw {
        let b = recipe.base.unwrap_or_default();
        return (b.tone_curve, b.highlight_recovery, b.high_dynamic_range, b.vendor_lens_correction);
    }
    match recipe.base {
        None => (BaseToneCurve::Linear, false, false, true),
        Some(b) => {
            if (!b.vendor_lens_correction || b.log_interpretation != LogInterpretation::Automatic)
                && !b.high_dynamic_range
            {
                (BaseToneCurve::Linear, false, false, b.vendor_lens_correction)
            } else {
                (b.tone_curve, b.highlight_recovery, b.high_dynamic_range, b.vendor_lens_correction)
            }
        }
    }
}

impl StageFlags {
    pub fn from_recipe(recipe: &EditRecipe, has_dng_optics: bool) -> Self {
        Self::from_recipe_with_source(recipe, has_dng_optics, false, false)
    }

    /// `monochrome_sensor`: the source is a monochrome sensor's RAW, which
    /// gets no default noise reduction ([`effective_noise_reduction`]).
    pub fn from_recipe_with_source(
        recipe: &EditRecipe,
        has_dng_optics: bool,
        is_raw: bool,
        monochrome_sensor: bool,
    ) -> Self {
        let (tone_curve, _hl_recovery, _hdr_headroom, vendor_lens) =
            effective_base_characteristics(recipe, is_raw);
        let norm = normalized_for_source(recipe, is_raw, monochrome_sensor);
        let has_pre_lens = norm.lens.is_some_and(|l| !l.is_identity()) || (has_dng_optics && vendor_lens);
        let has_noise_reduction = norm.noise_reduction.is_some_and(|nr| {
            nr.luminance.unwrap_or(0.0) > 0.0 || nr.color.unwrap_or(0.0) > 0.0
        });
        let has_moire = norm.moire.is_some_and(|m| m.amount.unwrap_or(0.0) > 0.0);
        let has_dehaze = norm.dehaze.is_some_and(|d| !d.is_identity());
        let has_adaptive_tone = norm.adaptive_tone.is_some_and(|a| !a.is_identity());
        let has_monochrome_structure = norm.monochrome.is_some_and(|m| m.has_structure());

        let has_base_curve = tone_curve == BaseToneCurve::Auto;
        let has_color_editor = norm.color_editor.as_ref().is_some_and(|e| !e.is_identity());
        let has_color_balance = norm.color_balance.is_some_and(|b| !b.is_identity());
        let has_bw = norm.black_and_white.is_some_and(|bw| bw.enabled);
        let has_protection = norm.protection.is_some_and(|p| !p.is_identity());
        let has_luts = norm
            .luts
            .as_ref()
            .is_some_and(|v| v.iter().any(|e| e.is_enabled && e.intensity > 0.0 && !e.digest.is_empty()));
        let has_look_match = norm.look_match.as_ref().is_some_and(|lm| lm.is_effective());
        let has_toning = norm.monochrome.is_some_and(|m| !m.toning.is_identity());
        let has_stage3 = has_base_curve
            || has_color_editor
            || has_color_balance
            || has_bw
            || has_protection
            || has_luts
            || has_look_match
            || has_toning;

        let has_smoothing = norm.smoothing.is_some_and(|s| !s.is_identity());
        let has_compositor_layers = norm
            .mask_layers
            .as_ref()
            .is_some_and(|ls| ls.iter().any(|l| l.is_effective()));

        // The detail stage after the pointwise one: Clarity's fine band,
        // Structure, then Sharpening.
        let has_sharpening = norm.sharpening.is_some_and(|s| !s.is_identity())
            || structure_amount(&norm).is_some()
            || clarity_fine_band(&norm).is_some();
        let has_purple_fringe = norm.purple_fringe.is_some_and(|p| !p.is_identity());
        let has_geometry = norm.geometry.is_some_and(|g| !g.is_default())
            || norm.keystone.is_some_and(|k| !k.is_identity());
        let has_any_other_extended = has_pre_lens
            || has_noise_reduction
            || has_moire
            || has_dehaze
            || has_adaptive_tone
            || has_monochrome_structure
            || has_stage3
            || has_smoothing
            || has_compositor_layers
            || has_sharpening
            || has_purple_fringe
            || has_geometry;
        let has_extended_finish = norm.vignette_geometry.is_some_and(|v| !v.is_default())
            || norm.burn_edges.is_some_and(|b| !b.is_identity())
            || norm.grain_style.is_some_and(|g| !g.is_default())
            || (has_any_other_extended
                && (norm.vignette.is_some_and(|v| !v.is_identity())
                    || norm.grain.is_some_and(|g| !g.is_identity())));

        Self {
            has_pre_lens,
            has_noise_reduction,
            has_moire,
            has_dehaze,
            has_adaptive_tone,
            has_monochrome_structure,
            has_stage3,
            has_smoothing,
            has_compositor_layers,
            has_sharpening,
            has_purple_fringe,
            has_geometry,
            has_extended_finish,
        }
    }

    pub fn uses_extended_pipeline(&self) -> bool {
        self.has_pre_lens
            || self.has_noise_reduction
            || self.has_moire
            || self.has_dehaze
            || self.has_adaptive_tone
            || self.has_monochrome_structure
            || self.has_stage3
            || self.has_smoothing
            || self.has_compositor_layers
            || self.has_sharpening
            || self.has_purple_fringe
            || self.has_geometry
            || self.has_extended_finish
    }

    /// True when the extended pipeline runs Stage 3 `ToneLut1024` instead of `common.wgsl`'s 256-entry LUT.
    pub fn stage3_handles_tone_lut(&self) -> bool {
        self.has_stage3
    }

    /// True when the extended pipeline runs Stage 3 OKLCh `ColorLut361` B&W instead of `common.wgsl`'s B&W.
    pub fn stage3_handles_bw(&self) -> bool {
        self.has_stage3
    }
}

/// Baked develop plan derived once from an [`EditRecipe`], holding both the
/// stage cache keys and the shared [`DevelopUniforms`].
#[derive(Clone, Debug)]
pub struct DevelopPlan {
    pub process_version: ProcessVersion,
    pub wb: [f32; 3],
    pub guided_radius: f32,
    pub guided_eps: f32,
    pub plain_blur: bool,
    pub clarity_mode: ClarityMode,
    pub llap_active: bool,
    pub llap_sigma_r: f32,
    pub uniforms: DevelopUniforms,
}

impl DevelopPlan {
    pub fn from_recipe(recipe: &EditRecipe) -> Self {
        Self::from_recipe_with_source(recipe, false, None)
    }

    pub fn from_recipe_with_source(
        recipe: &EditRecipe,
        is_raw: bool,
        as_shot_wb: Option<(f64, f64)>,
    ) -> Self {
        let norm = recipe.normalized();
        let wb = match norm.white_balance {
            Some(w) => wb_multipliers_relative(w.temperature, w.tint, as_shot_wb),
            None => [1.0, 1.0, 1.0],
        };
        let exp = norm.exposure.unwrap_or_default();
        let hdr = norm.high_dynamic_range.unwrap_or_default();
        let clarity = norm.clarity.unwrap_or_default();
        let dehaze = norm.dehaze.unwrap_or_default();
        let vignette = norm.vignette.unwrap_or_default();
        let grain = norm.grain.unwrap_or_default();

        // Map the clarity slider:
        // - `LocalLaplacian`: clarity.amount drives the multi-scale Local Laplacian.
        // - `Guided` / `Blur`: clarity.amount drives the guided detail.
        // Structure is not here: the guided base keeps texture as if it were
        // an edge, so there was no fine detail left for it to raise. It is a
        // pass of its own in the detail stage (`structure_amount`,
        // `spatial::apply_structure_cpu`).
        let clarity_amt = (clarity.amount / 100.0).clamp(-1.0, 1.0) as f32;
        let (clarity_guided, clarity_llap, llap_active) = match clarity.mode {
            ClarityMode::LocalLaplacian => (0.0, clarity_amt, clarity_amt.abs() > 1e-5),
            ClarityMode::Guided | ClarityMode::Blur => (clarity_amt, 0.0, false),
        };

        let mut u = DevelopUniforms {
            wb: [wb[0], wb[1], wb[2], norm.process_version.as_u32() as f32],
            tone0: [
                exp.exposure.clamp(-4.0, 4.0) as f32,
                clarity_guided,
                (clarity.compress / 100.0).clamp(0.0, 1.0) as f32,
                (1.0 + exp.saturation / 100.0).clamp(0.0, 2.0) as f32,
            ],
            tone1: [
                (1.0 + exp.contrast / 100.0 * 0.75).clamp(0.25, 2.0) as f32,
                (exp.brightness / 100.0).clamp(-1.0, 1.0) as f32,
                clarity_llap,
                (dehaze.amount / 100.0).clamp(-1.0, 1.0) as f32,
            ],
            hdr: [
                (hdr.highlights / 100.0).clamp(-1.0, 1.0) as f32,
                (hdr.shadows / 100.0).clamp(-1.0, 1.0) as f32,
                (hdr.whites / 100.0).clamp(-1.0, 1.0) as f32,
                (hdr.blacks / 100.0).clamp(-1.0, 1.0) as f32,
            ],
            ..DevelopUniforms::default()
        };

        let curves_all = norm.curves_all();
        let (tone_lut, rgb_active, luma_active) = bake_tone_lut(norm.levels.as_ref(), curves_all.as_ref());
        u.tone_lut = tone_lut;
        if let Some(lv) = norm.levels {
            let rgb = lv.effective_rgb();
            let ib = rgb.input_black.clamp(0.0, 0.99) as f32;
            let iw = rgb.input_white.clamp(f64::from(ib) + 0.01, 1.0) as f32;
            let mid = rgb.midtone.clamp(0.1, 10.0) as f32;
            let ob = rgb.output_black.clamp(0.0, 1.0) as f32;
            let ow = rgb.output_white.clamp(0.0, 1.0) as f32;
            u.levels0 = [ib, iw, mid, ob];
            u.levels1[0] = ow;
        }
        if rgb_active {
            u.levels1[1] = 1.0;
        }
        if luma_active {
            u.levels1[2] = 1.0;
        }

        if let Some(bw) = norm.black_and_white
            && bw.enabled
        {
            u.levels1[3] = 1.0;
            u.bw0 = [
                (bw.red / 100.0).clamp(-1.0, 1.0) as f32,
                (bw.yellow / 100.0).clamp(-1.0, 1.0) as f32,
                (bw.green / 100.0).clamp(-1.0, 1.0) as f32,
                (bw.cyan / 100.0).clamp(-1.0, 1.0) as f32,
            ];
            let (tint_hue, tint_strength) = if bw.tone_strength > 1e-5 {
                (bw.tone_hue as f32, (bw.tone_strength / 100.0).clamp(0.0, 1.0) as f32)
            } else if bw.highlight_saturation > 1e-5 {
                (bw.highlight_hue as f32, (bw.highlight_saturation / 100.0).clamp(0.0, 1.0) as f32)
            } else if bw.shadow_saturation > 1e-5 {
                (bw.shadow_hue as f32, (bw.shadow_saturation / 100.0).clamp(0.0, 1.0) as f32)
            } else {
                (0.0, 0.0)
            };
            u.bw1 = [
                (bw.blue / 100.0).clamp(-1.0, 1.0) as f32,
                (bw.magenta / 100.0).clamp(-1.0, 1.0) as f32,
                tint_strength,
                0.0,
            ];
            let tint = hue_to_rgb_tint(tint_hue);
            u.bw_tint = [tint[0], tint[1], tint[2], 0.0];
        }

        // Pack ClarityMethod into bw1[3] (0=Natural, 1=Punch, 2=Neutral).
        u.bw1[3] = match clarity.method {
            ClarityMethod::Natural => 0.0,
            ClarityMethod::Punch => 1.0,
            ClarityMethod::Neutral => 2.0,
        };
        // Pack RAW highlight desaturation rolloff (0.4) into bw_tint[3] when effective
        // BaseCharacteristics enables highlight_recovery.
        let (_tone_curve, highlight_recovery, _hdr_headroom, _vendor_lens) =
            effective_base_characteristics(recipe, is_raw);
        if highlight_recovery {
            u.bw_tint[3] = 0.4;
        }

        u.vignette = [
            (vignette.amount / 100.0).clamp(-1.0, 1.0) as f32,
            (vignette.midpoint / 100.0).clamp(0.0, 1.0) as f32,
            (vignette.feather / 100.0).clamp(0.02, 1.0) as f32,
            0.0,
        ];
        // On a RAW the tonal zones of Highlights, Shadows, Whites and Blacks sit
        // a little higher (see `RAW_ZONE_OFFSET_STOPS`).
        u.vignette[3] = if is_raw { RAW_ZONE_OFFSET_STOPS } else { 0.0 };

        let mut layer_count = 0usize;
        if let Some(layers) = &norm.layers {
            for layer in layers.iter().filter(|l| !l.is_identity()).take(MAX_LAYERS) {
                u.layers[layer_count] = pack_layer(layer);
                layer_count += 1;
            }
        }
        if layer_count == 0
            && let Some(mask_layers) = &norm.mask_layers
        {
            for layer in mask_layers.iter().filter(|l| l.is_effective()) {
                if layer_count >= MAX_LAYERS {
                    break;
                }
                if let Some(packed) = pack_mask_layer(layer) {
                    u.layers[layer_count] = packed;
                    layer_count += 1;
                }
            }
        }

        let grain_amt = (grain.amount / 100.0).clamp(0.0, 1.0) as f32;
        let grain_scale = (1.0 + (grain.size / 100.0).clamp(0.0, 1.0) * 3.0) as f32;
        u.grain_layers = [grain_amt, grain_scale, (grain.seed % 4096) as f32, layer_count as f32];

        Self {
            process_version: norm.process_version,
            wb,
            guided_radius: clarity.radius.clamp(8.0, 1024.0) as f32,
            guided_eps: clarity.eps.clamp(1e-4, 4.0) as f32,
            plain_blur: clarity.mode == ClarityMode::Blur,
            clarity_mode: clarity.mode,
            llap_active,
            llap_sigma_r: clarity.sigma_r.clamp(0.2, 4.0) as f32,
            uniforms: u,
        }
    }

    /// Cache key for proxy moments (changes ONLY on white balance).
    pub fn moments_key(&self) -> [u32; 3] {
        self.wb.map(f32::to_bits)
    }

    /// Cache key for guided `(a, b)` coefficients (changes on WB, radius, eps, mode).
    pub fn guided_key(&self) -> [u32; 6] {
        [
            self.wb[0].to_bits(),
            self.wb[1].to_bits(),
            self.wb[2].to_bits(),
            self.guided_radius.to_bits(),
            self.guided_eps.to_bits(),
            u32::from(self.plain_blur),
        ]
    }

    /// Cache key for the unit-strength Fast Local Laplacian delta field.
    /// Notice: does NOT include `clarity.amount`, so dragging Local Laplacian
    /// clarity reruns ONLY the pointwise view pass!
    pub fn llap_key(&self) -> [u32; 4] {
        [
            self.wb[0].to_bits(),
            self.wb[1].to_bits(),
            self.wb[2].to_bits(),
            self.llap_sigma_r.to_bits(),
        ]
    }

    /// Returns a copy of `self.uniforms` adjusted for the core pass inside the
    /// extended multi-stage pipeline so tools executed by Stage 2 / Stage 3 / Finish
    /// are never double-applied.
    pub fn uniforms_for_extended_core(&self, flags: StageFlags) -> DevelopUniforms {
        let mut u = self.uniforms;
        if flags.has_dehaze {
            // Spatial dark-channel dehaze already ran in Stage 2.
            u.tone1[3] = 0.0;
        }
        if flags.stage3_handles_tone_lut() {
            u.levels1[1] = 0.0;
            u.levels1[2] = 0.0;
        }
        if flags.stage3_handles_bw() {
            u.levels1[3] = 0.0;
        }
        if flags.has_extended_finish {
            u.vignette[0] = 0.0;
            u.grain_layers[0] = 0.0;
        }
        if flags.has_compositor_layers {
            // Unlimited LayerCompositor evaluates `mask_layers`, so suppress the 8-layer core fallback.
            u.grain_layers[3] = 0.0;
        }
        u
    }
}

fn pack_layer(layer: &Layer) -> GpuLayer {
    let opacity = layer.opacity.clamp(0.0, 1.0) as f32;
    let (kind, invert, feather, geom) = match layer.mask {
        Mask::LinearGradient { start, end, invert } => (1.0, invert, 0.0, [start[0], start[1], end[0], end[1]]),
        Mask::RadialGradient { center, radius, feather, invert } => {
            (2.0, invert, feather.clamp(0.01, 1.0), [center[0], center[1], radius[0].max(1e-3), radius[1].max(1e-3)])
        }
        Mask::LuminanceRange { low, high, feather, invert } => {
            (3.0, invert, feather.clamp(0.01, 0.5), [low.clamp(0.0, 1.0), high.clamp(0.0, 1.0), 0.0, 0.0])
        }
    };
    let a = layer.adjustments;
    let lwb = shift_wb_multipliers(a.warmth, a.tint);
    GpuLayer {
        meta: [kind, opacity, if invert { 1.0 } else { 0.0 }, feather],
        geom,
        adj0: [
            a.exposure.clamp(-4.0, 4.0) as f32,
            (1.0 + a.contrast / 100.0 * 0.75).clamp(0.25, 2.0) as f32,
            (1.0 + a.saturation / 100.0).clamp(0.0, 2.0) as f32,
            (a.clarity / 100.0).clamp(-1.0, 1.0) as f32,
        ],
        adj1: [lwb[0], lwb[1], lwb[2], 0.0],
    }
}

fn pack_mask_layer(layer: &MaskLayer) -> Option<GpuLayer> {
    let comp = layer.mask.components.first()?;
    let opacity = (layer.opacity / 100.0).clamp(0.0, 1.0) as f32;
    let invert = comp.is_inverted;
    let (kind, feather, geom) = match &comp.shape {
        MaskShape::Linear(g) => (
            1.0,
            0.0,
            [g.start.x as f32, g.start.y as f32, g.end.x as f32, g.end.y as f32],
        ),
        MaskShape::Radial(g) => (
            2.0,
            ((g.feather / 100.0) as f32).clamp(0.01, 1.0),
            [
                g.center.x as f32,
                g.center.y as f32,
                (g.radius_x as f32).max(1e-3),
                (g.radius_y as f32).max(1e-3),
            ],
        ),
        MaskShape::LuminanceRange(r) => (
            3.0,
            (r.softness as f32).clamp(0.01, 0.5),
            [(r.low as f32).clamp(0.0, 1.0), (r.high as f32).clamp(0.0, 1.0), 0.0, 0.0],
        ),
        _ => return None,
    };
    let adj = &layer.adjustments;
    let exp = adj.exposure.unwrap_or_default();
    let cl = adj.clarity.unwrap_or_default();
    let lwb = match adj.white_balance {
        Some(w) => wb_multipliers(w.temperature, w.tint),
        None => [1.0, 1.0, 1.0],
    };
    Some(GpuLayer {
        meta: [kind, opacity, if invert { 1.0 } else { 0.0 }, feather],
        geom,
        adj0: [
            exp.exposure.clamp(-4.0, 4.0) as f32,
            (1.0 + exp.contrast / 100.0 * 0.75).clamp(0.25, 2.0) as f32,
            (1.0 + exp.saturation / 100.0).clamp(0.0, 2.0) as f32,
            (cl.amount / 100.0).clamp(-1.0, 1.0) as f32,
        ],
        adj1: [lwb[0], lwb[1], lwb[2], 0.0],
    })
}

/// Evaluates one [`LevelsChannel`] on a display-referred `x` in `[0, 1]`.
pub fn apply_levels_channel(ch: &LevelsChannel, x: f64) -> f64 {
    if ch.is_identity() {
        return x;
    }
    let ib = ch.input_black.clamp(0.0, 0.99);
    let iw = ch.input_white.clamp(ib + 1e-4, 1.0);
    let mid = ch.midtone.clamp(0.05, 10.0);
    let ob = ch.output_black.clamp(0.0, 1.0);
    let ow = ch.output_white.clamp(0.0, 1.0);
    let norm = ((x - ib) / (iw - ib)).clamp(0.0, 1.0);
    let shaped = norm.powf(1.0 / mid);
    ob + shaped * (ow - ob)
}

/// Bakes all 4 `Levels` channels (`rgb`, `red`, `green`, `blue`) and all 5
/// `Curves` channels (`rgb`, `luma`, `red`, `green`, `blue`) into one 256×4
/// `[R, G, B, Luma]` LUT in Capture One / Swift `ToneLUT` order:
/// `levels.rgb -> levels.<ch> -> curves.rgb -> curves.<ch>`, with `curves.luma`
/// in slot 3. Returns `(lut, rgb_active, luma_active)`.
pub fn bake_tone_lut(
    levels: Option<&Levels>,
    curves: Option<&Curves>,
) -> ([[f32; 4]; CURVE_LUT_LEN], bool, bool) {
    let lv = levels.copied().unwrap_or_default().normalized();
    let cv = curves.cloned().unwrap_or_default();

    let rgb_active = !lv.is_identity()
        || !curve_points_are_identity(&cv.rgb)
        || !curve_points_are_identity(&cv.red)
        || !curve_points_are_identity(&cv.green)
        || !curve_points_are_identity(&cv.blue);
    let luma_active = !curve_points_are_identity(&cv.luma);

    let mut out = [[0.0f32; 4]; CURVE_LUT_LEN];
    if !rgb_active && !luma_active {
        for (i, slot) in out.iter_mut().enumerate() {
            let v = i as f32 / (CURVE_LUT_LEN - 1) as f32;
            *slot = [v, v, v, v];
        }
        return (out, false, false);
    }

    let rgb_spline = MonotoneSpline::new(&cv.rgb);
    let ch_splines = [
        MonotoneSpline::new(&cv.red),
        MonotoneSpline::new(&cv.green),
        MonotoneSpline::new(&cv.blue),
    ];
    let ch_levels = [lv.red, lv.green, lv.blue];
    let luma_spline = MonotoneSpline::new(&cv.luma);

    for (i, slot) in out.iter_mut().enumerate() {
        let x = i as f64 / (CURVE_LUT_LEN - 1) as f64;
        if rgb_active {
            let shared = apply_levels_channel(&lv.rgb, x);
            for c in 0..3 {
                let leveled = apply_levels_channel(&ch_levels[c], shared);
                let after_rgb = rgb_spline.eval(leveled);
                let after_ch = ch_splines[c].eval(after_rgb);
                slot[c] = after_ch.clamp(0.0, 1.0) as f32;
            }
        } else {
            let v = x as f32;
            slot[0] = v;
            slot[1] = v;
            slot[2] = v;
        }
        slot[3] = if luma_active {
            luma_spline.eval(x).clamp(0.0, 1.0) as f32
        } else {
            x as f32
        };
    }

    (out, rgb_active, luma_active)
}

/// Converts Kelvin temperature (`2000..=50000`, D65 = 6500) and green–magenta
/// tint (`-150..=150`) to smooth, luminance-normalised linear RGB multipliers.
///
/// Exact identity `[1.0, 1.0, 1.0]` at `(None | Some(6500), None | Some(0))`.
pub fn wb_multipliers(temperature: Option<f64>, tint: Option<f64>) -> [f32; 3] {
    wb_multipliers_relative(temperature, tint, None)
}

/// Computes luminance-normalised linear RGB white-balance adaptation multipliers
/// relative to `as_shot` `(shot_kelvin, shot_tint)` when provided, or relative to
/// `(6500.0, 0.0)` when `as_shot` is `None`.
///
/// Exact identity `[1.0, 1.0, 1.0]` when `(temperature, tint)` matches `as_shot`
/// (so nudging Temperature by 50 K from `as_shot` produces a smooth delta with zero jump).
pub fn wb_multipliers_relative(
    temperature: Option<f64>,
    tint: Option<f64>,
    as_shot: Option<(f64, f64)>,
) -> [f32; 3] {
    let (ref_temp, ref_tint) = match as_shot {
        Some((sk, st)) => (
            sk.clamp(WhiteBalance::TEMP_MIN, WhiteBalance::TEMP_MAX),
            st.clamp(WhiteBalance::TINT_MIN, WhiteBalance::TINT_MAX),
        ),
        None => (WhiteBalance::NEUTRAL_TEMP, 0.0),
    };
    let temp = temperature.unwrap_or(ref_temp).clamp(WhiteBalance::TEMP_MIN, WhiteBalance::TEMP_MAX);
    let tint = tint.unwrap_or(ref_tint).clamp(WhiteBalance::TINT_MIN, WhiteBalance::TINT_MAX);
    if (temp - ref_temp).abs() < 1e-4 && (tint - ref_tint).abs() < 1e-4 {
        return [1.0, 1.0, 1.0];
    }
    let mired_ref = 1_000_000.0 / ref_temp;
    let mired = 1_000_000.0 / temp;
    let warm = (mired_ref - mired) / 250.0;
    let magenta = (tint - ref_tint) / 150.0;

    let r = (2.0_f64.powf(warm * 0.55 + magenta * 0.15)) as f32;
    let g = (2.0_f64.powf(-magenta * 0.35)) as f32;
    let b = (2.0_f64.powf(-warm * 0.65 + magenta * 0.15)) as f32;
    let y = (r * LUMA[0] + g * LUMA[1] + b * LUMA[2]).max(1e-4);
    [r / y, g / y, b / y]
}

fn shift_wb_multipliers(warmth: f64, tint: f64) -> [f32; 3] {
    if warmth.abs() < 1e-5 && tint.abs() < 1e-5 {
        return [1.0, 1.0, 1.0];
    }
    let w = (warmth / 100.0).clamp(-1.0, 1.0);
    let t = (tint / 100.0).clamp(-1.0, 1.0);
    let r = 2.0_f64.powf(w * 0.40 + t * 0.12) as f32;
    let g = 2.0_f64.powf(-t * 0.25) as f32;
    let b = 2.0_f64.powf(-w * 0.45 + t * 0.12) as f32;
    let y = (r * LUMA[0] + g * LUMA[1] + b * LUMA[2]).max(1e-4);
    [r / y, g / y, b / y]
}

/// Converts a toning hue angle (`0..360°`) to a gentle unit-luma RGB tint.
fn hue_to_rgb_tint(hue_deg: f32) -> [f32; 3] {
    let h = hue_deg.rem_euclid(360.0) / 60.0;
    let x = 1.0 - (h % 2.0 - 1.0).abs();
    let (r, g, b) = match h as u32 {
        0 => (1.0, x, 0.0),
        1 => (x, 1.0, 0.0),
        2 => (0.0, 1.0, x),
        3 => (0.0, x, 1.0),
        4 => (x, 0.0, 1.0),
        _ => (1.0, 0.0, x),
    };
    let rgb = [0.5 + 0.5 * r, 0.5 + 0.5 * g, 0.5 + 0.5 * b];
    let y = (rgb[0] * LUMA[0] + rgb[1] * LUMA[1] + rgb[2] * LUMA[2]).max(1e-4);
    [rgb[0] / y, rgb[1] / y, rgb[2] / y]
}

/// Fritsch-Carlson monotone cubic Hermite spline (matches Swift `MonotoneCurve`).
struct MonotoneSpline {
    pts: Vec<(f64, f64)>,
    dx: Vec<f64>,
    m: Vec<f64>,
}

impl MonotoneSpline {
    fn new(raw_points: &[CurvePoint]) -> Self {
        let mut pts: Vec<(f64, f64)> = raw_points
            .iter()
            .map(|p| (p.x.clamp(0.0, 1.0), p.y.clamp(0.0, 1.0)))
            .collect();
        pts.sort_by(|a, b| a.0.total_cmp(&b.0));
        pts.dedup_by(|b, a| (b.0 - a.0).abs() < 1e-6);
        if pts.len() < 2 {
            pts = vec![(0.0, 0.0), (1.0, 1.0)];
        }
        let n = pts.len();
        let mut dx = vec![0.0; n - 1];
        let mut delta = vec![0.0; n - 1];
        for i in 0..(n - 1) {
            dx[i] = (pts[i + 1].0 - pts[i].0).max(1e-9);
            delta[i] = (pts[i + 1].1 - pts[i].1) / dx[i];
        }
        let mut m = vec![0.0; n];
        m[0] = delta[0];
        m[n - 1] = delta[n - 2];
        for i in 1..(n - 1) {
            if delta[i - 1] * delta[i] <= 0.0 {
                m[i] = 0.0;
            } else {
                m[i] = 0.5 * (delta[i - 1] + delta[i]);
            }
        }
        for i in 0..(n - 1) {
            if delta[i].abs() < 1e-12 {
                m[i] = 0.0;
                m[i + 1] = 0.0;
            } else {
                let alpha = m[i] / delta[i];
                let beta = m[i + 1] / delta[i];
                let r = alpha.hypot(beta);
                if r > 3.0 {
                    let tau = 3.0 / r;
                    m[i] = tau * alpha * delta[i];
                    m[i + 1] = tau * beta * delta[i];
                }
            }
        }
        Self { pts, dx, m }
    }

    fn eval(&self, x: f64) -> f64 {
        let n = self.pts.len();
        if x <= self.pts[0].0 {
            return self.pts[0].1;
        }
        if x >= self.pts[n - 1].0 {
            return self.pts[n - 1].1;
        }
        let seg = self.pts.partition_point(|p| p.0 <= x).saturating_sub(1).min(n - 2);
        let h = self.dx[seg];
        let t = ((x - self.pts[seg].0) / h).clamp(0.0, 1.0);
        let t2 = t * t;
        let t3 = t2 * t;
        let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
        let h10 = t3 - 2.0 * t2 + t;
        let h01 = -2.0 * t3 + 3.0 * t2;
        let h11 = t3 - t2;
        (h00 * self.pts[seg].1 + h10 * h * self.m[seg] + h01 * self.pts[seg + 1].1 + h11 * h * self.m[seg + 1])
            .clamp(0.0, 1.0)
    }
}

/// Bakes a Fritsch-Carlson monotone cubic Hermite spline from control points
/// into a 256-entry `[0, 1]` LUT. Shared identically by GPU, CPU, and UI preview.
pub fn bake_curve_lut(raw_points: &[CurvePoint]) -> [f32; CURVE_LUT_LEN] {
    let spline = MonotoneSpline::new(raw_points);
    let mut out = [0.0f32; CURVE_LUT_LEN];
    for (idx, slot) in out.iter_mut().enumerate() {
        let x = idx as f64 / (CURVE_LUT_LEN - 1) as f64;
        *slot = spline.eval(x) as f32;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_raw_gets_colour_noise_reduction_and_capture_sharpening_unless_told_otherwise() {
        let plain = EditRecipe::default();
        // A finished picture gets neither.
        let still = normalized_for_source(&plain, false, false);
        assert!(still.noise_reduction.is_none() && still.sharpening.is_none());
        assert!(!StageFlags::from_recipe_with_source(&plain, false, false, false).has_noise_reduction);

        // A RAW gets both, and the stages are switched on for them.
        let raw = normalized_for_source(&plain, true, false);
        assert_eq!(raw.noise_reduction.and_then(|n| n.color), Some(RAW_DEFAULT_COLOR_NR));
        assert_eq!(raw.noise_reduction.and_then(|n| n.luminance), Some(RAW_DEFAULT_LUMA_NR));
        assert_eq!(raw.sharpening, Some(RAW_CAPTURE_SHARPENING));
        let flags = StageFlags::from_recipe_with_source(&plain, false, true, false);
        assert!(flags.has_noise_reduction && flags.has_sharpening);

        // A monochrome sensor's RAW gets no noise reduction unless the recipe asks for
        // it, and keeps its capture sharpening.
        let mono = normalized_for_source(&plain, true, true);
        assert!(mono.noise_reduction.is_none());
        assert_eq!(mono.sharpening, Some(RAW_CAPTURE_SHARPENING));
        assert!(!StageFlags::from_recipe_with_source(&plain, false, true, true).has_noise_reduction);
        let mono_set = EditRecipe {
            noise_reduction: Some(NoiseReduction { luminance: Some(40.0), color: None, detail: None }),
            ..Default::default()
        };
        let nr = normalized_for_source(&mono_set, true, true).noise_reduction.expect("kept");
        assert_eq!((nr.luminance, nr.color), (Some(40.0), None));
        assert!(StageFlags::from_recipe_with_source(&mono_set, false, true, true).has_noise_reduction);

        // An explicit zero switches colour noise reduction off; other fields keep their values.
        let off = EditRecipe {
            noise_reduction: Some(NoiseReduction { luminance: Some(30.0), color: Some(0.0), detail: None }),
            ..Default::default()
        };
        let nr = normalized_for_source(&off, true, false).noise_reduction.expect("kept");
        assert_eq!((nr.luminance, nr.color), (Some(30.0), Some(0.0)));
        // An explicit zero switches luminance noise reduction off as well.
        let luma_off = EditRecipe {
            noise_reduction: Some(NoiseReduction { luminance: Some(0.0), color: None, detail: None }),
            ..Default::default()
        };
        assert_eq!(normalized_for_source(&luma_off, true, false).noise_reduction.and_then(|n| n.luminance), Some(0.0));
        // Setting only luminance leaves colour at the default.
        let luma = EditRecipe {
            noise_reduction: Some(NoiseReduction { luminance: Some(30.0), color: None, detail: None }),
            ..Default::default()
        };
        assert_eq!(normalized_for_source(&luma, true, false).noise_reduction.and_then(|n| n.color), Some(RAW_DEFAULT_COLOR_NR));

        // The Sharpening tool adds to capture sharpening and brings its own radius.
        let tool = EditRecipe {
            sharpening: Some(Sharpening { amount: 200.0, radius: 1.4, threshold: 2.0, halo_suppression: 0.0 }),
            ..Default::default()
        };
        let sh = normalized_for_source(&tool, true, false).sharpening.expect("sharpening");
        assert_eq!(sh.amount, 200.0 + RAW_CAPTURE_SHARPENING.amount);
        assert_eq!((sh.radius, sh.threshold), (1.4, 2.0));
    }

    #[test]
    fn clarity_has_a_fine_band_only_in_its_local_laplacian_mode() {
        use crate::recipe::Clarity;
        let with = |clarity: Clarity| EditRecipe { clarity: Some(clarity), ..Default::default() };
        assert_eq!(clarity_fine_band(&EditRecipe::default()), None);
        assert_eq!(clarity_fine_band(&with(Clarity { structure: 80.0, ..Default::default() })), None);
        let (amount, range) = clarity_fine_band(&with(Clarity { amount: 50.0, ..Default::default() })).expect("band");
        assert_eq!((amount, range), (0.5, 1.2 * CLARITY_FINE_RANGE));
        let punch = with(Clarity { amount: 50.0, method: ClarityMethod::Punch, ..Default::default() });
        assert_eq!(clarity_fine_band(&punch).map(|b| b.0), Some(0.65));
        let guided = with(Clarity { amount: 50.0, mode: ClarityMode::Guided, ..Default::default() });
        assert_eq!(clarity_fine_band(&guided), None);
        // The detail stage is switched on for it, and for Structure.
        assert!(StageFlags::from_recipe(&with(Clarity { amount: 50.0, ..Default::default() }), false).has_sharpening);
        assert!(StageFlags::from_recipe(&with(Clarity { structure: 50.0, ..Default::default() }), false).has_sharpening);
        assert!(!StageFlags::from_recipe(&EditRecipe::default(), false).has_sharpening);

        // The band's blur follows the picture's size and fades out on a small render.
        assert_eq!(clarity_fine_sigma(6000, 4000), (8.0, 1.0));
        let (sigma, fade) = clarity_fine_sigma(300, 200);
        assert!(sigma == 0.4 && (fade - 0.4 / 0.7).abs() < 1e-6);
    }

    #[test]
    fn wb_is_exact_identity_at_d65() {
        assert_eq!(wb_multipliers(None, None), [1.0, 1.0, 1.0]);
        assert_eq!(wb_multipliers(Some(6500.0), Some(0.0)), [1.0, 1.0, 1.0]);
        let warm = wb_multipliers(Some(8000.0), Some(0.0));
        assert!(warm[0] > warm[2], "warmer temp boosts red relative to blue: {warm:?}");
        let y = warm[0] * LUMA[0] + warm[1] * LUMA[1] + warm[2] * LUMA[2];
        assert!((y - 1.0).abs() < 1e-5, "luminance preserved: {y}");
    }

    #[test]
    fn curve_lut_is_monotone_and_identity() {
        let id = bake_curve_lut(&[CurvePoint { x: 0.0, y: 0.0 }, CurvePoint { x: 1.0, y: 1.0 }]);
        for (i, &v) in id.iter().enumerate() {
            let expected = i as f32 / 255.0;
            assert!((v - expected).abs() < 1e-5);
        }
        let s = bake_curve_lut(&[
            CurvePoint { x: 0.0, y: 0.0 },
            CurvePoint { x: 0.25, y: 0.15 },
            CurvePoint { x: 0.75, y: 0.85 },
            CurvePoint { x: 1.0, y: 1.0 },
        ]);
        for w in s.windows(2) {
            assert!(w[1] >= w[0] - 1e-6, "monotone curve violated: {w:?}");
        }
        assert!((s[64] - 0.15).abs() < 0.02);
        assert!((s[192] - 0.85).abs() < 0.02);
    }

    #[test]
    fn uniform_struct_alignment_matches_wgsl() {
        assert_eq!(std::mem::size_of::<GpuLayer>(), 64);
        assert_eq!(std::mem::size_of::<DevelopUniforms>() % 16, 0);
        assert_eq!(std::mem::size_of::<GuidedUniforms>(), 32);
        assert_eq!(std::mem::size_of::<LaplacianUniforms>(), 32);
    }

    #[test]
    fn non_raw_bw_activates_stage3_with_zero_split_tone_jump() {
        use crate::cpu::{DevelopContext, MomentsQuality, generate_synthetic_target, render_cpu_with_context};
        use crate::recipe::BlackAndWhite;

        let make_recipe = |highlight_saturation: f64| EditRecipe {
            black_and_white: Some(BlackAndWhite {
                enabled: true,
                red: 50.0,
                blue: -40.0,
                highlight_saturation,
                ..Default::default()
            }),
            ..Default::default()
        };

        let r0 = make_recipe(0.0);
        let r1 = make_recipe(0.001);

        let f0 = StageFlags::from_recipe_with_source(&r0, false, false, false);
        let f1 = StageFlags::from_recipe_with_source(&r1, false, false, false);
        assert!(f0.has_stage3, "enabled B&W on non-RAW must always activate Stage 3");
        assert!(f1.has_stage3);

        // Verify Stage 1 legacy B&W is suppressed whenever Stage 3 handles B&W.
        let p0 = DevelopPlan::from_recipe_with_source(&r0, false, None);
        assert_eq!(p0.uniforms_for_extended_core(f0).levels1[3], 0.0);

        let (w, h) = (64, 64);
        let src = generate_synthetic_target(w, h);
        let ctx = DevelopContext::default().with_is_raw(false);
        let (out0, _, _) = render_cpu_with_context(&src, w, h, &r0, MomentsQuality::Full, ctx);
        let (out1, _, _) = render_cpu_with_context(&src, w, h, &r1, MomentsQuality::Full, ctx);

        let mut max_delta = 0.0f32;
        for (a, b) in out0.iter().zip(&out1) {
            for c in 0..3 {
                max_delta = max_delta.max((a[c] - b[c]).abs());
            }
        }
        assert!(
            max_delta < 1e-3,
            "non-RAW B&W pipeline jumped across highlight_saturation 0.0 -> 0.001: max_delta={max_delta}"
        );
    }
}
