use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mirume_core::MediaKind;
use mirume_db::Library;
use mirume_develop::lut::LutResolver;
use mirume_develop::masks::ExternalMaskProvider;
use mirume_develop::{
    EditRecipe, ExportDevelopContext, ExportFormat, ExportOptions, TileImage, export_tiled_image_with_context,
};
use mirume_fsio::SourceFs;
use mirume_fsio::write::WriteGate;
use mirume_gpu::GpuContext;
use mirume_media::{DecoderScratch, PreviewPurpose};
use mirume_session::Item as SessionItem;
use mirume_ui::chrome::{
    CompareChoice, ExportFormatChoice, ExportResizeChoice, MultiExifSummaryUi, PasteEditsState, PasteToolGroup,
    SurroundBg,
};
use mirume_viewer::{CompareMode, ViewerBackground};

use super::snapshot::{LibrarySnapshot, item_camera_label};

/// Counts user tags strictly across `selected_items` (never leaking global library tags).
pub fn compute_multi_tag_counts(snap: &LibrarySnapshot, selected_items: &[SessionItem]) -> Vec<(String, usize)> {
    let mut counts: HashMap<String, (String, usize)> = HashMap::new();
    for it in selected_items {
        let master_key = snap.master_file_key(it.key);
        if let Some(tags) = snap.file_tags.get(&master_key) {
            let mut seen_on_item = HashSet::new();
            for tag in tags {
                let low = tag.to_lowercase();
                if seen_on_item.insert(low.clone()) {
                    let entry = counts.entry(low).or_insert_with(|| (tag.clone(), 0));
                    entry.1 += 1;
                }
            }
        }
    }
    let mut out: Vec<(String, usize)> = counts.into_values().collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    out
}

fn format_shutter_speed(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return String::new();
    }
    if secs >= 1.0 {
        if (secs - secs.round()).abs() < 0.05 {
            format!("{:.0} s", secs.round())
        } else {
            format!("{secs:.1} s")
        }
    } else {
        let denom = (1.0 / secs).round().max(1.0) as u64;
        format!("1/{denom} s")
    }
}

/// Aggregates focal length, aperture, shutter, ISO, cameras, lenses, and date span
/// across `selected_items` using `library.metadata(master_key)`.
pub fn compute_multi_exif_summary(
    library: &Library,
    snap: &LibrarySnapshot,
    selected_items: &[SessionItem],
) -> Option<MultiExifSummaryUi> {
    if selected_items.len() < 2 {
        return None;
    }
    let mut min_focal: Option<f64> = None;
    let mut max_focal: Option<f64> = None;
    let mut min_fnum: Option<f64> = None;
    let mut max_fnum: Option<f64> = None;
    let mut min_exp: Option<f64> = None;
    let mut max_exp: Option<f64> = None;
    let mut min_iso: Option<u32> = None;
    let mut max_iso: Option<u32> = None;
    let mut min_date: Option<f64> = None;
    let mut max_date: Option<f64> = None;

    let mut cameras = Vec::new();
    let mut camera_seen = BTreeSet::new();
    let mut lenses = Vec::new();
    let mut lens_seen = BTreeSet::new();

    // Collect unique master keys once and fetch EXIF metadata in a single batched SQLite query
    // (capped to avoid stalling on gigantic 100k+ Cmd+A selections).
    const MAX_EXIF_SUMMARY_ITEMS: usize = 2_048;
    let mut unique_masters: Vec<i64> = Vec::with_capacity(selected_items.len().min(MAX_EXIF_SUMMARY_ITEMS));
    let mut seen_masters: HashSet<i64> = HashSet::with_capacity(selected_items.len().min(MAX_EXIF_SUMMARY_ITEMS));
    for it in selected_items.iter().take(MAX_EXIF_SUMMARY_ITEMS) {
        let mk = snap.master_file_key(it.key);
        if seen_masters.insert(mk) {
            unique_masters.push(mk);
        }
    }
    let meta_map = library.metadata_batch(&unique_masters).unwrap_or_default();

    for it in selected_items.iter().take(MAX_EXIF_SUMMARY_ITEMS) {
        if let Some(cam) = item_camera_label(it) {
            let key = cam.to_ascii_lowercase();
            if camera_seen.insert(key) {
                cameras.push(cam);
            }
        }
        if let Some(d) = it.modified_secs.filter(|v| v.is_finite()) {
            min_date = Some(min_date.map_or(d, |m| m.min(d)));
            max_date = Some(max_date.map_or(d, |m| m.max(d)));
        }
        let mk = snap.master_file_key(it.key);
        if let Some(meta) = meta_map.get(&mk) {
            if let Some(cd) = meta.capture_date.filter(|v| v.is_finite()) {
                min_date = Some(min_date.map_or(cd, |m| m.min(cd)));
                max_date = Some(max_date.map_or(cd, |m| m.max(cd)));
            }
            if let Some(fl) = meta.focal_length_mm.filter(|v| v.is_finite() && *v > 0.0) {
                min_focal = Some(min_focal.map_or(fl, |m| m.min(fl)));
                max_focal = Some(max_focal.map_or(fl, |m| m.max(fl)));
            }
            if let Some(fnm) = meta.f_number.filter(|v| v.is_finite() && *v > 0.0) {
                min_fnum = Some(min_fnum.map_or(fnm, |m| m.min(fnm)));
                max_fnum = Some(max_fnum.map_or(fnm, |m| m.max(fnm)));
            }
            if let Some(ex) = meta.exposure_time_seconds.filter(|v| v.is_finite() && *v > 0.0) {
                min_exp = Some(min_exp.map_or(ex, |m| m.min(ex)));
                max_exp = Some(max_exp.map_or(ex, |m| m.max(ex)));
            }
            if let Some(iso) = meta.iso.filter(|v| *v > 0) {
                min_iso = Some(min_iso.map_or(iso, |m| m.min(iso)));
                max_iso = Some(max_iso.map_or(iso, |m| m.max(iso)));
            }
            if let Some(lens) = meta.lens_model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let key = lens.to_ascii_lowercase();
                if lens_seen.insert(key) {
                    lenses.push(lens.to_owned());
                }
            }
        }
    }

    let focal_range = min_focal.zip(max_focal).map(|(lo, hi)| {
        if (hi - lo).abs() < 0.2 {
            format!("{lo:.0} mm")
        } else {
            format!("{lo:.0}–{hi:.0} mm")
        }
    });
    let aperture_range = min_fnum.zip(max_fnum).map(|(lo, hi)| {
        if (hi - lo).abs() < 0.05 {
            format!("f/{lo:.1}")
        } else {
            format!("f/{lo:.1}–f/{hi:.1}")
        }
    });
    let shutter_range = min_exp.zip(max_exp).map(|(lo, hi)| {
        let a = format_shutter_speed(lo);
        let b = format_shutter_speed(hi);
        if a == b { a } else { format!("{a} – {b}") }
    });
    let iso_range = min_iso.zip(max_iso).map(|(lo, hi)| {
        if lo == hi {
            format!("ISO {lo}")
        } else {
            format!("ISO {lo}–{hi}")
        }
    });
    let date_range = min_date.zip(max_date).map(|(lo, hi)| {
        let d0 = mirume_ui::chrome::format_day((lo / 86_400.0).floor() as i32);
        let d1 = mirume_ui::chrome::format_day((hi / 86_400.0).floor() as i32);
        if d0 == d1 { d0 } else { format!("{d0} – {d1}") }
    });

    Some(MultiExifSummaryUi {
        focal_range,
        aperture_range,
        shutter_range,
        iso_range,
        cameras,
        lenses,
        date_range,
    })
}

/// Applies selected tool groups from `src` onto `dst` across all 28 tool groups,
/// returning the normalized merged recipe.
pub fn apply_selective_paste(dst: &EditRecipe, src: &EditRecipe, opts: &PasteEditsState) -> EditRecipe {
    let mut out = dst.clone();
    if !opts.use_tool_mask {
        if opts.include_wb {
            out.white_balance = src.white_balance;
        }
        if opts.include_tone {
            out.exposure = src.exposure;
        }
        if opts.include_hdr {
            out.high_dynamic_range = src.high_dynamic_range;
        }
        if opts.include_clarity {
            out.clarity = src.clarity;
        }
        if opts.include_color_bw {
            out.levels = src.levels;
            out.curves = src.curves.clone();
            out.curves_extra = src.curves_extra.clone();
            out.black_and_white = src.black_and_white;
        }
        if opts.include_effects {
            out.dehaze = src.dehaze;
            out.vignette = src.vignette;
            out.grain = src.grain;
        }
        if opts.include_masks {
            out.layers = src.layers.clone();
            out.mask_layers = src.mask_layers.clone();
        }
        return out.normalized();
    }

    for group in PasteToolGroup::ALL {
        if !opts.is_checked(group) {
            continue;
        }
        match group {
            PasteToolGroup::BaseCharacteristics => out.base = src.base,
            PasteToolGroup::Crop => {
                let src_crop = src.geometry.as_ref().and_then(|g| g.crop);
                if src_crop.is_some() || out.geometry.is_some() {
                    let mut geo = out.geometry.unwrap_or_default();
                    geo.crop = src_crop;
                    out.geometry = Some(geo);
                }
            }
            PasteToolGroup::RotationFlip => {
                let s = src.geometry.unwrap_or_default();
                if s.angle.abs() > 1e-6
                    || s.quarter_turns != 0
                    || s.flip_horizontal
                    || s.flip_vertical
                    || out.geometry.is_some()
                {
                    let mut geo = out.geometry.unwrap_or_default();
                    geo.angle = s.angle;
                    geo.quarter_turns = s.quarter_turns;
                    geo.flip_horizontal = s.flip_horizontal;
                    geo.flip_vertical = s.flip_vertical;
                    out.geometry = Some(geo);
                }
            }
            PasteToolGroup::Keystone => out.keystone = src.keystone,
            PasteToolGroup::LensCorrection => out.lens = src.lens,
            PasteToolGroup::WhiteBalance => out.white_balance = src.white_balance,
            PasteToolGroup::Exposure => out.exposure = src.exposure,
            PasteToolGroup::Hdr => out.high_dynamic_range = src.high_dynamic_range,
            PasteToolGroup::AdaptiveTone => out.adaptive_tone = src.adaptive_tone,
            PasteToolGroup::Levels => out.levels = src.levels,
            PasteToolGroup::ToneCurve => {
                out.curves = src.curves.clone();
                out.curves_extra = src.curves_extra.clone();
            }
            PasteToolGroup::Clarity => out.clarity = src.clarity,
            PasteToolGroup::Dehaze => out.dehaze = src.dehaze,
            PasteToolGroup::ColorBalance => out.color_balance = src.color_balance,
            PasteToolGroup::ColorEditor => out.color_editor = src.color_editor.clone(),
            PasteToolGroup::BlackAndWhite => out.black_and_white = src.black_and_white,
            PasteToolGroup::Monochrome => out.monochrome = src.monochrome,
            PasteToolGroup::FilmLuts => out.luts = src.luts.clone(),
            PasteToolGroup::Vignette => {
                out.vignette = src.vignette;
                out.vignette_geometry = src.vignette_geometry;
            }
            PasteToolGroup::BurnEdges => out.burn_edges = src.burn_edges,
            PasteToolGroup::FilmGrain => {
                out.grain = src.grain;
                out.grain_style = src.grain_style;
            }
            PasteToolGroup::Sharpening => out.sharpening = src.sharpening,
            PasteToolGroup::NoiseReduction => out.noise_reduction = src.noise_reduction,
            PasteToolGroup::Smoothing => out.smoothing = src.smoothing,
            PasteToolGroup::Defringe => out.purple_fringe = src.purple_fringe,
            PasteToolGroup::Moire => out.moire = src.moire,
            PasteToolGroup::HighlightProtection => out.protection = src.protection,
            PasteToolGroup::MaskLayers => {
                out.mask_layers = src.mask_layers.clone();
                out.layers = src.layers.clone();
            }
        }
    }
    out.normalized()
}

pub fn to_viewer_compare(choice: CompareChoice) -> CompareMode {
    match choice {
        CompareChoice::Off => CompareMode::Off,
        CompareChoice::Before => CompareMode::Before,
        CompareChoice::Split(p) => CompareMode::Split { position: p }.clamped(),
        CompareChoice::SideBySide => CompareMode::SideBySide,
    }
}

pub fn to_viewer_bg(bg: SurroundBg) -> ViewerBackground {
    match bg {
        SurroundBg::Black => ViewerBackground::Black,
        SurroundBg::Dark => ViewerBackground::Dark,
        SurroundBg::MidGrey => ViewerBackground::MidGrey,
        SurroundBg::LightGrey => ViewerBackground::LightGrey,
        SurroundBg::White => ViewerBackground::White,
    }
}

/// One item queued inside an export job.
pub struct ExportItemSpec {
    pub source_path: PathBuf,
    pub kind: MediaKind,
    pub orientation: Option<u16>,
    pub recipe: EditRecipe,
    pub output_filename: String,
    pub external_masks: Option<Arc<ExternalMaskProvider>>,
    pub as_shot_wb: Option<(f64, f64)>,
}

/// Parameters for a single- or multi-item non-destructive tiled export job.
pub struct ExportRequest {
    pub protected_roots: Vec<PathBuf>,
    pub items: Vec<ExportItemSpec>,
    pub format: ExportFormatChoice,
    pub quality: u8,
    pub resize: ExportResizeChoice,
    pub resize_px: u32,
    pub resize_percent: u8,
    pub destination: PathBuf,
    pub lut_resolver: Option<Arc<dyn LutResolver>>,
    pub library: Option<Arc<Library>>,
}

fn target_dimensions(w: u32, h: u32, resize: ExportResizeChoice, px: u32, pct: u8) -> (u32, u32) {
    if w == 0 || h == 0 {
        return (w, h);
    }
    match resize {
        ExportResizeChoice::Original => (w, h),
        ExportResizeChoice::LongEdge => {
            let cap = px.max(64);
            let long = w.max(h);
            if long <= cap {
                (w, h)
            } else {
                let s = f64::from(cap) / f64::from(long);
                (((f64::from(w) * s).round() as u32).max(1), ((f64::from(h) * s).round() as u32).max(1))
            }
        }
        ExportResizeChoice::ShortEdge => {
            let cap = px.max(64);
            let short = w.min(h);
            if short <= cap {
                (w, h)
            } else {
                let s = f64::from(cap) / f64::from(short);
                (((f64::from(w) * s).round() as u32).max(1), ((f64::from(h) * s).round() as u32).max(1))
            }
        }
        ExportResizeChoice::Percent => {
            let scale = f64::from(pct.clamp(10, 100)) / 100.0;
            (((f64::from(w) * scale).round() as u32).max(1), ((f64::from(h) * scale).round() as u32).max(1))
        }
    }
}

/// Registers `dest_dir` with `gate` (using `allow_export_folder` + `library.register_export_folder`
/// when `dest_dir` is a dedicated subfolder inside a protected library root, or `gate.allow` otherwise).
pub fn allow_and_register_export_dir(
    gate: &WriteGate,
    library: Option<&Library>,
    protected_roots: &[PathBuf],
    dest_dir: &Path,
) -> Result<(), String> {
    if !dest_dir.exists()
        && let Some(parent) = dest_dir.parent()
    {
        // Check whether `dest_dir` lies strictly inside any protected root.
        let parent_canon = parent.canonicalize().unwrap_or_else(|_| parent.to_path_buf());
        let target_inside_root = protected_roots.iter().find_map(|root| {
            let rc = root.canonicalize().unwrap_or_else(|_| root.clone());
            if parent_canon.starts_with(&rc) {
                let rel_parent = parent_canon.strip_prefix(&rc).ok()?;
                let leaf = dest_dir.file_name()?;
                let rel = if rel_parent.as_os_str().is_empty() {
                    PathBuf::from(leaf)
                } else {
                    rel_parent.join(leaf)
                };
                Some((root.clone(), rc, rel))
            } else {
                None
            }
        });
        if let Some((orig_root, _, rel)) = target_inside_root {
            gate.allow_export_folder(dest_dir)
                .map_err(|e| format!("destination error: {e}"))?;
            let _ = gate.create_allowed_root(dest_dir);
            if let Some(lib) = library
                && let Ok(db_roots) = lib.roots()
            {
                let orig_canon = orig_root.canonicalize().unwrap_or_else(|_| orig_root.clone());
                for r in db_roots {
                    let rp = PathBuf::from(&r.path);
                    let rc = rp.canonicalize().unwrap_or(rp);
                    if rc == orig_canon {
                        let _ = lib.register_export_folder(r.key, &rel.to_string_lossy());
                    }
                }
            }
            return Ok(());
        }
    }

    let dest_canon = dest_dir.canonicalize().unwrap_or_else(|_| dest_dir.to_path_buf());
    for root in protected_roots {
        let rc = root.canonicalize().unwrap_or_else(|_| root.clone());
        if dest_canon.starts_with(&rc) && dest_canon != rc {
            gate.allow_export_folder(dest_dir)
                .map_err(|e| format!("destination error: {e}"))?;
            if !dest_dir.exists() {
                let _ = gate.create_allowed_root(dest_dir);
            }
            if let Some(lib) = library
                && let Ok(rel) = dest_canon.strip_prefix(&rc)
                && let Ok(db_roots) = lib.roots()
            {
                for r in db_roots {
                    let rp = PathBuf::from(&r.path);
                    if rp.canonicalize().unwrap_or(rp) == rc {
                        let _ = lib.register_export_folder(r.key, &rel.to_string_lossy());
                    }
                }
            }
            return Ok(());
        }
    }

    gate.allow(dest_dir).map_err(|e| format!("destination error: {e}"))?;
    if !dest_dir.exists() {
        let _ = gate.create_allowed_root(dest_dir);
    }
    Ok(())
}

/// Runs a non-destructive tiled export (single or batch) strictly through a
/// fresh [`WriteGate`] protecting every library source root and allowing only `req.destination`.
pub fn run_export_job(
    fs: &dyn SourceFs,
    req: &ExportRequest,
    gpu: Option<&GpuContext>,
) -> Result<String, String> {
    if req.items.is_empty() {
        return Err("nothing selected to export".into());
    }
    let gate = WriteGate::new();
    for root in &req.protected_roots {
        let _ = gate.protect(root);
    }
    allow_and_register_export_dir(&gate, req.library.as_deref(), &req.protected_roots, &req.destination)?;

    let export_fmt = match req.format {
        ExportFormatChoice::Jpeg => ExportFormat::Jpeg { quality: req.quality },
        ExportFormatChoice::Png8 => ExportFormat::Png8,
        ExportFormatChoice::Png16 => ExportFormat::Png16,
        ExportFormatChoice::Tiff16 => ExportFormat::Tiff16,
    };

    let mut scratch = DecoderScratch::default();
    let mut total_bytes = 0usize;
    let mut last_summary = String::new();

    for spec in &req.items {
        let clean_name = Path::new(spec.output_filename.trim())
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("export.{}", req.format.extension()));
        let mut dest_path = req.destination.join(&clean_name);
        if dest_path.extension().is_none() {
            dest_path.set_extension(req.format.extension());
        }

        let (decoded, _) = scratch
            .load_preview(fs, &spec.source_path, spec.kind, PreviewPurpose::Viewer, u32::MAX, spec.orientation)
            .map_err(|e| format!("decode failed: {e}"))?;
        let (tw, th) = target_dimensions(decoded.width, decoded.height, req.resize, req.resize_px, req.resize_percent);
        let resized = scratch
            .resize_exact(decoded.width, decoded.height, decoded.rgba, tw, th)
            .map_err(|e| format!("resize failed: {e}"))?;
        let tiles = TileImage::from_rgba8_srgb(resized.width, resized.height, &resized.rgba);

        let dev_ctx = ExportDevelopContext::default()
            .with_lut_resolver(req.lut_resolver.clone())
            .with_external_masks(spec.external_masks.clone())
            .with_is_raw(spec.kind == MediaKind::Raw)
            .with_as_shot_wb(spec.as_shot_wb);

        let outcome = export_tiled_image_with_context(
            &tiles,
            1,
            &spec.recipe,
            &dest_path,
            &ExportOptions { format: export_fmt },
            &gate,
            gpu,
            &dev_ctx,
        )
        .map_err(|e| e.to_string())?;
        total_bytes += outcome.bytes_written;
        last_summary = format!(
            "Exported {} ({}x{}, {:.1} KB)",
            outcome.output_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            outcome.width,
            outcome.height,
            outcome.bytes_written as f64 / 1024.0
        );
    }

    if req.items.len() == 1 {
        Ok(last_summary)
    } else {
        Ok(format!("Exported {} photos ({:.1} MB)", req.items.len(), total_bytes as f64 / (1024.0 * 1024.0)))
    }
}
