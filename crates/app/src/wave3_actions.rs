//! Wave-3 helpers for `mirume-app`:
//! - Preview decoding to linear RGBA f32 + sRGB RGBA8 for solvers / AI / LookMatch
//! - Unified `CombinedLutResolver` (`FilmLutRegistry` + persistent user `.cube` LUTs) & stock notes
//! - Cached AI / Face mask rehydration from `thumbs.sqlite` `ai_mask_cache`
//! - Pressure-sensitive `BrushDab` & `PickSkinToneAt` mutation onto `EditRecipe`
//! - 4-slot `.cube` LUT assignment (`EditRecipe::luts`)
//! - Lazy context-complete Capture One–style Multi-Recipe `ExportPlan` background runner (gated via `WriteGate`)
//! - View-model builders for `FilmLutUi`, `FilmLutNotesUi`, `ReferenceLookUi`, `CameraCardUi`, `DuplicateGroupUi`
//! - File-type classifier for CLI args, window drops, and macOS Dock `kAEOpenDocuments`

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use mirume_core::MediaKind;
use mirume_db::Library;
use mirume_db::duplicates::DuplicateGroup;
use mirume_develop::export_plan::{
    ExportPlan, ExportPlanItem, ExportPresetLibrary, ExportSource, TemplateValues,
};
use mirume_develop::lut::{CubeLut, FilmLutRegistry, LutResolver, MemoryLutResolver, bundled_film_luts};
use mirume_develop::masks::{ExternalMask, ExternalMaskProvider, linear_rgb_to_oklab};
use mirume_develop::portrait::rasterize_face_external_mask;
use mirume_develop::tiles::srgb_to_linear;
use mirume_develop::{
    AiSelection, BrushStroke, BrushStrokes, ColorRange, EditRecipe, ExportDevelopContext, FacePart, FaceRegion,
    LogInterpretation, LutDomain, LutEntry, MaskComponent, MaskLayer, MaskShape, NormalizedPoint, Retouch,
    RetouchMode, SwiftMask, TileImage,
};
use mirume_fsio::SourceFs;
use mirume_fsio::write::WriteGate;
use mirume_gpu::GpuContext;
use mirume_media::log_color::LogProfile;
use mirume_media::{DecoderScratch, PreviewPurpose};
use mirume_ml::{AiMaskCache, MaskKind, build_cache_key, hash_selection_prompt};
use mirume_session::{Item as SessionItem, Session, convert_detected_faces, sample_linear_patch};
use mirume_ui::chrome::{
    AiMaskRequestKind, CameraCardUi, DuplicateGroupUi, DuplicateMemberUi, FilmLutNotesUi, FilmLutUi, ReferenceLookUi,
};
use mirume_video::{ColorHookParams, VideoExportConfig};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenedFileKind {
    Project,
    Style,
    CubeLut,
    FolderOrMedia,
}

pub fn classify_opened_path(path: &Path) -> OpenedFileKind {
    if path.is_dir() {
        return OpenedFileKind::FolderOrMedia;
    }
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("mirume" | "imagelancer") => OpenedFileKind::Project,
        Some("mirumestyle" | "imagelancerstyle") => OpenedFileKind::Style,
        Some("cube") => OpenedFileKind::CubeLut,
        _ => OpenedFileKind::FolderOrMedia,
    }
}

/// `(width, height, linear_rgba_f32, srgb_rgba8)` returned by [`decode_item_pixels`].
pub type DecodedPreviewPixels = (u32, u32, Vec<[f32; 4]>, Vec<u8>);

/// Decodes `item` via read-only `SourceFs` to both scene-linear RGBA `f32` and sRGB RGBA8.
pub fn decode_item_pixels(
    fs: &dyn SourceFs,
    item: &SessionItem,
    max_edge: u32,
) -> Result<DecodedPreviewPixels, String> {
    let mut scratch = DecoderScratch::new();
    let (decoded, _) = scratch
        .load_preview(fs, &item.path, item.kind, PreviewPurpose::Viewer, max_edge, item.orientation)
        .map_err(|e| format!("decode {}: {e}", item.path.display()))?;
    let mut linear = Vec::with_capacity((decoded.width * decoded.height) as usize);
    for px in decoded.rgba.as_chunks::<4>().0 {
        linear.push([
            srgb_to_linear(f32::from(px[0]) / 255.0),
            srgb_to_linear(f32::from(px[1]) / 255.0),
            srgb_to_linear(f32::from(px[2]) / 255.0),
            f32::from(px[3]) / 255.0,
        ]);
    }
    Ok((decoded.width, decoded.height, linear, decoded.rgba))
}

/// Decodes any external reference image file (e.g., for LookMatch) into sRGB RGBA8.
pub fn decode_image_file_srgb(fs: &dyn SourceFs, path: &Path, max_edge: u32) -> Result<(u32, u32, Vec<u8>), String> {
    let mut scratch = DecoderScratch::new();
    let (decoded, _) = scratch
        .load_preview(fs, path, MediaKind::Image, PreviewPurpose::Viewer, max_edge, None)
        .map_err(|e| format!("decode {}: {e}", path.display()))?;
    Ok((decoded.width, decoded.height, decoded.rgba))
}

/// Decodes raw image bytes (PNG/TIFF/JPEG from pasteboard) into sRGB RGBA8, downscaling to `max_edge`.
pub fn decode_image_bytes_srgb(bytes: &[u8], max_edge: u32) -> Result<(u32, u32, Vec<u8>), String> {
    let img = image::load_from_memory(bytes).map_err(|e| format!("clipboard image decode: {e}"))?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Err("clipboard image is empty".into());
    }
    let long = w.max(h);
    let resized = if max_edge > 0 && long > max_edge {
        img.resize(max_edge, max_edge, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = resized.to_rgba8();
    Ok((rgba.width(), rgba.height(), rgba.into_raw()))
}

/// Samples a 5×5 linear RGB patch at `point` and updates `recipe.color_editor.skin_tone`
/// (`range.hue`, `target_chroma`, `target_lightness` in OKLCh).
pub fn pick_skin_tone_at(
    linear_rgba: &[[f32; 4]],
    width: u32,
    height: u32,
    point: NormalizedPoint,
    recipe: &mut EditRecipe,
) {
    let patch = sample_linear_patch(linear_rgba, width, height, point);
    if patch.is_empty() {
        return;
    }
    let n = patch.len() as f32;
    let avg_lin = patch
        .into_iter()
        .fold([0.0f32; 3], |acc, c| [acc[0] + c[0] / n, acc[1] + c[1] / n, acc[2] + c[2] / n]);
    let [l, a, b] = linear_rgb_to_oklab(avg_lin);
    let chroma = f64::from((a * a + b * b).sqrt()).clamp(0.005, 0.35);
    let hue = f64::from(b.atan2(a).to_degrees()).rem_euclid(360.0);
    let lightness = f64::from(l).clamp(0.05, 0.98);

    let ce = recipe.color_editor.get_or_insert_with(Default::default);
    let mut skin = ce.skin_tone.take().unwrap_or_default();
    skin.range.is_enabled = true;
    skin.range.hue = hue;
    skin.target_chroma = chroma;
    skin.target_lightness = lightness;
    // Ensure a freshly eyedropped skin tone isn't stripped as a no-op by `EditRecipe::normalized()`.
    if skin.is_identity() {
        skin.uniformity_hue = 25.0;
    }
    ce.skin_tone = Some(skin);
}

pub fn ensure_mask_layers_in_recipe(recipe: &mut EditRecipe) -> &mut Vec<MaskLayer> {
    if recipe.mask_layers.is_none() {
        let converted = recipe.effective_mask_layers();
        recipe.layers = None;
        return recipe.mask_layers.get_or_insert(converted);
    }
    recipe.mask_layers.get_or_insert_with(Vec::new)
}

/// Samples a 5×5 linear RGB patch at `point` and builds a display-luminance `LuminanceRange`
/// band `±0.10` around the sampled Rec.709 display luminance (exact Swift `DevelopModel.sampleColor` parity).
pub fn sample_luminance_range_at(
    linear_rgba: &[[f32; 4]],
    width: u32,
    height: u32,
    point: NormalizedPoint,
) -> mirume_develop::LuminanceRange {
    let patch = sample_linear_patch(linear_rgba, width, height, point);
    if patch.is_empty() {
        return mirume_develop::LuminanceRange::default();
    }
    let n = patch.len() as f32;
    let avg = patch
        .into_iter()
        .fold([0.0f32; 3], |acc, c| [acc[0] + c[0] / n, acc[1] + c[1] / n, acc[2] + c[2] / n]);
    let lin_y = (0.2126 * avg[0] + 0.7152 * avg[1] + 0.0722 * avg[2]).max(0.0);
    let disp_y = f64::from(mirume_develop::masks::encode_display_scalar(lin_y)).clamp(0.0, 1.0);
    mirume_develop::LuminanceRange {
        low: (disp_y - 0.1).clamp(0.0, 1.0),
        high: (disp_y + 0.1).clamp(0.0, 1.0),
        softness: 0.1,
    }
}

/// Updates a `LuminanceRange` mask component at `(layer_idx, component_idx)`, preserving softness.
pub fn set_luminance_range_on_recipe(
    recipe: &mut EditRecipe,
    layer_idx: usize,
    component_idx: usize,
    mut range: mirume_develop::LuminanceRange,
) {
    let layers = ensure_mask_layers_in_recipe(recipe);
    while layers.len() <= layer_idx {
        let num = layers.len() + 1;
        layers.push(MaskLayer::new(
            format!("Layer {num}"),
            SwiftMask { components: vec![MaskComponent::new(MaskShape::LuminanceRange(range))], feather: 0.0 },
            EditRecipe::default(),
        ));
    }
    let layer = &mut layers[layer_idx];
    if let Some(comp) = layer.mask.components.get_mut(component_idx) {
        if let MaskShape::LuminanceRange(prev) = comp.shape {
            range.softness = prev.softness;
        }
        comp.shape = MaskShape::LuminanceRange(range);
    } else {
        layer.mask.components.push(MaskComponent::new(MaskShape::LuminanceRange(range)));
    }
}

/// Finds an existing retouch layer matching `is_clone` or appends a new `"Heal N"` / `"Clone N"`
/// [`MaskLayer`] with `retouch: Some(...)` and a [`MaskShape::Brush`] component, returning its index.
pub fn ensure_retouch_layer_in_recipe(recipe: &mut EditRecipe, is_clone: bool) -> usize {
    let want_mode = if is_clone { RetouchMode::Clone } else { RetouchMode::Heal };
    let layers = ensure_mask_layers_in_recipe(recipe);
    if let Some(idx) = layers.iter().rposition(|l| l.retouch.is_some_and(|r| r.mode == want_mode)) {
        let layer = &mut layers[idx];
        if !layer.mask.components.iter().any(|c| matches!(c.shape, MaskShape::Brush(_))) {
            layer.mask.components.push(MaskComponent::new(MaskShape::Brush(BrushStrokes::default())));
        }
        return idx;
    }
    let num = layers.len() + 1;
    let name = if is_clone { format!("Clone {num}") } else { format!("Heal {num}") };
    let mut layer = MaskLayer::new(
        name,
        SwiftMask {
            components: vec![MaskComponent::new(MaskShape::Brush(BrushStrokes::default()))],
            feather: 0.0,
        },
        EditRecipe::default(),
    );
    layer.retouch = Some(Retouch {
        mode: want_mode,
        offset: NormalizedPoint::new(0.08, -0.04),
    });
    layers.push(layer);
    layers.len() - 1
}

/// Appends one pressure-sensitive brush dab onto `(layer_idx, component_idx)` in `recipe.mask_layers`.
/// Never overwrites a non-Brush component; appends/reuses a Brush component instead.
/// Returns `(resolved_layer_idx, resolved_component_idx)`.
#[allow(clippy::too_many_arguments)]
pub fn apply_brush_dab_to_recipe(
    recipe: &mut EditRecipe,
    layer_idx: usize,
    component_idx: usize,
    point: NormalizedPoint,
    radius: f32,
    hardness: f32,
    flow: f32,
    pressure: f32,
    erase: bool,
    start_new_stroke: bool,
    pressure_sizes: bool,
    pressure_flows: bool,
) -> (usize, usize) {
    apply_dab_to_recipe_inner(
        recipe,
        layer_idx,
        component_idx,
        point,
        radius,
        hardness,
        flow,
        pressure,
        erase,
        start_new_stroke,
        pressure_sizes,
        pressure_flows,
        None,
    )
}

/// Appends one retouch (`Heal`/`Clone`) dab onto a real retouch layer (`layer.retouch.is_some()`),
/// creating `"Heal N"` / `"Clone N"` via [`ensure_retouch_layer_in_recipe`] instead of a plain
/// adjustment `"Brush N"` layer when needed. Returns the resolved retouch layer index.
#[allow(clippy::too_many_arguments)]
pub fn apply_retouch_dab_to_recipe(
    recipe: &mut EditRecipe,
    layer_idx: usize,
    component_idx: usize,
    point: NormalizedPoint,
    radius: f32,
    hardness: f32,
    flow: f32,
    pressure: f32,
    erase: bool,
    start_new_stroke: bool,
    is_clone: bool,
) -> usize {
    apply_dab_to_recipe_inner(
        recipe,
        layer_idx,
        component_idx,
        point,
        radius,
        hardness,
        flow,
        pressure,
        erase,
        start_new_stroke,
        true,
        true,
        Some(is_clone),
    )
    .0
}

#[allow(clippy::too_many_arguments)]
fn apply_dab_to_recipe_inner(
    recipe: &mut EditRecipe,
    layer_idx: usize,
    component_idx: usize,
    point: NormalizedPoint,
    radius: f32,
    hardness: f32,
    flow: f32,
    pressure: f32,
    erase: bool,
    start_new_stroke: bool,
    pressure_sizes: bool,
    pressure_flows: bool,
    retouch_is_clone: Option<bool>,
) -> (usize, usize) {
    let (resolved_layer_idx, mut resolved_comp_idx) = if let Some(is_clone) = retouch_is_clone {
        let has_target_retouch = recipe
            .mask_layers
            .as_ref()
            .and_then(|ls| ls.get(layer_idx))
            .is_some_and(|l| l.retouch.is_some());
        let l_idx = if has_target_retouch {
            layer_idx
        } else {
            ensure_retouch_layer_in_recipe(recipe, is_clone)
        };
        let layers = ensure_mask_layers_in_recipe(recipe);
        let c_idx = if layers[l_idx]
            .mask
            .components
            .get(component_idx)
            .is_some_and(|c| matches!(c.shape, MaskShape::Brush(_)))
        {
            component_idx
        } else {
            layers[l_idx]
                .mask
                .components
                .iter()
                .position(|c| matches!(c.shape, MaskShape::Brush(_)))
                .unwrap_or(0)
        };
        (l_idx, c_idx)
    } else {
        let layers = ensure_mask_layers_in_recipe(recipe);
        while layers.len() <= layer_idx {
            let num = layers.len() + 1;
            layers.push(MaskLayer::new(
                format!("Layer {num}"),
                SwiftMask {
                    components: vec![MaskComponent::new(MaskShape::Brush(BrushStrokes::default()))],
                    feather: 0.0,
                },
                EditRecipe::default(),
            ));
        }
        (layer_idx, component_idx)
    };

    let layers = ensure_mask_layers_in_recipe(recipe);
    let layer = &mut layers[resolved_layer_idx];
    // NEVER destructively overwrite an existing non-Brush component (e.g. Linear/Radial/AI/Range).
    let target_is_brush = layer
        .mask
        .components
        .get(resolved_comp_idx)
        .is_some_and(|c| matches!(c.shape, MaskShape::Brush(_)));
    let mut stroke_erase = erase;
    if !target_is_brush {
        let has_non_brush = layer.mask.components.iter().any(|c| !matches!(c.shape, MaskShape::Brush(_)));
        let want_mode = if erase && has_non_brush {
            mirume_develop::MaskComponentMode::Subtract
        } else {
            mirume_develop::MaskComponentMode::Add
        };
        if let Some(existing) = layer
            .mask
            .components
            .iter()
            .position(|c| matches!(c.shape, MaskShape::Brush(_)) && c.mode == want_mode)
        {
            resolved_comp_idx = existing;
        } else {
            let mut comp = MaskComponent::new(MaskShape::Brush(BrushStrokes::default()));
            comp.mode = want_mode;
            layer.mask.components.push(comp);
            resolved_comp_idx = layer.mask.components.len() - 1;
        }
        if want_mode == mirume_develop::MaskComponentMode::Subtract {
            // Subtracting via a Subtract brush component paints positively into the subtracted mask.
            stroke_erase = false;
        }
    } else if layer.mask.components[resolved_comp_idx].mode == mirume_develop::MaskComponentMode::Subtract {
        // Already on a Subtract brush component: paint strokes subtract from the combined mask.
        stroke_erase = false;
    }

    let comp = &mut layer.mask.components[resolved_comp_idx];
    let MaskShape::Brush(strokes) = &mut comp.shape else {
        return (resolved_layer_idx, resolved_comp_idx);
    };
    let pressure_f64 = f64::from(pressure.clamp(0.05, 1.0));
    let need_new = start_new_stroke
        || strokes.strokes.is_empty()
        || strokes.strokes.last().is_some_and(|s| s.is_eraser != stroke_erase);
    if need_new {
        strokes.strokes.push(BrushStroke {
            points: vec![point],
            radius: f64::from(radius.clamp(0.002, 0.25)),
            hardness: f64::from((hardness * 100.0).clamp(0.0, 100.0)),
            flow: f64::from((flow * 100.0).clamp(1.0, 100.0)),
            is_eraser: stroke_erase,
            pressures: Some(vec![pressure_f64]),
            pressure_sizes,
            pressure_flows,
        });
    } else if let Some(last) = strokes.strokes.last_mut() {
        last.points.push(point);
        last.pressures.get_or_insert_with(Vec::new).push(pressure_f64);
    }
    (resolved_layer_idx, resolved_comp_idx)
}

/// Inserts or replaces an AI / Face mask component on `(layer_idx, component_idx)` in `recipe.mask_layers`.
pub fn set_ai_mask_component_on_recipe(
    recipe: &mut EditRecipe,
    layer_idx: usize,
    component_idx: usize,
    kind: &AiMaskRequestKind,
) {
    let shape = match kind {
        AiMaskRequestKind::Subject => MaskShape::Subject,
        AiMaskRequestKind::People => MaskShape::People,
        AiMaskRequestKind::Select { positive, negative } => MaskShape::Select(AiSelection {
            include: positive.clone(),
            exclude: negative.clone(),
        }),
        AiMaskRequestKind::Face(part) => MaskShape::Face(FaceRegion { part: *part, face: None }),
    };
    let name = match kind {
        AiMaskRequestKind::Subject => "Subject".to_owned(),
        AiMaskRequestKind::People => "People".to_owned(),
        AiMaskRequestKind::Select { .. } => "Layer".to_owned(),
        AiMaskRequestKind::Face(FacePart::Skin) => "Portrait · Skin".to_owned(),
        AiMaskRequestKind::Face(FacePart::Eyes) => "Portrait · Eyes".to_owned(),
        AiMaskRequestKind::Face(FacePart::Irises) => "Portrait · Irises".to_owned(),
        AiMaskRequestKind::Face(FacePart::Teeth) => "Portrait · Teeth".to_owned(),
        AiMaskRequestKind::Face(FacePart::Lips) => "Portrait · Lips".to_owned(),
    };
    let layers = ensure_mask_layers_in_recipe(recipe);
    if layer_idx < layers.len() {
        let comps = &mut layers[layer_idx].mask.components;
        if let Some(comp) = comps.get_mut(component_idx) {
            comp.shape = shape;
        } else {
            comps.push(MaskComponent::new(shape));
        }
    } else {
        layers.push(MaskLayer::new(
            name,
            SwiftMask { components: vec![MaskComponent::new(shape)], feather: 0.0 },
            EditRecipe::default(),
        ));
    }
}

/// Updates a `ColorRange` mask component at `(layer_idx, component_idx)`.
pub fn set_color_range_on_recipe(
    recipe: &mut EditRecipe,
    layer_idx: usize,
    component_idx: usize,
    range: ColorRange,
) {
    let layers = recipe.mask_layers.get_or_insert_with(Vec::new);
    while layers.len() <= layer_idx {
        let num = layers.len() + 1;
        layers.push(MaskLayer::new(
            format!("Color Range {num}"),
            SwiftMask { components: vec![MaskComponent::new(MaskShape::ColorRange(range))], feather: 0.0 },
            EditRecipe::default(),
        ));
    }
    let layer = &mut layers[layer_idx];
    if component_idx < layer.mask.components.len() {
        layer.mask.components[component_idx].shape = MaskShape::ColorRange(range);
    } else {
        layer.mask.components.push(MaskComponent::new(MaskShape::ColorRange(range)));
    }
}

/// Assigns a `.cube` LUT into `recipe.luts` at `slot_idx` (`0..4`).
pub fn apply_lut_to_recipe(recipe: &mut EditRecipe, slot_idx: usize, name: String, digest: String) {
    let slot = slot_idx.min(LutEntry::MAX_STACK.saturating_sub(1));
    let luts = recipe.luts.get_or_insert_with(Vec::new);
    let entry = LutEntry {
        digest,
        name,
        input_domain: LutDomain::DisplaySrgb,
        intensity: 100.0,
        is_enabled: true,
    };
    if slot < luts.len() {
        luts[slot] = entry;
    } else {
        luts.push(entry);
    }
}

/// Thread-safe in-memory user `.cube` LUT resolver shared across viewer, preview, and export threads.
#[derive(Default)]
pub struct SharedLutResolver(RwLock<MemoryLutResolver>);

impl SharedLutResolver {
    pub fn insert(&self, lut: Arc<CubeLut>) {
        self.0.write().unwrap_or_else(|e| e.into_inner()).insert(lut);
    }
}

impl LutResolver for SharedLutResolver {
    fn resolve(&self, digest: &str) -> Option<Arc<CubeLut>> {
        self.0.read().unwrap_or_else(|e| e.into_inner()).resolve(digest)
    }
}

/// Unified [`LutResolver`] combining user-imported `.cube` LUTs (`SharedLutResolver`)
/// and the 20 bundled `spektrafilm` film emulations (`FilmLutRegistry`).
pub struct CombinedLutResolver {
    pub bundled: Option<Arc<FilmLutRegistry>>,
    pub custom: Arc<SharedLutResolver>,
}

impl CombinedLutResolver {
    pub fn new(bundled: Option<Arc<FilmLutRegistry>>, custom: Arc<SharedLutResolver>) -> Self {
        Self { bundled, custom }
    }
}

impl LutResolver for CombinedLutResolver {
    fn resolve(&self, digest: &str) -> Option<Arc<CubeLut>> {
        self.custom
            .resolve(digest)
            .or_else(|| self.bundled.as_ref().and_then(|b| b.resolve(digest)))
            .or_else(|| bundled_film_luts().and_then(|b| b.resolve(digest)))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedUserLutEntry {
    id: String,
    name: String,
    filename: String,
}

/// Loads persisted user `.cube` LUTs from `<base_dir>/UserLuts/` on startup, registering
/// every parsed [`CubeLut`] into `custom` and returning the ordered [`FilmLutUi`] list.
pub fn load_persisted_user_luts(
    base_dir: Option<&Path>,
    gate: &WriteGate,
    custom: &SharedLutResolver,
) -> Vec<FilmLutUi> {
    let Some(base) = base_dir else {
        return Vec::new();
    };
    let dir = base.join("UserLuts");
    let _ = gate.allow(&dir);
    if !dir.is_dir() {
        return Vec::new();
    }

    let manifest_path = dir.join("manifest.json");
    let manifest_entries: Vec<PersistedUserLutEntry> = std::fs::read_to_string(&manifest_path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();

    let mut out: Vec<FilmLutUi> = Vec::new();
    let mut seen_digests = std::collections::HashSet::new();

    for entry in manifest_entries {
        let path = dir.join(&entry.filename);
        if let Ok((_, digest, lut)) = load_cube_lut(&path) {
            custom.insert(lut);
            if seen_digests.insert(digest.clone()) {
                out.push(FilmLutUi {
                    id: digest,
                    name: entry.name,
                    category: "Custom".to_owned(),
                    path,
                });
            }
        }
    }

    // Also pick up any `.cube` files present in `UserLuts/` not yet listed in `manifest.json`.
    if let Ok(rd) = std::fs::read_dir(&dir) {
        let mut extra_paths: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .and_then(|x| x.to_str())
                    .is_some_and(|x| x.eq_ignore_ascii_case("cube"))
            })
            .collect();
        extra_paths.sort();
        for path in extra_paths {
            if let Ok((name, digest, lut)) = load_cube_lut(&path) {
                custom.insert(lut);
                if seen_digests.insert(digest.clone()) {
                    out.push(FilmLutUi {
                        id: digest,
                        name,
                        category: "Custom".to_owned(),
                        path,
                    });
                }
            }
        }
    }

    out
}

/// Imports a user `.cube` file, registers it into `custom`, persists `<base_dir>/UserLuts/<digest>.cube`
/// + `manifest.json` through [`WriteGate`] (when `base_dir` is `Some`), and updates `user_luts_ui`.
pub fn persist_imported_user_lut(
    base_dir: Option<&Path>,
    gate: &WriteGate,
    source_path: &Path,
    custom: &SharedLutResolver,
    user_luts_ui: &mut Vec<FilmLutUi>,
) -> Result<(String, String), String> {
    let raw_bytes = std::fs::read(source_path).map_err(|e| format!("read {}: {e}", source_path.display()))?;
    let fallback_name = source_path
        .file_stem()
        .map_or_else(|| "Custom LUT".to_owned(), |s| s.to_string_lossy().into_owned());
    let cube = CubeLut::parse_bytes(&raw_bytes, &fallback_name).map_err(|e| e.to_string())?;
    let name = if cube.title.trim().is_empty() {
        fallback_name
    } else {
        cube.title.clone()
    };
    let digest = cube.digest.clone();
    custom.insert(Arc::new(cube));

    let stored_path = if let Some(base) = base_dir {
        let dir = base.join("UserLuts");
        let _ = gate.allow(&dir);
        if !dir.exists() {
            let _ = gate.create_allowed_root(&dir);
        }
        let filename = format!("{digest}.cube");
        let dest = dir.join(&filename);
        gate.replace_own(&dest, &raw_bytes)
            .map_err(|e| format!("persist LUT {}: {e}", dest.display()))?;
        dest
    } else {
        source_path.to_path_buf()
    };

    if let Some(existing) = user_luts_ui.iter_mut().find(|u| u.id == digest) {
        existing.name = name.clone();
        existing.path = stored_path;
    } else {
        user_luts_ui.push(FilmLutUi {
            id: digest.clone(),
            name: name.clone(),
            category: "Custom".to_owned(),
            path: stored_path,
        });
    }

    if let Some(base) = base_dir {
        let dir = base.join("UserLuts");
        let manifest_entries: Vec<PersistedUserLutEntry> = user_luts_ui
            .iter()
            .map(|u| PersistedUserLutEntry {
                id: u.id.clone(),
                name: u.name.clone(),
                filename: format!("{}.cube", u.id),
            })
            .collect();
        if let Ok(json) = serde_json::to_vec_pretty(&manifest_entries) {
            let _ = gate.replace_own(&dir.join("manifest.json"), &json);
        }
    }

    Ok((name, digest))
}

/// Loads a user `.cube` file from disk, returning `(display_name, digest, Arc<CubeLut>)`.
pub fn load_cube_lut(path: &Path) -> Result<(String, String, Arc<CubeLut>), String> {
    let cube = CubeLut::load_file(path).map_err(|e| e.to_string())?;
    let name = if cube.title.trim().is_empty() {
        path.file_stem().map_or_else(|| "Custom LUT".to_owned(), |s| s.to_string_lossy().into_owned())
    } else {
        cube.title.clone()
    };
    let digest = cube.digest.clone();
    Ok((name, digest, Arc::new(cube)))
}

/// Builds the `FilmLutUi` list from the session's bundled 20 `spektrafilm` LUTs.
pub fn build_film_lut_ui_list(session: &Session) -> Vec<FilmLutUi> {
    let dir = session.film_lut_registry().map(|r| r.dir().to_path_buf());
    session
        .film_luts()
        .iter()
        .map(|m| {
            let low_film = m.film.to_lowercase();
            let low_name = m.name.to_lowercase();
            let category = if low_film.contains("bw")
                || low_name.contains("tri-x")
                || low_name.contains("hp5")
                || low_name.contains("t-max")
                || low_name.contains("tmax")
                || low_name.contains("acros")
                || low_name.contains("delta")
                || low_name.contains("fp4")
                || low_name.contains("pan")
            {
                "B&W".to_owned()
            } else if low_name.contains("slide")
                || low_name.contains("velvia")
                || low_name.contains("provia")
                || low_name.contains("astia")
                || low_name.contains("ektachrome")
                || low_name.contains("e100")
                || low_name.contains("kodachrome")
            {
                "Slide".to_owned()
            } else {
                "Color Negative".to_owned()
            };
            let path = dir
                .as_ref()
                .map(|d| d.join(format!("{}.cube", m.digest)))
                .unwrap_or_else(|| PathBuf::from(format!("{}.cube", m.digest)));
            FilmLutUi { id: m.digest.clone(), name: m.name.clone(), category, path }
        })
        .collect()
}

fn describe_film_stock(name: &str, film_code: &str) -> FilmLutNotesUi {
    let key = format!("{} {}", name.to_ascii_lowercase(), film_code.to_ascii_lowercase());
    let (summary, push_pull, best_for) = if key.contains("portra 160") {
        (
            "Fine-grain daylight color negative with smooth highlight roll-off and neutral-warm skin rendition.",
            "-0.5 to +1.0 EV (retains highlight delicacy when overexposed +0.7 EV)",
            "Studio portraits, fashion, soft daylight skin tones",
        )
    } else if key.contains("portra 400") {
        (
            "Classic medium-speed color negative balancing golden skin warmth, open shadows, and wide latitude.",
            "-1.0 to +2.0 EV (excels at +0.5 to +1.0 EV pastel highlights)",
            "Editorial portraits, weddings, travel, mixed natural light",
        )
    } else if key.contains("portra 800") {
        (
            "High-speed color negative with richer saturation,琥amber warmth, and organic shadow depth.",
            "0.0 to +1.5 EV (push +1 EV adds crisp midtone bite)",
            "Blue-hour portraits, indoor tungsten/ambient light, concerts",
        )
    } else if key.contains("ektar") {
        (
            "Ultra-vivid fine-grain color negative with deep cyan skies, punchy reds, and slide-like micro-contrast.",
            "-0.3 to +0.7 EV (expose carefully to protect saturated reds)",
            "Landscapes, architecture, golden hour, automotive & travel",
        )
    } else if key.contains("gold") {
        (
            "Nostalgic consumer daylight negative with honeyed highlights and warm amber midtones.",
            "0.0 to +1.0 EV",
            "Summer travel, golden-hour street, everyday lifestyle",
        )
    } else if key.contains("ultramax") || key.contains("colorplus") {
        (
            "Versatile warm-leaning 400-speed negative with lively primaries and forgiving shadow contrast.",
            "-0.5 to +1.5 EV",
            "Street photography, overcast daylight, casual snapshots",
        )
    } else if key.contains("pro 400h") || key.contains("400h") {
        (
            "Fourth-color-layer daylight negative famed for airy cyan-mint greens and luminous pastel skin tones.",
            "+0.5 to +1.5 EV (overexpose slightly for signature pastel highlights)",
            "Bright outdoor weddings, botanicals, airy portraits",
        )
    } else if key.contains("superia") {
        (
            "Cool-shadow, magenta-green balanced everyday negative with crisp urban contrast.",
            "-0.5 to +1.0 EV",
            "Night street, neon/fluorescent cityscapes, documentary",
        )
    } else if key.contains("velvia") {
        (
            "High-saturation reversal slide stock with deep blacks, rich foliage greens, and dramatic twilight hues.",
            "-0.3 to +0.3 EV (narrow slide latitude; protect highlights)",
            "Alpine landscapes, autumn foliage, seascapes",
        )
    } else if key.contains("provia") || key.contains("astia") {
        (
            "Neutral, true-to-life daylight slide stock with clean whites and refined gradations.",
            "-0.5 to +0.5 EV",
            "Product, architecture, natural landscapes, accurate color",
        )
    } else if key.contains("ektachrome") || key.contains("e100") || key.contains("kodachrome") {
        (
            "Crisp reversal slide emulation with neutral greys, cobalt skies, and natural skin separation.",
            "-0.3 to +0.5 EV",
            "Editorial travel, sunny street, chrome & daylight scenes",
        )
    } else if key.contains("cinestill") || key.contains("800t") || key.contains("vision") {
        (
            "Tungsten-balanced cinema negative emulation with cool teal shadows and warm halation-friendly highlights.",
            "0.0 to +1.5 EV",
            "Night street, neon signs, tungsten interiors, cinematic frames",
        )
    } else if key.contains("tri-x") || key.contains("trix") {
        (
            "Iconic cubic-grain panchromatic B&W stock with gritty midtone punch and deep silver blacks.",
            "-0.5 to +2.0 EV (classic +1 to +2 EV push contrast)",
            "Reportage, street photography, dramatic environmental portraits",
        )
    } else if key.contains("hp5") || key.contains("fp4") {
        (
            "Smooth British panchromatic B&W negative with long midtone separation and open shadow detail.",
            "-0.5 to +2.0 EV",
            "Documentary, overcast street, natural-light portraiture",
        )
    } else if key.contains("acros") || key.contains("t-max") || key.contains("tmax") || key.contains("delta") {
        (
            "Modern tabular-grain B&W stock with ultra-clean gradations, deep blacks, and high acutance.",
            "-0.5 to +1.0 EV",
            "Fine-art architecture, long exposures, studio monochrome",
        )
    } else {
        (
            "Spectral film stock emulation calibrated via spektrafilm.",
            "-0.5 to +1.0 EV",
            "General daylight, travel, and editorial color grading",
        )
    };
    let clean_summary = summary.replace('琥', "");
    FilmLutNotesUi {
        stock_summary: clean_summary,
        push_pull_ev: push_pull.to_owned(),
        best_for: best_for.to_owned(),
    }
}

/// Populates photographer stock notes (`stock_summary`, `push_pull_ev`, `best_for`) for
/// every bundled `spektrafilm` LUT, keyed by both `digest` (`FilmLutUi::id`) and display `name`.
pub fn build_film_lut_notes(session: &Session) -> HashMap<String, FilmLutNotesUi> {
    let mut notes = HashMap::new();
    for meta in session.film_luts() {
        let entry = describe_film_stock(&meta.name, &meta.film);
        notes.insert(meta.digest.clone(), entry.clone());
        notes.insert(meta.name.clone(), entry);
    }
    notes
}

/// Returns `true` if `recipe` has any `MaskLayer` component requiring external AI or Face masks.
pub fn recipe_needs_external_masks(recipe: &EditRecipe) -> bool {
    let Some(layers) = recipe.mask_layers.as_ref() else {
        return false;
    };
    layers.iter().any(|l| {
        l.mask.components.iter().any(|c| {
            matches!(
                c.shape,
                MaskShape::Subject | MaskShape::People | MaskShape::Select(_) | MaskShape::Face(_)
            )
        })
    })
}

/// Non-destructively restores cached `Subject`, `People`, `Select`, and `Face` masks from `AiMaskCache`
/// (`thumbs.sqlite`) for `(master_key, size, orientation)`. Never blocks on neural inference.
/// Returns `(ExternalMaskProvider, Option<detected_face_count>)`.
pub fn rehydrate_cached_masks_for_recipe(
    cache: &AiMaskCache,
    master_key: i64,
    size: u64,
    orientation: Option<u16>,
    pixel_size: Option<(u32, u32)>,
    recipe: &EditRecipe,
) -> (ExternalMaskProvider, Option<usize>) {
    let mut provider = ExternalMaskProvider::default();
    let orient = orientation.unwrap_or(1) as u8;
    let source_hash = format!("item:{master_key}:{size}");

    // Always check cached faces quickly so `detected_face_count` / `has_faces` stays accurate on re-select!
    let faces_key = build_cache_key(&source_hash, orient, MaskKind::Faces, None);
    let cached_faces = cache.get_faces(&faces_key).ok().flatten();
    let converted_faces = cached_faces.as_deref().map(convert_detected_faces);
    let face_count = converted_faces.as_ref().map(Vec::len);

    let Some(layers) = recipe.mask_layers.as_ref() else {
        return (provider, face_count);
    };

    // Compute upright rasterization size for face masks (capped to 1024 long edge).
    let (rw, rh) = match pixel_size {
        Some((w, h)) if w > 0 && h > 0 => {
            let (uw, uh) = if (5..=8).contains(&orient) { (h, w) } else { (w, h) };
            let long = uw.max(uh);
            if long > 1024 {
                let s = 1024.0 / f64::from(long);
                (
                    ((f64::from(uw) * s).round() as u32).max(1),
                    ((f64::from(uh) * s).round() as u32).max(1),
                )
            } else {
                (uw, uh)
            }
        }
        _ => (768, 512),
    };

    for layer in layers {
        for comp in &layer.mask.components {
            match &comp.shape {
                MaskShape::Subject => {
                    if provider.subject.is_none() {
                        let key = build_cache_key(&source_hash, orient, MaskKind::Subject, None);
                        if let Ok(Some(m)) = cache.get_mask(&key, MaskKind::Subject) {
                            provider.subject = Some(ExternalMask::new(m.width, m.height, m.pixels));
                        }
                    }
                }
                MaskShape::People => {
                    if provider.people.is_none() {
                        let key = build_cache_key(&source_hash, orient, MaskKind::People, None);
                        if let Ok(Some(m)) = cache.get_mask(&key, MaskKind::People) {
                            provider.people = Some(ExternalMask::new(m.width, m.height, m.pixels));
                        }
                    }
                }
                MaskShape::Select(sel) => {
                    if !provider.selections.iter().any(|(s, _)| s == sel) {
                        let pos_f32: Vec<[f32; 2]> = sel
                            .include
                            .iter()
                            .map(|p| [p.x as f32, p.y as f32])
                            .collect();
                        let neg_f32: Vec<[f32; 2]> = sel
                            .exclude
                            .iter()
                            .map(|p| [p.x as f32, p.y as f32])
                            .collect();
                        let sel_hash = hash_selection_prompt(&pos_f32, &neg_f32, None);
                        let key = build_cache_key(&source_hash, orient, MaskKind::Select, Some(&sel_hash));
                        if let Ok(Some(m)) = cache.get_mask(&key, MaskKind::Select) {
                            provider
                                .selections
                                .push((sel.clone(), ExternalMask::new(m.width, m.height, m.pixels)));
                        }
                    }
                }
                MaskShape::Face(region) => {
                    if !provider.faces.contains_key(region)
                        && let Some(faces) = converted_faces.as_deref()
                    {
                        let mask = rasterize_face_external_mask(faces, *region, rw, rh);
                        provider.faces.insert(*region, mask);
                    }
                }
                _ => {}
            }
        }
    }

    (provider, face_count)
}

pub fn build_reference_look_ui_list(session: &Session) -> Vec<ReferenceLookUi> {
    session
        .saved_reference_looks()
        .into_iter()
        .map(|s| ReferenceLookUi { id: s.id, name: s.name })
        .collect()
}

pub fn build_camera_cards_ui(session: &Session) -> Vec<CameraCardUi> {
    session
        .mounted_camera_cards()
        .into_iter()
        .map(|c| CameraCardUi {
            mount_path: c.volume.mount_point,
            name: c.name,
            media_count: 0,
            removable: true,
        })
        .collect()
}

pub fn build_duplicate_groups_ui(groups: Vec<DuplicateGroup>) -> Vec<DuplicateGroupUi> {
    groups
        .into_iter()
        .map(|g| {
            let keeper = g.suggested_keep();
            DuplicateGroupUi {
                hash_hex: g.id,
                members: g
                    .files
                    .into_iter()
                    .map(|f| DuplicateMemberUi {
                        key: f.file_key,
                        filename: f.filename,
                        path: f.path,
                        bytes: f.size,
                        keeper: Some(f.file_key) == keeper,
                    })
                    .collect(),
            }
        })
        .collect()
}

/// Parses a stored SQLite `log_detection.profile` tag into [`LogProfile`].
pub fn parse_stored_log_profile(tag: &str) -> Option<LogProfile> {
    match tag.trim().to_ascii_lowercase().as_str() {
        "applelog" | "apple_log" | "apple log" => Some(LogProfile::AppleLog),
        "applelog2" | "apple_log_2" | "apple log 2" => Some(LogProfile::AppleLog2),
        "sonyslog3" | "s-log3" | "slog3" => Some(LogProfile::SonySLog3),
        "sonyslog3cine" | "s-log3.cine" | "slog3cine" => Some(LogProfile::SonySLog3Cine),
        "sonyslog2" | "s-log2" | "slog2" => Some(LogProfile::SonySLog2),
        "panasonicvlog" | "v-log" | "vlog" => Some(LogProfile::PanasonicVLog),
        "canonclog3" | "c-log3" | "clog3" => Some(LogProfile::CanonCLog3),
        "djidlog" | "d-log" | "dlog" => Some(LogProfile::DjiDLog),
        "djidlogm" | "d-log m" | "dlogm" => Some(LogProfile::DjiDLogM),
        "nikonnlog" | "n-log" | "nlog" => Some(LogProfile::NikonNLog),
        "fujiflog2" | "f-log2" | "flog2" => Some(LogProfile::FujiFLog2),
        "userlut" | "custom lut" => Some(LogProfile::UserLut),
        _ => None,
    }
}

/// Converts a Unix timestamp (seconds) + optional UTC offset (seconds) into Gregorian `(year, month, day)`.
fn unix_secs_to_ymd(secs: f64, utc_offset_secs: Option<i64>) -> Option<(i32, u32, u32)> {
    if !secs.is_finite() {
        return None;
    }
    let adjusted = (secs.floor() as i64).saturating_add(utc_offset_secs.unwrap_or(0));
    let z = adjusted.div_euclid(86_400) + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { (mp + 3) as u32 } else { (mp - 9) as u32 };
    let year = (if m <= 2 { y + 1 } else { y }) as i32;
    Some((year, m, d))
}

fn build_video_export_config_for_item(
    library: &Library,
    master_key: i64,
    recipe: &EditRecipe,
    applies_log_correction: bool,
) -> VideoExportConfig {
    let interp = recipe
        .base
        .map(|b| b.log_interpretation)
        .unwrap_or(LogInterpretation::Automatic);
    let stored_det = library.log_detection(master_key).ok().flatten();
    let detected_profile = stored_det
        .as_ref()
        .and_then(|d| d.profile.as_deref())
        .and_then(parse_stored_log_profile);

    let log_profile = match interp {
        LogInterpretation::AsRecorded => None,
        LogInterpretation::Corrected => detected_profile,
        LogInterpretation::Automatic => {
            let user_explicit = stored_det
                .as_ref()
                .is_some_and(|d| d.origin.starts_with("user"));
            if applies_log_correction || user_explicit {
                detected_profile
            } else {
                None
            }
        }
    };

    let exp = recipe.exposure.unwrap_or_default();
    let color_hook = ColorHookParams {
        exposure_ev: exp.exposure as f32,
        contrast: (1.0 + exp.contrast / 100.0).clamp(0.1, 3.0) as f32,
        saturation: (1.0 + exp.saturation / 100.0).clamp(0.0, 3.0) as f32,
        log_profile,
        tone_map_sdr: false,
    };

    VideoExportConfig {
        log_profile,
        color_hook,
        ..VideoExportConfig::default()
    }
}

fn is_synthetic_raster_in_raw(fs: &dyn SourceFs, path: &Path) -> bool {
    let Ok(mut f) = fs.open(path) else {
        return false;
    };
    let mut magic = [0u8; 8];
    let n = f.read(&mut magic).unwrap_or(0);
    (n >= 3 && &magic[..3] == b"\xFF\xD8\xFF") || (n >= 8 && &magic[..8] == b"\x89PNG\r\n\x1a\n")
}

/// Runs a lazy, O(1)-RAM Capture One–style Multi-Recipe [`ExportPlan`] on a background thread
/// through a fresh [`WriteGate`] protecting every source root, passing unified 3D `.cube` LUTs,
/// cached AI/Face external masks, full naming `TemplateValues`, and `VideoExportConfig`.
#[allow(clippy::too_many_arguments)]
pub fn run_multi_recipe_export_job(
    fs: Arc<dyn SourceFs>,
    library: &Library,
    protected_roots: &[PathBuf],
    items: &[SessionItem],
    virtual_copy_map: &HashMap<i64, (i64, String, i64)>,
    preset_lib: &ExportPresetLibrary,
    chosen_folder: Option<&Path>,
    lut_resolver: Option<Arc<dyn LutResolver>>,
    ai_cache: Option<&AiMaskCache>,
    applies_log_correction: bool,
    gpu: Option<&GpuContext>,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(usize, usize),
) -> Result<String, String> {
    let presets = preset_lib.checked_presets();
    if presets.is_empty() {
        return Err("no export presets checked".into());
    }
    if items.is_empty() {
        return Err("no photos selected".into());
    }

    let today = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| unix_secs_to_ymd(d.as_secs_f64(), None));

    let all_vcs: HashMap<String, Vec<u8>> = if items.iter().any(|it| virtual_copy_map.contains_key(&it.key)) {
        library
            .all_virtual_copies()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|vc| Some((vc.id, vc.edit_recipe?)))
            .collect()
    } else {
        HashMap::new()
    };

    let mut plan_items = Vec::with_capacity(items.len());
    let mut item_contexts: HashMap<usize, ExportDevelopContext> = HashMap::new();
    let total_selected = items.len();

    for item in items {
        if cancel.load(Ordering::Acquire) {
            return Err("Export cancelled".into());
        }
        let (master_key, vc_info) = match virtual_copy_map.get(&item.key) {
            Some((mk, cid, cnum)) => (*mk, Some((cid.as_str(), *cnum))),
            None => (item.key, None),
        };
        let recipe = match vc_info {
            Some((cid, _)) => all_vcs
                .get(cid)
                .and_then(|bytes| EditRecipe::from_json_bytes(bytes).ok())
                .unwrap_or_default(),
            None => library
                .file_edit(master_key)
                .ok()
                .flatten()
                .and_then(|r| EditRecipe::from_json_bytes(&r.recipe).ok())
                .unwrap_or_default(),
        };

        let source = match item.kind {
            MediaKind::Sidecar => continue,
            MediaKind::Video => ExportSource::VideoFile {
                path: item.path.clone(),
                video_config: build_video_export_config_for_item(
                    library,
                    master_key,
                    &recipe,
                    applies_log_correction,
                ),
            },
            MediaKind::Raw => {
                if is_synthetic_raster_in_raw(fs.as_ref(), &item.path) {
                    let fs_cl = Arc::clone(&fs);
                    let path_cl = item.path.clone();
                    let orient = item.orientation;
                    ExportSource::LazyImage(Arc::new(move || {
                        let mut scratch = DecoderScratch::new();
                        let (decoded, _) = scratch
                            .load_preview(
                                fs_cl.as_ref(),
                                &path_cl,
                                MediaKind::Image,
                                PreviewPurpose::Viewer,
                                u32::MAX,
                                orient,
                            )
                            .map_err(|e| format!("decode {}: {e}", path_cl.display()))?;
                        Ok((TileImage::from_rgba8_srgb(decoded.width, decoded.height, &decoded.rgba), 1))
                    }))
                } else {
                    let fs_cl = Arc::clone(&fs);
                    let path_cl = item.path.clone();
                    ExportSource::LazyRaw(Arc::new(move || {
                        if let Ok(mut worker) = mirume_raw::RawWorker::default_sibling()
                            && let Ok(frame) = worker.unpack_file(fs_cl.as_ref(), &path_cl)
                        {
                            return Ok(frame);
                        }
                        let mut f = fs_cl
                            .open(&path_cl)
                            .map_err(|e| format!("open {}: {e}", path_cl.display()))?;
                        let mut bytes = Vec::new();
                        f.read_to_end(&mut bytes)
                            .map_err(|e| format!("read {}: {e}", path_cl.display()))?;
                        mirume_raw::unpack_bytes(&bytes)
                            .map_err(|e| format!("RAW unpack {}: {e}", path_cl.display()))
                    }))
                }
            }
            MediaKind::Image => {
                let fs_cl = Arc::clone(&fs);
                let path_cl = item.path.clone();
                let orient = item.orientation;
                ExportSource::LazyImage(Arc::new(move || {
                    let mut scratch = DecoderScratch::new();
                    let (decoded, _) = scratch
                        .load_preview(
                            fs_cl.as_ref(),
                            &path_cl,
                            MediaKind::Image,
                            PreviewPurpose::Viewer,
                            u32::MAX,
                            orient,
                        )
                        .map_err(|e| format!("decode {}: {e}", path_cl.display()))?;
                    Ok((TileImage::from_rgba8_srgb(decoded.width, decoded.height, &decoded.rgba), 1))
                }))
            }
        };

        let meta = library.metadata(master_key).ok().flatten();
        let capture_ymd = meta
            .as_ref()
            .and_then(|m| m.capture_date.and_then(|cd| unix_secs_to_ymd(cd, m.utc_offset_seconds.map(i64::from))))
            .or_else(|| item.modified_secs.and_then(|ms| unix_secs_to_ymd(ms, None)));
        let camera = meta
            .as_ref()
            .and_then(|m| m.camera_model.clone())
            .or_else(|| item.camera_model.clone())
            .or_else(|| item.camera_make.clone());
        let copy_suffix = match vc_info {
            Some((_, num)) if num > 0 => format!("_copy{num}"),
            _ => String::new(),
        };

        let ext_masks = if recipe_needs_external_masks(&recipe)
            && let Some(cache) = ai_cache
        {
            let (prov, _) = rehydrate_cached_masks_for_recipe(
                cache,
                master_key,
                item.size,
                item.orientation,
                item.pixel_size,
                &recipe,
            );
            Some(Arc::new(prov))
        } else {
            None
        };

        let plan_idx = plan_items.len();
        item_contexts.insert(
            plan_idx,
            ExportDevelopContext::default()
                .with_lut_resolver(lut_resolver.clone())
                .with_external_masks(ext_masks)
                .with_is_raw(item.kind == MediaKind::Raw),
        );

        let stem = item
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("photo-{master_key}"));
        plan_items.push(ExportPlanItem {
            source,
            recipe,
            source_path: Some(item.path.clone()),
            source_exif_bytes: None,
            template_values: TemplateValues {
                filename: stem,
                capture_date: capture_ymd,
                today,
                camera,
                rating: item.rating,
                counter: plan_idx + 1,
                preset: String::new(),
                copy_suffix,
            },
        });
    }

    if cancel.load(Ordering::Acquire) {
        return Err("Export cancelled".into());
    }

    let fallback_folder = chosen_folder
        .map(Path::to_path_buf)
        .or_else(|| preset_lib.last_folder.as_deref().map(PathBuf::from));
    let plan = ExportPlan::build(plan_items, presets, fallback_folder.as_deref())
        .map_err(|e| e.to_string())?;
    let gate = WriteGate::new();
    for root in protected_roots {
        let _ = gate.protect(root);
    }
    let mut allowed_parents = std::collections::HashSet::new();
    for entry in &plan.entries {
        if let Some(parent) = entry.destination_path.parent()
            && allowed_parents.insert(parent.to_path_buf())
        {
            crate::workspace::allow_and_register_export_dir(
                &gate,
                Some(library),
                protected_roots,
                parent,
            )?;
        }
    }

    let completed = std::sync::atomic::AtomicUsize::new(0);
    let progress_mutex = std::sync::Mutex::new(&mut on_progress);
    let report = plan
        .execute_with_resolvers(&gate, gpu, lut_resolver, Some(cancel), |idx, _| {
            let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
            if let Ok(mut cb) = progress_mutex.lock() {
                (**cb)(done.min(total_selected), total_selected);
            }
            item_contexts.get(&idx).cloned()
        })
        .map_err(|e| e.to_string())?;
    on_progress(total_selected, total_selected);
    let total_bytes: usize = report.outcomes.iter().map(|o| o.bytes_written).sum();
    Ok(format!(
        "Exported {} files ({:.1} MB)",
        report.outcomes.len(),
        total_bytes as f64 / (1024.0 * 1024.0)
    ))
}

/// Builds a quick `Arc<AtomicBool>` cancellation token helper.
pub fn cancel_token() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retouch_dab_always_creates_real_retouch_layer_never_plain_brush() {
        let mut recipe = EditRecipe::default();
        // Plain adjustment layer at index 0 must NOT be overwritten by Heal dab
        let adj = MaskLayer::new(
            "Exposure 1",
            SwiftMask {
                components: vec![MaskComponent::new(MaskShape::Subject)],
                feather: 0.0,
            },
            EditRecipe::default(),
        );
        recipe.mask_layers = Some(vec![adj]);

        // Heal dab targeting index 0 (non-retouch) or out-of-bounds creates "Heal 2" with retouch: Some(Heal)
        let heal_idx = apply_retouch_dab_to_recipe(
            &mut recipe,
            0,
            0,
            NormalizedPoint::new(0.4, 0.5),
            0.04,
            0.5,
            0.8,
            1.0,
            false,
            true,
            false,
        );
        assert_eq!(heal_idx, 1);
        let layers = recipe.mask_layers.as_ref().unwrap();
        assert_eq!(layers.len(), 2);
        assert!(layers[0].retouch.is_none());
        assert_eq!(layers[1].name, "Heal 2");
        assert_eq!(layers[1].retouch.unwrap().mode, RetouchMode::Heal);
        assert!(matches!(layers[1].mask.components[0].shape, MaskShape::Brush(ref bs) if bs.strokes.len() == 1));

        // Clone ensure appends "Clone 3" with retouch: Some(Clone)
        let clone_idx = ensure_retouch_layer_in_recipe(&mut recipe, true);
        assert_eq!(clone_idx, 2);
        let layers = recipe.mask_layers.as_ref().unwrap();
        assert_eq!(layers[2].name, "Clone 3");
        assert_eq!(layers[2].retouch.unwrap().mode, RetouchMode::Clone);

        // Second Heal ensure reuses existing "Heal 2" layer at index 1
        assert_eq!(ensure_retouch_layer_in_recipe(&mut recipe, false), 1);
    }
}
