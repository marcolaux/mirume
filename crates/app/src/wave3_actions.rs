//! Wave-3 helpers for `mirume-app`:
//! - Preview decoding to linear RGBA f32 + sRGB RGBA8 for solvers / AI / LookMatch
//! - Pressure-sensitive `BrushDab` mutation onto `EditRecipe::mask_layers`
//! - 4-slot `.cube` LUT assignment (`EditRecipe::luts`)
//! - Capture One–style Multi-Recipe `ExportPlan` background runner (gated via `WriteGate`)
//! - View-model builders for `FilmLutUi`, `ReferenceLookUi`, `CameraCardUi`, `DuplicateGroupUi`
//! - File-type classifier for CLI args, window drops, and macOS Dock `kAEOpenDocuments`

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mirume_core::MediaKind;
use mirume_db::Library;
use mirume_db::duplicates::DuplicateGroup;
use mirume_develop::export_plan::{
    ExportPlan, ExportPlanItem, ExportPresetLibrary, ExportSource, TemplateValues,
};
use mirume_develop::lut::CubeLut;
use mirume_develop::tiles::srgb_to_linear;
use mirume_develop::{
    AiSelection, BrushStroke, BrushStrokes, ColorRange, EditRecipe, FacePart, FaceRegion, LutDomain, LutEntry,
    MaskComponent, MaskLayer, MaskShape, NormalizedPoint, SwiftMask, TileImage,
};
use mirume_fsio::SourceFs;
use mirume_fsio::write::WriteGate;
use mirume_gpu::GpuContext;
use mirume_media::{DecoderScratch, PreviewPurpose};
use mirume_session::{Item as SessionItem, Session};
use mirume_ui::chrome::{
    AiMaskRequestKind, CameraCardUi, DuplicateGroupUi, DuplicateMemberUi, FilmLutUi, ReferenceLookUi,
};
use mirume_video::VideoExportConfig;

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
        Some("mirume") => OpenedFileKind::Project,
        Some("mirumestyle") => OpenedFileKind::Style,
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

/// Appends one pressure-sensitive brush dab onto `(layer_idx, component_idx)` in `recipe.mask_layers`.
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
) {
    let layers = recipe.mask_layers.get_or_insert_with(Vec::new);
    while layers.len() <= layer_idx {
        let num = layers.len() + 1;
        layers.push(MaskLayer::new(
            format!("Brush {num}"),
            SwiftMask {
                components: vec![MaskComponent::new(MaskShape::Brush(BrushStrokes::default()))],
                feather: 0.0,
            },
            EditRecipe::default(),
        ));
    }
    let layer = &mut layers[layer_idx];
    while layer.mask.components.len() <= component_idx {
        layer.mask.components.push(MaskComponent::new(MaskShape::Brush(BrushStrokes::default())));
    }
    let comp = &mut layer.mask.components[component_idx];
    if !matches!(comp.shape, MaskShape::Brush(_)) {
        comp.shape = MaskShape::Brush(BrushStrokes::default());
    }
    let MaskShape::Brush(strokes) = &mut comp.shape else { return };
    let pressure_f64 = f64::from(pressure.clamp(0.05, 1.0));
    let need_new = start_new_stroke
        || strokes.strokes.is_empty()
        || strokes.strokes.last().is_some_and(|s| s.is_eraser != erase);
    if need_new {
        strokes.strokes.push(BrushStroke {
            points: vec![point],
            radius: f64::from(radius.clamp(0.003, 0.35)),
            hardness: f64::from((hardness * 100.0).clamp(0.0, 100.0)),
            flow: f64::from((flow * 100.0).clamp(1.0, 100.0)),
            is_eraser: erase,
            pressures: Some(vec![pressure_f64]),
            pressure_sizes: true,
            pressure_flows: true,
        });
    } else if let Some(last) = strokes.strokes.last_mut() {
        last.points.push(point);
        last.pressures.get_or_insert_with(Vec::new).push(pressure_f64);
    }
}

/// Inserts or replaces an AI / Face mask component on `layer_idx` in `recipe.mask_layers`.
pub fn set_ai_mask_component_on_recipe(recipe: &mut EditRecipe, layer_idx: usize, kind: &AiMaskRequestKind) {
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
        AiMaskRequestKind::Subject => "AI Subject".to_owned(),
        AiMaskRequestKind::People => "AI People".to_owned(),
        AiMaskRequestKind::Select { .. } => "AI Select".to_owned(),
        AiMaskRequestKind::Face(FacePart::Skin) => "Portrait · Skin".to_owned(),
        AiMaskRequestKind::Face(FacePart::Eyes) => "Portrait · Eyes".to_owned(),
        AiMaskRequestKind::Face(FacePart::Irises) => "Portrait · Irises".to_owned(),
        AiMaskRequestKind::Face(FacePart::Teeth) => "Portrait · Teeth".to_owned(),
        AiMaskRequestKind::Face(FacePart::Lips) => "Portrait · Lips".to_owned(),
    };
    let layers = recipe.mask_layers.get_or_insert_with(Vec::new);
    if layer_idx < layers.len() {
        if let Some(first) = layers[layer_idx].mask.components.first_mut() {
            first.shape = shape;
        } else {
            layers[layer_idx].mask.components.push(MaskComponent::new(shape));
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
            let category = if m.film.to_lowercase().contains("bw") || m.name.to_lowercase().contains("tri-x") || m.name.to_lowercase().contains("hp5") {
                "B&W".to_owned()
            } else if m.name.to_lowercase().contains("slide") || m.name.to_lowercase().contains("velvia") || m.name.to_lowercase().contains("provia") || m.name.to_lowercase().contains("ektachrome") {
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

/// Runs a Capture One–style Multi-Recipe [`ExportPlan`] on a background thread through a fresh
/// [`WriteGate`] protecting every source root.
#[allow(clippy::too_many_arguments)]
pub fn run_multi_recipe_export_job(
    fs: &dyn SourceFs,
    library: &Library,
    protected_roots: &[PathBuf],
    items: &[SessionItem],
    preset_lib: &ExportPresetLibrary,
    chosen_folder: Option<&Path>,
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

    let mut plan_items = Vec::with_capacity(items.len());
    let mut scratch = DecoderScratch::new();
    let mut raw_worker = mirume_raw::RawWorker::default_sibling().ok();
    for (idx, item) in items.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Err("Export cancelled".into());
        }
        let recipe = library
            .file_edit(item.key)
            .ok()
            .flatten()
            .and_then(|r| EditRecipe::from_json_bytes(&r.recipe).ok())
            .unwrap_or_default();
        let source = match item.kind {
            MediaKind::Sidecar => continue,
            MediaKind::Video => ExportSource::VideoFile {
                path: item.path.clone(),
                video_config: VideoExportConfig::default(),
            },
            MediaKind::Raw => {
                // Full-resolution 16-bit linear float RAW decode via sandboxed `mirume-raw-worker`
                // (falling back to in-process `unpack_bytes` or embedded preview for synthetic fixtures).
                let unpacked = raw_worker
                    .as_mut()
                    .and_then(|w| w.unpack_file(fs, &item.path).ok())
                    .or_else(|| {
                        use std::io::Read;
                        let mut f = fs.open(&item.path).ok()?;
                        let mut bytes = Vec::new();
                        f.read_to_end(&mut bytes).ok()?;
                        mirume_raw::unpack_bytes(&bytes).ok()
                    });
                match unpacked {
                    Some(raw_frame) => ExportSource::RawFile {
                        path: item.path.clone(),
                        frame: Some(raw_frame),
                        params: None,
                    },
                    None => {
                        let (decoded, _) = scratch
                            .load_preview(fs, &item.path, item.kind, PreviewPurpose::Viewer, u32::MAX, item.orientation)
                            .map_err(|e| format!("decode {}: {e}", item.path.display()))?;
                        ExportSource::LinearTiles {
                            tiles: TileImage::from_rgba8_srgb(decoded.width, decoded.height, &decoded.rgba),
                            orientation: 1,
                        }
                    }
                }
            }
            MediaKind::Image => {
                let (decoded, _) = scratch
                    .load_preview(fs, &item.path, item.kind, PreviewPurpose::Viewer, u32::MAX, item.orientation)
                    .map_err(|e| format!("decode {}: {e}", item.path.display()))?;
                ExportSource::LinearTiles {
                    tiles: TileImage::from_rgba8_srgb(decoded.width, decoded.height, &decoded.rgba),
                    orientation: 1,
                }
            }
        };
        let stem = item
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("photo-{}", item.key));
        plan_items.push(ExportPlanItem {
            source,
            recipe,
            source_path: Some(item.path.clone()),
            source_exif_bytes: None,
            template_values: TemplateValues {
                filename: stem,
                camera: item.camera_model.clone(),
                counter: idx + 1,
                ..Default::default()
            },
        });
        on_progress(idx + 1, items.len());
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
    for entry in &plan.entries {
        if let Some(parent) = entry.destination_path.parent() {
            gate.allow(parent).map_err(|e| format!("destination refused: {e}"))?;
            if !parent.exists() {
                let _ = gate.create_allowed_root(parent);
            }
        }
    }
    let report = plan.execute(&gate, gpu).map_err(|e| e.to_string())?;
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
