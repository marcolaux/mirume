//! Headless Develop, ML Vision, LookMatch, Film LUTs, Solvers, Styles,
//! `.cube` LUT export, and Multi-Recipe `ExportPlan` services for `mirume-session`.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mirume_core::CommandError;
use mirume_db::EditStyleRecord;
use mirume_develop::export_plan::{ExportPlan, ExportPlanItem, ExportPlanReport, ExportPreset};
use mirume_develop::look_match::{
    LookMatchFeatures, LookMatchModel, LookMatchPicture, LookMatchReferenceProfile, LookMatchTake,
    ReferenceLookStore, SavedReferenceLook,
};
use mirume_develop::lut::{ExportLutOptions, FilmLutMeta, FilmLutRegistry, LutResolver, write_export_lut};
use mirume_develop::masks::{ExternalMask, linear_rgb_to_oklab, sample_color_range_from_patch};
use mirume_develop::optics::estimate_auto_straighten;
use mirume_develop::portrait::{FaceLandmarks, PortraitSliders, rasterize_face_external_mask};
pub use mirume_develop::solvers::{
    LinearPixelSlice, estimate_auto_wb_relative, pick_white_balance_relative,
};
use mirume_develop::solvers::{pick_white_balance, solve_auto_light};
use mirume_develop::{
    ColorRange, EditRecipe, EditStyle, FacePart, FaceRegion, NormalizedPoint, NormalizedRect, StyleFile, StyleKind,
    WhiteBalance,
};
use mirume_fsio::write::WriteGate;
use mirume_ml::{
    AiMaskCache, CachedVisionService, DetectedFaceLandmarks, Rgba8ImageView, VisionBackend,
};

use crate::{Session, SessionHandles, db_error};

/// AI mask request kinds evaluated through [`CachedVisionService`] or portrait face rasterization.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionAiMaskKind {
    Subject,
    People,
    Select { positive: Vec<[f32; 2]>, negative: Vec<[f32; 2]>, bbox: Option<[f32; 4]> },
    Face(FacePart),
}

/// Converts [`mirume_ml::DetectedFaceLandmarks`] into [`mirume_develop::portrait::FaceLandmarks`].
pub fn convert_detected_faces(faces: &[DetectedFaceLandmarks]) -> Vec<FaceLandmarks> {
    let pts = |src: &[[f32; 2]]| -> Vec<NormalizedPoint> {
        src.iter().map(|&[x, y]| NormalizedPoint { x: f64::from(x), y: f64::from(y) }).collect()
    };
    let pupil = |src: &[[f32; 2]]| -> Option<NormalizedPoint> {
        if src.is_empty() {
            return None;
        }
        let n = src.len() as f64;
        let (sx, sy) = src.iter().fold((0.0f64, 0.0f64), |(ax, ay), &[x, y]| (ax + f64::from(x), ay + f64::from(y)));
        Some(NormalizedPoint { x: sx / n, y: sy / n })
    };
    faces
        .iter()
        .map(|f| FaceLandmarks {
            bounds: NormalizedRect::new(
                f64::from(f.bounding_box[0]),
                f64::from(f.bounding_box[1]),
                f64::from(f.bounding_box[2]),
                f64::from(f.bounding_box[3]),
            ),
            face_oval: pts(&f.face_contour),
            left_eyebrow: pts(&f.left_eyebrow),
            right_eyebrow: pts(&f.right_eyebrow),
            left_eye: pts(&f.left_eye),
            right_eye: pts(&f.right_eye),
            left_pupil: pupil(&f.left_pupil),
            right_pupil: pupil(&f.right_pupil),
            nose: pts(&f.nose),
            outer_lips: pts(&f.outer_lips),
            inner_lips: pts(&f.inner_lips),
        })
        .collect()
}

/// Computes an automatic white balance estimate from a linear RGBA frame using
/// luminance-weighted neutral highlight/midtone Gray-World averaging fed into
/// the exact 2×2 Newton-Raphson [`pick_white_balance`] solver.
pub fn estimate_auto_wb(
    linear_rgba: &[[f32; 4]],
    width: u32,
    height: u32,
    current_wb: Option<WhiteBalance>,
) -> WhiteBalance {
    if linear_rgba.is_empty() || width == 0 || height == 0 {
        return current_wb.unwrap_or(WhiteBalance {
            temperature: Some(WhiteBalance::NEUTRAL_TEMP),
            tint: Some(0.0),
        });
    }
    let step = width.max(height).div_ceil(128).max(1) as usize;
    let mut sum = [0.0f64; 3];
    let mut weight_sum = 0.0f64;
    for y in (0..height as usize).step_by(step) {
        for x in (0..width as usize).step_by(step) {
            let p = linear_rgba[y * width as usize + x];
            let r = f64::from(p[0].max(0.0));
            let g = f64::from(p[1].max(0.0));
            let b = f64::from(p[2].max(0.0));
            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            if max_c < 0.02 || max_c > 0.96 {
                continue;
            }
            // Favor less saturated pixels (neutral gray/white surfaces) smoothly.
            let sat = (max_c - min_c) / max_c.max(1e-6);
            let w = (1.0 - sat * 0.85).max(0.05);
            sum[0] += r * w;
            sum[1] += g * w;
            sum[2] += b * w;
            weight_sum += w;
        }
    }
    if weight_sum <= 1e-6 {
        return current_wb.unwrap_or(WhiteBalance {
            temperature: Some(WhiteBalance::NEUTRAL_TEMP),
            tint: Some(0.0),
        });
    }
    let avg = [(sum[0] / weight_sum) as f32, (sum[1] / weight_sum) as f32, (sum[2] / weight_sum) as f32];
    pick_white_balance(avg, current_wb)
}

/// Samples a 5×5 linear RGB patch around normalized `point` (top-left `[0..1]`).
pub fn sample_linear_patch(
    linear_rgba: &[[f32; 4]],
    width: u32,
    height: u32,
    point: NormalizedPoint,
) -> Vec<[f32; 3]> {
    if linear_rgba.is_empty() || width == 0 || height == 0 {
        return Vec::new();
    }
    let cx = ((point.x.clamp(0.0, 1.0) * f64::from(width - 1)).round() as i32).clamp(0, width as i32 - 1);
    let cy = ((point.y.clamp(0.0, 1.0) * f64::from(height - 1)).round() as i32).clamp(0, height as i32 - 1);
    let mut patch = Vec::with_capacity(25);
    for dy in -2..=2 {
        for dx in -2..=2 {
            let x = (cx + dx).clamp(0, width as i32 - 1) as usize;
            let y = (cy + dy).clamp(0, height as i32 - 1) as usize;
            let p = linear_rgba[y * width as usize + x];
            patch.push([p[0].max(0.0), p[1].max(0.0), p[2].max(0.0)]);
        }
    }
    patch
}

/// Picks neutral white balance from a 5×5 patch at `point`.
pub fn pick_white_balance_at(
    linear_rgba: &[[f32; 4]],
    width: u32,
    height: u32,
    point: NormalizedPoint,
    current_wb: Option<WhiteBalance>,
) -> WhiteBalance {
    let patch = sample_linear_patch(linear_rgba, width, height, point);
    if patch.is_empty() {
        return pick_white_balance([0.5, 0.5, 0.5], current_wb);
    }
    let n = patch.len() as f32;
    let sum = patch.iter().fold([0.0f32; 3], |acc, c| [acc[0] + c[0], acc[1] + c[1], acc[2] + c[2]]);
    pick_white_balance([sum[0] / n, sum[1] / n, sum[2] / n], current_wb)
}

/// Picks as-shot-relative neutral white balance from a 5×5 patch at `pt`, accepting
/// both `&[f32]` (flat 3-channel RGB or 4-channel RGBA) and `&[[f32; 4]]`.
pub fn pick_white_balance_at_relative<P: LinearPixelSlice + ?Sized>(
    linear_rgb: &P,
    width: u32,
    height: u32,
    pt: NormalizedPoint,
    current: Option<WhiteBalance>,
    as_shot_wb: Option<(f64, f64)>,
) -> WhiteBalance {
    let total_pixels = (width as usize).saturating_mul(height as usize);
    if width == 0 || height == 0 || linear_rgb.pixel_rgb(0, total_pixels).is_none() {
        return pick_white_balance_relative([0.5, 0.5, 0.5], current, as_shot_wb);
    }
    let cx = ((pt.x.clamp(0.0, 1.0) * f64::from(width - 1)).round() as i32).clamp(0, width as i32 - 1);
    let cy = ((pt.y.clamp(0.0, 1.0) * f64::from(height - 1)).round() as i32).clamp(0, height as i32 - 1);
    let mut sum = [0.0f32; 3];
    let mut count = 0usize;
    for dy in -2..=2 {
        for dx in -2..=2 {
            let x = (cx + dx).clamp(0, width as i32 - 1) as usize;
            let y = (cy + dy).clamp(0, height as i32 - 1) as usize;
            if let Some(p) = linear_rgb.pixel_rgb(y * width as usize + x, total_pixels) {
                sum[0] += p[0].max(0.0);
                sum[1] += p[1].max(0.0);
                sum[2] += p[2].max(0.0);
                count += 1;
            }
        }
    }
    if count == 0 {
        return pick_white_balance_relative([0.5, 0.5, 0.5], current, as_shot_wb);
    }
    let n = count as f32;
    pick_white_balance_relative([sum[0] / n, sum[1] / n, sum[2] / n], current, as_shot_wb)
}

/// Samples a `ColorRange` mask definition in OKLab from a 5×5 patch at `point`.
pub fn sample_color_range_at(
    linear_rgba: &[[f32; 4]],
    width: u32,
    height: u32,
    point: NormalizedPoint,
) -> ColorRange {
    let patch = sample_linear_patch(linear_rgba, width, height, point);
    let oklab: Vec<[f32; 3]> = patch.into_iter().map(linear_rgb_to_oklab).collect();
    sample_color_range_from_patch(&oklab)
}

/// Computes an automatic exposure/contrast/highlights/shadows recipe from linear RGBA pixels
/// without touching [`Session`] state (lock-free, safe to run on interactive worker threads).
pub fn solve_auto_light_for_pixels(
    linear_rgba: &[[f32; 4]],
    width: u32,
    height: u32,
    base: &EditRecipe,
) -> EditRecipe {
    let (exp, hdr) = solve_auto_light(linear_rgba, width, height);
    let mut out = base.clone();
    let mut e = out.exposure.unwrap_or_default();
    e.exposure = exp.exposure;
    e.contrast = exp.contrast;
    out.exposure = Some(e);
    let mut h = out.high_dynamic_range.unwrap_or_default();
    h.highlights = hdr.highlights;
    h.shadows = hdr.shadows;
    out.high_dynamic_range = Some(h);
    out.normalized()
}

/// Estimates an automatic straighten angle (in degrees) from linear RGBA pixels without
/// touching [`Session`] state (lock-free, safe to run on interactive worker threads).
pub fn estimate_auto_straighten_for_pixels(
    linear_rgba: &[[f32; 4]],
    width: u32,
    height: u32,
) -> Option<f64> {
    estimate_auto_straighten(linear_rgba, width, height)
}

impl Session {
    // ---- Bundled Film LUTs, Vision Service & Reference Looks ----

    pub fn film_lut_registry(&self) -> Option<&Arc<FilmLutRegistry>> {
        self.film_luts.as_ref()
    }

    pub fn film_luts(&self) -> &[FilmLutMeta] {
        self.film_luts.as_deref().map_or(&[], FilmLutRegistry::entries)
    }

    pub fn set_vision_service(&mut self, service: Arc<CachedVisionService>) {
        *self.vision.lock().unwrap_or_else(|e| e.into_inner()) = Some(service);
    }

    /// Returns (initializing lazily if needed) the session's [`CachedVisionService`].
    pub fn vision_service(&mut self) -> Arc<CachedVisionService> {
        self.handles().vision_service()
    }

    /// Configures a deterministic mock vision backend (for headless tests and CI).
    pub fn use_mock_vision(&mut self) -> Arc<CachedVisionService> {
        let cache = AiMaskCache::open_in_memory().expect("in-memory AiMaskCache");
        let svc = Arc::new(CachedVisionService::new(VisionBackend::mock(), cache));
        *self.vision.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&svc));
        svc
    }

    pub fn set_reference_look_store(&mut self, store: ReferenceLookStore) {
        self.reference_looks = Some(Arc::new(store));
    }

    pub fn saved_reference_looks(&self) -> Vec<SavedReferenceLook> {
        self.reference_looks.as_deref().map(ReferenceLookStore::list).unwrap_or_default()
    }

    pub fn load_reference_look_profile(&self, id: &str) -> Option<LookMatchReferenceProfile> {
        self.reference_looks.as_deref()?.load_profile(id)
    }

    pub fn look_match_model(&mut self) -> Result<Arc<LookMatchModel>, CommandError> {
        self.handles().look_match_model()
    }

    // ---- Solvers & Portrait Sync ----

    pub fn solve_auto_light_for_pixels(
        &self,
        linear_rgba: &[[f32; 4]],
        width: u32,
        height: u32,
        base: &EditRecipe,
    ) -> EditRecipe {
        solve_auto_light_for_pixels(linear_rgba, width, height, base)
    }

    pub fn estimate_auto_straighten_for_pixels(
        &self,
        linear_rgba: &[[f32; 4]],
        width: u32,
        height: u32,
    ) -> Option<f64> {
        estimate_auto_straighten_for_pixels(linear_rgba, width, height)
    }

    /// Synchronizes [`PortraitSliders`] into `"Portrait · …"` mask layers on `file_key` and persists.
    pub fn sync_portrait_sliders(
        &mut self,
        file_key: i64,
        sliders: &PortraitSliders,
        face: Option<i32>,
    ) -> Result<EditRecipe, CommandError> {
        let mut recipe = self.current_recipe(file_key);
        sliders.sync_into_recipe(&mut recipe, face);
        let norm = recipe.normalized();
        self.set_recipe(file_key, norm.clone())?;
        Ok(norm)
    }

    // ---- AI Vision Masks & Faces ----

    pub fn detect_faces_for_image(
        &mut self,
        source_hash: &str,
        orientation: u8,
        image: &Rgba8ImageView<'_>,
    ) -> Result<Vec<DetectedFaceLandmarks>, CommandError> {
        self.handles().detect_faces_for_image(source_hash, orientation, image)
    }

    pub fn compute_ai_mask(
        &mut self,
        source_hash: &str,
        orientation: u8,
        image: &Rgba8ImageView<'_>,
        request: &SessionAiMaskKind,
    ) -> Result<ExternalMask, CommandError> {
        self.handles().compute_ai_mask(source_hash, orientation, image, request)
    }

    // ---- LookMatch 3 Takes & Reference Look Store ----

    pub fn extract_reference_look(
        &mut self,
        source_hash: &str,
        orientation: u8,
        ref_image: &Rgba8ImageView<'_>,
    ) -> LookMatchReferenceProfile {
        self.handles().extract_reference_look(source_hash, orientation, ref_image)
    }

    pub fn predict_look_match_takes(
        &mut self,
        profile: &LookMatchReferenceProfile,
        reference_name: &str,
        target_hash: &str,
        target_orientation: u8,
        target_image: &Rgba8ImageView<'_>,
        base_recipe: &EditRecipe,
    ) -> Result<HashMap<LookMatchTake, EditRecipe>, CommandError> {
        self.handles().predict_look_match_takes(
            profile,
            reference_name,
            target_hash,
            target_orientation,
            target_image,
            base_recipe,
        )
    }

    pub fn save_reference_look(
        &mut self,
        name: &str,
        profile: &LookMatchReferenceProfile,
        take: LookMatchTake,
    ) -> Result<SavedReferenceLook, CommandError> {
        self.handles().save_reference_look(name, profile, take)
    }

    pub fn delete_reference_look(&mut self, id: &str) -> Result<(), CommandError> {
        self.handles().delete_reference_look(id)
    }

    // ---- .mirumestyle Import/Export, .cube LUT Export & Multi-Recipe ExportPlan ----

    pub fn import_style_file(&mut self, path: &Path) -> Result<EditStyleRecord, CommandError> {
        self.handles().import_style_file(path)
    }

    pub fn export_style_file(&self, style_id: &str, dest_dir: &Path) -> Result<PathBuf, CommandError> {
        self.handles().export_style_file(style_id, dest_dir)
    }

    pub fn export_cube_lut(
        &mut self,
        file_key: i64,
        dest: &Path,
        options: &ExportLutOptions,
    ) -> Result<(usize, Vec<String>), CommandError> {
        let recipe = self.current_recipe(file_key);
        let gate = self.export_gate_for(dest)?;
        let resolver: Option<&dyn LutResolver> = self.film_luts.as_deref().map(|r| r as &dyn LutResolver);
        write_export_lut(dest, &recipe, options, resolver, &gate).map_err(|e| CommandError::Failed(e.to_string()))
    }

    /// Executes a Capture One–style Multi-Recipe [`ExportPlan`] strictly through a [`WriteGate`]
    /// that protects every library source root and allows only the chosen destination folder(s).
    pub fn execute_multi_recipe_export(
        &self,
        items: Vec<ExportPlanItem>,
        presets: Vec<ExportPreset>,
        chosen_folder: Option<&Path>,
    ) -> Result<ExportPlanReport, CommandError> {
        let plan = ExportPlan::build(items, presets, chosen_folder).map_err(|e| CommandError::Failed(e.to_string()))?;
        let gate = WriteGate::new();
        for root in &self.roots {
            let _ = gate.protect(root);
        }
        if let Some(dir) = chosen_folder {
            gate.allow(dir).map_err(|e| CommandError::Failed(e.to_string()))?;
            if !dir.exists() {
                gate.create_allowed_root(dir).map_err(|e| CommandError::Failed(e.to_string()))?;
            }
        }
        for entry in &plan.entries {
            if let Some(parent) = entry.destination_path.parent() {
                gate.allow(parent).map_err(|e| CommandError::Failed(e.to_string()))?;
                if !parent.exists() {
                    let _ = gate.create_allowed_root(parent);
                }
            }
        }
        plan.execute(&gate, None).map_err(|e| CommandError::Failed(e.to_string()))
    }

    /// Returns the LibRaw backend version when linked (or `None` when built without `libraw`).
    pub fn raw_decoder_version(&self) -> Option<&'static str> {
        mirume_raw::libraw_version()
    }

    fn export_gate_for(&self, target: &Path) -> Result<WriteGate, CommandError> {
        self.handles().export_gate_for(target)
    }
}

impl SessionHandles {
    pub fn vision_service(&self) -> Arc<CachedVisionService> {
        let mut guard = self.vision.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(svc) = guard.as_ref() {
            return Arc::clone(svc);
        }
        let cache = self
            .thumbs
            .path()
            .and_then(|p| AiMaskCache::open(p, &self.gate).ok())
            .unwrap_or_else(|| AiMaskCache::open_in_memory().expect("in-memory AiMaskCache"));
        let svc = Arc::new(CachedVisionService::new(VisionBackend::platform_default(), cache));
        *guard = Some(Arc::clone(&svc));
        svc
    }

    pub fn look_match_model(&self) -> Result<Arc<LookMatchModel>, CommandError> {
        let mut guard = self.look_match_model.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = guard.as_ref() {
            return Ok(Arc::clone(m));
        }
        let model = Arc::new(
            LookMatchModel::load_default().map_err(|e| CommandError::Failed(format!("LookMatch model: {e}")))?,
        );
        *guard = Some(Arc::clone(&model));
        Ok(model)
    }

    pub fn saved_reference_looks(&self) -> Vec<SavedReferenceLook> {
        self.reference_looks.as_deref().map(ReferenceLookStore::list).unwrap_or_default()
    }

    pub fn load_reference_look_profile(&self, id: &str) -> Option<LookMatchReferenceProfile> {
        self.reference_looks.as_deref()?.load_profile(id)
    }

    pub fn detect_faces_for_image(
        &self,
        source_hash: &str,
        orientation: u8,
        image: &Rgba8ImageView<'_>,
    ) -> Result<Vec<DetectedFaceLandmarks>, CommandError> {
        let svc = self.vision_service();
        svc.detect_faces(source_hash, orientation, image)
            .map_err(|e| CommandError::Failed(e.to_string()))
    }

    pub fn compute_ai_mask(
        &self,
        source_hash: &str,
        orientation: u8,
        image: &Rgba8ImageView<'_>,
        request: &SessionAiMaskKind,
    ) -> Result<ExternalMask, CommandError> {
        let svc = self.vision_service();
        match request {
            SessionAiMaskKind::Subject => {
                let m = svc
                    .segment_subject(source_hash, orientation, image)
                    .map_err(|e| CommandError::Failed(e.to_string()))?;
                Ok(ExternalMask::new(m.width, m.height, m.pixels))
            }
            SessionAiMaskKind::People => {
                let m = svc
                    .segment_people(source_hash, orientation, image)
                    .map_err(|e| CommandError::Failed(e.to_string()))?;
                Ok(ExternalMask::new(m.width, m.height, m.pixels))
            }
            SessionAiMaskKind::Select { positive, negative, bbox } => {
                let m = svc
                    .segment_selection(source_hash, orientation, image, positive, negative, *bbox)
                    .map_err(|e| CommandError::Failed(e.to_string()))?;
                Ok(ExternalMask::new(m.width, m.height, m.pixels))
            }
            SessionAiMaskKind::Face(part) => {
                let detected = svc
                    .detect_faces(source_hash, orientation, image)
                    .map_err(|e| CommandError::Failed(e.to_string()))?;
                let converted = convert_detected_faces(&detected);
                let region = FaceRegion { part: *part, face: None };
                Ok(rasterize_face_external_mask(&converted, region, image.width, image.height))
            }
        }
    }

    pub fn extract_reference_look(
        &self,
        source_hash: &str,
        orientation: u8,
        ref_image: &Rgba8ImageView<'_>,
    ) -> LookMatchReferenceProfile {
        let svc = self.vision_service();
        let fp = svc.extract_feature_print(source_hash, orientation, ref_image).ok().map(|f| f.values);
        let faces: Vec<NormalizedRect> = svc
            .detect_faces(source_hash, orientation, ref_image)
            .unwrap_or_default()
            .into_iter()
            .map(|f| {
                NormalizedRect::new(
                    f64::from(f.bounding_box[0]),
                    f64::from(f.bounding_box[1]),
                    f64::from(f.bounding_box[2]),
                    f64::from(f.bounding_box[3]),
                )
            })
            .collect();
        let pic = LookMatchPicture::from_srgb_rgba8(ref_image.width, ref_image.height, ref_image.data, 256);
        LookMatchFeatures::extract_reference_profile(&pic, &faces, fp)
    }

    pub fn predict_look_match_takes(
        &self,
        profile: &LookMatchReferenceProfile,
        reference_name: &str,
        target_hash: &str,
        target_orientation: u8,
        target_image: &Rgba8ImageView<'_>,
        base_recipe: &EditRecipe,
    ) -> Result<HashMap<LookMatchTake, EditRecipe>, CommandError> {
        let model = self.look_match_model()?;
        let svc = self.vision_service();
        let target_faces: Vec<NormalizedRect> = svc
            .detect_faces(target_hash, target_orientation, target_image)
            .unwrap_or_default()
            .into_iter()
            .map(|f| {
                NormalizedRect::new(
                    f64::from(f.bounding_box[0]),
                    f64::from(f.bounding_box[1]),
                    f64::from(f.bounding_box[2]),
                    f64::from(f.bounding_box[3]),
                )
            })
            .collect();
        let pic = LookMatchPicture::from_srgb_rgba8(target_image.width, target_image.height, target_image.data, 256);
        let takes = model.predict_all_takes(profile, reference_name, &pic, &target_faces, base_recipe);
        Ok(takes.into_iter().collect())
    }

    pub fn save_reference_look(
        &self,
        name: &str,
        profile: &LookMatchReferenceProfile,
        take: LookMatchTake,
    ) -> Result<SavedReferenceLook, CommandError> {
        let store = self
            .reference_looks
            .as_deref()
            .ok_or_else(|| CommandError::Failed("reference look store not configured".into()))?;
        let saved = store
            .save(name, take, profile, mirume_db::now())
            .map_err(|e| CommandError::Failed(e.to_string()))?;
        self.bump_revision();
        Ok(saved)
    }

    pub fn delete_reference_look(&self, id: &str) -> Result<(), CommandError> {
        let store = self
            .reference_looks
            .as_deref()
            .ok_or_else(|| CommandError::Failed("reference look store not configured".into()))?;
        store.delete(id).map_err(|e| CommandError::Failed(e.to_string()))?;
        self.bump_revision();
        Ok(())
    }

    pub fn import_style_file(&self, path: &Path) -> Result<EditStyleRecord, CommandError> {
        let bytes = std::fs::read(path).map_err(|e| CommandError::Failed(format!("read {}: {e}", path.display())))?;
        let style = StyleFile::decode(&bytes).map_err(|e| CommandError::Failed(e.to_string()))?;
        let recipe_bytes = style
            .recipe
            .canonical_json_bytes()
            .map_err(|e| CommandError::Failed(e.to_string()))?;
        let rec = self
            .library
            .create_edit_style(&style.name, style.kind.as_str(), &recipe_bytes)
            .map_err(db_error)?;
        self.bump_revision();
        Ok(rec)
    }

    pub fn export_style_file(&self, style_id: &str, dest_dir: &Path) -> Result<PathBuf, CommandError> {
        let styles = self.library.edit_styles().map_err(db_error)?;
        let Some(rec) = styles.into_iter().find(|s| s.id == style_id) else {
            return Err(CommandError::BadArguments(format!("unknown style {style_id}")));
        };
        let recipe = EditRecipe::from_json_bytes(&rec.recipe).unwrap_or_default();
        let kind = StyleKind::from_raw(&rec.kind).unwrap_or(StyleKind::Style);
        let style = EditStyle { id: rec.id, name: rec.name, kind, recipe, sort_index: 0 };
        let encoded = StyleFile::encode(&style).map_err(|e| CommandError::Failed(e.to_string()))?;
        let target = if dest_dir.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("mirumestyle")) {
            dest_dir.to_path_buf()
        } else {
            dest_dir.join(StyleFile::file_name(&style))
        };
        let gate = self.export_gate_for(&target)?;
        let mut f = gate.create_new(&target).map_err(|e| CommandError::Failed(e.to_string()))?;
        f.write_all(&encoded).map_err(|e| CommandError::Failed(e.to_string()))?;
        f.sync_all().map_err(|e| CommandError::Failed(e.to_string()))?;
        Ok(target)
    }

    fn export_gate_for(&self, target: &Path) -> Result<WriteGate, CommandError> {
        let gate = WriteGate::new();
        if let Ok(roots) = self.library.roots() {
            for r in roots {
                let _ = gate.protect(Path::new(&r.path));
            }
        }
        let parent = target.parent().unwrap_or_else(|| Path::new("."));
        gate.allow(parent).map_err(|e| CommandError::Failed(e.to_string()))?;
        if !parent.exists() {
            gate.create_allowed_root(parent).map_err(|e| CommandError::Failed(e.to_string()))?;
        }
        Ok(gate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_white_balance_at_relative_preserves_as_shot_neutral() {
        let as_shot = Some((3200.0, 12.0));
        let pt = NormalizedPoint { x: 0.5, y: 0.5 };

        let flat_rgb = vec![0.20f32; 8 * 8 * 3];
        let wb_flat = pick_white_balance_at_relative(flat_rgb.as_slice(), 8, 8, pt, None, as_shot);
        assert!((wb_flat.temperature.unwrap() - 3200.0).abs() <= 15.0);
        assert!((wb_flat.tint.unwrap() - 12.0).abs() <= 1.0);

        let rgba = vec![[0.20f32, 0.20, 0.20, 1.0]; 8 * 8];
        let wb_rgba = pick_white_balance_at_relative(&rgba, 8, 8, pt, None, as_shot);
        assert_eq!(wb_flat, wb_rgba);
    }
}
