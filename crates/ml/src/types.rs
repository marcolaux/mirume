//! Cross-platform vision data types: sRGB RGBA views, R8 masks, multi-instance
//! segmentation, top-left normalized face landmarks, and 768-d feature prints.

use std::f32::consts::PI;
use std::sync::OnceLock;

use half::f16;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{MlError, MlResult};

/// Fixed embedding dimension for Apple Vision `VNGenerateImageFeaturePrintRequest` revision 2
/// (used by LookMatch `LookMatch2Bv3.bin`).
pub const FEATURE_PRINT_DIM: usize = 768;

/// Default Vision proxy long edge (matching Swift `AIMaskStore.proxyLongEdge`).
pub const DEFAULT_VISION_MAX_EDGE: u32 = 1024;

// ---- sRGB RGBA8 input buffers ----------------------------------------------------

/// Owned upright display-referred 8-bit sRGB RGBA buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rgba8Image {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Rgba8Image {
    /// Creates a validated owned RGBA8 image.
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> MlResult<Self> {
        validate_rgba8(width, height, &data)?;
        Ok(Self { width, height, data })
    }

    /// Borrows this image as an [`Rgba8ImageView`].
    pub fn as_view(&self) -> Rgba8ImageView<'_> {
        Rgba8ImageView { width: self.width, height: self.height, data: &self.data }
    }

    /// Downscales a linear-light RGBA `f32` buffer to at most `max_edge` pixels on
    /// its longest edge (if `max_edge > 0`) and encodes it to display-referred sRGB `u8`.
    pub fn from_linear_rgba_f32(
        width: u32,
        height: u32,
        linear: &[f32],
        max_edge: u32,
    ) -> MlResult<Self> {
        Rgba8ImageView::from_linear_rgba_f32(width, height, linear, max_edge)
    }
}

/// Borrowed upright display-referred 8-bit sRGB RGBA buffer.
#[derive(Clone, Copy, Debug)]
pub struct Rgba8ImageView<'a> {
    pub width: u32,
    pub height: u32,
    pub data: &'a [u8],
}

impl<'a> Rgba8ImageView<'a> {
    /// Creates a validated view over an RGBA8 byte slice.
    pub fn new(width: u32, height: u32, data: &'a [u8]) -> MlResult<Self> {
        validate_rgba8(width, height, data)?;
        Ok(Self { width, height, data })
    }

    /// Validates that dimensions are non-zero and the slice matches `width * height * 4`.
    pub fn validate(&self) -> MlResult<()> {
        validate_rgba8(self.width, self.height, self.data)
    }

    /// Reads the RGBA pixel at `(x, y)`, clamping coordinates to the image bounds.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        if self.width == 0 || self.height == 0 || self.data.len() < 4 {
            return [0, 0, 0, 0];
        }
        let cx = x.min(self.width - 1) as usize;
        let cy = y.min(self.height - 1) as usize;
        let idx = (cy * self.width as usize + cx) * 4;
        if idx + 3 >= self.data.len() {
            return [0, 0, 0, 0];
        }
        [self.data[idx], self.data[idx + 1], self.data[idx + 2], self.data[idx + 3]]
    }

    /// Downscales an upright linear-light `RGBA f32` frame to at most `max_edge` pixels
    /// on its longest edge (when `max_edge > 0`) using area averaging in linear light,
    /// then encodes RGB with the IEC 61966-2-1 sRGB transfer function to `u8`.
    pub fn from_linear_rgba_f32(
        width: u32,
        height: u32,
        linear: &[f32],
        max_edge: u32,
    ) -> MlResult<Rgba8Image> {
        if width == 0 || height == 0 {
            return Err(MlError::InvalidImage("image dimensions must be non-zero".into()));
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| MlError::InvalidImage("image dimensions overflow".into()))?;
        if linear.len() < expected {
            return Err(MlError::InvalidImage(format!(
                "linear RGBA f32 buffer too short: expected at least {expected} floats, got {}",
                linear.len()
            )));
        }

        let long_edge = width.max(height);
        let (dst_w, dst_h) = if max_edge > 0 && long_edge > max_edge {
            let scale = max_edge as f64 / long_edge as f64;
            let dw = ((width as f64 * scale).round() as u32).max(1);
            let dh = ((height as f64 * scale).round() as u32).max(1);
            (dw, dh)
        } else {
            (width, height)
        };

        let mut out = vec![0u8; dst_w as usize * dst_h as usize * 4];
        let lut = linear_to_srgb_lut();
        if dst_w == width && dst_h == height {
            for i in 0..(width as usize * height as usize) {
                let s = i * 4;
                out[s] = linear_to_srgb_u8_with_lut(linear[s], lut);
                out[s + 1] = linear_to_srgb_u8_with_lut(linear[s + 1], lut);
                out[s + 2] = linear_to_srgb_u8_with_lut(linear[s + 2], lut);
                out[s + 3] = unit_to_u8(linear[s + 3]);
            }
            return Ok(Rgba8Image { width: dst_w, height: dst_h, data: out });
        }

        // Exact box/area downscale in linear light for anti-aliased Vision proxies.
        let sx_ratio = width as f64 / dst_w as f64;
        let sy_ratio = height as f64 / dst_h as f64;
        let src_w = width as usize;

        for dy in 0..dst_h as usize {
            let y0 = dy as f64 * sy_ratio;
            let y1 = ((dy + 1) as f64 * sy_ratio).min(height as f64);
            let iy0 = y0.floor() as usize;
            let iy1 = (y1.ceil() as usize).min(height as usize);

            for dx in 0..dst_w as usize {
                let x0 = dx as f64 * sx_ratio;
                let x1 = ((dx + 1) as f64 * sx_ratio).min(width as f64);
                let ix0 = x0.floor() as usize;
                let ix1 = (x1.ceil() as usize).min(width as usize);

                let mut acc = [0.0f64; 4];
                let mut weight_sum = 0.0f64;

                for sy in iy0..iy1 {
                    let wy = ((sy + 1) as f64).min(y1) - (sy as f64).max(y0);
                    if wy <= 0.0 {
                        continue;
                    }
                    let row_off = sy * src_w;
                    for sx in ix0..ix1 {
                        let wx = ((sx + 1) as f64).min(x1) - (sx as f64).max(x0);
                        if wx <= 0.0 {
                            continue;
                        }
                        let w = wx * wy;
                        let idx = (row_off + sx) * 4;
                        acc[0] += linear[idx] as f64 * w;
                        acc[1] += linear[idx + 1] as f64 * w;
                        acc[2] += linear[idx + 2] as f64 * w;
                        acc[3] += linear[idx + 3] as f64 * w;
                        weight_sum += w;
                    }
                }

                let inv = if weight_sum > 0.0 { 1.0 / weight_sum } else { 0.0 };
                let dst_idx = (dy * dst_w as usize + dx) * 4;
                out[dst_idx] = linear_to_srgb_u8_with_lut((acc[0] * inv) as f32, lut);
                out[dst_idx + 1] = linear_to_srgb_u8_with_lut((acc[1] * inv) as f32, lut);
                out[dst_idx + 2] = linear_to_srgb_u8_with_lut((acc[2] * inv) as f32, lut);
                out[dst_idx + 3] = unit_to_u8((acc[3] * inv) as f32);
            }
        }

        Ok(Rgba8Image { width: dst_w, height: dst_h, data: out })
    }
}

fn validate_rgba8(width: u32, height: u32, data: &[u8]) -> MlResult<()> {
    if width == 0 || height == 0 {
        return Err(MlError::InvalidImage("image width and height must be non-zero".into()));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| MlError::InvalidImage("image dimensions overflow".into()))?;
    if data.len() != expected {
        return Err(MlError::InvalidImage(format!(
            "RGBA8 byte length mismatch for {width}x{height}: expected {expected}, got {}",
            data.len()
        )));
    }
    Ok(())
}

const LINEAR_TO_SRGB_LUT_SIZE: usize = 4096;
static LINEAR_TO_SRGB_LUT: OnceLock<[u8; LINEAR_TO_SRGB_LUT_SIZE]> = OnceLock::new();

#[inline]
fn linear_to_srgb_lut() -> &'static [u8; LINEAR_TO_SRGB_LUT_SIZE] {
    LINEAR_TO_SRGB_LUT.get_or_init(|| {
        let mut lut = [0u8; LINEAR_TO_SRGB_LUT_SIZE];
        let inv = 1.0 / (LINEAR_TO_SRGB_LUT_SIZE - 1) as f32;
        for (i, slot) in lut.iter_mut().enumerate() {
            let c = i as f32 * inv;
            let srgb = if c <= 0.003_130_8 {
                12.92 * c
            } else {
                1.055 * c.powf(1.0 / 2.4) - 0.055
            };
            *slot = (srgb.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
        lut
    })
}

#[inline]
fn linear_to_srgb_u8_with_lut(linear: f32, lut: &[u8; LINEAR_TO_SRGB_LUT_SIZE]) -> u8 {
    if !linear.is_finite() || linear <= 0.0 {
        return 0;
    }
    if linear >= 1.0 {
        return 255;
    }
    let idx = (linear * (LINEAR_TO_SRGB_LUT_SIZE - 1) as f32 + 0.5) as usize;
    lut[idx.min(LINEAR_TO_SRGB_LUT_SIZE - 1)]
}

/// Encodes a single linear-light component `[0..1]` to 8-bit sRGB (IEC 61966-2-1)
/// via a precomputed 4096-entry lookup table (accurate within ≤ 1 LSB).
#[inline]
pub fn linear_to_srgb_u8(linear: f32) -> u8 {
    linear_to_srgb_u8_with_lut(linear, linear_to_srgb_lut())
}

#[inline]
fn unit_to_u8(v: f32) -> u8 {
    let clamped = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
    (clamped * 255.0).round() as u8
}

// ---- Single-channel R8 mask ------------------------------------------------------

/// Single-channel 8-bit alpha mask (`0` = unselected, `255` = selected), top-left origin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct R8Mask {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl R8Mask {
    /// Creates a validated R8 mask.
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> MlResult<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| MlError::InvalidImage("mask dimensions overflow".into()))?;
        if pixels.len() != expected {
            return Err(MlError::InvalidImage(format!(
                "R8Mask byte length mismatch for {width}x{height}: expected {expected}, got {}",
                pixels.len()
            )));
        }
        Ok(Self { width, height, pixels })
    }

    /// Creates an all-zero mask of `width x height`.
    pub fn empty(width: u32, height: u32) -> Self {
        Self { width, height, pixels: vec![0u8; width as usize * height as usize] }
    }

    /// Creates a uniformly filled mask of `width x height`.
    pub fn filled(width: u32, height: u32, value: u8) -> Self {
        Self { width, height, pixels: vec![value; width as usize * height as usize] }
    }

    /// Returns `true` if dimensions are zero or every pixel is `0`.
    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0 || self.pixels.iter().all(|&p| p == 0)
    }

    /// Fraction of pixels `>= threshold` (or `> 0` when `threshold == 0`).
    pub fn coverage(&self, threshold: u8) -> f32 {
        if self.pixels.is_empty() {
            return 0.0;
        }
        let min_val = threshold.max(1);
        let hits = self.pixels.iter().filter(|&&p| p >= min_val).count();
        hits as f32 / self.pixels.len() as f32
    }

    /// Bilinearly samples the mask at normalized top-left coordinates `(u, v)` in `[0, 1]`,
    /// returning a value in `[0.0, 1.0]`.
    pub fn sample_normalized(&self, u: f32, v: f32) -> f32 {
        if self.width == 0 || self.height == 0 || self.pixels.is_empty() {
            return 0.0;
        }
        let w = self.width as usize;
        let h = self.height as usize;

        let fx = (u.clamp(0.0, 1.0) * w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
        let fy = (v.clamp(0.0, 1.0) * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);

        let x0 = fx.floor() as usize;
        let y0 = fy.floor() as usize;
        let x1 = (x0 + 1).min(w - 1);
        let y1 = (y0 + 1).min(h - 1);

        let tx = fx - x0 as f32;
        let ty = fy - y0 as f32;

        let p00 = self.pixels[y0 * w + x0] as f32;
        let p10 = self.pixels[y0 * w + x1] as f32;
        let p01 = self.pixels[y1 * w + x0] as f32;
        let p11 = self.pixels[y1 * w + x1] as f32;

        let top = p00 + (p10 - p00) * tx;
        let bot = p01 + (p11 - p01) * tx;
        let val = top + (bot - top) * ty;
        (val / 255.0).clamp(0.0, 1.0)
    }

    /// Resizes the mask to `(w, h)` using bilinear interpolation.
    pub fn resize_to(&self, w: u32, h: u32) -> R8Mask {
        if w == self.width && h == self.height {
            return self.clone();
        }
        if w == 0 || h == 0 || self.width == 0 || self.height == 0 {
            return R8Mask::empty(w, h);
        }
        let mut pixels = vec![0u8; w as usize * h as usize];
        let inv_w = 1.0 / w as f32;
        let inv_h = 1.0 / h as f32;
        for y in 0..h as usize {
            let v = (y as f32 + 0.5) * inv_h;
            let row = y * w as usize;
            for x in 0..w as usize {
                let u = (x as f32 + 0.5) * inv_w;
                pixels[row + x] = (self.sample_normalized(u, v) * 255.0).round() as u8;
            }
        }
        R8Mask { width: w, height: h, pixels }
    }

    /// Returns the inverted mask (`255 - p` per pixel).
    pub fn invert(&self) -> R8Mask {
        let pixels = self.pixels.iter().map(|&p| 255 - p).collect();
        R8Mask { width: self.width, height: self.height, pixels }
    }

    /// Returns the pixel-wise union (`max(a, b)`), resizing `other` to match `self` if needed.
    pub fn union(&self, other: &R8Mask) -> R8Mask {
        if self.width == 0 || self.height == 0 {
            return other.clone();
        }
        if other.width == 0 || other.height == 0 {
            return self.clone();
        }
        let resized;
        let rhs = if other.width == self.width && other.height == self.height {
            other
        } else {
            resized = other.resize_to(self.width, self.height);
            &resized
        };
        let pixels = self.pixels.iter().zip(rhs.pixels.iter()).map(|(&a, &b)| a.max(b)).collect();
        R8Mask { width: self.width, height: self.height, pixels }
    }

    /// Returns the pixel-wise subtraction (`a.saturating_sub(b)`), resizing `other` if needed.
    pub fn subtract(&self, other: &R8Mask) -> R8Mask {
        if self.width == 0 || self.height == 0 || other.width == 0 || other.height == 0 {
            return self.clone();
        }
        let resized;
        let rhs = if other.width == self.width && other.height == self.height {
            other
        } else {
            resized = other.resize_to(self.width, self.height);
            &resized
        };
        let pixels = self.pixels.iter().zip(rhs.pixels.iter()).map(|(&a, &b)| a.saturating_sub(b)).collect();
        R8Mask { width: self.width, height: self.height, pixels }
    }

    /// Returns the pixel-wise intersection (`min(a, b)`), resizing `other` if needed.
    pub fn intersect(&self, other: &R8Mask) -> R8Mask {
        if self.width == 0 || self.height == 0 || other.width == 0 || other.height == 0 {
            return R8Mask::empty(self.width, self.height);
        }
        let resized;
        let rhs = if other.width == self.width && other.height == self.height {
            other
        } else {
            resized = other.resize_to(self.width, self.height);
            &resized
        };
        let pixels = self.pixels.iter().zip(rhs.pixels.iter()).map(|(&a, &b)| a.min(b)).collect();
        R8Mask { width: self.width, height: self.height, pixels }
    }

    /// Tight pixel-space bounding box `[x, y, width, height]` of all pixels `>= threshold`
    /// (treating `threshold == 0` as `>= 1` so all-zero masks return `None`).
    pub fn bounding_box(&self, threshold: u8) -> Option<[u32; 4]> {
        if self.width == 0 || self.height == 0 || self.pixels.is_empty() {
            return None;
        }
        let min_val = threshold.max(1);
        let w = self.width as usize;
        let h = self.height as usize;
        let mut min_x = w;
        let mut min_y = h;
        let mut max_x = 0usize;
        let mut max_y = 0usize;
        let mut found = false;

        for y in 0..h {
            let row = y * w;
            for x in 0..w {
                if self.pixels[row + x] >= min_val {
                    found = true;
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
        }
        if !found {
            return None;
        }
        Some([min_x as u32, min_y as u32, (max_x - min_x + 1) as u32, (max_y - min_y + 1) as u32])
    }

    /// Normalized `[x, y, w, h]` top-left bounding box grown by `grow_px` mask pixels,
    /// matching Swift `AIMaskStore.box(of:threshold:grow:)`.
    pub fn normalized_bounding_box(&self, threshold: u8, grow_px: u32) -> Option<[f32; 4]> {
        let [x, y, bw, bh] = self.bounding_box(threshold)?;
        let left = x.saturating_sub(grow_px);
        let top = y.saturating_sub(grow_px);
        let right = (x + bw + grow_px).min(self.width);
        let bottom = (y + bh + grow_px).min(self.height);
        Some([
            left as f32 / self.width as f32,
            top as f32 / self.height as f32,
            (right - left) as f32 / self.width as f32,
            (bottom - top) as f32 / self.height as f32,
        ])
    }
}

// ---- Multi-instance foreground segmentation --------------------------------------

/// One segmented foreground instance with precomputed spatial summaries for
/// instant click-to-select resolution.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaskInstance {
    /// 1-based instance identifier (`0` is reserved for background).
    pub id: u32,
    pub mask: R8Mask,
    /// Normalized `[x, y, w, h]` top-left bounding box.
    pub bounding_box: [f32; 4],
    /// Normalized `[x, y]` top-left weighted centroid.
    pub centroid: [f32; 2],
    /// Fraction of the mask area covered by this instance (`0..=1`).
    pub area_fraction: f32,
}

impl MaskInstance {
    /// Builds a [`MaskInstance`] from an `id` and `R8Mask`, computing its bounding box,
    /// weighted centroid, and area fraction. Returns `None` if the mask is empty.
    pub fn from_mask(id: u32, mask: R8Mask) -> Option<Self> {
        let bbox = mask.normalized_bounding_box(16, 0)?;
        let w = mask.width as usize;
        let h = mask.height as usize;
        if w == 0 || h == 0 {
            return None;
        }
        let mut sum_w = 0.0f64;
        let mut sum_x = 0.0f64;
        let mut sum_y = 0.0f64;
        let mut area_pixels = 0usize;

        for y in 0..h {
            let row = y * w;
            let ny = (y as f64 + 0.5) / h as f64;
            for x in 0..w {
                let p = mask.pixels[row + x];
                if p >= 16 {
                    let wt = p as f64 / 255.0;
                    sum_w += wt;
                    sum_x += ((x as f64 + 0.5) / w as f64) * wt;
                    sum_y += ny * wt;
                    area_pixels += 1;
                }
            }
        }
        if sum_w <= 0.0 {
            return None;
        }
        let centroid = [(sum_x / sum_w) as f32, (sum_y / sum_w) as f32];
        let area_fraction = area_pixels as f32 / (w * h) as f32;
        Some(Self { id, mask, bounding_box: bbox, centroid, area_fraction })
    }
}

/// Multi-instance foreground segmentation result allowing instant `AiSelection`
/// point/box queries without re-running neural inference.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InstanceSegmentation {
    pub width: u32,
    pub height: u32,
    pub instances: Vec<MaskInstance>,
}

impl InstanceSegmentation {
    /// Creates an empty segmentation for an image of `width x height`.
    pub fn empty(width: u32, height: u32) -> Self {
        Self { width, height, instances: Vec::new() }
    }

    /// Builds an [`InstanceSegmentation`] from `(id, R8Mask)` pairs, skipping empty masks.
    pub fn from_masks(width: u32, height: u32, masks: Vec<(u32, R8Mask)>) -> Self {
        let instances = masks.into_iter().filter_map(|(id, mask)| MaskInstance::from_mask(id, mask)).collect();
        Self { width, height, instances }
    }

    /// Union of all foreground instances.
    pub fn all_mask(&self) -> R8Mask {
        let mut acc = R8Mask::empty(self.width, self.height);
        for inst in &self.instances {
            acc = acc.union(&inst.mask);
        }
        acc
    }

    /// Resolves a single click at normalized top-left coordinates `(norm_x, norm_y)`.
    /// Picks the instance with the strongest mask value at the point (`>= 0.25`),
    /// breaking ties by smaller area so foreground sub-objects win over larger backdrops.
    pub fn select_at(&self, norm_x: f32, norm_y: f32) -> Option<R8Mask> {
        self.hit_instance_index(norm_x, norm_y).map(|idx| self.instances[idx].mask.clone())
    }

    /// Resolves `AiSelection` prompts (`positive_pts`, `negative_pts`, optional normalized
    /// top-left `bbox: [x, y, w, h]`) instantaneously against the cached instances.
    pub fn select_with_prompts(
        &self,
        positive_pts: &[[f32; 2]],
        negative_pts: &[[f32; 2]],
        bbox: Option<[f32; 4]>,
    ) -> Option<R8Mask> {
        if self.instances.is_empty() {
            return None;
        }

        let mut selected = vec![false; self.instances.len()];

        // 1. Include every instance directly hit by a positive click.
        for &[px, py] in positive_pts {
            if let Some(idx) = self.hit_instance_index(px, py) {
                selected[idx] = true;
            }
        }

        // 2. If a bounding box is supplied and either no positive points were given or none
        //    directly hit, include instances whose centroid lies inside or strongly overlaps `bbox`.
        if let Some([bx, by, bw, bh]) = bbox
            && bw > 0.0
            && bh > 0.0
            && (positive_pts.is_empty() || !selected.iter().any(|&s| s))
        {
            let bx1 = bx + bw;
            let by1 = by + bh;
            for (idx, inst) in self.instances.iter().enumerate() {
                let [cx, cy] = inst.centroid;
                let centroid_inside = cx >= bx && cx <= bx1 && cy >= by && cy <= by1;
                let overlap = rect_overlap_ratio(inst.bounding_box, [bx, by, bw, bh]);
                if centroid_inside || overlap >= 0.25 {
                    selected[idx] = true;
                }
            }
        }

        // 3. Exclude every instance hit by a negative click (and pixel-wise subtract
        //    excluded sub-instances so hierarchical/overlapping foreground masks are carved out).
        let mut excluded = vec![false; self.instances.len()];
        for &[nx, ny] in negative_pts {
            if let Some(idx) = self.hit_instance_index(nx, ny) {
                selected[idx] = false;
                excluded[idx] = true;
            }
        }

        let mut combined: Option<R8Mask> = None;
        for (idx, &keep) in selected.iter().enumerate() {
            if !keep {
                continue;
            }
            let mask = &self.instances[idx].mask;
            combined = Some(match combined {
                Some(acc) => acc.union(mask),
                None => {
                    if mask.width == self.width && mask.height == self.height {
                        mask.clone()
                    } else {
                        mask.resize_to(self.width, self.height)
                    }
                }
            });
        }

        if let Some(mut acc) = combined {
            for (idx, &sub) in excluded.iter().enumerate() {
                if sub {
                    acc = acc.subtract(&self.instances[idx].mask);
                }
            }
            if !acc.is_empty() {
                return Some(acc);
            }
        }

        None
    }

    fn hit_instance_index(&self, norm_x: f32, norm_y: f32) -> Option<usize> {
        const HIT_THRESHOLD: f32 = 0.25;
        let mut best: Option<(usize, f32, f32)> = None;
        for (idx, inst) in self.instances.iter().enumerate() {
            let val = inst.mask.sample_normalized(norm_x, norm_y);
            if val < HIT_THRESHOLD {
                continue;
            }
            let replace = match best {
                None => true,
                Some((_, best_val, best_area)) => {
                    val > best_val + 0.05 || ((val - best_val).abs() <= 0.05 && inst.area_fraction < best_area)
                }
            };
            if replace {
                best = Some((idx, val, inst.area_fraction));
            }
        }
        best.map(|(idx, _, _)| idx)
    }
}

fn rect_overlap_ratio(a: [f32; 4], b: [f32; 4]) -> f32 {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = (a[0] + a[2]).min(b[0] + b[2]);
    let y1 = (a[1] + a[3]).min(b[1] + b[3]);
    let inter = (x1 - x0).max(0.0) * (y1 - y0).max(0.0);
    let area_a = (a[2] * a[3]).max(1e-6);
    inter / area_a
}

/// Perceptual OKLab bilateral affinity fallback used when interactive selection
/// points miss all detected foreground instances (e.g. sky, foliage, wall, or
/// background), or when a `bbox` is drawn without explicit seed points.
///
/// Combines perceptual OKLab multi-seed positive affinity, negative-seed color
/// & spatial exclusion, `bbox` region framing (sampling `bbox` center as positive
/// seeds and exterior `bbox` perimeter as negative seeds when `positive_pts` is
/// empty), and a 3×3 edge-preserving joint-bilateral feathering pass.
pub fn salient_region_fallback(
    img: &Rgba8ImageView<'_>,
    positive_pts: &[[f32; 2]],
    negative_pts: &[[f32; 2]],
    bbox: Option<[f32; 4]>,
) -> MlResult<R8Mask> {
    img.validate()?;
    let w = img.width as usize;
    let h = img.height as usize;

    let valid_bbox = bbox.and_then(|[bx, by, bw, bh]| {
        if bw <= 0.0 || bh <= 0.0 {
            return None;
        }
        let x0 = bx.clamp(0.0, 1.0);
        let y0 = by.clamp(0.0, 1.0);
        let x1 = (bx + bw).clamp(0.0, 1.0);
        let y1 = (by + bh).clamp(0.0, 1.0);
        (x1 > x0 && y1 > y0).then_some([x0, y0, x1, y1])
    });

    if positive_pts.is_empty() && valid_bbox.is_none() {
        return Ok(R8Mask::empty(img.width, img.height));
    }

    let lin_lut = build_srgb_to_linear_lut();
    let mut oklab = vec![[0.0f32; 3]; w * h];
    for (slot, px) in oklab.iter_mut().zip(img.data.as_chunks::<4>().0.iter()) {
        let r = lin_lut[px[0] as usize];
        let g = lin_lut[px[1] as usize];
        let b = lin_lut[px[2] as usize];
        *slot = linear_rgb_to_oklab(r, g, b);
    }

    // Seed tuple: `(norm_x, norm_y, oklab_color, weight)`.
    let mut pos_seeds: Vec<(f32, f32, [f32; 3], f32)> = Vec::new();
    let mut neg_seeds: Vec<(f32, f32, [f32; 3], f32)> = Vec::new();

    for &[nx, ny] in negative_pts {
        let cx = nx.clamp(0.0, 1.0);
        let cy = ny.clamp(0.0, 1.0);
        neg_seeds.push((cx, cy, sample_patch_oklab(&oklab, w, h, cx, cy), 1.0));
    }

    if !positive_pts.is_empty() {
        for &[px, py] in positive_pts {
            let cx = px.clamp(0.0, 1.0);
            let cy = py.clamp(0.0, 1.0);
            pos_seeds.push((cx, cy, sample_patch_oklab(&oklab, w, h, cx, cy), 1.0));
        }
        if let Some([x0, y0, x1, y1]) = valid_bbox
            && neg_seeds.is_empty()
        {
            collect_exterior_bbox_seeds(&oklab, w, h, [x0, y0, x1, y1], 0.75, &mut neg_seeds);
        }
    } else if let Some([x0, y0, x1, y1]) = valid_bbox {
        collect_exterior_bbox_seeds(&oklab, w, h, [x0, y0, x1, y1], 1.0, &mut neg_seeds);

        let bw = x1 - x0;
        let bh = y1 - y0;
        let mut candidates = Vec::with_capacity(9);
        for &fy in &[0.30f32, 0.50, 0.70] {
            for &fx in &[0.30f32, 0.50, 0.70] {
                let sx = (x0 + fx * bw).clamp(0.0, 1.0);
                let sy = (y0 + fy * bh).clamp(0.0, 1.0);
                let col = sample_patch_oklab(&oklab, w, h, sx, sy);
                candidates.push((sx, sy, col, 1.0f32));
            }
        }
        if !neg_seeds.is_empty() {
            let distinct: Vec<_> = candidates
                .iter()
                .copied()
                .filter(|&(_, _, c, _)| {
                    neg_seeds.iter().all(|&(_, _, nc, _)| oklab_dist_sq(c, nc) >= 0.004)
                })
                .collect();
            if !distinct.is_empty() {
                pos_seeds = distinct;
            } else {
                // Uniform region inside & outside bbox (e.g. a box inside open sky):
                // keep interior positive seeds and drop synthetic exterior negatives.
                neg_seeds.truncate(negative_pts.len());
                pos_seeds = candidates;
            }
        } else {
            pos_seeds = candidates;
        }
    }

    if pos_seeds.is_empty() {
        return Ok(R8Mask::empty(img.width, img.height));
    }

    let (min_x, min_y, max_x, max_y) = if let Some([x0, y0, x1, y1]) = valid_bbox {
        (
            ((x0 * w as f32).floor() as usize).min(w.saturating_sub(1)),
            ((y0 * h as f32).floor() as usize).min(h.saturating_sub(1)),
            ((x1 * w as f32).ceil() as usize).min(w),
            ((y1 * h as f32).ceil() as usize).min(h),
        )
    } else {
        (0, 0, w, h)
    };

    const INV_2_SIGMA_C_SQ: f32 = 1.0 / (2.0 * 0.115 * 0.115);
    const INV_2_SIGMA_S_POS_SQ: f32 = 1.0 / (2.0 * 0.70 * 0.70);
    const INV_2_SIGMA_S_NEG_SQ: f32 = 1.0 / (2.0 * 0.35 * 0.35);

    let inv_w = 1.0 / w as f32;
    let inv_h = 1.0 / h as f32;
    let feather_u = (2.0 * inv_w).max(0.005);
    let feather_v = (2.0 * inv_h).max(0.005);
    let mut raw_alpha = vec![0.0f32; w * h];

    for y in min_y..max_y {
        let v = (y as f32 + 0.5) * inv_h;
        let row = y * w;
        for x in min_x..max_x {
            let u = (x as f32 + 0.5) * inv_w;
            let c = oklab[row + x];

            let mut a_pos = 0.0f32;
            for &(sx, sy, sc, sw) in &pos_seeds {
                let d_col = oklab_dist_sq(c, sc);
                let dx = u - sx;
                let dy = v - sy;
                let d_sp = dx * dx + dy * dy;
                let aff = sw * (-d_col * INV_2_SIGMA_C_SQ - d_sp * INV_2_SIGMA_S_POS_SQ).exp();
                if aff > a_pos {
                    a_pos = aff;
                }
            }

            let mut a_neg = 0.0f32;
            for &(nx, ny, nc, nw) in &neg_seeds {
                let d_col = oklab_dist_sq(c, nc);
                let dx = u - nx;
                let dy = v - ny;
                let d_sp = dx * dx + dy * dy;
                let aff = nw * (-d_col * INV_2_SIGMA_C_SQ - d_sp * INV_2_SIGMA_S_NEG_SQ).exp();
                if aff > a_neg {
                    a_neg = aff;
                }
            }

            let presence = smoothstep_f32(0.14, 0.68, a_pos);
            let not_excluded = if a_neg <= 1e-6 {
                1.0
            } else {
                smoothstep_f32(0.45, 0.72, a_pos / (a_pos + a_neg))
            };
            let mut alpha = presence * not_excluded;

            if let Some([x0, y0, x1, y1]) = valid_bbox {
                let edge_l = if x0 > 1e-4 { ((u - x0) / feather_u).clamp(0.0, 1.0) } else { 1.0 };
                let edge_r = if x1 < 1.0 - 1e-4 { ((x1 - u) / feather_u).clamp(0.0, 1.0) } else { 1.0 };
                let edge_t = if y0 > 1e-4 { ((v - y0) / feather_v).clamp(0.0, 1.0) } else { 1.0 };
                let edge_b = if y1 < 1.0 - 1e-4 { ((y1 - v) / feather_v).clamp(0.0, 1.0) } else { 1.0 };
                alpha *= edge_l.min(edge_r).min(edge_t).min(edge_b);
            }

            raw_alpha[row + x] = alpha;
        }
    }

    // 3×3 edge-preserving joint-bilateral feathering pass in OKLab space.
    const K_SPATIAL: [[f32; 3]; 3] = [[1.0, 2.0, 1.0], [2.0, 4.0, 2.0], [1.0, 2.0, 1.0]];
    let mut pixels = vec![0u8; w * h];
    for y in min_y..max_y {
        let row = y * w;
        for x in min_x..max_x {
            let center_c = oklab[row + x];
            let mut acc = 0.0f32;
            let mut w_sum = 0.0f32;
            for (ky, dy) in [-1isize, 0, 1].into_iter().enumerate() {
                let ny = (y as isize + dy).clamp(0, h as isize - 1) as usize;
                let nrow = ny * w;
                for (kx, dx) in [-1isize, 0, 1].into_iter().enumerate() {
                    let nx = (x as isize + dx).clamp(0, w as isize - 1) as usize;
                    let dc = oklab_dist_sq(center_c, oklab[nrow + nx]);
                    let w_bilat = K_SPATIAL[ky][kx] / (1.0 + 180.0 * dc);
                    acc += raw_alpha[nrow + nx] * w_bilat;
                    w_sum += w_bilat;
                }
            }
            let filtered = if w_sum > 0.0 { (acc / w_sum).clamp(0.0, 1.0) } else { 0.0 };
            pixels[row + x] = (filtered * 255.0).round() as u8;
        }
    }

    Ok(R8Mask { width: img.width, height: img.height, pixels })
}

fn build_srgb_to_linear_lut() -> [f32; 256] {
    let mut lut = [0.0f32; 256];
    for (i, slot) in lut.iter_mut().enumerate() {
        let c = i as f32 / 255.0;
        *slot = if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    }
    lut
}

#[inline]
fn linear_rgb_to_oklab(r: f32, g: f32, b: f32) -> [f32; 3] {
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).max(0.0).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).max(0.0).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).max(0.0).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

#[inline]
fn oklab_dist_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dl = a[0] - b[0];
    let da = a[1] - b[1];
    let db = a[2] - b[2];
    dl * dl + 2.2 * (da * da + db * db)
}

#[inline]
fn smoothstep_f32(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn sample_patch_oklab(oklab: &[[f32; 3]], w: usize, h: usize, norm_x: f32, norm_y: f32) -> [f32; 3] {
    let cx = ((norm_x.clamp(0.0, 1.0) * w as f32).floor() as isize).clamp(0, w as isize - 1);
    let cy = ((norm_y.clamp(0.0, 1.0) * h as f32).floor() as isize).clamp(0, h as isize - 1);
    let mut sum = [0.0f32; 3];
    let mut count = 0.0f32;
    for dy in -1..=1 {
        let ny = (cy + dy).clamp(0, h as isize - 1) as usize;
        for dx in -1..=1 {
            let nx = (cx + dx).clamp(0, w as isize - 1) as usize;
            let c = oklab[ny * w + nx];
            sum[0] += c[0];
            sum[1] += c[1];
            sum[2] += c[2];
            count += 1.0;
        }
    }
    [sum[0] / count, sum[1] / count, sum[2] / count]
}

fn collect_exterior_bbox_seeds(
    oklab: &[[f32; 3]],
    w: usize,
    h: usize,
    [x0, y0, x1, y1]: [f32; 4],
    weight: f32,
    out: &mut Vec<(f32, f32, [f32; 3], f32)>,
) {
    let margin_x = (3.0 / w.max(1) as f32).max(0.03);
    let margin_y = (3.0 / h.max(1) as f32).max(0.03);
    for &t in &[0.2f32, 0.5, 0.8] {
        let tx = x0 + (x1 - x0) * t;
        let ty = y0 + (y1 - y0) * t;
        if y0 > margin_y * 0.5 {
            let py = (y0 - margin_y).max(0.0);
            out.push((tx, py, sample_patch_oklab(oklab, w, h, tx, py), weight));
        }
        if y1 < 1.0 - margin_y * 0.5 {
            let py = (y1 + margin_y).min(1.0);
            out.push((tx, py, sample_patch_oklab(oklab, w, h, tx, py), weight));
        }
        if x0 > margin_x * 0.5 {
            let px = (x0 - margin_x).max(0.0);
            out.push((px, ty, sample_patch_oklab(oklab, w, h, px, ty), weight));
        }
        if x1 < 1.0 - margin_x * 0.5 {
            let px = (x1 + margin_x).min(1.0);
            out.push((px, ty, sample_patch_oklab(oklab, w, h, px, ty), weight));
        }
    }
}

// ---- Face landmarks (top-left normalized [0..1]) ---------------------------------

/// Detected face contours in Mirume normalized top-left `[0..1]` picture coordinates.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DetectedFaceLandmarks {
    /// `[x, y, width, height]`, normalized `[0..1]`, top-left origin.
    pub bounding_box: [f32; 4],
    /// Closed face oval: jawline + synthesized forehead arc (matching `FaceMaskStore.swift`).
    pub face_contour: Vec<[f32; 2]>,
    pub left_eyebrow: Vec<[f32; 2]>,
    pub right_eyebrow: Vec<[f32; 2]>,
    pub left_eye: Vec<[f32; 2]>,
    pub right_eye: Vec<[f32; 2]>,
    pub left_pupil: Vec<[f32; 2]>,
    pub right_pupil: Vec<[f32; 2]>,
    pub nose: Vec<[f32; 2]>,
    pub nose_crest: Vec<[f32; 2]>,
    pub outer_lips: Vec<[f32; 2]>,
    pub inner_lips: Vec<[f32; 2]>,
    pub roll_rad: Option<f32>,
    pub yaw_rad: Option<f32>,
}

/// Converts a Vision/CoreGraphics bottom-left normalized bounding box `[x, y, w, h]`
/// into Mirume top-left normalized `[x, y, w, h]`.
#[inline]
pub fn vision_bbox_to_top_left(vx: f32, vy: f32, vw: f32, vh: f32) -> [f32; 4] {
    [vx, 1.0 - (vy + vh), vw, vh]
}

/// Maps a Vision `VNFaceLandmarkRegion2D.normalizedPoints` point (bottom-left `[0..1]`
/// inside `face_bbox_vision`) into full-image Mirume top-left normalized `[0..1]` coords.
#[inline]
pub fn vision_landmark_point_to_top_left(
    face_bbox_vision: [f32; 4],
    point_in_face_bbox: [f32; 2],
) -> [f32; 2] {
    let img_x = face_bbox_vision[0] + point_in_face_bbox[0] * face_bbox_vision[2];
    let img_y_vision = face_bbox_vision[1] + point_in_face_bbox[1] * face_bbox_vision[3];
    [img_x, 1.0 - img_y_vision]
}

/// Closes Vision's open cheek-to-chin-to-cheek `faceContour` by synthesizing a smooth
/// forehead arc above the eyebrows / top of the face bounding box (matching Swift
/// `FaceMaskStore.swift`'s upward-grown portrait oval).
///
/// All input and output coordinates are normalized `[0..1]`, origin top-left.
pub fn complete_face_oval(
    jawline: &[[f32; 2]],
    bbox_top_left: [f32; 4],
    left_eyebrow: &[[f32; 2]],
    right_eyebrow: &[[f32; 2]],
) -> Vec<[f32; 2]> {
    let [bx, by, bw, bh] = bbox_top_left;

    // Fallback: synthesize a 24-point oval from the face bounding box grown slightly
    // upward for the forehead (`dx: -0.04*w`, `dy: -0.06*h` as in `FaceMaskStore.swift`).
    if jawline.len() < 3 {
        let rx = (bw * 0.54).max(1e-4);
        let ry = (bh * 0.56).max(1e-4);
        let cx = bx + bw * 0.5;
        let cy = by + bh * 0.47;
        const STEPS: usize = 24;
        let mut oval = Vec::with_capacity(STEPS);
        for i in 0..STEPS {
            let theta = 2.0 * PI * (i as f32) / (STEPS as f32);
            oval.push([(cx + rx * theta.cos()).clamp(0.0, 1.0), (cy + ry * theta.sin()).clamp(0.0, 1.0)]);
        }
        return oval;
    }

    let p_start = jawline[0];
    let p_end = jawline[jawline.len() - 1];

    // Highest eyebrow point (smallest Y in top-left coords), if available.
    let min_brow_y = left_eyebrow
        .iter()
        .chain(right_eyebrow.iter())
        .map(|p| p[1])
        .reduce(f32::min);

    let bbox_forehead_top = by - bh * 0.06;
    let target_forehead_y = match min_brow_y {
        Some(brow_y) => bbox_forehead_top.min(brow_y - bh * 0.16),
        None => bbox_forehead_top,
    }
    .clamp(0.0, 1.0);

    let mid = [0.5 * (p_start[0] + p_end[0]), 0.5 * (p_start[1] + p_end[1])];
    let half_span = [0.5 * (p_start[0] - p_end[0]), 0.5 * (p_start[1] - p_end[1])];
    let span_len = (half_span[0] * half_span[0] + half_span[1] * half_span[1]).sqrt();

    // Pick the unit normal pointing upward (negative Y in top-left coordinates)
    // so head roll is preserved along the forehead arch.
    let up_normal = if span_len > 1e-5 {
        let ux = half_span[0] / span_len;
        let uy = half_span[1] / span_len;
        let cand_a = [-uy, ux];
        let cand_b = [uy, -ux];
        if cand_a[1] <= cand_b[1] { cand_a } else { cand_b }
    } else {
        [0.0, -1.0]
    };

    let rise = (mid[1] - target_forehead_y).max(bh * 0.14);

    const ARC_SEGMENTS: usize = 8;
    let mut closed = Vec::with_capacity(jawline.len() + ARC_SEGMENTS - 1);
    closed.extend_from_slice(jawline);

    // Walk from `p_end` (theta = 0) over the forehead crown (theta = PI/2) back to
    // `p_start` (theta = PI), emitting interior arc vertices.
    for k in 1..ARC_SEGMENTS {
        let theta = PI * (k as f32) / (ARC_SEGMENTS as f32);
        let c = theta.cos();
        let s = theta.sin();
        let x = (mid[0] - c * half_span[0] + s * rise * up_normal[0]).clamp(0.0, 1.0);
        let y = (mid[1] - c * half_span[1] + s * rise * up_normal[1]).clamp(0.0, 1.0);
        closed.push([x, y]);
    }

    closed
}

// ---- 768-d FeaturePrint (revision 2) ---------------------------------------------

/// 768-dimensional image embedding produced by `VNGenerateImageFeaturePrintRequest` revision 2.
#[derive(Clone, Debug, PartialEq)]
pub struct FeaturePrint768 {
    pub values: [f32; FEATURE_PRINT_DIM],
    pub revision: u32,
}

impl FeaturePrint768 {
    /// Creates a `FeaturePrint768` from an exact 768-element array.
    pub const fn new(values: [f32; FEATURE_PRINT_DIM], revision: u32) -> Self {
        Self { values, revision }
    }

    /// Adapts an arbitrary-length slice of floats into 768 dimensions:
    /// exact copy when `slice.len() == 768`, linear resampling if longer/shorter,
    /// and zero-filled when empty.
    pub fn from_slice_adapted(slice: &[f32], revision: u32) -> Self {
        let mut values = [0.0f32; FEATURE_PRINT_DIM];
        if slice.is_empty() {
            return Self { values, revision };
        }
        if slice.len() == FEATURE_PRINT_DIM {
            for (dst, &src) in values.iter_mut().zip(slice.iter()) {
                *dst = if src.is_finite() { src } else { 0.0 };
            }
            return Self { values, revision };
        }
        if slice.len() == 1 {
            values[0] = if slice[0].is_finite() { slice[0] } else { 0.0 };
            return Self { values, revision };
        }
        let max_src = (slice.len() - 1) as f32;
        let denom = (FEATURE_PRINT_DIM - 1) as f32;
        for (i, dst) in values.iter_mut().enumerate() {
            let pos = (i as f32 / denom) * max_src;
            let lo = pos.floor() as usize;
            let hi = (lo + 1).min(slice.len() - 1);
            let t = pos - lo as f32;
            let a = if slice[lo].is_finite() { slice[lo] } else { 0.0 };
            let b = if slice[hi].is_finite() { slice[hi] } else { 0.0 };
            *dst = a + (b - a) * t;
        }
        Self { values, revision }
    }

    /// Euclidean (L2) norm of the embedding.
    pub fn l2_norm(&self) -> f32 {
        let sum_sq: f64 = self.values.iter().map(|&v| (v as f64) * (v as f64)).sum();
        (sum_sq.sqrt()) as f32
    }

    /// Returns an L2-normalized copy (clamping divisor to `>= 1e-6`, matching
    /// Swift `LookMatchFeatures.decodeFeaturePrint`).
    pub fn l2_normalized(&self) -> Self {
        let mut out = self.clone();
        out.normalize_in_place();
        out
    }

    /// Normalizes this vector to unit L2 length in place.
    pub fn normalize_in_place(&mut self) {
        let inv = 1.0 / self.l2_norm().max(1e-6);
        for v in &mut self.values {
            *v *= inv;
        }
    }

    /// Cosine similarity in `[-1.0, 1.0]` (`0.0` if either vector has near-zero norm).
    pub fn cosine_similarity(&self, other: &Self) -> f32 {
        let mut dot = 0.0f64;
        let mut norm_a = 0.0f64;
        let mut norm_b = 0.0f64;
        for (&a, &b) in self.values.iter().zip(other.values.iter()) {
            let af = a as f64;
            let bf = b as f64;
            dot += af * bf;
            norm_a += af * af;
            norm_b += bf * bf;
        }
        let denom = (norm_a * norm_b).sqrt();
        if denom < 1e-12 {
            return 0.0;
        }
        (dot / denom).clamp(-1.0, 1.0) as f32
    }

    /// Packs the 768 values as little-endian IEEE 754 `f16` bytes (1536 bytes).
    pub fn to_f16_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(FEATURE_PRINT_DIM * 2);
        for &v in &self.values {
            out.extend_from_slice(&f16::from_f32(v).to_le_bytes());
        }
        out
    }

    /// Unpacks 1536 little-endian IEEE 754 `f16` bytes into a `FeaturePrint768`.
    pub fn from_f16_bytes(bytes: &[u8], revision: u32) -> MlResult<Self> {
        let expected = FEATURE_PRINT_DIM * 2;
        if bytes.len() != expected {
            return Err(MlError::Cache(format!(
                "invalid f16 feature print length: expected {expected} bytes, got {}",
                bytes.len()
            )));
        }
        let mut values = [0.0f32; FEATURE_PRINT_DIM];
        for (i, chunk) in bytes.as_chunks::<2>().0.iter().enumerate() {
            let v = f16::from_le_bytes(*chunk).to_f32();
            values[i] = if v.is_finite() { v } else { 0.0 };
        }
        Ok(Self { values, revision })
    }
}

#[derive(Serialize, Deserialize)]
struct FeaturePrintRepr {
    revision: u32,
    values: Vec<f32>,
}

impl Serialize for FeaturePrint768 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let repr = FeaturePrintRepr { revision: self.revision, values: self.values.to_vec() };
        repr.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FeaturePrint768 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let repr = FeaturePrintRepr::deserialize(deserializer)?;
        Ok(Self::from_slice_adapted(&repr.values, repr.revision))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference_linear_to_srgb_u8(linear: f32) -> u8 {
        let c = if linear.is_finite() { linear.clamp(0.0, 1.0) } else { 0.0 };
        let srgb = if c <= 0.003_130_8 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
        (srgb.clamp(0.0, 1.0) * 255.0).round() as u8
    }

    #[test]
    fn linear_to_srgb_lut_matches_exact_powf_within_one_lsb() {
        // Boundary and non-finite inputs.
        assert_eq!(linear_to_srgb_u8(0.0), 0);
        assert_eq!(linear_to_srgb_u8(1.0), 255);
        assert_eq!(linear_to_srgb_u8(-0.5), 0);
        assert_eq!(linear_to_srgb_u8(1.5), 255);
        assert_eq!(linear_to_srgb_u8(f32::NAN), 0);
        assert_eq!(linear_to_srgb_u8(f32::INFINITY), 0);
        assert_eq!(linear_to_srgb_u8(f32::NEG_INFINITY), 0);

        // Dense sweep across [0, 1] including the linear-segment knee near 0.0031308.
        let mut max_err = 0u8;
        const STEPS: usize = 100_000;
        for i in 0..=STEPS {
            let x = i as f32 / STEPS as f32;
            let got = linear_to_srgb_u8(x);
            let exact = reference_linear_to_srgb_u8(x);
            let err = got.abs_diff(exact);
            max_err = max_err.max(err);
            assert!(
                err <= 1,
                "LUT error {err} > 1 LSB at linear={x}: got={got}, exact={exact}"
            );
        }
        assert!(max_err <= 1);
    }
}
