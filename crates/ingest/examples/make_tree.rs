//! Writes a synthetic library tree for the scan benchmark: folders by day,
//! small files with real headers where Pass B looks (EXIF JPEGs, TIFF-based
//! RAWs, QuickTime clips with `moov` at the end). No real picture is used.
//!
//! ```sh
//! cargo run --release -p mirume-ingest --example make_tree -- build/m1-tree 300000
//! ```
//!
//! Refuses any output folder outside a `build/` folder, and any that exists.

use std::path::PathBuf;

use mirume_ingest::fixtures;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(out), Some(count)) = (args.first(), args.get(1).and_then(|n| n.parse::<usize>().ok())) else {
        eprintln!("usage: make_tree <build/…/folder> <files>");
        std::process::exit(2);
    };
    let out = PathBuf::from(out);
    let absolute = std::env::current_dir().map(|d| d.join(&out)).unwrap_or_else(|_| out.clone());
    if !absolute.components().any(|c| c.as_os_str() == "build") || out.exists() {
        eprintln!("make_tree: the folder must be new and inside a build/ folder");
        std::process::exit(2);
    }
    let per_day = 240;
    let start = 1_600_000_000u64;
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut rand = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for i in 0..count {
        let day = i / per_day;
        let t = start + day as u64 * 86_400 + (i % per_day) as u64 * 37;
        let dir = out.join(format!("{}/{:04}-day", 2020 + day / 365, day));
        if i % per_day == 0 {
            std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        }
        let secs = t % 86_400;
        let date = format!("2024:03:{:02} {:02}:{:02}:{:02}", 1 + day % 28, secs / 3600, secs / 60 % 60, secs % 60);
        let roll = rand() % 100;
        let (name, mut bytes) = if roll < 72 {
            let landscape = rand() % 4 != 0;
            let (w, h) = if landscape { (6000, 4000) } else { (4000, 6000) };
            (format!("IMG_{i:07}.JPG"), fixtures::jpeg_with_exif(&date, Some("+01:00"), "Synth", "Camera", w, h, 1))
        } else if roll < 92 {
            (format!("RAW_{i:07}.ARW"), fixtures::tiff_with_exif(&date, "Synth", "Camera", b"II*\0"))
        } else {
            (format!("CLIP_{i:07}.MOV"), fixtures::quicktime(t as u32, 600 * 12, 600, 3840, 2160, b"hvc1", true))
        };
        // Pad to a few KB so the reads are not all from one page.
        bytes.resize(bytes.len().max(2048 + (rand() % 4096) as usize), 0);
        let path = dir.join(&name);
        std::fs::write(&path, &bytes).unwrap_or_else(|e| panic!("{e}"));
        let mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(t);
        if let Ok(f) = std::fs::File::options().write(true).open(&path) {
            let _ = f.set_modified(mtime);
        }
        if i % 10 == 0 && name.ends_with(".ARW") {
            let _ = std::fs::write(dir.join(format!("{name}.xmp")), b"<x:xmpmeta/>");
        }
    }
    println!("{count} files in {}", out.display());
}
