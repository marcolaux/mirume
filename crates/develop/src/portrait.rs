//! `Portrait` face-part polygon rasterizer (`FaceRegion`, `FacePart` contours)
//! and automatic `"Portrait · …"` layer recipe synchronization.
//!
//! Mirrors Swift `FaceMaskStore.swift` and `PortraitAdjustments.swift`.

use crate::masks::{ExternalMask, gaussian_blur_mask_cpu};
use crate::recipe::{
    Clarity, ColorEditor, EditRecipe, Exposure, FacePart, FaceRegion, HighDynamicRange, MaskComponent, MaskLayer,
    MaskShape, NormalizedPoint, NormalizedRect, SkinTone, Smoothing, SwiftMask,
};

/// Normalized `[0..1]` (origin top-left) landmark contours for one detected face.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceLandmarks {
    pub bounds: NormalizedRect,
    /// Optional explicit face oval contour; when empty (`< 3` vertices),
    /// an ellipse derived from `bounds` expanded by `(-4%, -6%)` is used
    /// (matching Swift `FaceMaskStore.draw`).
    pub face_oval: Vec<NormalizedPoint>,
    pub left_eyebrow: Vec<NormalizedPoint>,
    pub right_eyebrow: Vec<NormalizedPoint>,
    pub left_eye: Vec<NormalizedPoint>,
    pub right_eye: Vec<NormalizedPoint>,
    pub left_pupil: Option<NormalizedPoint>,
    pub right_pupil: Option<NormalizedPoint>,
    pub nose: Vec<NormalizedPoint>,
    pub outer_lips: Vec<NormalizedPoint>,
    pub inner_lips: Vec<NormalizedPoint>,
}

impl Default for FaceLandmarks {
    fn default() -> Self {
        Self {
            bounds: NormalizedRect::new(0.25, 0.15, 0.5, 0.6),
            face_oval: Vec::new(),
            left_eyebrow: Vec::new(),
            right_eyebrow: Vec::new(),
            left_eye: Vec::new(),
            right_eye: Vec::new(),
            left_pupil: None,
            right_pupil: None,
            nose: Vec::new(),
            outer_lips: Vec::new(),
            inner_lips: Vec::new(),
        }
    }
}

/// Rasterizes `region` across `landmarks` into a soft `R8Unorm` mask (`Vec<u8>`)
/// using scanline polygon winding fill, eye/brow/lip hole cutouts for `FacePart::Skin`,
/// and separable Gaussian edge feathering proportional to face size.
pub fn rasterize_face_part(
    landmarks: &[FaceLandmarks],
    region: FaceRegion,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || landmarks.is_empty() {
        return vec![0u8; w * h];
    }

    let chosen: Vec<&FaceLandmarks> = match region.face {
        Some(idx) => {
            if idx >= 0 && (idx as usize) < landmarks.len() {
                vec![&landmarks[idx as usize]]
            } else {
                Vec::new()
            }
        }
        None => landmarks.iter().collect(),
    };
    if chosen.is_empty() {
        return vec![0u8; w * h];
    }

    let wf = f64::from(width);
    let hf = f64::from(height);
    let to_px = |pts: &[NormalizedPoint]| -> Vec<(f64, f64)> {
        pts.iter().map(|p| (p.x * wf, p.y * hf)).collect()
    };

    let mut buf = vec![0.0f32; w * h];
    let mut softness = 2.0f64;

    for face in chosen {
        let face_size = (face.bounds.height * hf).max(1.0);
        softness = softness.max(face_size * 0.02);

        match region.part {
            FacePart::Skin => {
                if face.face_oval.len() >= 3 {
                    let poly = to_px(&face.face_oval);
                    fill_polygon(&mut buf, w, h, &poly, 1.0, 0.0);
                } else {
                    let rx = face.bounds.width * (1.0 + 0.08) * 0.5 * wf;
                    let ry = face.bounds.height * (1.0 + 0.12) * 0.5 * hf;
                    let cx = (face.bounds.x + face.bounds.width * 0.5) * wf;
                    let cy = (face.bounds.y + face.bounds.height * 0.5) * hf;
                    fill_ellipse(&mut buf, (w, h), (cx, cy), (rx, ry), 1.0);
                }
                let grow = face_size * 0.025;
                for cutout in [
                    &face.left_eye,
                    &face.right_eye,
                    &face.left_eyebrow,
                    &face.right_eyebrow,
                    &face.outer_lips,
                ] {
                    if cutout.len() >= 3 {
                        let poly = to_px(cutout);
                        fill_polygon(&mut buf, w, h, &poly, 0.0, grow);
                    }
                }
            }
            FacePart::Eyes => {
                for eye in [&face.left_eye, &face.right_eye] {
                    if eye.len() >= 3 {
                        let poly = to_px(eye);
                        fill_polygon(&mut buf, w, h, &poly, 1.0, 0.0);
                    }
                }
            }
            FacePart::Irises => {
                for (pupil, eye) in [(face.left_pupil, &face.left_eye), (face.right_pupil, &face.right_eye)] {
                    let Some(p) = pupil else { continue };
                    let (mut y_min, mut y_max) = (f64::INFINITY, f64::NEG_INFINITY);
                    for ep in eye {
                        y_min = y_min.min(ep.y);
                        y_max = y_max.max(ep.y);
                    }
                    let radius = if y_min.is_finite() && y_max > y_min {
                        (y_max - y_min) * hf * 0.55
                    } else {
                        face_size * 0.04
                    };
                    fill_ellipse(&mut buf, (w, h), (p.x * wf, p.y * hf), (radius, radius), 1.0);
                }
                softness *= 0.5;
            }
            FacePart::Teeth => {
                if face.inner_lips.len() >= 3 {
                    let poly = to_px(&face.inner_lips);
                    fill_polygon(&mut buf, w, h, &poly, 1.0, 0.0);
                }
                softness *= 0.5;
            }
            FacePart::Lips => {
                if face.outer_lips.len() >= 3 {
                    let poly = to_px(&face.outer_lips);
                    fill_polygon(&mut buf, w, h, &poly, 1.0, 0.0);
                }
                if face.inner_lips.len() >= 3 {
                    let poly = to_px(&face.inner_lips);
                    fill_polygon(&mut buf, w, h, &poly, 0.0, 0.0);
                }
                softness *= 0.5;
            }
        }
    }

    let soft = gaussian_blur_mask_cpu(&buf, width, height, softness);
    soft.into_iter()
        .map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
        .collect()
}

/// Convenience helper returning an [`ExternalMask`] directly usable in `ExternalMaskProvider`.
pub fn rasterize_face_external_mask(
    landmarks: &[FaceLandmarks],
    region: FaceRegion,
    width: u32,
    height: u32,
) -> ExternalMask {
    ExternalMask::new(width, height, rasterize_face_part(landmarks, region, width, height))
}

/// Computes the conservative normalized bounding rectangle for a [`FaceRegion`]
/// (matching Swift `FaceMaskStore.bounds`).
pub fn face_part_bounds(
    landmarks: &[FaceLandmarks],
    region: FaceRegion,
    width: u32,
    height: u32,
) -> Option<NormalizedRect> {
    if width == 0 || height == 0 || landmarks.is_empty() {
        return None;
    }
    let chosen: Vec<&FaceLandmarks> = match region.face {
        Some(idx) if idx >= 0 && (idx as usize) < landmarks.len() => vec![&landmarks[idx as usize]],
        Some(_) => return None,
        None => landmarks.iter().collect(),
    };

    let aspect = f64::from(height) / f64::from(width);
    let mut union: Option<(f64, f64, f64, f64)> = None;
    let mut extend = |x0: f64, y0: f64, x1: f64, y1: f64| {
        union = Some(match union {
            Some((ax0, ay0, ax1, ay1)) => (ax0.min(x0), ay0.min(y0), ax1.max(x1), ay1.max(y1)),
            None => (x0, y0, x1, y1),
        });
    };

    for face in chosen {
        let mut part_box: Option<(f64, f64, f64, f64)> = None;
        let mut add_pts = |pts: &[NormalizedPoint]| {
            for p in pts {
                part_box = Some(match part_box {
                    Some((x0, y0, x1, y1)) => (x0.min(p.x), y0.min(p.y), x1.max(p.x), y1.max(p.y)),
                    None => (p.x, p.y, p.x, p.y),
                });
            }
        };
        match region.part {
            FacePart::Skin => {
                if face.face_oval.len() >= 3 {
                    add_pts(&face.face_oval);
                } else {
                    let dx = face.bounds.width * 0.04;
                    let dy = face.bounds.height * 0.06;
                    part_box = Some((
                        face.bounds.x - dx,
                        face.bounds.y - dy,
                        face.bounds.x + face.bounds.width + dx,
                        face.bounds.y + face.bounds.height + dy,
                    ));
                }
            }
            FacePart::Eyes => {
                add_pts(&face.left_eye);
                add_pts(&face.right_eye);
            }
            FacePart::Irises => {
                for (pupil, eye) in [(face.left_pupil, &face.left_eye), (face.right_pupil, &face.right_eye)] {
                    let Some(p) = pupil else { continue };
                    let (mut top, mut bot) = (f64::INFINITY, f64::NEG_INFINITY);
                    for ep in eye {
                        top = top.min(ep.y);
                        bot = bot.max(ep.y);
                    }
                    if top.is_finite() && bot > top {
                        let r = (bot - top) * 0.55;
                        let rx = r * aspect;
                        add_pts(&[NormalizedPoint::new(p.x - rx, p.y - r), NormalizedPoint::new(p.x + rx, p.y + r)]);
                    }
                }
            }
            FacePart::Teeth => add_pts(&face.inner_lips),
            FacePart::Lips => add_pts(&face.outer_lips),
        }
        if let Some((x0, y0, x1, y1)) = part_box {
            let margin_y = (face.bounds.height * 0.02 * 3.0).max(4.0 / f64::from(height));
            let margin_x = margin_y * aspect;
            extend(x0 - margin_x, y0 - margin_y, x1 + margin_x, y1 + margin_y);
        }
    }

    let (x0, y0, x1, y1) = union?;
    let cx0 = x0.clamp(0.0, 1.0);
    let cy0 = y0.clamp(0.0, 1.0);
    let cx1 = x1.clamp(0.0, 1.0);
    let cy1 = y1.clamp(0.0, 1.0);
    if cx1 <= cx0 || cy1 <= cy0 {
        return None;
    }
    Some(NormalizedRect::new(cx0, cy0, cx1 - cx0, cy1 - cy0))
}

// ---- Scanline Polygon Winding & Ellipse Rasterizers ------------------------------

fn fill_ellipse(buf: &mut [f32], size: (usize, usize), center: (f64, f64), radii: (f64, f64), value: f32) {
    let (w, h) = size;
    let (cx, cy) = center;
    let (rx, ry) = radii;
    if rx <= 0.0 || ry <= 0.0 {
        return;
    }
    let x0 = (cx - rx - 1.0).floor().max(0.0) as usize;
    let x1 = ((cx + rx + 1.0).ceil() as usize).min(w);
    let y0 = (cy - ry - 1.0).floor().max(0.0) as usize;
    let y1 = ((cy + ry + 1.0).ceil() as usize).min(h);
    let inv_rx = 1.0 / rx;
    let inv_ry = 1.0 / ry;
    for y in y0..y1 {
        let dy = (y as f64 + 0.5 - cy) * inv_ry;
        let dy2 = dy * dy;
        if dy2 > 1.0 {
            continue;
        }
        let row = y * w;
        for x in x0..x1 {
            let dx = (x as f64 + 0.5 - cx) * inv_rx;
            if dx * dx + dy2 <= 1.0 {
                buf[row + x] = value;
            }
        }
    }
}

/// Fills a closed polygon via scanline non-zero winding rule; when `grow > 0`,
/// also fills all pixels within Euclidean distance `grow` of any polygon edge
/// (matching Core Graphics `.fillStroke` with `lineWidth = grow * 2`).
fn fill_polygon(buf: &mut [f32], w: usize, h: usize, poly: &[(f64, f64)], value: f32, grow: f64) {
    let n = poly.len();
    if n < 3 {
        return;
    }
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for &(px, py) in poly {
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
    }
    let pad = grow.max(0.0) + 1.0;
    let bx0 = (min_x - pad).floor().max(0.0) as usize;
    let bx1 = ((max_x + pad).ceil() as usize).min(w);
    let by0 = (min_y - pad).floor().max(0.0) as usize;
    let by1 = ((max_y + pad).ceil() as usize).min(h);
    if bx0 >= bx1 || by0 >= by1 {
        return;
    }

    let grow2 = grow * grow;

    // 1. Scanline non-zero winding fill.
    let mut crossings: Vec<(f64, i32)> = Vec::with_capacity(16);
    for y in by0..by1 {
        let py = y as f64 + 0.5;
        crossings.clear();
        for i in 0..n {
            let (x0, y0) = poly[i];
            let (x1, y1) = poly[(i + 1) % n];
            if y0 <= py && y1 > py {
                let t = (py - y0) / (y1 - y0);
                crossings.push((x0 + t * (x1 - x0), 1));
            } else if y1 <= py && y0 > py {
                let t = (py - y0) / (y1 - y0);
                crossings.push((x0 + t * (x1 - x0), -1));
            }
        }
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));

        let row = y * w;
        let mut winding = 0i32;
        let mut idx = 0usize;
        for x in bx0..bx1 {
            let px = x as f64 + 0.5;
            while idx < crossings.len() && crossings[idx].0 <= px {
                winding += crossings[idx].1;
                idx += 1;
            }
            if winding != 0 {
                buf[row + x] = value;
            }
        }
    }

    // 2. Optional stroke expansion (`grow > 0`) via exact point-to-segment distance.
    if grow > 0.0 {
        for y in by0..by1 {
            let py = y as f64 + 0.5;
            let row = y * w;
            for x in bx0..bx1 {
                if (buf[row + x] - value).abs() < 1e-6 {
                    continue;
                }
                let px = x as f64 + 0.5;
                for i in 0..n {
                    let a = poly[i];
                    let b = poly[(i + 1) % n];
                    if dist_sq_point_segment(px, py, a.0, a.1, b.0, b.1) <= grow2 {
                        buf[row + x] = value;
                        break;
                    }
                }
            }
        }
    }
}

#[inline]
fn dist_sq_point_segment(px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    let abx = bx - ax;
    let aby = by - ay;
    let len2 = abx * abx + aby * aby;
    if len2 <= 1e-12 {
        let dx = px - ax;
        let dy = py - ay;
        return dx * dx + dy * dy;
    }
    let t = (((px - ax) * abx + (py - ay) * aby) / len2).clamp(0.0, 1.0);
    let qx = ax + abx * t;
    let qy = ay + aby * t;
    let dx = px - qx;
    let dy = py - qy;
    dx * dx + dy * dy
}

// ---- PortraitSliders & Non-Destructive "Portrait · …" Layer Sync -----------------

/// Canonical layer name prefix used by the Portrait tab (`PortraitAdjustments.swift`).
pub const PORTRAIT_LAYER_PREFIX: &str = "Portrait";

/// Returns the canonical `"Portrait · …"` layer name for a [`FacePart`].
pub const fn portrait_layer_name(part: FacePart) -> &'static str {
    match part {
        FacePart::Skin => "Portrait · Skin",
        FacePart::Eyes => "Portrait · Eyes",
        FacePart::Irises => "Portrait · Irises",
        FacePart::Teeth => "Portrait · Teeth",
        FacePart::Lips => "Portrait · Lips",
    }
}

/// True when `layer` was created by the Portrait tab (named `"Portrait…"` with a
/// single `MaskShape::Face(_)` component), matching Swift `EditRecipe.Layer.isPortrait`.
pub fn is_portrait_layer(layer: &MaskLayer) -> bool {
    layer.name.starts_with(PORTRAIT_LAYER_PREFIX)
        && layer.mask.components.len() == 1
        && matches!(layer.mask.components[0].shape, MaskShape::Face(_))
}

/// High-level portrait retouching sliders that non-destructively read from and
/// synchronize named `"Portrait · …"` [`MaskLayer`]s inside an [`EditRecipe`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortraitSliders {
    /// Skin smoothing (`0..=100` -> `Skin` layer `smoothing.amount`).
    pub skin_smoothing: f64,
    /// Skin texture preservation (`0..=100`, default `50.0` -> `Skin` layer `smoothing.texture`).
    pub skin_texture: f64,
    /// Skin evenness (`0..=100` -> `Skin` layer `color_editor.skin_tone` uniformity 1.0 / 0.6 / 0.4).
    pub skin_evenness: f64,
    /// Shine / blemish highlight reduction (`0..=100` -> `Skin` layer `high_dynamic_range.highlights`).
    pub shine: f64,
    /// Face relighting (`-100..=100` -> `Skin` layer `exposure.exposure = face_light / 100`).
    pub face_light: f64,
    /// Eye brightening (`0..=100` -> `Eyes` layer `exposure.exposure = eye_brightness / 100`).
    pub eye_brightness: f64,
    /// Eye sclera whitening (`0..=100` -> `Eyes` layer saturation `-0.6x`, brightness `+0.3x`).
    pub eye_whitening: f64,
    /// Iris clarity & sparkle (`0..=100` -> `Irises` layer `clarity +0.5x`, `saturation +0.4x`).
    pub eye_clarity: f64,
    /// Teeth whitening (`0..=100` -> `Teeth` layer `exposure.saturation = -0.6x`).
    pub teeth_whitening: f64,
    /// Teeth brightening (`0..=100` -> `Teeth` layer `exposure.brightness = +0.25x`).
    pub teeth_brightening: f64,
    /// Lip saturation (`-100..=100` -> `Lips` layer `exposure.saturation`).
    pub lip_saturation: f64,
}

impl Default for PortraitSliders {
    fn default() -> Self {
        Self {
            skin_smoothing: 0.0,
            skin_texture: 50.0,
            skin_evenness: 0.0,
            shine: 0.0,
            face_light: 0.0,
            eye_brightness: 0.0,
            eye_whitening: 0.0,
            eye_clarity: 0.0,
            teeth_whitening: 0.0,
            teeth_brightening: 0.0,
            lip_saturation: 0.0,
        }
    }
}

impl PortraitSliders {
    /// Reads current portrait slider values from existing `"Portrait · …"` layers
    /// in `recipe` matching `face`.
    pub fn read_from_recipe(recipe: &EditRecipe, face: Option<i32>) -> Self {
        let mut s = Self::default();
        let Some(layers) = recipe.mask_layers.as_deref() else {
            return s;
        };

        for layer in layers {
            if !is_portrait_layer(layer) {
                continue;
            }
            let MaskShape::Face(region) = layer.mask.components[0].shape else {
                continue;
            };
            if region.face != face {
                continue;
            }
            let a = &layer.adjustments;
            match region.part {
                FacePart::Skin => {
                    if let Some(sm) = a.smoothing {
                        s.skin_smoothing = sm.amount;
                        s.skin_texture = sm.texture;
                    }
                    if let Some(st) = a.color_editor.as_ref().and_then(|ce| ce.skin_tone.as_ref()) {
                        s.skin_evenness = st.uniformity_hue;
                    }
                    if let Some(hdr) = a.high_dynamic_range {
                        s.shine = hdr.highlights / 0.6;
                    }
                    if let Some(exp) = a.exposure {
                        s.face_light = exp.exposure * 100.0;
                    }
                }
                FacePart::Eyes => {
                    if let Some(exp) = a.exposure {
                        s.eye_brightness = exp.exposure * 100.0;
                        s.eye_whitening = (-exp.saturation / 0.6).max(0.0);
                    }
                }
                FacePart::Irises => {
                    if let Some(cl) = a.clarity {
                        s.eye_clarity = cl.amount / 0.5;
                    }
                }
                FacePart::Teeth => {
                    if let Some(exp) = a.exposure {
                        s.teeth_whitening = (-exp.saturation / 0.6).max(0.0);
                        s.teeth_brightening = (exp.brightness / 0.25).max(0.0);
                    }
                }
                FacePart::Lips => {
                    if let Some(exp) = a.exposure {
                        s.lip_saturation = exp.saturation;
                    }
                }
            }
        }
        s
    }

    /// Builds the per-part [`EditRecipe`] adjustments for one [`FacePart`].
    pub fn adjustments_for(&self, part: FacePart) -> EditRecipe {
        let mut a = EditRecipe::default();
        match part {
            FacePart::Skin => {
                if self.skin_smoothing > 1e-6 {
                    a.smoothing = Some(Smoothing {
                        amount: self.skin_smoothing.clamp(0.0, 100.0),
                        texture: self.skin_texture.clamp(0.0, 100.0),
                    });
                }
                if self.skin_evenness > 1e-6 {
                    let ev = self.skin_evenness.clamp(0.0, 100.0);
                    let tone = SkinTone {
                        uniformity_hue: ev,
                        uniformity_saturation: ev * 0.6,
                        uniformity_lightness: ev * 0.4,
                        ..Default::default()
                    };
                    a.color_editor = Some(ColorEditor { skin_tone: Some(tone), ..Default::default() });
                }
                if self.shine > 1e-6 {
                    a.high_dynamic_range = Some(HighDynamicRange {
                        highlights: (self.shine.clamp(0.0, 100.0)) * 0.6,
                        ..Default::default()
                    });
                }
                if self.face_light.abs() > 1e-6 {
                    a.exposure = Some(Exposure {
                        exposure: self.face_light.clamp(-100.0, 100.0) / 100.0,
                        ..Default::default()
                    });
                }
            }
            FacePart::Eyes => {
                let b = self.eye_brightness.clamp(0.0, 100.0);
                let w = self.eye_whitening.clamp(0.0, 100.0);
                if b > 1e-6 || w > 1e-6 {
                    a.exposure = Some(Exposure {
                        exposure: b / 100.0,
                        contrast: 0.0,
                        brightness: w * 0.3,
                        saturation: -w * 0.6,
                    });
                }
            }
            FacePart::Irises => {
                let c = self.eye_clarity.clamp(0.0, 100.0);
                if c > 1e-6 {
                    a.clarity = Some(Clarity { amount: c * 0.5, ..Default::default() });
                    a.exposure = Some(Exposure { saturation: c * 0.4, ..Default::default() });
                }
            }
            FacePart::Teeth => {
                let w = self.teeth_whitening.clamp(0.0, 100.0);
                let b = self.teeth_brightening.clamp(0.0, 100.0);
                if w > 1e-6 || b > 1e-6 {
                    a.exposure = Some(Exposure {
                        exposure: 0.0,
                        contrast: 0.0,
                        brightness: b * 0.25,
                        saturation: -w * 0.6,
                    });
                }
            }
            FacePart::Lips => {
                let sat = self.lip_saturation.clamp(-100.0, 100.0);
                if sat.abs() > 1e-6 {
                    a.exposure = Some(Exposure { saturation: sat, ..Default::default() });
                }
            }
        }
        a.layer_adjustments()
    }

    /// True if `part` currently has no active adjustments (note: `skin_texture` alone is neutral).
    pub fn is_part_neutral(&self, part: FacePart) -> bool {
        let adj = self.adjustments_for(part);
        adj.is_identity() && adj.smoothing.is_none()
    }

    /// Non-destructively synchronizes `"Portrait · …"` layers in `recipe.mask_layers`
    /// for `face`. Existing non-portrait layers (and portrait layers for other faces)
    /// are preserved untouched; neutral parts are removed cleanly.
    pub fn sync_into_recipe(&self, recipe: &mut EditRecipe, face: Option<i32>) {
        let parts = [
            FacePart::Skin,
            FacePart::Eyes,
            FacePart::Irises,
            FacePart::Teeth,
            FacePart::Lips,
        ];
        let mut layers = recipe.mask_layers.take().unwrap_or_default();

        for part in parts {
            let target_region = FaceRegion { part, face };
            let existing_idx = layers.iter().position(|l| {
                is_portrait_layer(l)
                    && matches!(l.mask.components[0].shape, MaskShape::Face(r) if r == target_region)
            });

            if self.is_part_neutral(part) {
                if let Some(idx) = existing_idx {
                    layers.remove(idx);
                }
            } else {
                let adj = self.adjustments_for(part);
                if let Some(idx) = existing_idx {
                    *layers[idx].adjustments = adj;
                    layers[idx].is_enabled = true;
                } else {
                    let mask = SwiftMask {
                        components: vec![MaskComponent::new(MaskShape::Face(target_region))],
                        feather: 0.0,
                    };
                    layers.push(MaskLayer::new(portrait_layer_name(part), mask, adj));
                }
            }
        }

        recipe.mask_layers = if layers.is_empty() { None } else { Some(layers) };
    }
}
