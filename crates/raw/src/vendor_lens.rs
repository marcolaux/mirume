//! The lens correction a camera writes into its own RAW, for the makers that
//! do not use DNG opcodes: Sony (`.ARW`) and Panasonic (`.RW2`).
//!
//! Both makers store a small radial model next to the picture and apply it to
//! their own JPEGs. Here it is read and turned into the one lens model the
//! engine already has, [`DngWarpRectilinear`], so every path that corrects a
//! DNG corrects these files too. Nothing here fails: a file that carries no
//! such data, says the camera's correction was off, or is damaged gives `None`.
//!
//! What is applied, and what was checked against the cameras' own JPEGs:
//!
//! - **Sony distortion** (`0x7037`) and **lateral colour** (`0x7035`): spline
//!   knots equally spaced in the radius, from the centre to the corner of the
//!   full picture frame.
//! - **Panasonic distortion** (`0x0119`): an odd polynomial from the radius in
//!   the RAW to the radius in the corrected picture, inverted here.
//!
//! What is deliberately not applied:
//!
//! - Sony's vignetting numbers (`0x7032`): the cameras themselves applied only
//!   a tenth to a third of what the published formula gives, differently per
//!   model, so there is no reading of them that is known to be right.
//! - Panasonic's lateral colour (`0x011B`): its layout is not known.

use crate::meta::{DngWarpPlane, DngWarpRectilinear};

/// The picture a Sony camera makes is the decoded frame less this many pixels
/// on each side (6024×4024 decoded, 6000×4000 picture).
const SONY_PICTURE_MARGIN: f64 = 12.0;
/// The same for Panasonic (6016×4016 decoded, 6000×4000 picture).
const PANASONIC_PICTURE_MARGIN: f64 = 8.0;
/// Samples the camera's curve is fitted at.
const FIT_SAMPLES: usize = 257;
/// A radial factor outside this range is not a lens correction.
const PLAUSIBLE_FACTOR: std::ops::RangeInclusive<f64> = 0.5..=1.5;

/// The camera's own lens correction for a Sony or Panasonic RAW, as a warp of
/// the decoded frame of `frame` pixels (the active area, before orientation).
/// `None` for every other file, and when the camera's correction was off.
pub fn vendor_warp(bytes: &[u8], frame: (u32, u32)) -> Option<DngWarpRectilinear> {
    if frame.0 < 64 || frame.1 < 64 {
        return None;
    }
    let frame = (f64::from(frame.0), f64::from(frame.1));
    let warp = match bytes.get(0..4)? {
        [b'I', b'I', 0x55, 0x00] => panasonic_warp(bytes, frame)?,
        [b'I', b'I', 42, 0] | [b'M', b'M', 0, 42] => sony_warp(bytes, frame)?,
        _ => return None,
    };
    // Whatever the tags held, the result has to be a lens correction: a
    // factor near one from the centre to the corner.
    let sound = warp.planes.iter().all(|p| {
        (0..=8).all(|i| {
            let r2 = (f64::from(i) / 8.0).powi(2);
            let [k0, k1, k2, k3] = p.radial;
            PLAUSIBLE_FACTOR.contains(&(k0 + r2 * (k1 + r2 * (k2 + r2 * k3))))
        })
    });
    sound.then_some(warp)
}

fn half_diagonal(w: f64, h: f64) -> f64 {
    0.5 * (w * w + h * h).sqrt()
}

// ---------------------------------------------------------------------------
// Sony
// ---------------------------------------------------------------------------

/// What an ARW's SubIFD says about the lens.
#[derive(Debug, Default, PartialEq)]
struct SonyLensTags {
    /// `0x7036`: not zero when the camera corrected distortion.
    distortion_on: bool,
    /// `0x7037`: the distortion knots, centre to corner.
    distortion: Vec<i16>,
    /// `0x7034`: one when the camera corrected lateral colour.
    colour_on: bool,
    /// `0x7035`: the red knots, then the blue ones.
    colour: Vec<i16>,
}

fn sony_warp(bytes: &[u8], frame: (f64, f64)) -> Option<DngWarpRectilinear> {
    let tags = read_sony_tags(bytes)?;
    sony_model(&tags, frame)
}

fn sony_model(tags: &SonyLensTags, frame: (f64, f64)) -> Option<DngWarpRectilinear> {
    let distortion: &[i16] = if tags.distortion_on { &tags.distortion } else { &[] };
    let (red, blue): (&[i16], &[i16]) = if tags.colour_on && tags.colour.len() >= 4 {
        tags.colour.split_at(tags.colour.len() / 2)
    } else {
        (&[], &[])
    };
    if distortion.len() < 2 && red.len() < 2 {
        return None;
    }

    // The knots run to the corner of the full picture frame, also when the
    // camera cropped the picture to another shape.
    let pic_w = frame.0 - 2.0 * SONY_PICTURE_MARGIN;
    let pic_h = frame.1 - 2.0 * SONY_PICTURE_MARGIN;
    let pic_radius = half_diagonal(pic_w, pic_h);
    let to_tag_radius = half_diagonal(frame.0, frame.1) / pic_radius;

    // Distortion: the factor a picture radius is multiplied by to find where
    // the lens put that point, `1 + f / 2^14`.
    let g = |rho: f64| 1.0 + knots_at(distortion, rho) / 16384.0;
    // The camera then enlarges the picture until it fills the frame again: by
    // the largest factor met along the picture's edge, from the middle of the
    // long side to the corner.
    let edge_start = 0.5 * pic_w.min(pic_h) / pic_radius;
    let fill = (0..=256)
        .map(|i| g(edge_start + (1.0 - edge_start) * f64::from(i) / 256.0))
        .fold(f64::MIN, f64::max);
    if !PLAUSIBLE_FACTOR.contains(&fill) {
        return None;
    }
    // Lateral colour: red and blue are moved against green by `1 + c / 2^21`.
    let plane = |colour: &[i16]| {
        fit_plane(|r| {
            let rho = r * to_tag_radius;
            (1.0 + knots_at(colour, rho) / 2_097_152.0) * g(rho) / fill
        })
    };
    let green = plane(&[])?;
    let planes = if red.len() >= 2 {
        vec![plane(red)?, green, plane(blue)?]
    } else {
        vec![green]
    };
    Some(DngWarpRectilinear { planes, center: [0.5, 0.5] })
}

/// A camera's knots read at radius `rho`, where 0 is the centre and 1 the last
/// knot: straight lines between the knots, the last one carried on past the
/// corner. No knots read as zero.
fn knots_at(knots: &[i16], rho: f64) -> f64 {
    let Some(last) = knots.len().checked_sub(1) else {
        return 0.0;
    };
    if last == 0 {
        return f64::from(knots[0]);
    }
    let x = rho.max(0.0) * last as f64;
    let i = (x.floor() as usize).min(last - 1);
    let t = x - i as f64;
    f64::from(knots[i]) * (1.0 - t) + f64::from(knots[i + 1]) * t
}

fn read_sony_tags(bytes: &[u8]) -> Option<SonyLensTags> {
    let tiff = Tiff::new(bytes)?;
    let first = tiff.u32(4)? as usize;
    let mut is_sony = false;
    let mut sub_ifds = Vec::new();
    for e in tiff.entries(first) {
        match e.tag {
            // Make
            271 if e.ty == 2 => {
                let text = tiff.data(&e, 1)?;
                is_sony = text.len() >= 4 && text[..4].eq_ignore_ascii_case(b"SONY");
            }
            // SubIFDs
            330 if e.ty == 4 || e.ty == 13 => {
                let data = tiff.data(&e, 4)?;
                sub_ifds.extend((0..e.count.min(8)).filter_map(|i| tiff.u32_in(data, i * 4)));
            }
            _ => {}
        }
    }
    if !is_sony {
        return None;
    }
    let mut tags = SonyLensTags::default();
    let mut found = false;
    for sub in sub_ifds {
        for e in tiff.entries(sub as usize) {
            match e.tag {
                0x7036 if e.ty == 3 && e.count == 1 => {
                    tags.distortion_on = tiff.u16_in(tiff.data(&e, 2)?, 0)? != 0;
                }
                0x7034 if e.ty == 3 && e.count == 1 => {
                    tags.colour_on = tiff.u16_in(tiff.data(&e, 2)?, 0)? == 1;
                }
                0x7037 | 0x7035 if (e.ty == 3 || e.ty == 8) && (2..=64).contains(&e.count) => {
                    let data = tiff.data(&e, 2)?;
                    let word = |i: usize| tiff.u16_in(data, i * 2).map(|v| v as i16);
                    // The first word says how many of the others are in use.
                    let used = usize::try_from(word(0)?).ok()?;
                    if used == 0 || used >= e.count {
                        continue;
                    }
                    let values: Option<Vec<i16>> = (1..=used).map(word).collect();
                    if e.tag == 0x7037 {
                        tags.distortion = values?;
                    } else if used.is_multiple_of(2) {
                        tags.colour = values?;
                    }
                    found = true;
                }
                _ => {}
            }
        }
    }
    found.then_some(tags)
}

// ---------------------------------------------------------------------------
// Panasonic
// ---------------------------------------------------------------------------

/// The sixteen words of an RW2's `DistortionInfo` (`0x0119`).
fn read_panasonic_words(bytes: &[u8]) -> Option<[i16; 16]> {
    let tiff = Tiff::new(bytes)?;
    let first = tiff.u32(4)? as usize;
    let entry = tiff.entries(first).find(|e| e.tag == 0x0119 && e.count == 32 && (e.ty == 7 || e.ty == 1))?;
    let data = tiff.data(&entry, 1)?;
    let mut words = [0i16; 16];
    for (i, w) in words.iter_mut().enumerate() {
        *w = tiff.u16_in(data, i * 2)? as i16;
    }
    Some(words)
}

fn panasonic_warp(bytes: &[u8], frame: (f64, f64)) -> Option<DngWarpRectilinear> {
    panasonic_model(&read_panasonic_words(bytes)?, frame)
}

fn panasonic_model(words: &[i16; 16], frame: (f64, f64)) -> Option<DngWarpRectilinear> {
    // The low four bits of word 7 are 1 when the camera corrects with these
    // numbers, 0 when it does not (a lens that tells the camera nothing).
    if words[7] & 0xF != 1 {
        return None;
    }
    let q = |w: i16| f64::from(w) / 32768.0;
    let scale = 1.0 / (1.0 + q(words[5]));
    let (a, b, c) = (q(words[8]), q(words[4]), q(words[11]));
    if !PLAUSIBLE_FACTOR.contains(&scale) {
        return None;
    }

    // Radii are in units of the picture's half diagonal, which the camera
    // writes in word 12. The frame's own size stands in when that word cannot
    // be it.
    let from_frame = half_diagonal(
        frame.0 - 2.0 * PANASONIC_PICTURE_MARGIN,
        frame.1 - 2.0 * PANASONIC_PICTURE_MARGIN,
    );
    let written = f64::from(words[12]);
    let pic_radius = if (0.8 * from_frame..=1.6 * from_frame).contains(&written) {
        written
    } else {
        from_frame
    };
    let to_tag_radius = half_diagonal(frame.0, frame.1) / pic_radius;

    // The camera's formula runs from the radius in the RAW (`rd`) to the radius
    // in the corrected picture (`ru`). The warp needs the other direction, so
    // the curve is tabulated while it rises and read backwards.
    let corrected = |rd: f64| {
        let r2 = rd * rd;
        scale * rd * (1.0 + r2 * (a + r2 * (b + r2 * c)))
    };
    const STEPS: usize = 4096;
    const RD_MAX: f64 = 2.0;
    let mut table = Vec::with_capacity(STEPS + 1);
    table.push(0.0);
    for i in 1..=STEPS {
        let ru = corrected(RD_MAX * i as f64 / STEPS as f64);
        if ru <= table[i - 1] {
            break;
        }
        table.push(ru);
    }
    if *table.last()? < to_tag_radius {
        return None;
    }
    let step = RD_MAX / STEPS as f64;
    let plane = fit_plane(|r| {
        let ru = r * to_tag_radius;
        if ru < 1e-9 {
            return 1.0 / scale;
        }
        let i = table.partition_point(|&v| v < ru).clamp(1, table.len() - 1);
        let t = (ru - table[i - 1]) / (table[i] - table[i - 1]);
        (i as f64 - 1.0 + t) * step / ru
    })?;
    Some(DngWarpRectilinear { planes: vec![plane], center: [0.5, 0.5] })
}

// ---------------------------------------------------------------------------
// Fitting the engine's polynomial
// ---------------------------------------------------------------------------

/// Fits `kr0 + kr1 r² + kr2 r⁴ + kr3 r⁶` to `factor(r)` over `r` in `0..=1`,
/// the frame's centre to its corner, by least squares. The samples are
/// weighted by the radius, so the fit is closest where a given error in the
/// factor moves a point furthest.
fn fit_plane(factor: impl Fn(f64) -> f64) -> Option<DngWarpPlane> {
    let mut normal = [[0.0f64; 5]; 4];
    for i in 0..FIT_SAMPLES {
        let r = i as f64 / (FIT_SAMPLES - 1) as f64;
        let y = factor(r);
        if !y.is_finite() {
            return None;
        }
        let r2 = r * r;
        let basis = [1.0, r2, r2 * r2, r2 * r2 * r2];
        let weight = r + 0.02;
        for (row, &b_row) in normal.iter_mut().zip(&basis) {
            for (cell, &b_col) in row.iter_mut().zip(&basis) {
                *cell += weight * b_row * b_col;
            }
            row[4] += weight * b_row * y;
        }
    }
    // Gaussian elimination with partial pivoting.
    for col in 0..4 {
        let pivot = (col..4).max_by(|&i, &j| normal[i][col].abs().total_cmp(&normal[j][col].abs()))?;
        normal.swap(col, pivot);
        let lead = normal[col][col];
        if lead.abs() < 1e-14 {
            return None;
        }
        for row in 0..4 {
            if row == col {
                continue;
            }
            let f = normal[row][col] / lead;
            let pivot_row = normal[col];
            for (cell, &p) in normal[row].iter_mut().zip(&pivot_row) {
                *cell -= f * p;
            }
        }
    }
    let radial = [
        normal[0][4] / normal[0][0],
        normal[1][4] / normal[1][1],
        normal[2][4] / normal[2][2],
        normal[3][4] / normal[3][3],
    ];
    Some(DngWarpPlane { radial, tangential: [0.0, 0.0] })
}

// ---------------------------------------------------------------------------
// TIFF reading
// ---------------------------------------------------------------------------

/// Bounds-checked reads over a TIFF-shaped file (an RW2 differs only in its
/// magic number).
struct Tiff<'a> {
    bytes: &'a [u8],
    little_endian: bool,
}

struct Entry {
    tag: u16,
    ty: u16,
    count: usize,
    /// Where the entry's four value bytes are.
    value_at: usize,
}

impl<'a> Tiff<'a> {
    fn new(bytes: &'a [u8]) -> Option<Self> {
        let little_endian = match bytes.get(0..2)? {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        Some(Self { bytes, little_endian })
    }

    fn u16_in(&self, data: &[u8], at: usize) -> Option<u16> {
        let s: [u8; 2] = data.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if self.little_endian { u16::from_le_bytes(s) } else { u16::from_be_bytes(s) })
    }

    fn u32_in(&self, data: &[u8], at: usize) -> Option<u32> {
        let s: [u8; 4] = data.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if self.little_endian { u32::from_le_bytes(s) } else { u32::from_be_bytes(s) })
    }

    fn u32(&self, at: usize) -> Option<u32> {
        self.u32_in(self.bytes, at)
    }

    /// The entries of the directory at `at`; none when it does not fit the file.
    fn entries(&self, at: usize) -> impl Iterator<Item = Entry> + '_ {
        let count = self
            .u16_in(self.bytes, at)
            .map(usize::from)
            .filter(|&n| at.checked_add(2 + n * 12).is_some_and(|end| end <= self.bytes.len()))
            .unwrap_or(0);
        (0..count).filter_map(move |i| {
            let e = at + 2 + i * 12;
            Some(Entry {
                tag: self.u16_in(self.bytes, e)?,
                ty: self.u16_in(self.bytes, e + 2)?,
                count: self.u32(e + 4)? as usize,
                value_at: e + 8,
            })
        })
    }

    /// An entry's values, `unit` bytes each: in the entry itself when they fit
    /// its four bytes, otherwise where it points.
    fn data(&self, entry: &Entry, unit: usize) -> Option<&'a [u8]> {
        let len = entry.count.checked_mul(unit)?;
        let at = if len <= 4 { entry.value_at } else { self.u32(entry.value_at)? as usize };
        self.bytes.get(at..at.checked_add(len)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The factor a plane gives at `r` (0 centre, 1 the frame's corner).
    fn at(plane: &DngWarpPlane, r: f64) -> f64 {
        let [k0, k1, k2, k3] = plane.radial;
        let r2 = r * r;
        k0 + r2 * (k1 + r2 * (k2 + r2 * k3))
    }

    fn le16(v: &[i16]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    /// A little-endian TIFF: IFD 0 with `Make` and one SubIFD holding `sub`
    /// (`tag`, `type`, `count`, value bytes).
    fn arw_with(make: &[u8], sub: &[(u16, u16, u32, Vec<u8>)]) -> Vec<u8> {
        let mut out = vec![b'I', b'I', 42, 0, 8, 0, 0, 0];
        // IFD 0: two entries, at 8; the make at 38; the SubIFD at 46.
        let make_at = 8 + 2 + 2 * 12 + 4;
        let mut make8 = make.to_vec();
        make8.resize(8, 0);
        let sub_at = make_at + 8;
        out.extend_from_slice(&2u16.to_le_bytes());
        for (tag, ty, count, value) in [(271u16, 2u16, 8u32, make_at as u32), (330, 4, 1, sub_at as u32)] {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&ty.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&make8);
        // The SubIFD, its long values after it.
        let mut far = sub_at + 2 + sub.len() * 12 + 4;
        let mut tail = Vec::new();
        out.extend_from_slice(&(sub.len() as u16).to_le_bytes());
        for (tag, ty, count, value) in sub {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&ty.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            if value.len() <= 4 {
                let mut v = value.clone();
                v.resize(4, 0);
                out.extend_from_slice(&v);
            } else {
                out.extend_from_slice(&(far as u32).to_le_bytes());
                far += value.len();
                tail.extend_from_slice(value);
            }
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&tail);
        out
    }

    /// An RW2 with nothing but `DistortionInfo`.
    fn rw2_with(words: &[i16; 16]) -> Vec<u8> {
        let mut out = vec![b'I', b'I', 0x55, 0, 8, 0, 0, 0];
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&0x0119u16.to_le_bytes());
        out.extend_from_slice(&7u16.to_le_bytes());
        out.extend_from_slice(&32u32.to_le_bytes());
        out.extend_from_slice(&26u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&le16(words));
        out
    }

    // The numbers of a 50 mm full-frame lens: 16 knots, up to 0.3 % of pincushion.
    const SONY_50: [i16; 17] = [16, -2, 0, 3, 5, 10, 14, 20, 24, 29, 33, 39, 43, 48, 50, 51, 53];
    // A kit zoom at its wide end on APS-C: 11 knots, 9 % of barrel.
    const SONY_KIT: [i16; 17] = [11, 58, -4, -97, -208, -349, -510, -697, -888, -1096, -1305, -1520, 0, 0, 0, 0, 0];
    const SONY_KIT_COLOUR: [i16; 33] = [
        22, 0, 0, 0, 128, 256, 384, 512, 768, 1024, 1280, 1408, 1280, 1280, 1152, 1024, 896, 640, 512, 256, 0,
        -256, -640, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];

    fn sony_file(distortion: &[i16], distortion_flag: i16, colour: &[i16], colour_flag: i16) -> Vec<u8> {
        arw_with(
            b"SONY",
            &[
                (0x7034, 3, 1, le16(&[colour_flag])),
                (0x7035, 8, colour.len() as u32, le16(colour)),
                (0x7036, 3, 1, le16(&[distortion_flag])),
                (0x7037, 8, distortion.len() as u32, le16(distortion)),
            ],
        )
    }

    #[test]
    fn a_sony_raw_gives_the_cameras_distortion_and_fills_the_frame() {
        let file = sony_file(&SONY_50, 17, &[32], 0);
        let frame = (6024, 4024);
        let warp = vendor_warp(&file, frame).expect("a warp");
        assert_eq!(warp.planes.len(), 1, "lateral colour is off: one plane for all three colours");
        assert_eq!(warp.center, [0.5, 0.5]);
        let plane = &warp.planes[0];

        // The camera's own curve, by hand: factor 1 + f/2^14 at knot i of 15,
        // divided by the largest factor along the picture's edge (the corner
        // here, since the curve rises all the way).
        let fill = 1.0 + 53.0 / 16384.0;
        let to_tag = half_diagonal(6024.0, 4024.0) / half_diagonal(6000.0, 4000.0);
        let half_diagonal_px = half_diagonal(6024.0, 4024.0);
        for (i, &f) in SONY_50[1..].iter().enumerate() {
            let r = i as f64 / 15.0 / to_tag;
            let want = (1.0 + f64::from(f) / 16384.0) / fill;
            let off_px = (at(plane, r) - want).abs() * r * half_diagonal_px;
            assert!(off_px < 0.35, "knot {i}: {off_px} px from the camera's curve");
        }
        // The picture's corner comes from the picture's corner: nothing from
        // outside the frame is pulled in, nothing inside it is thrown away.
        let corner = 1.0 / to_tag;
        assert!((at(plane, corner) - 1.0).abs() * corner * half_diagonal_px < 0.35);
        // And the centre is enlarged by what the fill asks for (loosely: an
        // error in the factor moves nothing at the centre, so the fit spends
        // its accuracy further out).
        assert!((at(plane, 0.0) - (1.0 - 2.0 / 16384.0) / fill).abs() < 5e-4, "{}", at(plane, 0.0));
    }

    #[test]
    fn strong_barrel_distortion_stays_within_two_pixels_of_the_cameras_curve() {
        let file = sony_file(&SONY_KIT, 17, &[32], 0);
        let warp = vendor_warp(&file, (6024, 4024)).expect("a warp");
        let plane = &warp.planes[0];
        let g = |rho: f64| 1.0 + knots_at(&SONY_KIT[1..12], rho) / 16384.0;
        // Barrel: the factor falls outwards, so the largest one on the edge is
        // at the middle of the long side, and the corner is pulled inwards.
        let edge_start = 2000.0 / half_diagonal(6000.0, 4000.0);
        let fill = g(edge_start);
        assert!(fill > g(1.0));
        let to_tag = half_diagonal(6024.0, 4024.0) / half_diagonal(6000.0, 4000.0);
        let half_diagonal_px = half_diagonal(6024.0, 4024.0);
        let mut worst = 0.0f64;
        for i in 0..=200 {
            let r = f64::from(i) / 200.0;
            worst = worst.max((at(plane, r) - g(r * to_tag) / fill).abs() * r * half_diagonal_px);
        }
        assert!(worst < 2.0, "{worst} px");
        assert!(at(plane, 1.0 / to_tag) < 0.95, "the corner is brought in by more than 5 %");
    }

    #[test]
    fn sony_lateral_colour_moves_red_and_blue_against_green() {
        let file = sony_file(&SONY_KIT, 17, &SONY_KIT_COLOUR, 1);
        let warp = vendor_warp(&file, (6024, 4024)).expect("a warp");
        let [red, green, blue] = &warp.planes[..] else {
            panic!("three planes, got {}", warp.planes.len());
        };
        // Green is the distortion alone.
        let alone = vendor_warp(&sony_file(&SONY_KIT, 17, &[32], 0), (6024, 4024)).expect("a warp");
        assert_eq!(green, &alone.planes[0]);
        // Red's knots rise to 1408/2^21 at knot 9 of 10; blue's start at
        // 1280/2^21 and end at -640/2^21.
        let to_tag = half_diagonal(6024.0, 4024.0) / half_diagonal(6000.0, 4000.0);
        let ratio = |plane: &DngWarpPlane, knot: f64| {
            let r = knot / 10.0 / to_tag;
            at(plane, r) / at(green, r) - 1.0
        };
        assert!((ratio(red, 9.0) - 1408.0 / 2_097_152.0).abs() < 1.5e-4, "{}", ratio(red, 9.0));
        assert!((ratio(blue, 2.0) - 1152.0 / 2_097_152.0).abs() < 1.5e-4, "{}", ratio(blue, 2.0));
        assert!(ratio(blue, 10.0) < 0.0);

        // Lateral colour alone, distortion switched off in the camera.
        let colour_only = vendor_warp(&sony_file(&SONY_KIT, 0, &SONY_KIT_COLOUR, 1), (6024, 4024)).expect("a warp");
        assert_eq!(colour_only.planes.len(), 3);
        for r in [0.0, 0.5, 1.0] {
            assert!((at(&colour_only.planes[1], r) - 1.0).abs() < 1e-9, "green is left where it is");
        }
        assert!(at(&colour_only.planes[0], 0.8) > 1.0003);
    }

    #[test]
    fn a_sony_raw_the_camera_did_not_correct_gives_nothing() {
        let frame = (6024, 4024);
        assert_eq!(vendor_warp(&sony_file(&SONY_50, 0, &SONY_KIT_COLOUR, 0), frame), None, "both switched off");
        assert_eq!(vendor_warp(&arw_with(b"SONY", &[]), frame), None, "no lens tags");
        // The same tags under another maker's name mean something else.
        let mut other = sony_file(&SONY_50, 17, &[32], 0);
        let at = other.windows(4).position(|w| w == b"SONY").expect("the make");
        other[at..at + 4].copy_from_slice(b"ACME");
        assert_eq!(vendor_warp(&other, frame), None);
        // A count that claims more knots than the tag holds.
        let mut lying = SONY_50;
        lying[0] = 17;
        assert_eq!(vendor_warp(&sony_file(&lying, 17, &[32], 0), frame), None);
        // A frame too small to be a picture.
        assert_eq!(vendor_warp(&sony_file(&SONY_50, 17, &[32], 0), (32, 32)), None);
    }

    /// The words of a full-frame Panasonic with a mild lens:
    /// scale 1/(1 - 391/32768), a = 12/32768, b = -23/32768, c = -350/32768.
    fn panasonic_words() -> [i16; 16] {
        let mut w = [0i16; 16];
        w[4] = -23;
        w[5] = -391;
        w[7] = 0x0101;
        w[8] = 12;
        w[11] = -350;
        w[12] = 3606;
        w
    }

    #[test]
    fn a_panasonic_raw_gives_the_cameras_distortion_read_backwards() {
        let words = panasonic_words();
        let warp = vendor_warp(&rw2_with(&words), (6016, 4016)).expect("a warp");
        assert_eq!(warp.planes.len(), 1);
        let plane = &warp.planes[0];
        // At the centre a corrected radius comes from 1/scale of itself.
        assert!((at(plane, 0.0) - 0.98807).abs() < 1e-4, "{}", at(plane, 0.0));

        // Going forwards through the camera's formula from where the warp
        // reads must land on the point asked for.
        let scale = 1.0 / (1.0 - 391.0 / 32768.0);
        let (a, b, c) = (12.0 / 32768.0, -23.0 / 32768.0, -350.0 / 32768.0);
        let frame_radius = half_diagonal(6016.0, 4016.0);
        let mut worst = 0.0f64;
        for i in 1..=200 {
            let r = f64::from(i) / 200.0;
            let ru = r * frame_radius / 3606.0;
            let rd = ru * at(plane, r);
            let back = scale * (rd + a * rd.powi(3) + b * rd.powi(5) + c * rd.powi(7));
            worst = worst.max((back - ru).abs() * 3606.0);
        }
        assert!(worst < 0.35, "{worst} px");
    }

    #[test]
    fn strong_panasonic_distortion_is_followed_too() {
        // A compact's wide end: 19 % in the cubic term.
        let mut words = [0i16; 16];
        (words[4], words[7], words[8], words[11], words[12]) = (1806, 1, 6174, -1703, 2571);
        let warp = vendor_warp(&rw2_with(&words), (4128, 3104)).expect("a warp");
        let plane = &warp.planes[0];
        let (a, b, c) = (6174.0 / 32768.0, 1806.0 / 32768.0, -1703.0 / 32768.0);
        let frame_radius = half_diagonal(4128.0, 3104.0);
        let mut worst = 0.0f64;
        for i in 1..=200 {
            let r = f64::from(i) / 200.0;
            let ru = r * frame_radius / 2571.0;
            let rd = ru * at(plane, r);
            let back = rd + a * rd.powi(3) + b * rd.powi(5) + c * rd.powi(7);
            worst = worst.max((back - ru).abs() * 2571.0);
        }
        assert!(worst < 0.5, "{worst} px");
        assert!(at(plane, 1.0) < 0.9, "barrel: the corner is brought in");
    }

    #[test]
    fn a_panasonic_raw_the_camera_did_not_correct_gives_nothing() {
        let frame = (6016, 4016);
        // A lens that tells the camera nothing: every word zero.
        assert_eq!(vendor_warp(&rw2_with(&[0; 16]), frame), None);
        // Numbers present, the flag off.
        let mut off = panasonic_words();
        off[7] = 0x0100;
        assert_eq!(vendor_warp(&rw2_with(&off), frame), None);
        // A scale no lens has.
        let mut wild = panasonic_words();
        wild[5] = -30000;
        assert_eq!(vendor_warp(&rw2_with(&wild), frame), None);
    }

    #[test]
    fn the_picture_radius_comes_from_the_camera_when_it_is_one() {
        // Word 12 off by a factor of ten cannot be the half diagonal: the
        // frame's own size is used and the result is the same to the pixel.
        let mut odd = panasonic_words();
        odd[12] = 360;
        let a = vendor_warp(&rw2_with(&panasonic_words()), (6016, 4016)).expect("a warp");
        let b = vendor_warp(&rw2_with(&odd), (6016, 4016)).expect("a warp");
        for r in [0.0, 0.3, 0.7, 1.0] {
            assert!((at(&a.planes[0], r) - at(&b.planes[0], r)).abs() * 3615.0 < 0.05);
        }
    }

    #[test]
    fn damaged_files_give_nothing_and_never_panic() {
        let frame = (6024, 4024);
        for file in [sony_file(&SONY_KIT, 17, &SONY_KIT_COLOUR, 1), rw2_with(&panasonic_words())] {
            for len in 0..file.len() {
                let _ = vendor_warp(&file[..len], frame);
            }
            // Every single byte turned over in turn.
            let mut bent = file.clone();
            for i in 0..bent.len() {
                bent[i] ^= 0xFF;
                let _ = vendor_warp(&bent, frame);
                bent[i] ^= 0xFF;
            }
        }
        assert_eq!(vendor_warp(b"", frame), None);
        assert_eq!(vendor_warp(b"not a picture at all", frame), None);
    }

    #[test]
    fn the_fit_returns_a_polynomial_it_is_given() {
        let plane = fit_plane(|r| 0.97 + 0.02 * r * r - 0.03 * r.powi(4) + 0.01 * r.powi(6)).expect("a plane");
        for (got, want) in plane.radial.iter().zip([0.97, 0.02, -0.03, 0.01]) {
            assert!((got - want).abs() < 1e-8, "{got} vs {want}");
        }
        assert_eq!(fit_plane(|_| f64::NAN), None);
    }
}
