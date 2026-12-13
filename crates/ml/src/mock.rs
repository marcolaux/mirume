//! Deterministic cross-platform mock and fallback vision providers.
//!
//! [`DeterministicMockVision`] synthesizes crisp foreground/person masks from
//! high-contrast shapes, proportional face contours, deterministic 768-d
//! embeddings, and gradient-based horizon angles so downstream Develop and UI
//! tests run identically on macOS, Windows, and Linux CI.

use std::collections::VecDeque;

use sha2::{Digest, Sha256};

use crate::error::{MlError, MlResult};
use crate::traits::{
    FaceLandmarkProvider, FeaturePrintProvider, HorizonProvider, SegmentationProvider,
};
use crate::types::{
    DetectedFaceLandmarks, FEATURE_PRINT_DIM, FeaturePrint768, InstanceSegmentation, R8Mask,
    Rgba8ImageView, complete_face_oval, salient_region_fallback,
};

/// Alias for [`DeterministicMockVision`].
pub type MockVisionProvider = DeterministicMockVision;

/// Cross-platform fallback provider for platforms without a native vision runtime.
#[derive(Clone, Copy, Debug, Default)]
pub struct FallbackVisionProvider;

impl FallbackVisionProvider {
    pub const fn new() -> Self {
        Self
    }
}

impl SegmentationProvider for FallbackVisionProvider {
    fn segment_subject(&self, img: &Rgba8ImageView<'_>) -> MlResult<R8Mask> {
        img.validate()?;
        Err(MlError::Unsupported("native subject segmentation is unavailable on this platform".into()))
    }

    fn segment_people(&self, img: &Rgba8ImageView<'_>) -> MlResult<R8Mask> {
        img.validate()?;
        Err(MlError::Unsupported("native person segmentation is unavailable on this platform".into()))
    }

    fn segment_instances(&self, img: &Rgba8ImageView<'_>) -> MlResult<InstanceSegmentation> {
        img.validate()?;
        Err(MlError::Unsupported("native instance segmentation is unavailable on this platform".into()))
    }

    fn segment_selection(
        &self,
        img: &Rgba8ImageView<'_>,
        _positive_pts: &[[f32; 2]],
        _negative_pts: &[[f32; 2]],
        _bbox: Option<[f32; 4]>,
    ) -> MlResult<R8Mask> {
        img.validate()?;
        Err(MlError::Unsupported("native interactive selection is unavailable on this platform".into()))
    }
}

impl FaceLandmarkProvider for FallbackVisionProvider {
    fn detect_faces(&self, img: &Rgba8ImageView<'_>) -> MlResult<Vec<DetectedFaceLandmarks>> {
        img.validate()?;
        Err(MlError::Unsupported("native face landmark detection is unavailable on this platform".into()))
    }
}

impl FeaturePrintProvider for FallbackVisionProvider {
    fn extract_feature_print(&self, img: &Rgba8ImageView<'_>) -> MlResult<FeaturePrint768> {
        img.validate()?;
        Err(MlError::Unsupported("native feature print extraction is unavailable on this platform".into()))
    }
}

impl HorizonProvider for FallbackVisionProvider {
    fn detect_horizon_angle_deg(&self, img: &Rgba8ImageView<'_>) -> MlResult<Option<f64>> {
        img.validate()?;
        Err(MlError::Unsupported("native horizon detection is unavailable on this platform".into()))
    }
}

/// Deterministic CPU vision provider for unit tests, integration tests, and CI.
#[derive(Clone, Copy, Debug, Default)]
pub struct DeterministicMockVision;

impl DeterministicMockVision {
    pub const fn new() -> Self {
        Self
    }

    /// Estimates the background RGB color by averaging the image border pixels.
    fn estimate_border_rgb(img: &Rgba8ImageView<'_>) -> [f32; 3] {
        let w = img.width;
        let h = img.height;
        let mut sum = [0.0f64; 3];
        let mut count = 0u64;

        for x in 0..w {
            for y in [0, h - 1] {
                let p = img.pixel(x, y);
                sum[0] += p[0] as f64;
                sum[1] += p[1] as f64;
                sum[2] += p[2] as f64;
                count += 1;
            }
        }
        for y in 1..h.saturating_sub(1) {
            for x in [0, w - 1] {
                let p = img.pixel(x, y);
                sum[0] += p[0] as f64;
                sum[1] += p[1] as f64;
                sum[2] += p[2] as f64;
                count += 1;
            }
        }
        if count == 0 {
            return [0.0, 0.0, 0.0];
        }
        let inv = 1.0 / count as f64;
        [(sum[0] * inv) as f32, (sum[1] * inv) as f32, (sum[2] * inv) as f32]
    }

    fn compute_foreground_mask(img: &Rgba8ImageView<'_>) -> R8Mask {
        let bg = Self::estimate_border_rgb(img);
        let w = img.width as usize;
        let h = img.height as usize;
        let mut pixels = vec![0u8; w * h];

        for y in 0..h {
            let row = y * w;
            for x in 0..w {
                let p = img.pixel(x as u32, y as u32);
                let dr = p[0] as f32 - bg[0];
                let dg = p[1] as f32 - bg[1];
                let db = p[2] as f32 - bg[2];
                let dist = (dr * dr + dg * dg + db * db).sqrt();
                // Soft ramp between RGB distance 22 and 48.
                let alpha = ((dist - 22.0) / 26.0).clamp(0.0, 1.0);
                pixels[row + x] = (alpha * 255.0).round() as u8;
            }
        }
        R8Mask { width: img.width, height: img.height, pixels }
    }

    fn is_skin_pixel(rgba: [u8; 4]) -> bool {
        let r = rgba[0] as f32;
        let g = rgba[1] as f32;
        let b = rgba[2] as f32;
        r > 95.0 && g > 40.0 && b > 20.0 && r > g && r > b && (r - g) > 12.0 && (r - b) > 18.0
    }
}

impl SegmentationProvider for DeterministicMockVision {
    fn segment_subject(&self, img: &Rgba8ImageView<'_>) -> MlResult<R8Mask> {
        img.validate()?;
        Ok(Self::compute_foreground_mask(img))
    }

    fn segment_people(&self, img: &Rgba8ImageView<'_>) -> MlResult<R8Mask> {
        img.validate()?;
        let fg = Self::compute_foreground_mask(img);
        let instances = self.segment_instances(img)?;
        if instances.instances.is_empty() {
            return Ok(fg);
        }

        // Prefer instances that contain skin-toned pixels; otherwise return the
        // largest foreground instance so portrait tests with neutral figures still work.
        let mut person_mask = R8Mask::empty(img.width, img.height);
        let mut found_skin = false;
        let w = img.width as usize;
        let h = img.height as usize;

        for inst in &instances.instances {
            let mut skin_hits = 0usize;
            let mut fg_hits = 0usize;
            for y in 0..h {
                let row = y * w;
                for x in 0..w {
                    if inst.mask.pixels[row + x] >= 128 {
                        fg_hits += 1;
                        if Self::is_skin_pixel(img.pixel(x as u32, y as u32)) {
                            skin_hits += 1;
                        }
                    }
                }
            }
            if fg_hits > 0 && skin_hits * 20 >= fg_hits {
                found_skin = true;
                person_mask = person_mask.union(&inst.mask);
            }
        }

        if found_skin {
            return Ok(person_mask);
        }

        if let Some(largest) = instances
            .instances
            .iter()
            .max_by(|a, b| a.area_fraction.total_cmp(&b.area_fraction))
        {
            return Ok(largest.mask.clone());
        }

        Ok(fg)
    }

    fn segment_instances(&self, img: &Rgba8ImageView<'_>) -> MlResult<InstanceSegmentation> {
        img.validate()?;
        let fg = Self::compute_foreground_mask(img);
        let w = img.width as usize;
        let h = img.height as usize;
        let mut labels = vec![0u32; w * h];
        let mut next_id = 1u32;
        let mut component_masks: Vec<(u32, R8Mask)> = Vec::new();
        let mut queue = VecDeque::new();

        for sy in 0..h {
            for sx in 0..w {
                let start = sy * w + sx;
                if fg.pixels[start] < 128 || labels[start] != 0 {
                    continue;
                }
                let id = next_id;
                next_id += 1;
                labels[start] = id;
                queue.push_back((sx, sy));

                let mut comp_pixels = vec![0u8; w * h];
                let mut count = 0usize;

                while let Some((cx, cy)) = queue.pop_front() {
                    let idx = cy * w + cx;
                    comp_pixels[idx] = fg.pixels[idx];
                    count += 1;

                    let neighbors = [
                        (cx.wrapping_sub(1), cy),
                        (cx + 1, cy),
                        (cx, cy.wrapping_sub(1)),
                        (cx, cy + 1),
                    ];
                    for (nx, ny) in neighbors {
                        if nx < w && ny < h {
                            let nidx = ny * w + nx;
                            if fg.pixels[nidx] >= 64 && labels[nidx] == 0 {
                                labels[nidx] = id;
                                queue.push_back((nx, ny));
                            }
                        }
                    }
                }

                if count >= 4 {
                    component_masks.push((
                        id,
                        R8Mask { width: img.width, height: img.height, pixels: comp_pixels },
                    ));
                }
            }
        }

        Ok(InstanceSegmentation::from_masks(img.width, img.height, component_masks))
    }

    fn segment_selection(
        &self,
        img: &Rgba8ImageView<'_>,
        positive_pts: &[[f32; 2]],
        negative_pts: &[[f32; 2]],
        bbox: Option<[f32; 4]>,
    ) -> MlResult<R8Mask> {
        img.validate()?;
        let seg = self.segment_instances(img)?;
        if let Some(mask) = seg.select_with_prompts(positive_pts, negative_pts, bbox) {
            return Ok(mask);
        }
        salient_region_fallback(img, positive_pts, negative_pts, bbox)
    }
}

impl FaceLandmarkProvider for DeterministicMockVision {
    fn detect_faces(&self, img: &Rgba8ImageView<'_>) -> MlResult<Vec<DetectedFaceLandmarks>> {
        img.validate()?;
        let w = img.width as usize;
        let h = img.height as usize;

        // First look for a skin-tone region; fall back to the largest foreground shape
        // if no skin pixels exist (so synthetic grayscale/high-contrast portrait fixtures
        // also yield deterministic landmarks).
        let mut skin_mask = R8Mask::empty(img.width, img.height);
        let mut skin_count = 0usize;
        for y in 0..h {
            let row = y * w;
            for x in 0..w {
                if Self::is_skin_pixel(img.pixel(x as u32, y as u32)) {
                    skin_mask.pixels[row + x] = 255;
                    skin_count += 1;
                }
            }
        }

        let bbox_opt = if skin_count >= 16 {
            skin_mask.normalized_bounding_box(128, 0)
        } else {
            let fg = Self::compute_foreground_mask(img);
            fg.normalized_bounding_box(128, 0)
        };

        let Some(bbox) = bbox_opt else {
            return Ok(Vec::new());
        };
        let [bx, by, bw, bh] = bbox;
        if bw < 0.04 || bh < 0.04 {
            return Ok(Vec::new());
        }

        let pt = |fx: f32, fy: f32| -> [f32; 2] {
            [(bx + fx * bw).clamp(0.0, 1.0), (by + fy * bh).clamp(0.0, 1.0)]
        };

        let jawline = vec![
            pt(0.06, 0.36),
            pt(0.09, 0.56),
            pt(0.18, 0.75),
            pt(0.32, 0.90),
            pt(0.50, 0.98),
            pt(0.68, 0.90),
            pt(0.82, 0.75),
            pt(0.91, 0.56),
            pt(0.94, 0.36),
        ];
        let left_eyebrow = vec![pt(0.18, 0.29), pt(0.29, 0.25), pt(0.41, 0.28)];
        let right_eyebrow = vec![pt(0.59, 0.28), pt(0.71, 0.25), pt(0.82, 0.29)];
        let left_eye = vec![
            pt(0.21, 0.40),
            pt(0.30, 0.36),
            pt(0.40, 0.40),
            pt(0.30, 0.44),
        ];
        let right_eye = vec![
            pt(0.60, 0.40),
            pt(0.70, 0.36),
            pt(0.79, 0.40),
            pt(0.70, 0.44),
        ];
        let left_pupil = vec![pt(0.30, 0.40)];
        let right_pupil = vec![pt(0.70, 0.40)];
        let nose_crest = vec![pt(0.50, 0.38), pt(0.50, 0.50), pt(0.50, 0.61)];
        let nose = vec![
            pt(0.43, 0.60),
            pt(0.46, 0.64),
            pt(0.50, 0.65),
            pt(0.54, 0.64),
            pt(0.57, 0.60),
        ];
        let outer_lips = vec![
            pt(0.34, 0.76),
            pt(0.44, 0.72),
            pt(0.50, 0.74),
            pt(0.56, 0.72),
            pt(0.66, 0.76),
            pt(0.56, 0.84),
            pt(0.50, 0.85),
            pt(0.44, 0.84),
        ];
        let inner_lips = vec![
            pt(0.39, 0.77),
            pt(0.50, 0.75),
            pt(0.61, 0.77),
            pt(0.50, 0.80),
        ];
        let face_contour = complete_face_oval(&jawline, bbox, &left_eyebrow, &right_eyebrow);

        Ok(vec![DetectedFaceLandmarks {
            bounding_box: bbox,
            face_contour,
            left_eyebrow,
            right_eyebrow,
            left_eye,
            right_eye,
            left_pupil,
            right_pupil,
            nose,
            nose_crest,
            outer_lips,
            inner_lips,
            roll_rad: Some(0.0),
            yaw_rad: Some(0.0),
        }])
    }
}

impl FeaturePrintProvider for DeterministicMockVision {
    fn extract_feature_print(&self, img: &Rgba8ImageView<'_>) -> MlResult<FeaturePrint768> {
        img.validate()?;

        // Compute an 8x8 spatial grid of mean RGB (192 floats) + 4x4 RGB std (48 floats),
        // then deterministically project into 768 dimensions with SHA-256 hash mixing so
        // identical images yield identical vectors and distinct images separate cleanly.
        const GRID: usize = 8;
        let mut cell_rgb = [[0.0f32; 3]; GRID * GRID];
        let w = img.width as usize;
        let h = img.height as usize;

        for gy in 0..GRID {
            let y0 = gy * h / GRID;
            let y1 = ((gy + 1) * h / GRID).max(y0 + 1).min(h);
            for gx in 0..GRID {
                let x0 = gx * w / GRID;
                let x1 = ((gx + 1) * w / GRID).max(x0 + 1).min(w);
                let mut acc = [0.0f64; 3];
                let mut n = 0u64;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let p = img.pixel(x as u32, y as u32);
                        acc[0] += p[0] as f64 / 255.0;
                        acc[1] += p[1] as f64 / 255.0;
                        acc[2] += p[2] as f64 / 255.0;
                        n += 1;
                    }
                }
                let inv = if n > 0 { 1.0 / n as f64 } else { 0.0 };
                cell_rgb[gy * GRID + gx] =
                    [(acc[0] * inv) as f32, (acc[1] * inv) as f32, (acc[2] * inv) as f32];
            }
        }

        // Hash image summary for high-frequency deterministic detail.
        let mut hasher = Sha256::new();
        hasher.update(img.width.to_le_bytes());
        hasher.update(img.height.to_le_bytes());
        for rgb in &cell_rgb {
            for &c in rgb {
                hasher.update(((c * 255.0).round() as u8).to_le_bytes());
            }
        }
        let digest = hasher.finalize();

        let mut values = [0.0f32; FEATURE_PRINT_DIM];
        // First 192 slots: centered spatial RGB means.
        for (i, rgb) in cell_rgb.iter().enumerate() {
            values[i * 3] = rgb[0] - 0.5;
            values[i * 3 + 1] = rgb[1] - 0.5;
            values[i * 3 + 2] = rgb[2] - 0.5;
        }
        // Remaining 576 slots: deterministic pairwise harmonic combinations + hash seed.
        for (slot_idx, slot) in values.iter_mut().enumerate().skip(192) {
            let a = (slot_idx * 7) % 192;
            let b = (slot_idx * 13 + 5) % 192;
            let hash_byte = digest[slot_idx % digest.len()] as f32 / 255.0 - 0.5;
            let va = cell_rgb[a / 3][a % 3] - 0.5;
            let vb = cell_rgb[b / 3][b % 3] - 0.5;
            *slot = (va * 0.65 - vb * 0.55 + hash_byte * 0.15) * (1.0 + ((slot_idx % 5) as f32) * 0.05);
        }

        Ok(FeaturePrint768::new(values, 2).l2_normalized())
    }
}

impl HorizonProvider for DeterministicMockVision {
    fn detect_horizon_angle_deg(&self, img: &Rgba8ImageView<'_>) -> MlResult<Option<f64>> {
        img.validate()?;
        let w = img.width as usize;
        let h = img.height as usize;
        if w < 3 || h < 3 {
            return Ok(None);
        }

        let luma = |x: usize, y: usize| -> f64 {
            let p = img.pixel(x as u32, y as u32);
            0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64
        };

        let mut sum_cos2 = 0.0f64;
        let mut sum_sin2 = 0.0f64;
        let mut total_energy = 0.0f64;

        for y in 1..(h - 1) {
            for x in 1..(w - 1) {
                let gx = -luma(x - 1, y - 1) + luma(x + 1, y - 1) - 2.0 * luma(x - 1, y)
                    + 2.0 * luma(x + 1, y)
                    - luma(x - 1, y + 1)
                    + luma(x + 1, y + 1);
                let gy = -luma(x - 1, y - 1) - 2.0 * luma(x, y - 1) - luma(x + 1, y - 1)
                    + luma(x - 1, y + 1)
                    + 2.0 * luma(x, y + 1)
                    + luma(x + 1, y + 1);
                let mag = (gx * gx + gy * gy).sqrt();
                if mag < 15.0 {
                    continue;
                }
                // Edge tangent is perpendicular to gradient: (-gy, gx).
                let theta = gx.atan2(-gy);
                // Keep near-horizontal edges (within ±35 deg) for horizon estimation.
                let deg = theta.to_degrees();
                if deg.abs() <= 35.0 {
                    sum_cos2 += mag * (2.0 * theta).cos();
                    sum_sin2 += mag * (2.0 * theta).sin();
                    total_energy += mag;
                }
            }
        }

        if total_energy < 1e-3 {
            return Ok(None);
        }
        let angle_rad = 0.5 * sum_sin2.atan2(sum_cos2);
        Ok(Some(angle_rad.to_degrees()))
    }
}
