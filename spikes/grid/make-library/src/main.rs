//! Generates a synthetic library for the grid spike: an item table and a
//! thumbnail cache shaped like the Swift app's `thumbs.sqlite` grid tier
//! (512 px long edge, JPEG quality 80, stored as blobs).
//!
//! Every picture is drawn here from a seed. No real picture is read.
//!
//! ```sh
//! make-library --out ../../build/grid-library --items 300000
//! ```

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Instant;

use rusqlite::{Connection, params};

/// SplitMix64: small, fast, deterministic.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }
    fn normal(&mut self) -> f64 {
        let u1 = self.unit().max(1e-12);
        let u2 = self.unit();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }
}

#[derive(Clone, Copy)]
struct Item {
    capture: i64,
    width: u32,
    height: u32,
    kind: u8, // 0 photo, 1 raw, 2 video
    hue: f32,
}

/// Shoots on random days over five years; sizes are log-normal (median ~60,
/// long tail into the thousands), as a working photographer's library is.
fn plan(count: usize, seed: u64) -> Vec<Item> {
    let mut rng = Rng(seed);
    let start = 1_609_459_200i64; // 2021-01-01
    let days = 5 * 365;
    let mut items = Vec::with_capacity(count);
    while items.len() < count {
        let day = (rng.unit() * days as f64) as i64;
        let size = ((4.1 + 1.3 * rng.normal()).exp().round() as usize).clamp(1, 4000);
        let size = size.min(count - items.len());
        let begin = start + day * 86_400 + (rng.range(7.0, 18.0) * 3600.0) as i64;
        let hue = rng.unit() as f32;
        let video_share = if rng.unit() < 0.15 { 0.3 } else { 0.02 };
        let mut t = begin;
        for _ in 0..size {
            t += 1 + (rng.unit() * rng.unit() * 120.0) as i64;
            let r = rng.unit();
            let kind = if rng.unit() < video_share { 2 } else if rng.unit() < 0.5 { 1 } else { 0 };
            let (width, height) = if kind == 2 {
                (512, 288)
            } else if r < 0.72 {
                (512, 341)
            } else if r < 0.95 {
                (341, 512)
            } else {
                (512, 512)
            };
            items.push(Item {
                capture: t,
                width,
                height,
                kind,
                hue: (hue + rng.range(-0.04, 0.04) as f32).rem_euclid(1.0),
            });
        }
    }
    items.sort_by_key(|item| item.capture);
    items
}

fn hsv(h: f32, s: f32, v: f32) -> [f32; 3] {
    let i = (h * 6.0).floor();
    let f = h * 6.0 - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - f * s), v * (1.0 - (1.0 - f) * s));
    match i as i32 % 6 {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

/// Seven-segment glyphs: bits a b c d e f g.
const SEGMENTS: [u8; 10] = [
    0b1111110, 0b0110000, 0b1101101, 0b1111001, 0b0110011, 0b1011011, 0b1011111, 0b1110000,
    0b1111111, 0b1111011,
];

fn draw_number(rgb: &mut [u8], w: usize, h: usize, number: u64) {
    let text = number.to_string();
    let digit_h = (h as f32 * 0.22) as usize;
    let digit_w = digit_h / 2;
    let stroke = (digit_h / 9).max(2);
    let gap = digit_w / 3;
    let total = text.len() * (digit_w + gap) - gap;
    let x0 = w.saturating_sub(total) / 2;
    let y0 = h.saturating_sub(digit_h) / 2;
    let mut fill = |x: usize, y: usize, rw: usize, rh: usize, value: u8| {
        for yy in y..(y + rh).min(h) {
            for xx in x..(x + rw).min(w) {
                let p = (yy * w + xx) * 3;
                rgb[p] = value;
                rgb[p + 1] = value;
                rgb[p + 2] = value;
            }
        }
    };
    for (i, ch) in text.bytes().enumerate() {
        let bits = SEGMENTS[(ch - b'0') as usize];
        let x = x0 + i * (digit_w + gap);
        let half = digit_h / 2;
        let segs: [(usize, usize, usize, usize); 7] = [
            (x, y0, digit_w, stroke),                         // a
            (x + digit_w - stroke, y0, stroke, half),         // b
            (x + digit_w - stroke, y0 + half, stroke, half),  // c
            (x, y0 + digit_h - stroke, digit_w, stroke),      // d
            (x, y0 + half, stroke, half),                     // e
            (x, y0, stroke, half),                            // f
            (x, y0 + half - stroke / 2, digit_w, stroke),     // g
        ];
        for (s, &(sx, sy, sw, sh)) in segs.iter().enumerate() {
            if bits & (1 << (6 - s)) != 0 {
                fill(sx.saturating_sub(1), sy.saturating_sub(1), sw + 2, sh + 2, 0);
                fill(sx, sy, sw, sh, 255);
            }
        }
    }
}

/// A photo-like picture: soft gradient, a few blobs, sensor-like noise, and the
/// item's number in the middle so a screenshot shows which tile is which.
fn render(item: &Item, id: u64) -> Vec<u8> {
    let (w, h) = (item.width as usize, item.height as usize);
    let mut rng = Rng(id.wrapping_mul(0xA24B_AED4_963E_E407));
    let base = hsv(item.hue, 0.45, 0.75);
    let other = hsv((item.hue + 0.12) % 1.0, 0.6, 0.35);
    let blobs: Vec<(f32, f32, f32, [f32; 3])> = (0..5)
        .map(|_| {
            (
                rng.unit() as f32 * w as f32,
                rng.unit() as f32 * h as f32,
                rng.range(30.0, 160.0) as f32,
                hsv(rng.unit() as f32, 0.5, rng.range(0.3, 1.0) as f32),
            )
        })
        .collect();
    let mut rgb = vec![0u8; w * h * 3];
    let mut noise = Rng(id ^ 0x5DEE_CE66);
    for y in 0..h {
        let fy = y as f32 / h as f32;
        for x in 0..w {
            let fx = x as f32 / w as f32;
            let t = 0.6 * fy + 0.4 * fx;
            let mut c = [0f32; 3];
            for k in 0..3 {
                c[k] = base[k] * (1.0 - t) + other[k] * t;
            }
            for &(bx, by, r, col) in &blobs {
                let d2 = ((x as f32 - bx).powi(2) + (y as f32 - by).powi(2)) / (r * r);
                if d2 < 1.0 {
                    let a = (1.0 - d2) * 0.7;
                    for k in 0..3 {
                        c[k] = c[k] * (1.0 - a) + col[k] * a;
                    }
                }
            }
            // Texture: fine detail a real photo has and a gradient does not.
            let grain = ((noise.next() & 0xFF) as f32 / 255.0 - 0.5) * 0.16;
            let p = (y * w + x) * 3;
            for k in 0..3 {
                rgb[p + k] = ((c[k] + grain).clamp(0.0, 1.0) * 255.0) as u8;
            }
        }
    }
    draw_number(&mut rgb, w, h, id);
    rgb
}

fn encode(rgb: &[u8], w: u32, h: u32, compressor: &mut turbojpeg::Compressor) -> Vec<u8> {
    let image = turbojpeg::Image {
        pixels: rgb,
        width: w as usize,
        pitch: w as usize * 3,
        height: h as usize,
        format: turbojpeg::PixelFormat::RGB,
    };
    compressor.compress_to_vec(image).expect("compress")
}

fn main() {
    let mut out = PathBuf::from("../../build/grid-library");
    let mut count = 300_000usize;
    let mut seed = 2026u64;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--out" => out = PathBuf::from(args.next().expect("--out needs a path")),
            "--items" => count = args.next().and_then(|v| v.parse().ok()).expect("--items needs a number"),
            "--seed" => seed = args.next().and_then(|v| v.parse().ok()).expect("--seed needs a number"),
            other => panic!("unknown argument {other}"),
        }
    }
    std::fs::create_dir_all(&out).expect("create output folder");
    let library_path = out.join("library.sqlite");
    let thumbs_path = out.join("thumbs.sqlite");
    for path in [&library_path, &thumbs_path] {
        if path.exists() {
            eprintln!("{} exists; pick a new --out folder", path.display());
            std::process::exit(2);
        }
    }

    let started = Instant::now();
    let items = plan(count, seed);
    let days = {
        let mut d: Vec<i64> = items.iter().map(|i| i.capture.div_euclid(86_400)).collect();
        d.dedup();
        d.len()
    };

    let library = Connection::open(&library_path).expect("open library");
    library
        .execute_batch(
            "PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF;
             CREATE TABLE item(id INTEGER PRIMARY KEY, capture_time INTEGER NOT NULL,
                               width INTEGER NOT NULL, height INTEGER NOT NULL, kind INTEGER NOT NULL);",
        )
        .expect("library schema");
    {
        let tx = library.unchecked_transaction().expect("tx");
        {
            let mut insert = tx
                .prepare("INSERT INTO item(id, capture_time, width, height, kind) VALUES (?1, ?2, ?3, ?4, ?5)")
                .expect("prepare");
            for (i, item) in items.iter().enumerate() {
                insert
                    .execute(params![i as i64 + 1, item.capture, item.width, item.height, item.kind])
                    .expect("insert item");
            }
        }
        tx.commit().expect("commit");
    }

    let thumbs = Connection::open(&thumbs_path).expect("open thumbs");
    thumbs
        .execute_batch(
            "PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF; PRAGMA page_size=8192;
             CREATE TABLE thumbnail(file_id INTEGER PRIMARY KEY, data BLOB NOT NULL);",
        )
        .expect("thumbs schema");

    let workers = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(8);
    let next = AtomicUsize::new(0);
    let (tx, rx) = mpsc::sync_channel::<(u64, Vec<u8>)>(1024);
    let mut total_bytes = 0u64;
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let tx = tx.clone();
            let items = &items;
            let next = &next;
            scope.spawn(move || {
                let mut compressor = turbojpeg::Compressor::new().expect("compressor");
                compressor.set_quality(80).expect("quality");
                compressor.set_subsamp(turbojpeg::Subsamp::Sub2x2).expect("subsampling");
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= items.len() {
                        break;
                    }
                    let id = i as u64 + 1;
                    let item = &items[i];
                    let rgb = render(item, id);
                    let jpeg = encode(&rgb, item.width, item.height, &mut compressor);
                    if tx.send((id, jpeg)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);

        let mut batch = 0usize;
        let mut written = 0usize;
        thumbs.execute_batch("BEGIN").expect("begin");
        let mut insert = thumbs
            .prepare("INSERT INTO thumbnail(file_id, data) VALUES (?1, ?2)")
            .expect("prepare");
        for (id, jpeg) in rx {
            total_bytes += jpeg.len() as u64;
            insert.execute(params![id as i64, jpeg]).expect("insert thumb");
            batch += 1;
            written += 1;
            if batch == 2000 {
                thumbs.execute_batch("COMMIT; BEGIN").expect("commit");
                batch = 0;
            }
            if written % 20_000 == 0 {
                eprintln!("{written} thumbnails, {:.0} s", started.elapsed().as_secs_f64());
            }
        }
        drop(insert);
        thumbs.execute_batch("COMMIT").expect("commit");
    });

    println!(
        "items {}, days {}, thumbnails {:.2} GB, average {:.1} KB, {:.0} s",
        items.len(),
        days,
        total_bytes as f64 / 1e9,
        total_bytes as f64 / items.len() as f64 / 1024.0,
        started.elapsed().as_secs_f64()
    );
}
