//! `mirume-cli`: drives a headless session through the command registry.
//!
//! ```text
//! mirume-cli commands                     every command, as JSON lines
//! mirume-cli run <script>                 run a script, one command per line ('-' reads stdin)
//! mirume-cli run -e '<command>' [-e …]    run commands given inline
//!     --keep-going                        do not stop at the first failure
//!     --library <file>                    use (or create) a library on disk;
//!                                         without it the library is in memory
//! mirume-cli scan <folder>… [--library <file>] [--repeat N]
//!                                         scan folders and print counts and
//!                                         timings only (safe for the NAS)
//! ```
//!
//! Each command prints one JSON line: `{"command", "ok", "data" | "error", "ms"}`.
//! The exit status is 0 only if every command succeeded.
//!
//! The only file this tool ever writes is the `--library` file (and SQLite's
//! `-wal` and `-shm` beside it): the write gate allows that one folder, and
//! every folder added as a source is protected.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

use mirume_core::{CommandError, Registry, parse_line};
use mirume_db::Library;
use mirume_develop::{Clarity, ClarityMode, DevelopEngine, DevelopView, EditRecipe, Exposure, MomentsQuality, WhiteBalance};
use mirume_fsio::LocalFs;
use mirume_fsio::write::WriteGate;
use mirume_gpu::{GpuContext, wgpu};
use mirume_media::ThumbnailStore;
use mirume_session::{Session, registry};
use serde_json::json;

fn usage() -> ExitCode {
    eprintln!(
        "usage: mirume-cli commands\n       mirume-cli run [--keep-going] [--library <file>] [--export-dir <dir>] (<script> | -e '<command>' …)\n       mirume-cli scan <folder>… [--library <file>] [--repeat N]\n       mirume-cli upgrade <library.sqlite>\n       mirume-cli develop-bench [--size 100mp|24mp] [--frames N]"
    );
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("commands") => {
            let reg: Registry<Session> = registry();
            let mut out = std::io::stdout().lock();
            for spec in reg.specs() {
                let _ = writeln!(out, "{}", json!(spec));
            }
            ExitCode::SUCCESS
        }
        Some("run") => run(&args[1..]),
        Some("scan") => scan(&args[1..]),
        Some("upgrade") => upgrade(&args[1..]),
        Some("develop-bench") => develop_bench(&args[1..]),
        _ => usage(),
    }
}

fn run(args: &[String]) -> ExitCode {
    let mut keep_going = false;
    let mut library = None;
    let mut export_dir = None;
    let mut inline = Vec::new();
    let mut script = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--keep-going" => keep_going = true,
            "--library" => match it.next() {
                Some(p) => library = Some(PathBuf::from(p)),
                None => return usage(),
            },
            "--export-dir" => match it.next() {
                Some(p) => export_dir = Some(PathBuf::from(p)),
                None => return usage(),
            },
            "-e" => match it.next() {
                Some(c) => inline.push(c.clone()),
                None => return usage(),
            },
            s if script.is_none() && inline.is_empty() => script = Some(s.to_owned()),
            _ => return usage(),
        }
    }
    let lines: Vec<String> = match script.as_deref() {
        Some("-") => std::io::stdin().lock().lines().map_while(Result::ok).collect(),
        Some(path) => match std::fs::read_to_string(path) {
            Ok(text) => text.lines().map(str::to_owned).collect(),
            Err(e) => {
                eprintln!("mirume-cli: {path}: {e}");
                return ExitCode::from(2);
            }
        },
        None if inline.is_empty() => return usage(),
        None => inline,
    };

    let mut session = match open_session(library.as_deref(), export_dir.as_deref()) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("mirume-cli: {e}");
            return ExitCode::from(2);
        }
    };
    let reg = registry();
    let mut failed = false;
    let mut out = std::io::stdout().lock();
    for line in &lines {
        let parsed = match parse_line(line) {
            Ok(None) => continue,
            Ok(Some(p)) => Ok(p),
            Err(e) => Err(e),
        };
        let t0 = Instant::now();
        let (command, result) = match parsed {
            Ok((id, a)) => {
                let r = reg.run(&mut session, &id, &a);
                (id, r)
            }
            Err(e) => (line.clone(), Err::<_, CommandError>(e)),
        };
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let record = match &result {
            Ok(o) => json!({ "command": command, "ok": true, "data": o.data, "ms": ms }),
            Err(e) => json!({ "command": command, "ok": false, "error": e, "message": e.to_string(), "ms": ms }),
        };
        let _ = writeln!(out, "{record}");
        if result.is_err() {
            failed = true;
            if !keep_going {
                break;
            }
        }
    }
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

/// A session whose write gate allows nothing but the library's own folder
/// (and an optional explicit `--export-dir` folder).
fn open_session(library: Option<&Path>, export_dir: Option<&Path>) -> Result<Session, String> {
    let gate = Arc::new(WriteGate::new());
    if let Some(exp) = export_dir {
        gate.allow(exp).map_err(|e| format!("{}: {e}", exp.display()))?;
        if !exp.exists() {
            gate.create_allowed_root(exp).map_err(|e| e.to_string())?;
        }
    }
    let Some(path) = library else {
        return Ok(Session::new(Arc::new(LocalFs), gate));
    };
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    gate.allow(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if !dir.exists() {
        gate.create_allowed_root(&dir).map_err(|e| e.to_string())?;
    }
    let lib = Library::open(path, &gate).map_err(|e| e.to_string())?;
    let thumbs = ThumbnailStore::open(&dir.join("thumbs.sqlite"), &gate).map_err(|e| e.to_string())?;
    Ok(Session::with_library_and_thumbs(Arc::new(LocalFs), gate, lib, thumbs))
}

/// Scans folders and prints numbers only: no file or folder name ever
/// reaches the output, so it can run against confidential folders.
fn scan(args: &[String]) -> ExitCode {
    let mut folders = Vec::new();
    let mut library = None;
    let mut repeat = 1usize;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--library" => match it.next() {
                Some(p) => library = Some(PathBuf::from(p)),
                None => return usage(),
            },
            "--repeat" => match it.next().and_then(|n| n.parse().ok()) {
                Some(n) => repeat = n,
                None => return usage(),
            },
            f => folders.push(PathBuf::from(f)),
        }
    }
    if folders.is_empty() {
        return usage();
    }
    let t0 = Instant::now();
    let mut session = match open_session(library.as_deref(), None) {
        Ok(s) => s,
        Err(_) => {
            eprintln!("mirume-cli: the library could not be opened");
            return ExitCode::from(2);
        }
    };
    let open_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let reg = registry();
    for f in &folders {
        if reg.run(&mut session, "library.add-folder", &[f.to_string_lossy().into_owned()]).is_err() {
            eprintln!("mirume-cli: a folder could not be added");
            return ExitCode::FAILURE;
        }
    }
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", json!({ "open_ms": open_ms, "items_before": session.items().len() }));
    for run in 0..repeat {
        let s = session.scan();
        let t = Instant::now();
        let rows = session.library().grid_rows().map(|r| r.len()).unwrap_or(0);
        let grid_ms = t.elapsed().as_secs_f64() * 1000.0;
        let _ = writeln!(
            out,
            "{}",
            json!({
                "run": run,
                "files_seen": s.files_seen, "items": s.items, "sidecars": s.sidecars,
                "new": s.new, "changed": s.changed, "missing": s.missing,
                "metadata_read": s.metadata_read, "bytes_read": s.bytes_read,
                "unreadable_dirs": s.unreadable_dirs, "unreadable_files": s.unreadable_files,
                "list_s": s.list_seconds, "metadata_s": s.metadata_seconds, "total_s": s.seconds,
                "grid_rows": rows, "grid_query_ms": grid_ms,
            })
        );
    }
    ExitCode::SUCCESS
}

/// Upgrades a Swift-era GRDB library in place (with mandatory `WriteGate`
/// backup and row-count verification). Prints counts and timings only — no
/// file or folder names from inside the library ever reach stdout.
fn upgrade(args: &[String]) -> ExitCode {
    let [lib_arg] = args else { return usage() };
    let path = PathBuf::from(lib_arg);
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let gate = WriteGate::new();
    if let Err(e) = gate.allow(&dir) {
        eprintln!("mirume-cli: {e}");
        return ExitCode::from(2);
    }
    match Library::open_with_upgrade_report(&path, &gate) {
        Ok((lib, report)) => {
            let counts = lib.counts().unwrap_or_default();
            let compat = lib.compat_counts().unwrap_or_default();
            let mut out = std::io::stdout().lock();
            let _ = writeln!(
                out,
                "{}",
                json!({
                    "upgraded": report.is_some(),
                    "seconds": report.as_ref().map(|r| r.seconds),
                    "backup_created": report.as_ref().is_some_and(|r| r.backup.is_file()),
                    "log_created": report.as_ref().is_some_and(|r| r.log.is_file()),
                    "counts": {
                        "roots": counts.roots,
                        "present": counts.present,
                        "missing": counts.missing,
                        "with_metadata": counts.with_metadata,
                        "ratings": compat.ratings,
                        "albums": compat.albums,
                        "album_members": compat.album_members,
                        "file_edits": compat.file_edits,
                        "virtual_copies": compat.virtual_copies,
                        "edit_snapshots": compat.edit_snapshots,
                        "edit_styles": compat.edit_styles,
                        "notes": compat.notes,
                        "user_tags": compat.user_tags,
                        "binned": compat.binned,
                    }
                })
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("mirume-cli: upgrade failed: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Benchmarks M4 `DevelopEngine` on a synthetic 100 MP (11648×8736) or 24 MP
/// (6000×4000) scene-linear target: slider-to-GPU-complete p95 latency across
/// Local Laplacian clarity, radius, and white-balance drag (mip-1 moments) +
/// release (full moments), tiled 2048² apply, and peak RSS memory.
fn develop_bench(args: &[String]) -> ExitCode {
    let mut size = (11648u32, 8736u32);
    let mut frames = 60usize;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--size" => match it.next().map(String::as_str) {
                Some("100mp") => size = (11648, 8736),
                Some("24mp") => size = (6000, 4000),
                _ => return usage(),
            },
            "--frames" => match it.next().and_then(|v| v.parse().ok()) {
                Some(n) if n >= 5 => frames = n,
                _ => return usage(),
            },
            _ => return usage(),
        }
    }

    let gpu = match GpuContext::new_headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("mirume-cli: no GPU adapter: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut engine = DevelopEngine::new(gpu.device.clone(), gpu.queue.clone());
    let t_gen = Instant::now();
    engine.load_synthetic_debug(size.0, size.1);
    engine.poll_wait();
    let gen_ms = t_gen.elapsed().as_secs_f64() * 1000.0;

    let vp = (2800u32, 1736u32);
    let format = wgpu::TextureFormat::Rgba16Float;
    let target_tex = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("bench offscreen"),
        size: wgpu::Extent3d { width: vp.0, height: vp.1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let target_view = target_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let percentile = |mut xs: Vec<f64>, p: f64| -> (f64, f64, f64) {
        xs.sort_by(f64::total_cmp);
        let p50 = xs[xs.len() / 2];
        let p95 = xs[((xs.len() as f64 * p) as usize).min(xs.len() - 1)];
        let max = *xs.last().unwrap_or(&0.0);
        (p50, p95, max)
    };

    // Warm up pipelines & full base once.
    let mut recipe = EditRecipe {
        clarity: Some(Clarity { amount: 50.0, mode: ClarityMode::LocalLaplacian, ..Default::default() }),
        ..Default::default()
    };
    engine.render_into_view(&target_view, format, vp, DevelopView::Fit, &recipe, MomentsQuality::Full);
    engine.poll_wait();

    // 1. Local Laplacian clarity + exposure drag (0 compute passes, view pass only)
    let mut llap_drag = Vec::with_capacity(frames);
    for i in 0..frames {
        let t = i as f64 / frames as f64;
        if let Some(c) = recipe.clarity.as_mut() {
            c.amount = -50.0 + 150.0 * t;
        }
        recipe.exposure = Some(Exposure { exposure: -0.5 + t, contrast: 20.0 * t, brightness: 0.0, saturation: 15.0 * t });
        let t0 = Instant::now();
        engine.render_into_view(&target_view, format, vp, DevelopView::Fit, &recipe, MomentsQuality::Drag);
        engine.poll_wait();
        llap_drag.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    // 2. Guided radius drag (box filters + coef, reuses cached moments)
    let mut radius_drag = Vec::with_capacity(frames);
    for i in 0..frames {
        let t = i as f64 / frames as f64;
        if let Some(c) = recipe.clarity.as_mut() {
            c.radius = 64.0 + 256.0 * t;
        }
        let t0 = Instant::now();
        engine.render_into_view(&target_view, format, vp, DevelopView::Fit, &recipe, MomentsQuality::Drag);
        engine.poll_wait();
        radius_drag.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    // 3. White balance drag (mip-level-1 moments + guided + Local Laplacian)
    let mut wb_drag = Vec::with_capacity(frames);
    for i in 0..frames {
        let t = i as f64 / frames as f64;
        recipe.white_balance = Some(WhiteBalance { temperature: Some(4500.0 + 4000.0 * t), tint: Some(-30.0 + 60.0 * t) });
        let t0 = Instant::now();
        engine.render_into_view(&target_view, format, vp, DevelopView::Fit, &recipe, MomentsQuality::Drag);
        engine.poll_wait();
        wb_drag.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    // 4. White balance release refinement (full-resolution moments)
    let t_rel = Instant::now();
    engine.render_into_view(&target_view, format, vp, DevelopView::Fit, &recipe, MomentsQuality::Full);
    engine.poll_wait();
    let wb_release_ms = t_rel.elapsed().as_secs_f64() * 1000.0;

    // 5. Full-resolution tiled apply (2048² compute tiles)
    let export_stats = engine.benchmark_tiled_apply(&recipe, 2048).unwrap_or_default();

    let (cl_p50, cl_p95, cl_max) = percentile(llap_drag, 0.95);
    let (rd_p50, rd_p95, rd_max) = percentile(radius_drag, 0.95);
    let (wb_p50, wb_p95, wb_max) = percentile(wb_drag, 0.95);
    let peak_rss_mb = peak_rss_mb();

    let mut out = std::io::stdout().lock();
    let _ = writeln!(
        out,
        "{}",
        json!({
            "adapter": gpu.adapter_name(),
            "width": size.0,
            "height": size.1,
            "megapixels": (size.0 as f64 * size.1 as f64) / 1e6,
            "proxy": engine.proxy_size(),
            "viewport": vp,
            "frames": frames,
            "generate_ms": gen_ms,
            "clarity_llap_drag_ms": { "p50": cl_p50, "p95": cl_p95, "max": cl_max },
            "radius_drag_ms": { "p50": rd_p50, "p95": rd_p95, "max": rd_max },
            "wb_drag_mip1_ms": { "p50": wb_p50, "p95": wb_p95, "max": wb_max },
            "wb_release_full_ms": wb_release_ms,
            "tiled_apply_2048": { "tiles": export_stats.tiles, "wall_ms": export_stats.wall_ms },
            "peak_rss_mb": peak_rss_mb,
        })
    );
    ExitCode::SUCCESS
}

fn peak_rss_mb() -> f64 {
    #[cfg(unix)]
    {
        // SAFETY: `rusage` is a plain C POD struct and `getrusage(RUSAGE_SELF, ...)` writes only to it.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } == 0 {
            #[cfg(target_vendor = "apple")]
            return usage.ru_maxrss as f64 / (1024.0 * 1024.0);
            #[cfg(not(target_vendor = "apple"))]
            return usage.ru_maxrss as f64 / 1024.0;
        }
    }
    0.0
}
