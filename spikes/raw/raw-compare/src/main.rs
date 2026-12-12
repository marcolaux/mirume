//! LibRaw against Apple's RAW engine, numbers only.
//!
//! raw-compare --list FILE [--apple-ref BIN] [--quality N] [--size PX]
//!
//! `--list` holds one RAW path per line (`key|path` lines are accepted too).
//! For each file that exists it renders the picture with LibRaw (scene-linear
//! Rec.2020, as-shot white balance, no auto-brightening) and with Apple's
//! engine (`apple-ref`, same space, looks switched off), brings both to the
//! same size and position, matches exposure, and prints colour differences
//! (CIEDE2000) and timings. It prints no file or folder name and writes
//! nothing to disk: the pictures exist only in this process's memory.

use std::ffi::{CStr, CString, c_char, c_void};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

#[repr(C)]
struct LrResult {
    rgb: *mut u16,
    image: *mut c_void,
    processor: *mut c_void,
    width: i32,
    height: i32,
    colors: i32,
    bits: i32,
    data_size: u32,
    open_ms: f64,
    unpack_ms: f64,
    process_ms: f64,
    image_ms: f64,
    cam_mul: [f32; 4],
    make: [c_char; 64],
    model: [c_char; 64],
    error: i32,
}

unsafe extern "C" {
    fn lr_render(path: *const c_char, quality: i32) -> LrResult;
    fn lr_free(image: *mut c_void, processor: *mut c_void);
    fn lr_version() -> *const c_char;
}

/// A linear Rec.2020 picture, f32 RGB.
struct Picture {
    w: usize,
    h: usize,
    rgb: Vec<f32>,
}

struct Args {
    list: PathBuf,
    apple_ref: PathBuf,
    quality: i32,
    size: usize,
}

fn parse_args() -> Args {
    let mut a = Args {
        list: PathBuf::new(),
        apple_ref: PathBuf::from("../../build/spike-target/release/apple-ref"),
        quality: 3,
        size: 768,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--list" => a.list = PathBuf::from(it.next().expect("--list FILE")),
            "--apple-ref" => a.apple_ref = PathBuf::from(it.next().expect("--apple-ref BIN")),
            "--quality" => a.quality = it.next().and_then(|v| v.parse().ok()).expect("--quality N"),
            "--size" => a.size = it.next().and_then(|v| v.parse().ok()).expect("--size PX"),
            other => panic!("unknown argument {other}"),
        }
    }
    assert!(!a.list.as_os_str().is_empty(), "--list is required");
    a
}

fn f16_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = ((h >> 10) & 0x1f) as i32;
    let frac = (h & 0x3ff) as f32;
    match exp {
        0 => sign * frac * 2f32.powi(-24),
        31 => if frac == 0.0 { sign * f32::INFINITY } else { f32::NAN },
        _ => sign * (1.0 + frac / 1024.0) * 2f32.powi(exp - 15),
    }
}

/// Area-average resize of a w×h picture given by a pixel getter, after a
/// centred crop to `crop` (cw, ch).
fn resize(
    get: &dyn Fn(usize, usize) -> [f32; 3],
    w: usize,
    h: usize,
    (cw, ch): (usize, usize),
    (dw, dh): (usize, usize),
) -> Picture {
    let ox = (w - cw) / 2;
    let oy = (h - ch) / 2;
    let mut rgb = vec![0.0f32; dw * dh * 3];
    let sx = cw as f64 / dw as f64;
    let sy = ch as f64 / dh as f64;
    for y in 0..dh {
        let y0 = (y as f64 * sy) as usize;
        let y1 = (((y + 1) as f64 * sy).ceil() as usize).min(ch).max(y0 + 1);
        for x in 0..dw {
            let x0 = (x as f64 * sx) as usize;
            let x1 = (((x + 1) as f64 * sx).ceil() as usize).min(cw).max(x0 + 1);
            let mut s = [0.0f64; 3];
            for yy in y0..y1 {
                for xx in x0..x1 {
                    let p = get(ox + xx, oy + yy);
                    s[0] += p[0] as f64;
                    s[1] += p[1] as f64;
                    s[2] += p[2] as f64;
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as f64;
            let o = (y * dw + x) * 3;
            rgb[o] = (s[0] / n) as f32;
            rgb[o + 1] = (s[1] / n) as f32;
            rgb[o + 2] = (s[2] / n) as f32;
        }
    }
    Picture { w: dw, h: dh, rgb }
}

const TO_XYZ: [[f32; 3]; 3] = [
    [0.636958, 0.144617, 0.168881],
    [0.262700, 0.677998, 0.059302],
    [0.000000, 0.028073, 1.060985],
];
const WHITE: [f32; 3] = [0.95047, 1.0, 1.08883];

fn luminance(p: &[f32]) -> f32 {
    TO_XYZ[1][0] * p[0] + TO_XYZ[1][1] * p[1] + TO_XYZ[1][2] * p[2]
}

fn lab(p: [f32; 3]) -> [f32; 3] {
    let f = |t: f32| if t > 216.0 / 24389.0 { t.cbrt() } else { (24389.0 / 27.0 * t + 16.0) / 116.0 };
    let xyz: Vec<f32> = (0..3).map(|i| (TO_XYZ[i][0] * p[0] + TO_XYZ[i][1] * p[1] + TO_XYZ[i][2] * p[2]) / WHITE[i]).collect();
    let (fx, fy, fz) = (f(xyz[0].max(0.0)), f(xyz[1].max(0.0)), f(xyz[2].max(0.0)));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// CIEDE2000 (Sharma, Wu & Dalal 2005).
fn de2000(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (l1, a1, b1) = (a[0] as f64, a[1] as f64, a[2] as f64);
    let (l2, a2, b2) = (b[0] as f64, b[1] as f64, b[2] as f64);
    let c1 = (a1 * a1 + b1 * b1).sqrt();
    let c2 = (a2 * a2 + b2 * b2).sqrt();
    let cm = (c1 + c2) / 2.0;
    let g = 0.5 * (1.0 - (cm.powi(7) / (cm.powi(7) + 25f64.powi(7))).sqrt());
    let a1p = (1.0 + g) * a1;
    let a2p = (1.0 + g) * a2;
    let c1p = (a1p * a1p + b1 * b1).sqrt();
    let c2p = (a2p * a2p + b2 * b2).sqrt();
    let h = |b: f64, a: f64| {
        if a == 0.0 && b == 0.0 {
            0.0
        } else {
            let d = b.atan2(a).to_degrees();
            if d < 0.0 { d + 360.0 } else { d }
        }
    };
    let h1p = h(b1, a1p);
    let h2p = h(b2, a2p);
    let dl = l2 - l1;
    let dc = c2p - c1p;
    let mut dh = 0.0;
    if c1p * c2p != 0.0 {
        dh = h2p - h1p;
        if dh > 180.0 {
            dh -= 360.0;
        } else if dh < -180.0 {
            dh += 360.0;
        }
    }
    let dhh = 2.0 * (c1p * c2p).sqrt() * (dh.to_radians() / 2.0).sin();
    let lm = (l1 + l2) / 2.0;
    let cmp = (c1p + c2p) / 2.0;
    let hm = if c1p * c2p == 0.0 {
        h1p + h2p
    } else if (h1p - h2p).abs() <= 180.0 {
        (h1p + h2p) / 2.0
    } else if h1p + h2p < 360.0 {
        (h1p + h2p + 360.0) / 2.0
    } else {
        (h1p + h2p - 360.0) / 2.0
    };
    let t = 1.0 - 0.17 * (hm - 30.0).to_radians().cos() + 0.24 * (2.0 * hm).to_radians().cos()
        + 0.32 * (3.0 * hm + 6.0).to_radians().cos()
        - 0.20 * (4.0 * hm - 63.0).to_radians().cos();
    let d_theta = 30.0 * (-((hm - 275.0) / 25.0).powi(2)).exp();
    let rc = 2.0 * (cmp.powi(7) / (cmp.powi(7) + 25f64.powi(7))).sqrt();
    let sl = 1.0 + 0.015 * (lm - 50.0).powi(2) / (20.0 + (lm - 50.0).powi(2)).sqrt();
    let sc = 1.0 + 0.045 * cmp;
    let sh = 1.0 + 0.015 * cmp * t;
    let rt = -(2.0 * d_theta).to_radians().sin() * rc;
    ((dl / sl).powi(2) + (dc / sc).powi(2) + (dhh / sh).powi(2) + rt * (dc / sc) * (dhh / sh)).sqrt() as f32
}

fn percentile(v: &mut [f32], q: f64) -> f32 {
    if v.is_empty() {
        return f32::NAN;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f64 * q).round() as usize]
}

fn render_apple(bin: &Path, file: &str) -> Result<(usize, usize, Vec<u16>, String, f64), String> {
    let started = Instant::now();
    let mut child = Command::new(bin)
        .arg(file)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("apple-ref: {e}"))?;
    let mut out = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut out).map_err(|e| e.to_string())?;
    let mut err = String::new();
    child.stderr.take().unwrap().read_to_string(&mut err).ok();
    let status = child.wait().map_err(|e| e.to_string())?;
    let wall = started.elapsed().as_secs_f64() * 1000.0;
    if !status.success() || out.len() < 8 {
        return Err(format!("apple-ref failed ({status})"));
    }
    let w = u32::from_le_bytes(out[0..4].try_into().unwrap()) as usize;
    let h = u32::from_le_bytes(out[4..8].try_into().unwrap()) as usize;
    let px: Vec<u16> = out[8..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    if px.len() != w * h * 4 {
        return Err("apple-ref: short output".into());
    }
    Ok((w, h, px, err.trim().to_string(), wall))
}

struct Metrics {
    stops: f32,
    shift: (i32, i32),
    de_median: f32,
    de_p95: f32,
    over3: f32,
    neutral_de: f32,
    neutral_da: f32,
    neutral_db: f32,
    saturated_de: f32,
    /// Median |ΔL*| (tone) and median √(Δa*² + Δb*²) (colour).
    dl: f32,
    dab: f32,
    /// Median ΔE in shadows (Y < 0.05), mid-tones, highlights (Y > 0.5); mid-grey is 0.18.
    bands: [f32; 3],
    pixels: usize,
}

fn compare(apple: &Picture, libraw: &Picture) -> Metrics {
    let (w, h) = (apple.w, apple.h);
    // Exposure: median ratio of luminance over mid-tones.
    let ya: Vec<f32> = apple.rgb.chunks_exact(3).map(luminance).collect();
    let yl: Vec<f32> = libraw.rgb.chunks_exact(3).map(luminance).collect();
    let mut sorted = ya.clone();
    let ya_med = percentile(&mut sorted, 0.5).max(1e-6);
    // Best shift (±8 px) on log luminance, inner region only.
    let m = 8i32;
    let mut best = (f64::MAX, (0, 0));
    for dy in -m..=m {
        for dx in -m..=m {
            let mut s = 0.0f64;
            for y in (m as usize)..(h - m as usize) {
                for x in (m as usize)..(w - m as usize) {
                    let a = ya[y * w + x].max(1e-5).ln();
                    let l = yl[((y as i32 + dy) as usize) * w + (x as i32 + dx) as usize].max(1e-5).ln();
                    s += ((a - l) as f64).powi(2);
                }
            }
            if s < best.0 {
                best = (s, (dx, dy));
            }
        }
    }
    let (dx, dy) = best.1;
    let at = |x: usize, y: usize| ((y as i32 + dy) as usize) * w + (x as i32 + dx) as usize;
    let mut ratios = Vec::new();
    for y in (m as usize)..(h - m as usize) {
        for x in (m as usize)..(w - m as usize) {
            let a = ya[y * w + x];
            let l = yl[at(x, y)];
            if a > 0.25 * ya_med && a < 8.0 * ya_med && l > 1e-5 {
                ratios.push(a / l);
            }
        }
    }
    let ratio = percentile(&mut ratios, 0.5);
    let k = 0.18 / ya_med;
    let mut des = Vec::new();
    let (mut n_de, mut n_da, mut n_db, mut n_n) = (0.0f64, 0.0f64, 0.0f64, 0usize);
    let mut sat = Vec::new();
    let mut dls = Vec::new();
    let mut dabs = Vec::new();
    let mut bands: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for y in (m as usize)..(h - m as usize) {
        for x in (m as usize)..(w - m as usize) {
            let i = y * w + x;
            let j = at(x, y);
            let pa = [apple.rgb[i * 3] * k, apple.rgb[i * 3 + 1] * k, apple.rgb[i * 3 + 2] * k];
            let s = ratio * k;
            let pl = [libraw.rgb[j * 3] * s, libraw.rgb[j * 3 + 1] * s, libraw.rgb[j * 3 + 2] * s];
            let y_a = luminance(&pa);
            // Leave out deep shadows (noise) and highlights near clipping.
            if !(0.005..=1.5).contains(&y_a) {
                continue;
            }
            let la = lab(pa);
            let ll = lab(pl);
            let de = de2000(la, ll);
            des.push(de);
            dls.push((ll[0] - la[0]).abs());
            dabs.push(((ll[1] - la[1]).powi(2) + (ll[2] - la[2]).powi(2)).sqrt());
            bands[if y_a < 0.05 { 0 } else if y_a > 0.5 { 2 } else { 1 }].push(de);
            let chroma = (la[1] * la[1] + la[2] * la[2]).sqrt();
            if chroma < 6.0 {
                n_de += de as f64;
                n_da += (ll[1] - la[1]) as f64;
                n_db += (ll[2] - la[2]) as f64;
                n_n += 1;
            } else if chroma > 40.0 {
                sat.push(de);
            }
        }
    }
    let pixels = des.len();
    let over3 = des.iter().filter(|d| **d > 3.0).count() as f32 / pixels.max(1) as f32 * 100.0;
    let nn = n_n.max(1) as f64;
    Metrics {
        stops: ratio.log2(),
        shift: (dx, dy),
        de_median: percentile(&mut des.clone(), 0.5),
        de_p95: percentile(&mut des, 0.95),
        over3,
        neutral_de: (n_de / nn) as f32,
        neutral_da: (n_da / nn) as f32,
        neutral_db: (n_db / nn) as f32,
        saturated_de: percentile(&mut sat, 0.5),
        dl: percentile(&mut dls, 0.5),
        dab: percentile(&mut dabs, 0.5),
        bands: [
            percentile(&mut bands[0], 0.5),
            percentile(&mut bands[1], 0.5),
            percentile(&mut bands[2], 0.5),
        ],
        pixels,
    }
}

fn main() {
    let args = parse_args();
    let version = unsafe { CStr::from_ptr(lr_version()) }.to_string_lossy().into_owned();
    let list = std::fs::read_to_string(&args.list).expect("read --list");
    let files: Vec<String> = list
        .lines()
        .map(|l| l.split_once('|').map(|(_, p)| p).unwrap_or(l).to_string())
        .filter(|p| !p.is_empty() && Path::new(p).is_file())
        .collect();
    let quality = match args.quality {
        0 => "linear",
        1 => "VNG",
        2 => "PPG",
        3 => "AHD",
        4 => "DCB",
        11 => "DHT",
        12 => "AAHD",
        _ => "?",
    };
    println!(
        "LibRaw {version}, demosaic {quality}; {} files; compared at {} px long edge; pictures stay in memory, no names printed",
        files.len(),
        args.size
    );
    println!(
        "{:>3} {:<5} {:<24} {:>11} {:>5} {:>6} {:>5} {:>6} {:>6} {:>5} {:>5} {:>5} {:>17} {:>6} {:>6} {:>6} {:>6} {:>7} {:>7}",
        "#", "ext", "camera", "size", "K", "stops", "shift", "dE50", "dE95", ">3%", "dL50", "dab50", "dE shad/mid/high", "neuDE", "neu_da", "neu_db", "satDE", "lr_ms", "apl_ms"
    );
    let mut summary: Vec<(String, Metrics, f64, f64)> = Vec::new();
    for (n, file) in files.iter().enumerate() {
        let ext = Path::new(file).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let c = CString::new(file.as_str()).unwrap();
        let t = Instant::now();
        let r = unsafe { lr_render(c.as_ptr(), args.quality) };
        let lr_ms = t.elapsed().as_secs_f64() * 1000.0;
        if r.error != 0 || r.rgb.is_null() {
            println!("{:>3} {:<9} LibRaw error {}", n + 1, ext, r.error);
            continue;
        }
        let camera = format!(
            "{} {}",
            unsafe { CStr::from_ptr(r.make.as_ptr()) }.to_string_lossy(),
            unsafe { CStr::from_ptr(r.model.as_ptr()) }.to_string_lossy()
        );
        let (lw, lh) = (r.width as usize, r.height as usize);
        let colors = r.colors as usize;
        if !(colors == 3 || colors == 1) || r.bits != 16 || r.data_size as usize != lw * lh * colors * 2 {
            println!(
                "{:>3} {:<9} {:<26} unexpected LibRaw image: {}x{} colors {} bits {} data {} bytes",
                n + 1, ext, camera, lw, lh, r.colors, r.bits, r.data_size
            );
            unsafe { lr_free(r.image, r.processor) };
            continue;
        }
        let lr = unsafe { std::slice::from_raw_parts(r.rgb, lw * lh * colors) };
        let apple = match render_apple(&args.apple_ref, file) {
            Ok(a) => a,
            Err(e) => {
                println!("{:>3} {:<9} {:<26} {e}", n + 1, ext, camera);
                unsafe { lr_free(r.image, r.processor) };
                continue;
            }
        };
        let (aw, ah, apx, aline, apple_wall) = apple;
        let apple_ms: f64 = aline
            .split_whitespace()
            .filter_map(|kv| kv.split_once('='))
            .filter(|(k, _)| *k == "open_ms" || *k == "render_ms")
            .filter_map(|(_, v)| v.parse::<f64>().ok())
            .sum();
        let kelvin = aline
            .split_whitespace()
            .find_map(|kv| kv.strip_prefix("neutral_temp="))
            .unwrap_or("?")
            .to_string();
        // Same orientation: if one is portrait and the other landscape, rotate LibRaw.
        let swapped = (lw > lh) != (aw > ah);
        let (ew, eh) = if swapped { (lh, lw) } else { (lw, lh) };
        let get_apple = |x: usize, y: usize| {
            let o = (y * aw + x) * 4;
            [f16_to_f32(apx[o]), f16_to_f32(apx[o + 1]), f16_to_f32(apx[o + 2])]
        };
        // Common aspect: crop both to the narrower one, centred.
        let aspect = (aw as f64 / ah as f64).min(ew as f64 / eh as f64);
        let crop = |w: usize, h: usize| {
            if w as f64 / h as f64 > aspect { (((h as f64) * aspect) as usize, h) } else { (w, ((w as f64) / aspect) as usize) }
        };
        let (dw, dh) = if aspect >= 1.0 {
            (args.size, (args.size as f64 / aspect).round() as usize)
        } else {
            ((args.size as f64 * aspect).round() as usize, args.size)
        };
        let a_pic = resize(&get_apple, aw, ah, crop(aw, ah), (dw, dh));
        let mut best: Option<Metrics> = None;
        let rotations: &[u8] = if swapped { &[1, 3] } else { &[0, 2] };
        for &rot in rotations {
            let get_lr = |x: usize, y: usize| {
                let (sx, sy) = match rot {
                    0 => (x, y),
                    1 => (y, lh - 1 - x),
                    2 => (lw - 1 - x, lh - 1 - y),
                    _ => (lw - 1 - y, x),
                };
                let o = (sy * lw + sx) * colors;
                if colors == 1 {
                    let v = lr[o] as f32 / 65535.0;
                    [v, v, v]
                } else {
                    [lr[o] as f32 / 65535.0, lr[o + 1] as f32 / 65535.0, lr[o + 2] as f32 / 65535.0]
                }
            };
            let l_pic = resize(&get_lr, ew, eh, crop(ew, eh), (dw, dh));
            let m = compare(&a_pic, &l_pic);
            if best.as_ref().is_none_or(|b| m.de_median < b.de_median) {
                best = Some(m);
            }
        }
        unsafe { lr_free(r.image, r.processor) };
        let m = best.unwrap();
        println!(
            "{:>3} {:<5} {:<24} {:>11} {:>5} {:>+6.2} {:>5} {:>6.2} {:>6.2} {:>5.1} {:>5.2} {:>5.2} {:>17} {:>6.2} {:>+6.2} {:>+6.2} {:>6.2} {:>7.0} {:>7.0}",
            n + 1,
            ext,
            camera.chars().take(24).collect::<String>(),
            format!("{lw}x{lh}"),
            kelvin,
            m.stops,
            format!("{},{}", m.shift.0, m.shift.1),
            m.de_median,
            m.de_p95,
            m.over3,
            m.dl,
            m.dab,
            format!("{:.1}/{:.1}/{:.1}", m.bands[0], m.bands[1], m.bands[2]),
            m.neutral_de,
            m.neutral_da,
            m.neutral_db,
            m.saturated_de,
            lr_ms,
            apple_ms,
        );
        let _ = apple_wall;
        let _ = (r.open_ms, r.unpack_ms, r.process_ms, r.image_ms, r.cam_mul, m.pixels);
        summary.push((ext, m, lr_ms, apple_ms));
    }
    println!();
    println!("columns: stops = exposure LibRaw needs to match Apple; shift = alignment found (px at compare size);");
    println!("dE50/dE95 = CIEDE2000 median/p95 after exposure match, median Y set to 0.18, pixels outside Y 0.005-1.5 left out;");
    println!(">3% = share of pixels over 3; dL50 = median |dL*| (tone); dab50 = median distance in a*b* (colour);");
    println!("dE shad/mid/high = median dE for Y < 0.05, 0.05-0.5, > 0.5; neu* = pixels Apple renders neutral (C* < 6): mean dE and LibRaw's a*/b* offset");
    println!("(+b* = warmer/yellower); satDE = median dE where C* > 40; lr_ms = LibRaw open+unpack+demosaic+convert, full");
    println!("resolution, CPU; apl_ms = Apple open+render at full resolution, GPU (helper process start not counted).");
}
