//! Stage 1 Optics & Geometry: `GeometryMath`, `Homography`, `KeystoneSolver`,
//! classical Scharr/MSAC `AutoStraighten`, DNG `WarpRectilinear`/`FixVignetteRadial`
//! + manual lens distortion/CA/vignetting, and inverse `stable_roi` grid solver.

use bytemuck::{Pod, Zeroable};
use mirume_gpu::wgpu;
use mirume_raw::{DngFixVignetteRadial, DngWarpPlane, DngWarpRectilinear};
use rayon::prelude::*;

use crate::params::LUMA;
use crate::recipe::{Geometry, Keystone, LensCorrection, NormalizedPoint, NormalizedRect};

pub(crate) const OPTICS_WGSL: &str = include_str!("shaders/optics.wgsl");

/// Largest radial scale difference between red/blue and green at ±100 (`0.2%`).
pub const CHROMATIC_ABERRATION_REACH: f64 = 0.002;
/// Largest radial distortion coefficient at ±100 (`r * (1 - k * r^2)`).
pub const DISTORTION_REACH: f64 = 0.15;
/// Corner brightening at +100, in EV stops.
pub const FALLOFF_REACH: f64 = 1.0;
/// Keystone corner pull fraction at full ±100 strength.
pub const KEYSTONE_REACH: f64 = 0.2;

/// Optional embedded DNG lens correction opcodes (`WarpRectilinear` & `FixVignetteRadial`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DngOptics {
    pub warp: Option<DngWarpRectilinear>,
    pub vignette: Option<DngFixVignetteRadial>,
}

impl DngOptics {
    pub fn is_empty(&self) -> bool {
        self.warp.is_none() && self.vignette.is_none()
    }
}

/// Extended keystone parameters supporting full perspective + rotate/scale/offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeystoneTransform {
    /// `-100..=100`
    pub vertical: f64,
    /// `-100..=100`
    pub horizontal: f64,
    /// Additional rotation in degrees, `-45..=45`.
    pub rotate: f64,
    /// Aspect preservation `0..=100` (default `100`).
    pub aspect: f64,
    /// Scale multiplier (`0.5..=2.0`, default `1.0`).
    pub scale: f64,
    /// Horizontal offset in normalised frame units (`-0.5..=0.5`, default `0.0`).
    pub offset_x: f64,
    /// Vertical offset in normalised frame units (`-0.5..=0.5`, default `0.0`).
    pub offset_y: f64,
}

impl Default for KeystoneTransform {
    fn default() -> Self {
        Self {
            vertical: 0.0,
            horizontal: 0.0,
            rotate: 0.0,
            aspect: 100.0,
            scale: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
        }
    }
}

impl From<Keystone> for KeystoneTransform {
    fn from(k: Keystone) -> Self {
        Self { vertical: k.vertical, horizontal: k.horizontal, aspect: k.aspect, ..Default::default() }
    }
}

impl KeystoneTransform {
    pub fn is_identity(&self) -> bool {
        self.vertical.abs() < 1e-9
            && self.horizontal.abs() < 1e-9
            && self.rotate.abs() < 1e-9
            && (self.scale - 1.0).abs() < 1e-9
            && self.offset_x.abs() < 1e-9
            && self.offset_y.abs() < 1e-9
    }
}

/// A 3×3 projective map in homogeneous coordinates (row-major).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Homography {
    m: [f64; 9],
}

impl Default for Homography {
    fn default() -> Self {
        Self::identity()
    }
}

impl Homography {
    pub const fn identity() -> Self {
        Self { m: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0] }
    }

    pub const fn from_rows(rows: [f64; 9]) -> Self {
        Self { m: rows }
    }

    pub const fn rows(&self) -> [f64; 9] {
        self.m
    }

    /// `self` applied after `other`: `(self ∘ other)`.
    pub fn concat(&self, other: &Self) -> Self {
        let mut out = [0.0f64; 9];
        for i in 0..3 {
            for j in 0..3 {
                out[i * 3 + j] = self.m[i * 3] * other.m[j]
                    + self.m[i * 3 + 1] * other.m[3 + j]
                    + self.m[i * 3 + 2] * other.m[6 + j];
            }
        }
        Self { m: out }
    }

    /// Heckbert's square-to-quad homography mapping `(0,0), (1,0), (1,1), (0,1)` to `quad`.
    pub fn unit_square_to_quad(quad: [(f64, f64); 4]) -> Self {
        let (x0, y0) = quad[0];
        let (x1, y1) = quad[1];
        let (x2, y2) = quad[2];
        let (x3, y3) = quad[3];
        let dx1 = x1 - x2;
        let dx2 = x3 - x2;
        let dx3 = x0 - x1 + x2 - x3;
        let dy1 = y1 - y2;
        let dy2 = y3 - y2;
        let dy3 = y0 - y1 + y2 - y3;
        if dx3.abs() < 1e-12 && dy3.abs() < 1e-12 {
            Self { m: [x1 - x0, x2 - x1, x0, y1 - y0, y2 - y1, y0, 0.0, 0.0, 1.0] }
        } else {
            let det = dx1 * dy2 - dx2 * dy1;
            if det.abs() < 1e-18 {
                return Self::identity();
            }
            let g = (dx3 * dy2 - dx2 * dy3) / det;
            let h = (dx1 * dy3 - dx3 * dy1) / det;
            Self {
                m: [
                    x1 - x0 + g * x1,
                    x3 - x0 + h * x3,
                    x0,
                    y1 - y0 + g * y1,
                    y3 - y0 + h * y3,
                    y0,
                    g,
                    h,
                    1.0,
                ],
            }
        }
    }

    pub fn inverse(&self) -> Self {
        let [a, b, c, d, e, f, g, h, i] = self.m;
        let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
        if det.abs() <= 1e-18 {
            return *self;
        }
        Self {
            m: [
                (e * i - f * h) / det,
                (c * h - b * i) / det,
                (b * f - c * e) / det,
                (f * g - d * i) / det,
                (a * i - c * g) / det,
                (c * d - a * f) / det,
                (d * h - e * g) / det,
                (b * g - a * h) / det,
                (a * e - b * d) / det,
            ],
        }
    }

    #[inline]
    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        let w = self.m[6] * x + self.m[7] * y + self.m[8];
        if w.abs() <= 1e-18 {
            return (x, y);
        }
        ((self.m[0] * x + self.m[1] * y + self.m[2]) / w, (self.m[3] * x + self.m[4] * y + self.m[5]) / w)
    }
}

/// Geometry, EXIF orientation, keystone, straighten, and crop math matching Swift `GeometryMath`.
pub struct GeometryMath;

impl GeometryMath {
    /// Dimensions after applying EXIF orientation (`1..=8`).
    #[inline]
    pub const fn exif_oriented_size(width: u32, height: u32, orientation: u16) -> (u32, u32) {
        if matches!(orientation, 5..=8) { (height, width) } else { (width, height) }
    }

    /// Maps oriented display UV `[0, 1]^2` -> raw sensor UV `[0, 1]^2` (matches `view.wgsl` `orient_uv`).
    #[inline]
    pub fn exif_inverse_uv(u: f64, v: f64, orientation: u16) -> (f64, f64) {
        match orientation {
            2 => (1.0 - u, v),
            3 => (1.0 - u, 1.0 - v),
            4 => (u, 1.0 - v),
            5 => (v, u),
            6 => (v, 1.0 - u),
            7 => (1.0 - v, 1.0 - u),
            8 => (1.0 - v, u),
            _ => (u, v),
        }
    }

    /// Maps raw sensor UV `[0, 1]^2` -> oriented display UV `[0, 1]^2`.
    #[inline]
    pub fn exif_forward_uv(u: f64, v: f64, orientation: u16) -> (f64, f64) {
        match orientation {
            2 => (1.0 - u, v),
            3 => (1.0 - u, 1.0 - v),
            4 => (u, 1.0 - v),
            5 => (v, u),
            6 => (1.0 - v, u),
            7 => (1.0 - v, 1.0 - u),
            8 => (v, 1.0 - u),
            _ => (u, v),
        }
    }

    #[inline]
    pub fn turned_size(size: (f64, f64), geometry: &Geometry) -> (f64, f64) {
        if geometry.quarter_turns.rem_euclid(2) == 1 { (size.1, size.0) } else { size }
    }

    /// Output pixel dimensions after EXIF orientation, quarter turns, straighten, and crop.
    pub fn output_size_with_exif(
        geometry: Option<&Geometry>,
        source: (u32, u32),
        orientation: u16,
    ) -> (u32, u32) {
        let oriented = Self::exif_oriented_size(source.0, source.1, orientation);
        Self::output_size(geometry, oriented)
    }

    /// Output pixel dimensions from an already EXIF-oriented size.
    pub fn output_size(geometry: Option<&Geometry>, input: (u32, u32)) -> (u32, u32) {
        let Some(g) = geometry else {
            return input;
        };
        if g.is_default() {
            return input;
        }
        let turned = Self::turned_size((f64::from(input.0), f64::from(input.1)), g);
        let crop = Self::effective_crop(g, turned);
        let inward = g.angle.abs() > 1e-9 && crop != NormalizedRect::FULL;
        let (_, _, w, h) = Self::pixel_crop_rect(crop, turned, inward);
        (w.max(1.0).round() as u32, h.max(1.0).round() as u32)
    }

    /// Pixel crop rectangle `[x, y, w, h]` in top-left origin pixel coordinates.
    pub fn pixel_crop_rect(rect: NormalizedRect, size: (f64, f64), inward: bool) -> (f64, f64, f64, f64) {
        let (w, h) = size;
        let x0 = rect.x * w;
        let y0 = rect.y * h;
        let x1 = (rect.x + rect.width) * w;
        let y1 = (rect.y + rect.height) * h;
        if inward && w >= 1.0 && h >= 1.0 {
            let min_x = x0.ceil().clamp(0.0, w - 1.0);
            let min_y = y0.ceil().clamp(0.0, h - 1.0);
            let max_x = x1.floor().clamp(min_x + 1.0, w);
            let max_y = y1.floor().clamp(min_y + 1.0, h);
            (min_x, min_y, max_x - min_x, max_y - min_y)
        } else {
            let min_x = x0.floor().clamp(0.0, (w - 1.0).max(0.0));
            let min_y = y0.floor().clamp(0.0, (h - 1.0).max(0.0));
            let max_x = x1.ceil().clamp(min_x + 1.0, w.max(1.0));
            let max_y = y1.ceil().clamp(min_y + 1.0, h.max(1.0));
            (min_x, min_y, max_x - min_x, max_y - min_y)
        }
    }

    /// Effective crop for `geometry` on an oriented-turned frame of `size`.
    pub fn effective_crop(geometry: &Geometry, size: (f64, f64)) -> NormalizedRect {
        if geometry.angle.abs() <= 1e-9 {
            return geometry.crop.unwrap_or(NormalizedRect::FULL);
        }
        let Some(crop) = geometry.crop else {
            return Self::inscribed_crop_rect(geometry.angle, size);
        };
        if crop == NormalizedRect::FULL {
            return NormalizedRect::FULL;
        }
        Self::constrain_crop(crop, geometry.angle, size)
    }

    /// Largest centred axis-aligned rectangle of the frame's aspect inside the frame rotated by `angle_deg`.
    pub fn inscribed_crop_rect(angle_deg: f64, size: (f64, f64)) -> NormalizedRect {
        let theta = angle_deg.abs().to_radians();
        let (w, h) = size;
        if w <= 0.0 || h <= 0.0 {
            return NormalizedRect::FULL;
        }
        let c = theta.cos();
        let s = theta.sin();
        let scale = (w / (w * c + h * s)).min(h / (w * s + h * c)).min(1.0);
        let inset = (1.0 - scale) * 0.5;
        NormalizedRect::new(inset, inset, scale, scale)
    }

    /// Constrains `crop` so all four corners lie inside the rotated frame.
    pub fn constrain_crop(crop: NormalizedRect, angle_deg: f64, size: (f64, f64)) -> NormalizedRect {
        let cw = crop.width.clamp(1e-6, 1.0);
        let ch = crop.height.clamp(1e-6, 1.0);
        let cx0 = crop.x.clamp(0.0, 1.0 - cw);
        let cy0 = crop.y.clamp(0.0, 1.0 - ch);
        let base = NormalizedRect::new(cx0, cy0, cw, ch);
        let (w, h) = size;
        if angle_deg.abs() <= 1e-9 || w <= 0.0 || h <= 0.0 {
            return base;
        }

        let theta = angle_deg.to_radians();
        let cos_t = theta.cos();
        let sin_t = theta.sin();
        let ac = cos_t.abs();
        let as_ = sin_t.abs();

        let hw = base.width * w * 0.5;
        let hh = base.height * h * 0.5;
        let reach_x = hw * ac + hh * as_;
        let reach_y = hw * as_ + hh * ac;
        let k = 1.0_f64.min((w * 0.5) / reach_x.max(1e-9)).min((h * 0.5) / reach_y.max(1e-9));
        let hw2 = hw * k;
        let hh2 = hh * k;

        let cx = (base.x + base.width * 0.5 - 0.5) * w;
        let cy = (base.y + base.height * 0.5 - 0.5) * h;
        let max_u = (w * 0.5 - (hw2 * ac + hh2 * as_)).max(0.0);
        let max_v = (h * 0.5 - (hw2 * as_ + hh2 * ac)).max(0.0);
        let u = (cx * cos_t + cy * sin_t).clamp(-max_u, max_u);
        let v = (-cx * sin_t + cy * cos_t).clamp(-max_v, max_v);
        let cx2 = u * cos_t - v * sin_t;
        let cy2 = u * sin_t + v * cos_t;

        let nw = (2.0 * hw2 / w).min(1.0);
        let nh = (2.0 * hh2 / h).min(1.0);
        let nx = (0.5 + cx2 / w - nw * 0.5).clamp(0.0, 1.0 - nw);
        let ny = (0.5 + cy2 / h - nh * 0.5).clamp(0.0, 1.0 - nh);
        NormalizedRect::new(nx, ny, nw, nh)
    }

    /// Nearest normalised point inside the frame rotated clockwise by `angle_deg`.
    pub fn clamp_point_to_rotated_frame(p: NormalizedPoint, angle_deg: f64, size: (f64, f64)) -> NormalizedPoint {
        let px = p.x.clamp(0.0, 1.0);
        let py = p.y.clamp(0.0, 1.0);
        let (w, h) = size;
        if angle_deg.abs() <= 1e-9 || w <= 0.0 || h <= 0.0 {
            return NormalizedPoint::new(px, py);
        }
        let theta = angle_deg.to_radians();
        let cos_t = theta.cos();
        let sin_t = theta.sin();
        let cx = (px - 0.5) * w;
        let cy = (py - 0.5) * h;
        let u = (cx * cos_t + cy * sin_t).clamp(-w * 0.5, w * 0.5);
        let v = (-cx * sin_t + cy * cos_t).clamp(-h * 0.5, h * 0.5);
        let cx2 = u * cos_t - v * sin_t;
        let cy2 = u * sin_t + v * cos_t;
        NormalizedPoint::new((0.5 + cx2 / w).clamp(0.0, 1.0), (0.5 + cy2 / h).clamp(0.0, 1.0))
    }

    /// Four corners `(TL, TR, BR, BL)` of the keystone source quad in normalised `[0, 1]^2`.
    pub fn keystone_quad(keystone: &Keystone) -> [(f64, f64); 4] {
        let aspect = keystone.aspect.clamp(0.0, 100.0) / 100.0;
        let kv = (keystone.vertical / 100.0).clamp(-1.0, 1.0).abs() * KEYSTONE_REACH;
        let sv = kv * aspect;
        let mut quad = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        if keystone.vertical > 0.0 {
            quad[0] = (kv * (1.0 - sv), sv);
            quad[1] = (1.0 - kv * (1.0 - sv), sv);
        } else if keystone.vertical < 0.0 {
            quad[3] = (kv * (1.0 - sv), 1.0 - sv);
            quad[2] = (1.0 - kv * (1.0 - sv), 1.0 - sv);
        }

        let kh = (keystone.horizontal / 100.0).clamp(-1.0, 1.0).abs() * KEYSTONE_REACH;
        let sh = kh * aspect;
        let mut inner = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        if keystone.horizontal > 0.0 {
            inner[0] = (sh, kh * (1.0 - sh));
            inner[3] = (sh, 1.0 - kh * (1.0 - sh));
        } else if keystone.horizontal < 0.0 {
            inner[1] = (1.0 - sh, kh * (1.0 - sh));
            inner[2] = (1.0 - sh, 1.0 - kh * (1.0 - sh));
        }

        if keystone.horizontal.abs() < 1e-12 {
            return quad;
        }
        if keystone.vertical.abs() < 1e-12 {
            return inner;
        }
        let to_quad = Homography::unit_square_to_quad(quad);
        [
            to_quad.apply(inner[0].0, inner[0].1),
            to_quad.apply(inner[1].0, inner[1].1),
            to_quad.apply(inner[2].0, inner[2].1),
            to_quad.apply(inner[3].0, inner[3].1),
        ]
    }

    /// Homography mapping corrected frame `[0, 1]^2` -> uncorrected frame `[0, 1]^2`.
    pub fn keystone_unmap_homography(keystone: &Keystone) -> Homography {
        if keystone.is_identity() {
            return Homography::identity();
        }
        Homography::unit_square_to_quad(Self::keystone_quad(keystone))
    }

    /// Extended keystone homography (corrected -> uncorrected) incorporating `rotate`, `scale`, `offset_x`, `offset_y`.
    pub fn keystone_transform_unmap_homography(kt: &KeystoneTransform) -> Homography {
        if kt.is_identity() {
            return Homography::identity();
        }
        let base_k = Keystone { vertical: kt.vertical, horizontal: kt.horizontal, aspect: kt.aspect };
        let h_ks = Self::keystone_unmap_homography(&base_k);
        let inv_scale = 1.0 / kt.scale.clamp(0.1, 10.0);
        let theta = (-kt.rotate).to_radians();
        let c = theta.cos();
        let s = theta.sin();
        // Translate (-0.5 - ox, -0.5 - oy) -> scale -> rotate -> translate (+0.5, +0.5)
        let t_in = Homography::from_rows([1.0, 0.0, -0.5 - kt.offset_x, 0.0, 1.0, -0.5 - kt.offset_y, 0.0, 0.0, 1.0]);
        let sr = Homography::from_rows([
            inv_scale * c,
            -inv_scale * s,
            0.0,
            inv_scale * s,
            inv_scale * c,
            0.0,
            0.0,
            0.0,
            1.0,
        ]);
        let t_out = Homography::from_rows([1.0, 0.0, 0.5, 0.0, 1.0, 0.5, 0.0, 0.0, 1.0]);
        let h_aff = t_out.concat(&sr).concat(&t_in);
        h_ks.concat(&h_aff)
    }

    /// Forward keystone: uncorrected oriented point -> corrected point.
    pub fn keystone_map(p: NormalizedPoint, keystone: &Keystone) -> NormalizedPoint {
        if keystone.is_identity() {
            return p;
        }
        let (x, y) = Self::keystone_unmap_homography(keystone).inverse().apply(p.x, p.y);
        NormalizedPoint::new(x, y)
    }

    /// Inverse keystone: corrected point -> uncorrected oriented point.
    pub fn keystone_unmap(p: NormalizedPoint, keystone: &Keystone) -> NormalizedPoint {
        if keystone.is_identity() {
            return p;
        }
        let (x, y) = Self::keystone_unmap_homography(keystone).apply(p.x, p.y);
        NormalizedPoint::new(x, y)
    }

    pub fn orient_geom_point(p: NormalizedPoint, g: &Geometry) -> NormalizedPoint {
        let mut q = p;
        if g.flip_horizontal {
            q.x = 1.0 - q.x;
        }
        if g.flip_vertical {
            q.y = 1.0 - q.y;
        }
        for _ in 0..g.quarter_turns.rem_euclid(4) {
            q = NormalizedPoint::new(1.0 - q.y, q.x);
        }
        q
    }

    pub fn unorient_geom_point(p: NormalizedPoint, g: &Geometry) -> NormalizedPoint {
        let mut q = p;
        for _ in 0..g.quarter_turns.rem_euclid(4) {
            q = NormalizedPoint::new(q.y, 1.0 - q.x);
        }
        if g.flip_vertical {
            q.y = 1.0 - q.y;
        }
        if g.flip_horizontal {
            q.x = 1.0 - q.x;
        }
        q
    }

    /// Maps an oriented-frame normalised point -> cropped output normalised point.
    pub fn output_point(
        p: NormalizedPoint,
        geometry: Option<&Geometry>,
        keystone: Option<&Keystone>,
        oriented_frame: (f64, f64),
    ) -> NormalizedPoint {
        let g = geometry.copied().unwrap_or_default();
        let mut q = Self::orient_geom_point(p, &g);
        if let Some(k) = keystone
            && !k.is_identity()
        {
            q = Self::keystone_map(q, k);
        }
        let size = Self::turned_size(oriented_frame, &g);
        let crop = Self::effective_crop(&g, size);
        let (cx, cy) = (size.0 * 0.5, size.1 * 0.5);
        let px = q.x * size.0 - cx;
        let py = q.y * size.1 - cy;
        let t = g.angle.to_radians();
        let rx = px * t.cos() - py * t.sin() + cx;
        let ry = px * t.sin() + py * t.cos() + cy;
        NormalizedPoint::new(
            (rx / size.0.max(1.0) - crop.x) / crop.width.max(1e-9),
            (ry / size.1.max(1.0) - crop.y) / crop.height.max(1e-9),
        )
    }

    /// Maps a cropped output normalised point -> oriented-frame normalised point.
    pub fn source_point(
        p: NormalizedPoint,
        geometry: Option<&Geometry>,
        keystone: Option<&Keystone>,
        oriented_frame: (f64, f64),
    ) -> NormalizedPoint {
        let g = geometry.copied().unwrap_or_default();
        let size = Self::turned_size(oriented_frame, &g);
        let crop = Self::effective_crop(&g, size);
        let rx = (p.x * crop.width + crop.x) * size.0;
        let ry = (p.y * crop.height + crop.y) * size.1;
        let (cx, cy) = (size.0 * 0.5, size.1 * 0.5);
        let t = (-g.angle).to_radians();
        let dx = rx - cx;
        let dy = ry - cy;
        let mut q = NormalizedPoint::new(
            (dx * t.cos() - dy * t.sin() + cx) / size.0.max(1.0),
            (dx * t.sin() + dy * t.cos() + cy) / size.1.max(1.0),
        );
        if let Some(k) = keystone
            && !k.is_identity()
        {
            q = Self::keystone_unmap(q, k);
        }
        Self::unorient_geom_point(q, &g)
    }

    /// Full chain: raw sensor UV -> oriented UV -> cropped output UV.
    pub fn source_to_output(
        p: NormalizedPoint,
        orientation: u16,
        geometry: Option<&Geometry>,
        keystone: Option<&Keystone>,
        source_size: (f64, f64),
    ) -> NormalizedPoint {
        let (ou, ov) = Self::exif_forward_uv(p.x, p.y, orientation);
        let oriented_size = if matches!(orientation, 5..=8) {
            (source_size.1, source_size.0)
        } else {
            source_size
        };
        Self::output_point(NormalizedPoint::new(ou, ov), geometry, keystone, oriented_size)
    }

    /// Full inverse chain: cropped output UV -> oriented UV -> raw sensor UV.
    pub fn output_to_source(
        p: NormalizedPoint,
        orientation: u16,
        geometry: Option<&Geometry>,
        keystone: Option<&Keystone>,
        source_size: (f64, f64),
    ) -> NormalizedPoint {
        let oriented_size = if matches!(orientation, 5..=8) {
            (source_size.1, source_size.0)
        } else {
            source_size
        };
        let o = Self::source_point(p, geometry, keystone, oriented_size);
        let (su, sv) = Self::exif_inverse_uv(o.x, o.y, orientation);
        NormalizedPoint::new(su, sv)
    }

    /// Transforms a normalised rect from raw source space to output space (axis-aligned bounding box).
    pub fn source_rect_to_output(
        rect: NormalizedRect,
        orientation: u16,
        geometry: Option<&Geometry>,
        keystone: Option<&Keystone>,
        source_size: (f64, f64),
    ) -> NormalizedRect {
        let corners = [
            NormalizedPoint::new(rect.x, rect.y),
            NormalizedPoint::new(rect.x + rect.width, rect.y),
            NormalizedPoint::new(rect.x + rect.width, rect.y + rect.height),
            NormalizedPoint::new(rect.x, rect.y + rect.height),
        ];
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for c in corners {
            let p = Self::source_to_output(c, orientation, geometry, keystone, source_size);
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
        NormalizedRect::new(min_x, min_y, (max_x - min_x).max(0.0), (max_y - min_y).max(0.0))
    }

    /// Transforms a normalised rect from output space back to raw source space.
    pub fn output_rect_to_source(
        rect: NormalizedRect,
        orientation: u16,
        geometry: Option<&Geometry>,
        keystone: Option<&Keystone>,
        source_size: (f64, f64),
    ) -> NormalizedRect {
        let corners = [
            NormalizedPoint::new(rect.x, rect.y),
            NormalizedPoint::new(rect.x + rect.width, rect.y),
            NormalizedPoint::new(rect.x + rect.width, rect.y + rect.height),
            NormalizedPoint::new(rect.x, rect.y + rect.height),
        ];
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for c in corners {
            let p = Self::output_to_source(c, orientation, geometry, keystone, source_size);
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
        NormalizedRect::new(min_x, min_y, (max_x - min_x).max(0.0), (max_y - min_y).max(0.0))
    }

    /// Snaps `rect` `[x, y, w, h]` outward to `grid` pixels and clamps to `extent` `[ex, ey, ew, eh]`.
    pub fn stable_roi(rect: [f64; 4], extent: [f64; 4], grid: f64) -> [f64; 4] {
        let g = grid.max(1.0);
        let min_x = ((rect[0] / g).floor() * g).max(extent[0]);
        let min_y = ((rect[1] / g).floor() * g).max(extent[1]);
        let max_x = (((rect[0] + rect[2]) / g).ceil() * g).min(extent[0] + extent[2]);
        let max_y = (((rect[1] + rect[3]) / g).ceil() * g).min(extent[1] + extent[3]);
        [min_x, min_y, (max_x - min_x).max(0.0), (max_y - min_y).max(0.0)]
    }
}

/// A guide line in normalised oriented frame coordinates (`[0, 1]^2`, origin top-left).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GuideLine {
    pub start: NormalizedPoint,
    pub end: NormalizedPoint,
}

impl GuideLine {
    pub const fn new(start: NormalizedPoint, end: NormalizedPoint) -> Self {
        Self { start, end }
    }
}

/// Solution returned by [`KeystoneSolver::solve`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeystoneSolution {
    pub keystone: Keystone,
    pub angle: f64,
}

/// Guide-line perspective solver + 256-sample inscribed crop / stable ROI solver.
pub struct KeystoneSolver;

impl KeystoneSolver {
    /// Solves keystone vertical/horizontal and straighten angle from user guide lines
    /// (exact port of Swift `KeystoneSolver.swift`).
    pub fn solve(lines: &[GuideLine], frame: (f64, f64), aspect: f64) -> Option<KeystoneSolution> {
        let usable: Vec<GuideLine> = lines.iter().copied().filter(|l| Self::line_length(*l, frame) > 4.0).collect();
        if usable.is_empty() {
            return None;
        }
        let verticals: Vec<GuideLine> = usable.iter().copied().filter(|l| Self::is_vertical(*l, frame)).collect();
        let horizontals: Vec<GuideLine> = usable.iter().copied().filter(|l| !Self::is_vertical(*l, frame)).collect();

        let mut keystone = Keystone { vertical: 0.0, horizontal: 0.0, aspect };
        let rounds = if verticals.len() >= 2 && horizontals.len() >= 2 { 4 } else { 1 };
        for _ in 0..rounds {
            if verticals.len() >= 2 {
                let cur = keystone;
                keystone.vertical = Self::search(|v| {
                    let mut k = cur;
                    k.vertical = v;
                    Self::spread(&verticals, k, frame, true)
                });
            }
            if horizontals.len() >= 2 {
                let cur = keystone;
                keystone.horizontal = Self::search(|h| {
                    let mut k = cur;
                    k.horizontal = h;
                    Self::spread(&horizontals, k, frame, false)
                });
            }
        }

        let guides = if verticals.is_empty() { &horizontals } else { &verticals };
        let is_v = !verticals.is_empty();
        let mean: f64 = guides.iter().map(|g| Self::pixel_lean(*g, keystone, frame, is_v)).sum::<f64>()
            / guides.len() as f64;
        let angle = (-mean.to_degrees()).clamp(-45.0, 45.0);
        Some(KeystoneSolution { keystone, angle: (angle * 100.0).round() / 100.0 })
    }

    /// 256-sample boundary solver finding the largest centred axis-aligned rectangle
    /// (preserving the frame aspect ratio) that maps strictly inside valid source bounds `[0, 1]^2`
    /// under `keystone` + straighten `angle_deg`.
    pub fn inscribed_crop_rect(keystone: &Keystone, angle_deg: f64, frame: (f64, f64)) -> NormalizedRect {
        if keystone.is_identity() && angle_deg.abs() <= 1e-9 {
            return NormalizedRect::FULL;
        }
        let (w, h) = (frame.0.max(1.0), frame.1.max(1.0));
        let h_inv = GeometryMath::keystone_unmap_homography(keystone);
        let theta = (-angle_deg).to_radians();
        let cos_t = theta.cos();
        let sin_t = theta.sin();

        let is_valid_scale = |scale: f64| -> bool {
            let half = scale * 0.5;
            let x0 = 0.5 - half;
            let x1 = 0.5 + half;
            let y0 = 0.5 - half;
            let y1 = 0.5 + half;
            // Sample 256 points evenly around the 4 boundary edges (64 per edge).
            let per_edge = 64usize;
            for side in 0..4 {
                for i in 0..per_edge {
                    let t = i as f64 / per_edge as f64;
                    let (ux, uy) = match side {
                        0 => (x0 + (x1 - x0) * t, y0),
                        1 => (x1, y0 + (y1 - y0) * t),
                        2 => (x1 - (x1 - x0) * t, y1),
                        _ => (x0, y1 - (y1 - y0) * t),
                    };
                    let dx = (ux - 0.5) * w;
                    let dy = (uy - 0.5) * h;
                    let rx = (dx * cos_t - dy * sin_t) / w + 0.5;
                    let ry = (dx * sin_t + dy * cos_t) / h + 0.5;
                    if !(0.0..=1.0).contains(&rx) || !(0.0..=1.0).contains(&ry) {
                        return false;
                    }
                    let (sx, sy) = h_inv.apply(rx, ry);
                    if !(0.0..=1.0).contains(&sx) || !(0.0..=1.0).contains(&sy) {
                        return false;
                    }
                }
            }
            true
        };

        let mut lo = 0.01_f64;
        let mut hi = 1.0_f64;
        for _ in 0..32 {
            let mid = 0.5 * (lo + hi);
            if is_valid_scale(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let inset = (1.0 - lo) * 0.5;
        NormalizedRect::new(inset, inset, lo, lo)
    }

    /// 256-sample inverse boundary ROI solver mapping a destination pixel rect `[x, y, w, h]`
    /// back to a `grid`-aligned source ROI clamped inside `[0, 0, frame.0, frame.1]`.
    pub fn stable_roi(
        dest_rect: [f64; 4],
        geometry: Option<&Geometry>,
        keystone: Option<&Keystone>,
        frame: (f64, f64),
        grid: f64,
    ) -> [f64; 4] {
        let (fw, fh) = (frame.0.max(1.0), frame.1.max(1.0));
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        let per_edge = 64usize;
        for side in 0..4 {
            for i in 0..per_edge {
                let t = i as f64 / per_edge as f64;
                let (px, py) = match side {
                    0 => (dest_rect[0] + dest_rect[2] * t, dest_rect[1]),
                    1 => (dest_rect[0] + dest_rect[2], dest_rect[1] + dest_rect[3] * t),
                    2 => (dest_rect[0] + dest_rect[2] * (1.0 - t), dest_rect[1] + dest_rect[3]),
                    _ => (dest_rect[0], dest_rect[1] + dest_rect[3] * (1.0 - t)),
                };
                let sp = GeometryMath::source_point(NormalizedPoint::new(px / fw, py / fh), geometry, keystone, frame);
                let sx = sp.x * fw;
                let sy = sp.y * fh;
                min_x = min_x.min(sx);
                min_y = min_y.min(sy);
                max_x = max_x.max(sx);
                max_y = max_y.max(sy);
            }
        }
        let raw = [min_x - 2.0, min_y - 2.0, (max_x - min_x) + 4.0, (max_y - min_y) + 4.0];
        GeometryMath::stable_roi(raw, [0.0, 0.0, fw, fh], grid)
    }

    fn delta(line: GuideLine, frame: (f64, f64)) -> (f64, f64) {
        ((line.end.x - line.start.x) * frame.0, (line.end.y - line.start.y) * frame.1)
    }

    fn line_length(line: GuideLine, frame: (f64, f64)) -> f64 {
        let (dx, dy) = Self::delta(line, frame);
        dx.hypot(dy)
    }

    fn is_vertical(line: GuideLine, frame: (f64, f64)) -> bool {
        let (dx, dy) = Self::delta(line, frame);
        dy.abs() >= dx.abs()
    }

    fn lean(dx: f64, dy: f64, vertical: bool) -> f64 {
        if vertical {
            let (dx, dy) = if dy < 0.0 { (-dx, -dy) } else { (dx, dy) };
            dx.atan2(dy)
        } else {
            let (dx, dy) = if dx < 0.0 { (-dx, -dy) } else { (dx, dy) };
            dy.atan2(dx)
        }
    }

    fn pixel_lean(line: GuideLine, keystone: Keystone, frame: (f64, f64), vertical: bool) -> f64 {
        let s = GeometryMath::keystone_map(line.start, &keystone);
        let e = GeometryMath::keystone_map(line.end, &keystone);
        Self::lean((e.x - s.x) * frame.0, (e.y - s.y) * frame.1, vertical)
    }

    fn spread(lines: &[GuideLine], keystone: Keystone, frame: (f64, f64), vertical: bool) -> f64 {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for &l in lines {
            let v = Self::pixel_lean(l, keystone, frame, vertical);
            lo = lo.min(v);
            hi = hi.max(v);
        }
        hi - lo
    }

    fn search(cost: impl Fn(f64) -> f64) -> f64 {
        let mut best = 0.0_f64;
        let mut best_cost = cost(0.0);
        let mut step = -100.0;
        while step <= 100.0 {
            let c = cost(step);
            if c < best_cost {
                best = step;
                best_cost = c;
            }
            step += 2.0;
        }
        let mut lo = (best - 2.0).max(-100.0);
        let mut hi = (best + 2.0).min(100.0);
        let ratio = (5.0_f64.sqrt() - 1.0) * 0.5;
        for _ in 0..30 {
            let a = hi - ratio * (hi - lo);
            let b = lo + ratio * (hi - lo);
            if cost(a) < cost(b) {
                hi = b;
            } else {
                lo = a;
            }
        }
        let val = 0.5 * (lo + hi);
        if val.abs() < 0.05 { 0.0 } else { (val * 10.0).round() / 10.0 }
    }
}

/// Classical deterministic CPU Scharr gradient + Hough/MSAC horizon / vertical line
/// straighten angle estimator. Returns `Some(angle_deg)` clamped to `-15.0..=15.0`
/// (clockwise-positive `Geometry.angle` convention that levels the image), or `None`
/// on flat/textureless frames.
pub fn estimate_auto_straighten(rgba_f32: &[[f32; 4]], width: u32, height: u32) -> Option<f64> {
    if width < 16 || height < 16 || rgba_f32.len() < (width as usize * height as usize) {
        return None;
    }

    // Downsample to <= 384 px long edge in linear light FIRST, then apply the
    // display-sRGB gamma transform once per analysis cell (avoiding millions of
    // redundant full-resolution `powf` calls on 24–100 MP images).
    let long = width.max(height);
    let step = long.div_ceil(384).max(1);
    let gw = (width / step).max(8) as usize;
    let gh = (height / step).max(8) as usize;
    let width_us = width as usize;
    let height_us = height as usize;
    let step_us = step as usize;
    let mut luma = vec![0.0f32; gw * gh];
    luma.par_chunks_mut(gw).enumerate().for_each(|(y, luma_row)| {
        let sy0 = (y * step_us).min(height_us - 1);
        let sy1 = ((y + 1) * step_us).min(height_us);
        for (x, cell) in luma_row.iter_mut().enumerate() {
            let sx0 = (x * step_us).min(width_us - 1);
            let sx1 = ((x + 1) * step_us).min(width_us);
            let mut sum_lin = 0.0f32;
            let mut cnt = 0.0f32;
            for sy in sy0..sy1 {
                let row_off = sy * width_us;
                for sx in sx0..sx1 {
                    let p = rgba_f32[row_off + sx];
                    sum_lin += (p[0] * LUMA[0] + p[1] * LUMA[1] + p[2] * LUMA[2]).max(0.0);
                    cnt += 1.0;
                }
            }
            let lin = sum_lin / cnt.max(1.0);
            *cell = if lin <= 0.0031308 {
                lin * 12.92
            } else {
                1.055 * lin.powf(1.0 / 2.4) - 0.055
            };
        }
    });

    // 3x3 Scharr gradients -> collect strong edgelets within ±16° of horizontal or vertical.
    struct Edgelet {
        tilt_deg: f64,
        weight: f64,
    }
    let mut edges = Vec::new();
    let mut total_weight = 0.0_f64;

    for y in 1..(gh - 1) {
        for x in 1..(gw - 1) {
            let tl = f64::from(luma[(y - 1) * gw + (x - 1)]);
            let tc = f64::from(luma[(y - 1) * gw + x]);
            let tr = f64::from(luma[(y - 1) * gw + (x + 1)]);
            let ml = f64::from(luma[y * gw + (x - 1)]);
            let mr = f64::from(luma[y * gw + (x + 1)]);
            let bl = f64::from(luma[(y + 1) * gw + (x - 1)]);
            let bc = f64::from(luma[(y + 1) * gw + x]);
            let br = f64::from(luma[(y + 1) * gw + (x + 1)]);

            let gx = (-3.0 * tl + 3.0 * tr - 10.0 * ml + 10.0 * mr - 3.0 * bl + 3.0 * br) / 32.0;
            let gy = (-3.0 * tl - 10.0 * tc - 3.0 * tr + 3.0 * bl + 10.0 * bc + 3.0 * br) / 32.0;
            let mag = gx.hypot(gy);
            if mag < 0.025 {
                continue;
            }
            // Gradient points perpendicular to edge; edge tangent direction is (-gy, gx).
            // For a horizontal edge sloping down-right by +alpha: gradient is (-sin a, cos a),
            // so atan2(-gx, gy) = alpha (in (-90°, 90°]).
            let mut tangent_deg = (-gx).atan2(gy).to_degrees();
            // Wrap to (-90, 90].
            if tangent_deg <= -90.0 {
                tangent_deg += 180.0;
            } else if tangent_deg > 90.0 {
                tangent_deg -= 180.0;
            }

            // Fold near-horizontal (|a| <= 16°) and near-vertical (|a ± 90°| <= 16°).
            let tilt = if tangent_deg.abs() <= 16.0 {
                Some(tangent_deg)
            } else if (90.0 - tangent_deg.abs()) <= 16.0 {
                Some(if tangent_deg > 0.0 { tangent_deg - 90.0 } else { tangent_deg + 90.0 })
            } else {
                None
            };

            if let Some(t) = tilt {
                let w = mag * mag;
                edges.push(Edgelet { tilt_deg: t, weight: w });
                total_weight += w;
            }
        }
    }

    // Textureless / flat frame check.
    let min_edges = ((gw * gh) as f64 * 0.002).max(16.0) as usize;
    if edges.len() < min_edges || total_weight < 0.02 {
        return None;
    }

    // Coarse Hough orientation voting (0.25° bins over [-16°, 16°]).
    const BINS: usize = 129; // -16.0 .. +16.0 in 0.25° steps
    let mut hist = [0.0f64; BINS];
    for e in &edges {
        let idx = (((e.tilt_deg + 16.0) * 4.0).round() as isize).clamp(0, (BINS - 1) as isize) as usize;
        hist[idx] += e.weight;
    }

    // MSAC truncated quadratic loss across candidate angles around histogram modes.
    let tau = 1.5_f64; // 1.5° inlier threshold
    let tau2 = tau * tau;
    let mut best_angle = 0.0_f64;
    let mut best_loss = f64::INFINITY;

    for (b, &h_val) in hist.iter().enumerate() {
        if h_val <= 0.0 {
            continue;
        }
        let cand = -16.0 + b as f64 * 0.25;
        let mut loss = 0.0_f64;
        for e in &edges {
            let d = e.tilt_deg - cand;
            loss += e.weight * (d * d).min(tau2);
        }
        if loss < best_loss {
            best_loss = loss;
            best_angle = cand;
        }
    }

    // Refine with weighted mean of MSAC inliers around best_angle.
    let mut w_sum = 0.0_f64;
    let mut a_sum = 0.0_f64;
    for e in &edges {
        if (e.tilt_deg - best_angle).abs() <= tau {
            w_sum += e.weight;
            a_sum += e.weight * e.tilt_deg;
        }
    }
    if w_sum <= 1e-9 || (w_sum / total_weight) < 0.12 {
        return None;
    }
    let dominant_tilt = a_sum / w_sum;
    // Leveling angle is negative of the scene's clockwise tilt (matches KeystoneSolver).
    let straighten = (-dominant_tilt).clamp(-15.0, 15.0);
    Some((straighten * 100.0).round() / 100.0)
}

/// Shared GPU/CPU uniform block for `shaders/optics.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct OpticsUniforms {
    pub lens_dims: [f32; 4],
    pub manual: [f32; 4],
    pub centers: [f32; 4],
    pub vig0: [f32; 4],
    pub vig1: [f32; 4],
    pub warp_rad_r: [f32; 4],
    pub warp_rad_g: [f32; 4],
    pub warp_rad_b: [f32; 4],
    pub warp_tan_rg: [f32; 4],
    pub warp_tan_b: [f32; 4],
    pub geom_dims: [f32; 4],
    pub orient: [f32; 4],
    pub crop: [f32; 4],
    pub rot: [f32; 4],
    pub h0: [f32; 4],
    pub h1: [f32; 4],
    pub h2: [f32; 4],
}

impl OpticsUniforms {
    pub fn for_lens(
        width: u32,
        height: u32,
        lens: Option<&LensCorrection>,
        dng: Option<&DngOptics>,
        vendor_lens_correction: bool,
    ) -> Self {
        let mut u = Self::default();
        u.lens_dims[0] = width as f32;
        u.lens_dims[1] = height as f32;

        let l = lens.copied().unwrap_or_default();
        let manual_warp = l.distortion.abs() > 1e-9 || l.red_cyan.abs() > 1e-9 || l.blue_yellow.abs() > 1e-9;
        u.manual = [
            (l.distortion / 100.0 * DISTORTION_REACH) as f32,
            (1.0 + l.red_cyan / 100.0 * CHROMATIC_ABERRATION_REACH) as f32,
            (1.0 + l.blue_yellow / 100.0 * CHROMATIC_ABERRATION_REACH) as f32,
            (l.light_falloff / 100.0 * FALLOFF_REACH) as f32,
        ];
        u.warp_tan_b[2] = if manual_warp { 1.0 } else { 0.0 };

        u.centers = [0.5, 0.5, 0.5, 0.5];
        u.warp_rad_r = [1.0, 0.0, 0.0, 0.0];
        u.warp_rad_g = [1.0, 0.0, 0.0, 0.0];
        u.warp_rad_b = [1.0, 0.0, 0.0, 0.0];

        if vendor_lens_correction && let Some(dng) = dng {
            if let Some(warp) = &dng.warp
                && !warp.planes.is_empty()
            {
                u.lens_dims[2] = 1.0;
                u.centers[0] = warp.center[0] as f32;
                u.centers[1] = warp.center[1] as f32;
                let pr: &DngWarpPlane = &warp.planes[0];
                let pg: &DngWarpPlane = warp.planes.get(1).unwrap_or(pr);
                let pb: &DngWarpPlane = warp.planes.get(2).unwrap_or(pr);
                u.warp_rad_r = pr.radial.map(|v| v as f32);
                u.warp_rad_g = pg.radial.map(|v| v as f32);
                u.warp_rad_b = pb.radial.map(|v| v as f32);
                u.warp_tan_rg = [
                    pr.tangential[0] as f32,
                    pr.tangential[1] as f32,
                    pg.tangential[0] as f32,
                    pg.tangential[1] as f32,
                ];
                u.warp_tan_b[0] = pb.tangential[0] as f32;
                u.warp_tan_b[1] = pb.tangential[1] as f32;
            }
            if let Some(vig) = &dng.vignette {
                u.lens_dims[3] = 1.0;
                u.centers[2] = vig.center[0] as f32;
                u.centers[3] = vig.center[1] as f32;
                u.vig0 = [vig.coeffs[0] as f32, vig.coeffs[1] as f32, vig.coeffs[2] as f32, vig.coeffs[3] as f32];
                u.vig1 = [vig.coeffs[4] as f32, 0.0, 0.0, 0.0];
            }
        }
        u
    }

    pub fn for_geometry(
        src_w: u32,
        src_h: u32,
        orientation: u16,
        geometry: Option<&Geometry>,
        keystone: Option<&Keystone>,
    ) -> (Self, u32, u32) {
        let g = geometry.copied().unwrap_or_default();
        let oriented = GeometryMath::exif_oriented_size(src_w, src_h, orientation);
        let turned = GeometryMath::turned_size((f64::from(oriented.0), f64::from(oriented.1)), &g);
        let crop = GeometryMath::effective_crop(&g, turned);
        let (out_w, out_h) = GeometryMath::output_size_with_exif(geometry, (src_w, src_h), orientation);

        let theta = (-g.angle).to_radians();
        let has_ks = keystone.is_some_and(|k| !k.is_identity());
        let h_inv = keystone.map_or_else(Homography::identity, GeometryMath::keystone_unmap_homography);
        let r = h_inv.rows();

        let u = Self {
            geom_dims: [src_w as f32, src_h as f32, out_w as f32, out_h as f32],
            orient: [
                f32::from(orientation.clamp(1, 8)),
                g.quarter_turns.rem_euclid(4) as f32,
                if g.flip_horizontal { 1.0 } else { 0.0 },
                if g.flip_vertical { 1.0 } else { 0.0 },
            ],
            crop: [crop.x as f32, crop.y as f32, crop.width as f32, crop.height as f32],
            rot: [theta.cos() as f32, theta.sin() as f32, turned.0 as f32, turned.1 as f32],
            h0: [r[0] as f32, r[1] as f32, r[2] as f32, if has_ks { 1.0 } else { 0.0 }],
            h1: [r[3] as f32, r[4] as f32, r[5] as f32, 0.0],
            h2: [r[6] as f32, r[7] as f32, r[8] as f32, 0.0],
            ..Default::default()
        };
        (u, out_w, out_h)
    }

    pub fn is_lens_active(&self) -> bool {
        self.lens_dims[2] > 0.5
            || self.lens_dims[3] > 0.5
            || self.warp_tan_b[2] > 0.5
            || self.manual[3].abs() > 1e-6
    }

    pub fn is_geometry_active(orientation: u16, geometry: Option<&Geometry>, keystone: Option<&Keystone>) -> bool {
        orientation != 1
            || geometry.is_some_and(|g| !g.is_default())
            || keystone.is_some_and(|k| !k.is_identity())
    }
}

/// Cubic convolution weights (Keys 1981, `a = -0.5`, the "Catmull-Rom" cubic)
/// for the four texels around a point `t` of the way from the second to the third.
#[inline]
fn cubic_weights(t: f32) -> [f32; 4] {
    let t2 = t * t;
    let t3 = t2 * t;
    [
        -0.5 * t3 + t2 - 0.5 * t,
        1.5 * t3 - 2.5 * t2 + 1.0,
        -1.5 * t3 + 2.0 * t2 + 0.5 * t,
        0.5 * t3 - 0.5 * t2,
    ]
}

/// What a warp (lens correction, straighten, keystone) reads at `px`: bicubic
/// over 4×4 texels, kept within the range of the four nearest so an edge gets
/// no over- or undershoot (in scene-linear light a highlight's undershoot
/// would be a black rim). A point on a texel's centre returns that texel
/// untouched, so a plain turn or crop stays exact. Bilinear reading, which
/// this replaces, cost a lens-corrected picture up to 14 % of its edge
/// sharpness at 100 % and a fifth of its fine detail (`tools/quality`,
/// 2026-12-16). Mirrors `sample_rgba_cubic` in `shaders/optics.wgsl`.
#[inline]
pub(crate) fn sample_rgba_cubic_cpu(src: &[[f32; 4]], w: u32, h: u32, px: [f32; 2]) -> [f32; 4] {
    let wf = w as f32;
    let hf = h as f32;
    let cx = px[0].clamp(0.5, (wf - 0.5).max(0.5));
    let cy = px[1].clamp(0.5, (hf - 0.5).max(0.5));
    let fx = cx - 0.5;
    let fy = cy - 0.5;
    let ix = fx.floor() as i32;
    let iy = fy.floor() as i32;
    let tx = fx - fx.floor();
    let ty = fy - fy.floor();
    let max_x = w as i32 - 1;
    let max_y = h as i32 - 1;
    let at = |x: i32, y: i32| -> [f32; 4] { src[y.clamp(0, max_y) as usize * w as usize + x.clamp(0, max_x) as usize] };
    let c00 = at(ix, iy);
    if tx == 0.0 && ty == 0.0 {
        return c00;
    }
    let c10 = at(ix + 1, iy);
    let c01 = at(ix, iy + 1);
    let c11 = at(ix + 1, iy + 1);
    let wx = cubic_weights(tx);
    let wy = cubic_weights(ty);
    let row = |dy: i32| -> [f32; 4] {
        let (c0, c1, c2, c3) = (at(ix - 1, iy + dy), at(ix, iy + dy), at(ix + 1, iy + dy), at(ix + 2, iy + dy));
        std::array::from_fn(|c| c0[c] * wx[0] + c1[c] * wx[1] + c2[c] * wx[2] + c3[c] * wx[3])
    };
    let (r0, r1, r2, r3) = (row(-1), row(0), row(1), row(2));
    std::array::from_fn(|c| {
        let lo = c00[c].min(c10[c]).min(c01[c].min(c11[c]));
        let up = c00[c].max(c10[c]).max(c01[c].max(c11[c]));
        (r0[c] * wy[0] + r1[c] * wy[1] + r2[c] * wy[2] + r3[c] * wy[3]).clamp(lo, up)
    })
}

#[inline]
fn dng_warp_coord_f32(p: [f32; 2], size: [f32; 2], center_norm: [f32; 2], rad: [f32; 4], tan: [f32; 2]) -> [f32; 2] {
    let cx = center_norm[0] * size[0];
    let cy = center_norm[1] * size[1];
    let mx = cx.max(size[0] - cx);
    let my = cy.max(size[1] - cy);
    let m = mx.hypot(my).max(1e-6);
    let dx = (p[0] - cx) / m;
    let dy = (p[1] - cy) / m;
    let r2 = dx * dx + dy * dy;
    let r4 = r2 * r2;
    let r6 = r4 * r2;
    let f = rad[0] + rad[1] * r2 + rad[2] * r4 + rad[3] * r6;
    let dx_r = f * dx;
    let dy_r = f * dy;
    let dx_t = tan[0] * (2.0 * dx * dy) + tan[1] * (r2 + 2.0 * dx * dx);
    let dy_t = tan[1] * (2.0 * dx * dy) + tan[0] * (r2 + 2.0 * dy * dy);
    [cx + m * (dx_r + dx_t), cy + m * (dy_r + dy_t)]
}

#[inline]
fn manual_warp_coord_f32(p: [f32; 2], size: [f32; 2], k: f32, ch_scale: f32) -> [f32; 2] {
    let cx = size[0] * 0.5;
    let cy = size[1] * 0.5;
    let half_diag = cx.hypot(cy).max(1.0);
    let dx = p[0] - cx;
    let dy = p[1] - cy;
    let r2 = (dx * dx + dy * dy) / (half_diag * half_diag);
    let f = (1.0 - k * r2) * ch_scale;
    [cx + dx * f, cy + dy * f]
}

#[inline]
fn dng_vignette_gain_f32(p: [f32; 2], size: [f32; 2], u: &OpticsUniforms) -> f32 {
    if u.lens_dims[3] < 0.5 {
        return 1.0;
    }
    let cx = u.centers[2] * size[0];
    let cy = u.centers[3] * size[1];
    let mx = cx.max(size[0] - cx);
    let my = cy.max(size[1] - cy);
    let m2 = (mx * mx + my * my).max(1e-6);
    let dx = p[0] - cx;
    let dy = p[1] - cy;
    let r2 = (dx * dx + dy * dy) / m2;
    let r4 = r2 * r2;
    let r6 = r4 * r2;
    let r8 = r4 * r4;
    let r10 = r8 * r2;
    (1.0 + u.vig0[0] * r2 + u.vig0[1] * r4 + u.vig0[2] * r6 + u.vig0[3] * r8 + u.vig1[0] * r10).max(0.0)
}

/// CPU lens correction pass (manual distortion/CA/light-falloff + DNG `WarpRectilinear`/`FixVignetteRadial`).
/// Matches `lens_correct` in `shaders/optics.wgsl` identically.
pub fn apply_lens_cpu(
    src: &[[f32; 4]],
    width: u32,
    height: u32,
    lens: Option<&LensCorrection>,
    dng: Option<&DngOptics>,
    vendor_lens_correction: bool,
) -> Vec<[f32; 4]> {
    let u = OpticsUniforms::for_lens(width, height, lens, dng, vendor_lens_correction);
    if !u.is_lens_active() {
        return src.to_vec();
    }
    let size = [width as f32, height as f32];
    let mut out = vec![[0.0f32; 4]; width as usize * height as usize];
    for y in 0..height {
        for x in 0..width {
            let p = [x as f32 + 0.5, y as f32 + 0.5];
            let mut pr = p;
            let mut pg = p;
            let mut pb = p;

            if u.warp_tan_b[2] > 0.5 {
                pr = manual_warp_coord_f32(pr, size, u.manual[0], u.manual[1]);
                pg = manual_warp_coord_f32(pg, size, u.manual[0], 1.0);
                pb = manual_warp_coord_f32(pb, size, u.manual[0], u.manual[2]);
            }
            if u.lens_dims[2] > 0.5 {
                let cn = [u.centers[0], u.centers[1]];
                pr = dng_warp_coord_f32(pr, size, cn, u.warp_rad_r, [u.warp_tan_rg[0], u.warp_tan_rg[1]]);
                pg = dng_warp_coord_f32(pg, size, cn, u.warp_rad_g, [u.warp_tan_rg[2], u.warp_tan_rg[3]]);
                pb = dng_warp_coord_f32(pb, size, cn, u.warp_rad_b, [u.warp_tan_b[0], u.warp_tan_b[1]]);
            }

            // One read serves all three colours unless they are moved apart
            // (lateral colour correction).
            let sg = sample_rgba_cubic_cpu(src, width, height, pg);
            let mut rgb = [sg[0], sg[1], sg[2]];
            if pr != pg {
                rgb[0] = sample_rgba_cubic_cpu(src, width, height, pr)[0];
            }
            if pb != pg {
                rgb[2] = sample_rgba_cubic_cpu(src, width, height, pb)[2];
            }

            let dvg = dng_vignette_gain_f32(pg, size, &u);
            rgb = [rgb[0] * dvg, rgb[1] * dvg, rgb[2] * dvg];

            if u.manual[3].abs() > 1e-6 {
                let cx = size[0] * 0.5;
                let cy = size[1] * 0.5;
                let half_diag = cx.hypot(cy).max(1.0);
                let dx = p[0] - cx;
                let dy = p[1] - cy;
                let r2 = (dx * dx + dy * dy) / (half_diag * half_diag);
                let fg = (u.manual[3] * r2 * r2).exp2();
                rgb = [rgb[0] * fg, rgb[1] * fg, rgb[2] * fg];
            }

            out[y as usize * width as usize + x as usize] = [rgb[0], rgb[1], rgb[2], sg[3]];
        }
    }
    out
}

/// CPU geometry warp pass (EXIF orientation + flips + quarter turns + keystone + straighten + crop).
/// Matches `geometry_warp` in `shaders/optics.wgsl` identically.
pub fn apply_geometry_cpu(
    src: &[[f32; 4]],
    width: u32,
    height: u32,
    orientation: u16,
    geometry: Option<&Geometry>,
    keystone: Option<&Keystone>,
) -> (Vec<[f32; 4]>, u32, u32) {
    if !OpticsUniforms::is_geometry_active(orientation, geometry, keystone) {
        return (src.to_vec(), width, height);
    }
    let (u, out_w, out_h) = OpticsUniforms::for_geometry(width, height, orientation, geometry, keystone);
    let mut out = vec![[0.0f32; 4]; out_w as usize * out_h as usize];
    let turns = (u.orient[1] + 0.5) as u32 & 3;
    let exif = (u.orient[0] + 0.5) as u16;
    let turned_w = u.rot[2];
    let turned_h = u.rot[3];

    for y in 0..out_h {
        for x in 0..out_w {
            let out_u = (x as f32 + 0.5) / (out_w as f32).max(1.0);
            let out_v = (y as f32 + 0.5) / (out_h as f32).max(1.0);
            let rx = (out_u * u.crop[2] + u.crop[0]) * turned_w;
            let ry = (out_v * u.crop[3] + u.crop[1]) * turned_h;

            let cx = turned_w * 0.5;
            let cy = turned_h * 0.5;
            let dx = rx - cx;
            let dy = ry - cy;
            let mut qx = (dx * u.rot[0] - dy * u.rot[1] + cx) / turned_w.max(1.0);
            let mut qy = (dx * u.rot[1] + dy * u.rot[0] + cy) / turned_h.max(1.0);

            if !(0.0..=1.0).contains(&qx) || !(0.0..=1.0).contains(&qy) {
                out[y as usize * out_w as usize + x as usize] = [0.0, 0.0, 0.0, 0.0];
                continue;
            }

            if u.h0[3] > 0.5 {
                let w = u.h2[0] * qx + u.h2[1] * qy + u.h2[2];
                let denom = if w.abs() > 1e-9 { w } else { 1e-9 };
                let nx = (u.h0[0] * qx + u.h0[1] * qy + u.h0[2]) / denom;
                let ny = (u.h1[0] * qx + u.h1[1] * qy + u.h1[2]) / denom;
                qx = nx;
                qy = ny;
            }

            for _ in 0..turns {
                let nx = qy;
                let ny = 1.0 - qx;
                qx = nx;
                qy = ny;
            }
            if u.orient[3] > 0.5 {
                qy = 1.0 - qy;
            }
            if u.orient[2] > 0.5 {
                qx = 1.0 - qx;
            }

            let (su, sv) = match exif {
                2 => (1.0 - qx, qy),
                3 => (1.0 - qx, 1.0 - qy),
                4 => (qx, 1.0 - qy),
                5 => (qy, qx),
                6 => (qy, 1.0 - qx),
                7 => (1.0 - qy, 1.0 - qx),
                8 => (1.0 - qy, qx),
                _ => (qx, qy),
            };
            let src_px = [su * width as f32, sv * height as f32];
            out[y as usize * out_w as usize + x as usize] = sample_rgba_cubic_cpu(src, width, height, src_px);
        }
    }
    (out, out_w, out_h)
}

/// Combined Stage 1 CPU optics + geometry convenience wrapper.
#[allow(clippy::too_many_arguments)]
pub fn apply_optics_cpu(
    src: &[[f32; 4]],
    width: u32,
    height: u32,
    orientation: u16,
    lens: Option<&LensCorrection>,
    dng: Option<&DngOptics>,
    vendor_lens_correction: bool,
    geometry: Option<&Geometry>,
    keystone: Option<&Keystone>,
) -> (Vec<[f32; 4]>, u32, u32) {
    let lensed = apply_lens_cpu(src, width, height, lens, dng, vendor_lens_correction);
    apply_geometry_cpu(&lensed, width, height, orientation, geometry, keystone)
}

/// Standalone / reusable GPU Stage 1 optics & geometry compute pipelines.
pub struct OpticsGpuPass {
    lens_pipe: wgpu::ComputePipeline,
    geom_pipe: wgpu::ComputePipeline,
}

impl OpticsGpuPass {
    pub fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("develop optics"),
            source: wgpu::ShaderSource::Wgsl(OPTICS_WGSL.into()),
        });
        let make_pipe = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Self { lens_pipe: make_pipe("lens_correct"), geom_pipe: make_pipe("geometry_warp") }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn dispatch_lens(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        uniforms: &OpticsUniforms,
    ) {
        let ubuf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("optics lens uniforms"),
            size: std::mem::size_of::<OpticsUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(uniforms));
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("optics lens bg"),
            layout: &self.lens_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(src_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(dst_view) },
            ],
        });
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("optics lens"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.lens_pipe);
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(width.div_ceil(16), height.div_ceil(16), 1);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn dispatch_geometry(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        enc: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        out_w: u32,
        out_h: u32,
        uniforms: &OpticsUniforms,
    ) {
        let ubuf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("optics geom uniforms"),
            size: std::mem::size_of::<OpticsUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(uniforms));
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("optics geom bg"),
            layout: &self.geom_pipe.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(src_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(dst_view) },
            ],
        });
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("optics geom"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.geom_pipe);
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(out_w.div_ceil(16), out_h.div_ceil(16), 1);
    }
}
