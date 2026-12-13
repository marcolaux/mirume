//! Cross-platform vision data types: sRGB RGBA views, R8 masks, multi-instance
//! segmentation, top-left normalized face landmarks, and 768-d feature prints.

use std::collections::VecDeque;
use std::f32::consts::PI;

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
        if dst_w == width && dst_h == height {
            for i in 0..(width as usize * height as usize) {
                let s = i * 4;
                out[s] = linear_to_srgb_u8(linear[s]);
                out[s + 1] = linear_to_srgb_u8(linear[s + 1]);
                out[s + 2] = linear_to_srgb_u8(linear[s + 2]);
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
                out[dst_idx] = linear_to_srgb_u8((acc[0] * inv) as f32);
                out[dst_idx + 1] = linear_to_srgb_u8((acc[1] * inv) as f32);
                out[dst_idx + 2] = linear_to_srgb_u8((acc[2] * inv) as f32);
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

/// Encodes a single linear-light component `[0..1]` to 8-bit sRGB (IEC 61966-2-1).
#[inline]
pub fn linear_to_srgb_u8(linear: f32) -> u8 {
    let c = if linear.is_finite() { linear.clamp(0.0, 1.0) } else { 0.0 };
    let srgb = if c <= 0.003_130_8 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    unit_to_u8(srgb)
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

        // 3. Exclude every instance hit by a negative click.
        for &[nx, ny] in negative_pts {
            if let Some(idx) = self.hit_instance_index(nx, ny) {
                selected[idx] = false;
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

        combined.filter(|m| !m.is_empty())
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

/// Salient-region fallback used when interactive selection points miss all
/// detected foreground instances: grows a connected color-similar region from
/// `positive_pts`, excludes regions near `negative_pts`, and respects optional `bbox`.
pub fn salient_region_fallback(
    img: &Rgba8ImageView<'_>,
    positive_pts: &[[f32; 2]],
    negative_pts: &[[f32; 2]],
    bbox: Option<[f32; 4]>,
) -> MlResult<R8Mask> {
    img.validate()?;
    let w = img.width as usize;
    let h = img.height as usize;

    if positive_pts.is_empty() {
        if let Some([bx, by, bw, bh]) = bbox {
            let mut mask = R8Mask::empty(img.width, img.height);
            let x0 = ((bx.clamp(0.0, 1.0) * w as f32).floor() as usize).min(w);
            let y0 = ((by.clamp(0.0, 1.0) * h as f32).floor() as usize).min(h);
            let x1 = (((bx + bw).clamp(0.0, 1.0) * w as f32).ceil() as usize).min(w);
            let y1 = (((by + bh).clamp(0.0, 1.0) * h as f32).ceil() as usize).min(h);
            for y in y0..y1 {
                for x in x0..x1 {
                    mask.pixels[y * w + x] = 255;
                }
            }
            return Ok(mask);
        }
        return Ok(R8Mask::empty(img.width, img.height));
    }

    let neg_colors: Vec<[f32; 3]> = negative_pts
        .iter()
        .map(|&[nx, ny]| {
            let px = ((nx.clamp(0.0, 1.0) * w as f32) as u32).min(img.width - 1);
            let py = ((ny.clamp(0.0, 1.0) * h as f32) as u32).min(img.height - 1);
            let p = img.pixel(px, py);
            [p[0] as f32, p[1] as f32, p[2] as f32]
        })
        .collect();

    let mut mask = R8Mask::empty(img.width, img.height);
    let mut visited = vec![false; w * h];
    let mut queue = VecDeque::new();

    let (min_x, min_y, max_x, max_y) = if let Some([bx, by, bw, bh]) = bbox {
        (
            ((bx.clamp(0.0, 1.0) * w as f32).floor() as usize).min(w.saturating_sub(1)),
            ((by.clamp(0.0, 1.0) * h as f32).floor() as usize).min(h.saturating_sub(1)),
            (((bx + bw).clamp(0.0, 1.0) * w as f32).ceil() as usize).min(w),
            (((by + bh).clamp(0.0, 1.0) * h as f32).ceil() as usize).min(h),
        )
    } else {
        (0, 0, w, h)
    };

    const COLOR_TOL_SQ: f32 = 42.0 * 42.0;

    for &[px, py] in positive_pts {
        let sx = ((px.clamp(0.0, 1.0) * w as f32) as usize).min(w - 1);
        let sy = ((py.clamp(0.0, 1.0) * h as f32) as usize).min(h - 1);
        let seed_rgba = img.pixel(sx as u32, sy as u32);
        let seed_rgb = [seed_rgba[0] as f32, seed_rgba[1] as f32, seed_rgba[2] as f32];

        let start = sy * w + sx;
        if !visited[start] {
            visited[start] = true;
            queue.push_back((sx, sy));
        }

        while let Some((cx, cy)) = queue.pop_front() {
            let cur = img.pixel(cx as u32, cy as u32);
            let cur_rgb = [cur[0] as f32, cur[1] as f32, cur[2] as f32];
            let d_pos = rgb_dist_sq(cur_rgb, seed_rgb);
            if d_pos > COLOR_TOL_SQ {
                continue;
            }
            if neg_colors.iter().any(|&neg| rgb_dist_sq(cur_rgb, neg) < d_pos * 0.85) {
                continue;
            }
            let alpha = (1.0 - (d_pos / COLOR_TOL_SQ).sqrt() * 0.35).clamp(0.0, 1.0);
            let val = (alpha * 255.0).round() as u8;
            let idx = cy * w + cx;
            mask.pixels[idx] = mask.pixels[idx].max(val);

            let neighbors = [
                (cx.wrapping_sub(1), cy),
                (cx + 1, cy),
                (cx, cy.wrapping_sub(1)),
                (cx, cy + 1),
            ];
            for (nx, ny) in neighbors {
                if nx >= min_x && nx < max_x && ny >= min_y && ny < max_y {
                    let nidx = ny * w + nx;
                    if !visited[nidx] {
                        visited[nidx] = true;
                        queue.push_back((nx, ny));
                    }
                }
            }
        }
    }

    Ok(mask)
}

#[inline]
fn rgb_dist_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dr = a[0] - b[0];
    let dg = a[1] - b[1];
    let db = a[2] - b[2];
    dr * dr + dg * dg + db * db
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
