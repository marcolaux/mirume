//! `mirume-quality`: the Rust half of the develop-quality review
//! (`tools/quality`, see its README).
//!
//! ```text
//! mirume-quality suite <scenarios.json>   complete and validate a scenario suite;
//!                                         prints it with canonical recipes, the
//!                                         form both engines read
//! mirume-quality render <job.json>        develop a source with every scenario
//!                                         of a job and write the views
//! ```
//!
//! A job is one source picture and a list of recipes. The source is decoded
//! once, exactly as an export decodes it ([`PreparedSource`]), and developed
//! once per scenario at full size; from each result the tool writes a reduced
//! overview and 100 % crops as 16-bit sRGB (`<scenario>.<view>.u16`, RGB,
//! little-endian, rows top to bottom) plus an `index.json`. The Swift
//! reference renderer (`tools/quality/swiftref`) writes the same files from
//! the same job, so the two can be measured side by side.
//!
//! Unlike `mirume-cli` this tool writes pictures, so it is for files the
//! owner hands over (the repository's `examples/`), never a library or the
//! NAS. The source's folder is protected in the write gate; the only files
//! written are those inside the job's `outDir`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use mirume_core::MediaKind;
use mirume_develop::export_plan::{PreparedSource, ResampleKernel, resample_linear_rgba};
use mirume_develop::{EditRecipe, ExportDevelopContext};
use mirume_fsio::write::WriteGate;
use mirume_fsio::{LocalFs, SourceFs};
use mirume_gpu::GpuContext;
use mirume_media::{DecoderScratch, PreviewPurpose};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

fn usage() -> ExitCode {
    eprintln!(
        "usage: mirume-quality suite <scenarios.json>\n       mirume-quality render <job.json>\n       mirume-quality probe <raw> [cx cy [size]]\n       mirume-quality linear <source> <out.f32> [cx cy [size]]"
    );
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match (args.first().map(String::as_str), args.get(1)) {
        (Some("suite"), Some(path)) => suite(Path::new(path)),
        (Some("render"), Some(path)) => render(Path::new(path)),
        (Some("probe"), Some(path)) => probe(Path::new(path), &args[2..]),
        (Some("linear"), Some(path)) => linear(Path::new(path), &args[2..]),
        _ => return usage(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("mirume-quality: {message}");
            ExitCode::FAILURE
        }
    }
}

// ---- suite ----------------------------------------------------------------------

#[derive(Deserialize)]
struct SuiteFile {
    scenarios: Vec<SuiteScenario>,
}

#[derive(Deserialize)]
struct SuiteScenario {
    id: String,
    module: String,
    label: String,
    recipe: Value,
}

/// Reads a hand-written suite of partial recipes and prints it with every
/// recipe in canonical form: all fields present, which is what the Swift
/// decoder needs, and exactly what the Rust engine will render.
fn suite(path: &Path) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let file: SuiteFile = serde_json::from_slice(&bytes).map_err(|e| format!("parse {}: {e}", path.display()))?;
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::with_capacity(file.scenarios.len());
    for s in file.scenarios {
        if !s.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || s.id.is_empty() {
            return Err(format!("scenario id {:?}: letters, digits and '_' only", s.id));
        }
        if !seen.insert(s.id.clone()) {
            return Err(format!("scenario id {:?} is used twice", s.id));
        }
        let recipe = parse_recipe(&s.recipe).map_err(|e| format!("scenario {}: {e}", s.id))?;
        let canonical = recipe.to_canonical_json_bytes().map_err(|e| format!("scenario {}: {e}", s.id))?;
        let canonical: Value = serde_json::from_slice(&canonical).map_err(|e| format!("scenario {}: {e}", s.id))?;
        if s.id != "neutral" && recipe.is_identity() {
            return Err(format!("scenario {}: the recipe changes nothing (a mistyped key?)", s.id));
        }
        out.push(json!({ "id": s.id, "module": s.module, "label": s.label, "recipe": canonical }));
    }
    println!("{}", serde_json::to_string_pretty(&json!({ "scenarios": out })).map_err(|e| e.to_string())?);
    Ok(())
}

fn parse_recipe(value: &Value) -> Result<EditRecipe, String> {
    let bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    EditRecipe::from_json_bytes(&bytes).map_err(|e| format!("bad recipe: {e}"))
}

// ---- render ---------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Job {
    source: PathBuf,
    out_dir: PathBuf,
    overview_long_edge: u32,
    #[serde(default)]
    crops: Vec<Crop>,
    scenarios: Vec<JobScenario>,
}

#[derive(Deserialize)]
struct Crop {
    name: String,
    /// Centre of the crop, 0…1 from the top-left of the developed picture.
    cx: f64,
    cy: f64,
    /// Edge of the square crop, in pixels of the full-size render.
    size: u32,
}

#[derive(Deserialize)]
struct JobScenario {
    id: String,
    recipe: Value,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    engine: &'static str,
    source: String,
    full_width: u32,
    full_height: u32,
    used_gpu: bool,
    images: Vec<IndexImage>,
    timings: Vec<IndexTiming>,
    failures: Vec<String>,
}

#[derive(Serialize)]
struct IndexImage {
    scenario: String,
    view: String,
    file: String,
    width: u32,
    height: u32,
}

#[derive(Serialize)]
struct IndexTiming {
    scenario: String,
    ms: f64,
}

fn render(job_path: &Path) -> Result<(), String> {
    let bytes = std::fs::read(job_path).map_err(|e| format!("read {}: {e}", job_path.display()))?;
    let job: Job = serde_json::from_slice(&bytes).map_err(|e| format!("parse {}: {e}", job_path.display()))?;

    let source_dir = job.source.parent().ok_or("the source has no folder")?;
    let gate = WriteGate::new();
    gate.protect(source_dir).map_err(|e| format!("protect {}: {e}", source_dir.display()))?;
    std::fs::create_dir_all(&job.out_dir).map_err(|e| format!("create {}: {e}", job.out_dir.display()))?;
    gate.allow(&job.out_dir).map_err(|e| format!("allow {}: {e}", job.out_dir.display()))?;
    // Refused here if `outDir` is inside the source's folder: protected roots win.
    gate.check(&job.out_dir.join("index.json")).map_err(|e| format!("outDir is not writable: {e}"))?;

    let gpu = GpuContext::new_headless().ok();
    if gpu.is_none() {
        eprintln!("mirume-quality: no GPU adapter, rendering on the CPU reference path");
    }
    let prepared = prepare(&job.source, gpu.as_deref())?;

    let mut index = Index {
        engine: "rust",
        source: job.source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        full_width: 0,
        full_height: 0,
        used_gpu: false,
        images: Vec::new(),
        timings: Vec::new(),
        failures: Vec::new(),
    };

    for scenario in &job.scenarios {
        let recipe = parse_recipe(&scenario.recipe).map_err(|e| format!("scenario {}: {e}", scenario.id))?;
        let t0 = Instant::now();
        let (developed, used_gpu) = prepared.develop(&recipe, gpu.as_deref());
        index.used_gpu |= used_gpu;
        let (w, h) = (developed.width(), developed.height());
        index.full_width = w;
        index.full_height = h;
        let flat = developed.to_rgba_f32();

        let factor = (f64::from(job.overview_long_edge) / f64::from(w.max(h))).min(1.0);
        let (ow, oh) = (((f64::from(w) * factor).floor() as u32).max(1), ((f64::from(h) * factor).floor() as u32).max(1));
        match resample_linear_rgba(&flat, w, h, ow, oh, ResampleKernel::Lanczos3) {
            Ok(small) => write_view(&gate, &job.out_dir, &mut index, &scenario.id, "overview", ow, oh, &small)?,
            Err(e) => index.failures.push(format!("{}.overview: {e}", scenario.id)),
        }

        for crop in &job.crops {
            let size = crop.size.min(w).min(h);
            let left = ((crop.cx * f64::from(w)) as i64 - i64::from(size / 2)).clamp(0, i64::from(w - size)) as u32;
            let top = ((crop.cy * f64::from(h)) as i64 - i64::from(size / 2)).clamp(0, i64::from(h - size)) as u32;
            let mut cut = Vec::with_capacity((size * size) as usize);
            for y in top..top + size {
                let row = (y * w + left) as usize;
                cut.extend_from_slice(&flat[row..row + size as usize]);
            }
            write_view(&gate, &job.out_dir, &mut index, &scenario.id, &crop.name, size, size, &cut)?;
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        eprintln!("rust   {:<28} {ms:>7.0} ms", scenario.id);
        index.timings.push(IndexTiming { scenario: scenario.id.clone(), ms });
    }

    let json = serde_json::to_vec_pretty(&index).map_err(|e| e.to_string())?;
    gate.replace_own(&job.out_dir.join("index.json"), &json).map_err(|e| format!("write index.json: {e}"))?;
    if index.failures.is_empty() { Ok(()) } else { Err(format!("{} view(s) failed", index.failures.len())) }
}

// ---- probe -----------------------------------------------------------------------

/// Prints what the RAW stage knows about a spot: the sensor's ceilings, what
/// clipped there, the colour the surroundings suggest and what the highlight
/// reconstruction makes of it. `cx cy` are fractions of the sensor frame (not
/// of the oriented picture), `size` the window's edge in sensor pixels.
fn probe(source: &Path, rest: &[String]) -> Result<(), String> {
    let number = |i: usize, default: f32| rest.get(i).and_then(|v| v.parse::<f32>().ok()).unwrap_or(default);
    let (cx, cy, size) = (number(0, 0.5), number(1, 0.5), number(2, 32.0).max(2.0) as u32);
    let name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if MediaKind::from_name(&name) != Some(MediaKind::Raw) {
        return probe_still(source);
    }
    let frame = unpack(source)?;
    let meta = &frame.meta;
    let wb = mirume_raw::RawRenderParams::from_meta(meta).wb;
    let guide = mirume_raw::HighlightGuide::analyse(&frame, wb);
    let x0 = ((cx * meta.width as f32) as u32).saturating_sub(size / 2) / 2 * 2;
    let y0 = ((cy * meta.height as f32) as u32).saturating_sub(size / 2) / 2 * 2;
    let stats = mirume_raw::highlights::window_stats(&frame, wb, &guide, x0, y0, x0 + size, y0 + size);
    let chroma = guide.sample(x0 + size / 2, y0 + size / 2);
    let rebuilt = mirume_raw::highlights::reconstruct(stats.mean, chroma, guide.clip);
    let out = json!({
        "sensor": [meta.width, meta.height],
        "blackLevel": meta.black_level, "whiteLevel": meta.white_level, "wb": wb,
        "ceiling": guide.clip, "anyClipped": guide.any_clipped,
        "baselineExposureEv": meta.baseline_exposure_ev,
        "profileToneCurvePoints": meta.profile_tone_curve.as_ref().map_or(0, Vec::len),
        // The lens correction the file carries: one radial polynomial for all
        // colours, or one each for red, green and blue.
        "lensWarp": meta.dng_warp.as_ref().map(|w| w.planes.iter().map(|p| p.radial).collect::<Vec<_>>()),
        "lensVignette": meta.dng_vignette.as_ref().map(|v| v.coeffs),
        "guide": {"cell": guide.cell, "size": [guide.width, guide.height]},
        "window": {"x": x0, "y": y0, "size": size, "mean": stats.mean, "clippedShare": stats.clipped},
        "surroundingColour": chroma, "reconstructed": rebuilt,
    });
    println!("{}", serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?);
    Ok(())
}

/// A finished still (TIFF, PNG, JPEG …) through both of its decoders: the
/// viewer's 8-bit preview and the full-precision develop source.
fn probe_still(source: &Path) -> Result<(), String> {
    let fs = LocalFs;
    let started = Instant::now();
    let preview = DecoderScratch::new()
        .load_preview(&fs, source, MediaKind::Image, PreviewPurpose::Viewer, mirume_media::decode::VIEWER_MAX_EDGE, None)
        .map(|(image, cost)| json!({"size": [image.width, image.height], "bytesRead": cost.bytes, "reads": cost.reads}))
        .unwrap_or_else(|e| json!({"error": e.to_string()}));
    let preview_ms = started.elapsed().as_millis() as u64;
    let started = Instant::now();
    let linear = match mirume_media::load_linear_still(&fs, source, None, None) {
        Ok((still, cost)) => {
            let n = still.rgba.len().max(1) as f64;
            let mut mean = [0.0f64; 3];
            let (mut below, mut above) = (0u64, 0u64);
            for px in &still.rgba {
                for c in 0..3 {
                    mean[c] += f64::from(px[c]) / n;
                }
                below += u64::from(px[0].min(px[1]).min(px[2]) < -1e-4);
                above += u64::from(px[0].max(px[1]).max(px[2]) > 1.0 + 1e-4);
            }
            json!({
                "size": [still.width, still.height], "orientation": still.orientation,
                "bitsPerSample": still.source_bits, "colour": format!("{:?}", still.colour),
                "meanLinear": mean, "shareOutsideSrgb": (below + above) as f64 / n,
                "bytesRead": cost.bytes, "reads": cost.reads,
            })
        }
        Err(e) => json!({"error": e.to_string()}),
    };
    let linear_ms = started.elapsed().as_millis() as u64;
    let file_bytes = std::fs::metadata(source).map(|m| m.len()).unwrap_or(0);
    let out = json!({
        "fileBytes": file_bytes,
        "viewerPreview": preview, "viewerPreviewMs": preview_ms,
        "developSource": linear, "developSourceMs": linear_ms,
    });
    println!("{}", serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?);
    Ok(())
}

/// Writes a crop of the decoded source before any develop (demosaiced,
/// white-balanced, scene-linear; no curve, noise reduction or sharpening) as
/// raw little-endian `f32` RGB rows, and prints its geometry. `cx`, `cy` are
/// the crop's centre as fractions of the decoded size, in the sensor's own
/// orientation. For judging the demosaic on its own against another one.
fn linear(source: &Path, rest: &[String]) -> Result<(), String> {
    let out = rest.first().ok_or("linear: missing output path")?;
    let num = |i: usize, default: f64| rest.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(default);
    let (cx, cy, size) = (num(1, 0.5), num(2, 0.5), num(3, 1024.0) as u32);
    let gpu = GpuContext::new_headless().ok();
    let prepared = prepare(source, gpu.as_deref())?;
    let (w, h) = prepared.decoded_size();
    let flat = prepared.linear_tiles().to_rgba_f32();
    let size = size.min(w).min(h);
    let left = ((cx * f64::from(w)) as i64 - i64::from(size / 2)).clamp(0, i64::from(w - size)) as u32;
    let top = ((cy * f64::from(h)) as i64 - i64::from(size / 2)).clamp(0, i64::from(h - size)) as u32;
    let mut bytes = Vec::with_capacity((size * size * 12) as usize);
    for y in top..top + size {
        for x in left..left + size {
            for c in &flat[(y * w + x) as usize][..3] {
                bytes.extend_from_slice(&c.to_le_bytes());
            }
        }
    }
    // The same guard as `render`: the source's folder is protected, only the output's is writable.
    let out_path = PathBuf::from(out);
    let out_dir = out_path.parent().filter(|d| !d.as_os_str().is_empty()).ok_or("linear: the output needs a folder")?;
    let gate = WriteGate::new();
    gate.protect(source.parent().ok_or("the source has no folder")?).map_err(|e| format!("protect: {e}"))?;
    gate.allow(out_dir).map_err(|e| format!("allow {}: {e}", out_dir.display()))?;
    gate.replace_own(&out_path, &bytes).map_err(|e| format!("write {out}: {e}"))?;
    println!("{}", json!({"width": w, "height": h, "left": left, "top": top, "size": size}));
    Ok(())
}

/// Unpacks a RAW through the sandboxed worker, in-process as a fallback.
fn unpack(source: &Path) -> Result<mirume_raw::RawFrame, String> {
    let fs = LocalFs;
    let name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match mirume_raw::RawWorker::default_sibling().and_then(|mut w| w.unpack_file(&fs, source)) {
        Ok(frame) => Ok(frame),
        Err(worker_err) => {
            use std::io::Read;
            let mut bytes = Vec::new();
            fs.open(source).and_then(|mut f| f.read_to_end(&mut bytes)).map_err(|e| format!("read {name}: {e}"))?;
            mirume_raw::unpack_bytes(&bytes)
                .map_err(|e| format!("RAW unpack of {name} failed (worker: {worker_err}; in-process: {e})"))
        }
    }
}

/// Decodes the source once, the way the app's export does: a RAW through the
/// sandboxed worker (in-process as a fallback) and our own demosaic, anything
/// else through the still decoder.
fn prepare(source: &Path, gpu: Option<&GpuContext>) -> Result<PreparedSource, String> {
    let fs = LocalFs;
    let name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let context = ExportDevelopContext::default();
    if MediaKind::from_name(&name) == Some(MediaKind::Raw) {
        let frame = unpack(source)?;
        return PreparedSource::from_raw_frame(&frame, None, gpu, &context).map_err(|e| format!("decode {name}: {e}"));
    }
    let (tiles, orientation) = mirume_develop::export_plan::load_still_source(&fs, source, None)?;
    Ok(PreparedSource::from_linear_tiles(tiles, orientation, &context))
}

#[allow(clippy::too_many_arguments)]
fn write_view(
    gate: &WriteGate,
    out_dir: &Path,
    index: &mut Index,
    scenario: &str,
    view: &str,
    width: u32,
    height: u32,
    linear: &[[f32; 4]],
) -> Result<(), String> {
    let mut bytes = Vec::with_capacity(linear.len() * 6);
    for px in linear {
        for c in &px[..3] {
            let v = (mirume_develop::pointwise::encode_display_scalar(*c).clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
            bytes.extend_from_slice(&v.to_le_bytes());
        }
    }
    let file = format!("{scenario}.{view}.u16");
    gate.replace_own(&out_dir.join(&file), &bytes).map_err(|e| format!("write {file}: {e}"))?;
    index.images.push(IndexImage { scenario: scenario.to_owned(), view: view.to_owned(), file, width, height });
    Ok(())
}
