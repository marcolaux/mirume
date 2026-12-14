//! 3D `.cube` LUT parser, 4-slot Tetrahedral 3D `LutStack`, 20 bundled `spektrafilm`
//! Film Emulations loader, `LUTAdapter` (9 LOG domains), and `.cube` `ExportLUT`
//! writer (including `#LUMIXPHOTOSTYLE`).

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use bytemuck::{Pod, Zeroable};
use mirume_fsio::write::{WriteError, WriteGate};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::recipe::{EditRecipe, LutDomain, LutEntry};

/// Errors produced when parsing, adapting, or exporting 3D `.cube` LUTs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LutError {
    Io(String),
    OneDimensional,
    MissingSize,
    UnsupportedSize(usize),
    MalformedEntry { line: usize },
    WrongEntryCount { expected: usize, found: usize },
    LumixSizeExceeded(usize),
}

impl std::fmt::Display for LutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "LUT I/O error: {msg}"),
            Self::OneDimensional => write!(f, "1D .cube LUTs are not supported; expected 3D LUT"),
            Self::MissingSize => write!(f, "missing LUT_3D_SIZE header"),
            Self::UnsupportedSize(n) => write!(f, "unsupported LUT_3D_SIZE {n} (expected 2..=65)"),
            Self::MalformedEntry { line } => write!(f, "malformed .cube entry at line {line}"),
            Self::WrongEntryCount { expected, found } => {
                write!(f, "wrong .cube entry count: expected {expected}, found {found}")
            }
            Self::LumixSizeExceeded(n) => write!(f, "Lumix realtime LUT size {n} exceeds maximum 33"),
        }
    }
}

impl std::error::Error for LutError {}

/// Errors produced when writing an exported `.cube` file through [`WriteGate`].
#[derive(Debug)]
pub enum LutExportError {
    Lut(LutError),
    Write(WriteError),
}

impl std::fmt::Display for LutExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Lut(e) => write!(f, "{e}"),
            Self::Write(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for LutExportError {}

impl From<LutError> for LutExportError {
    fn from(e: LutError) -> Self {
        Self::Lut(e)
    }
}

impl From<WriteError> for LutExportError {
    fn from(e: WriteError) -> Self {
        Self::Write(e)
    }
}

/// Parsed Iridas/Adobe `.cube` 3D lookup table (`dimension³` RGBA floats, red varying fastest).
#[derive(Clone, Debug, PartialEq)]
pub struct CubeLut {
    pub dimension: usize,
    /// `dimension³` `[R, G, B, 1.0]` entries indexed by `((b * dim + g) * dim + r)`.
    pub data: Vec<[f32; 4]>,
    pub domain_min: [f32; 3],
    pub domain_max: [f32; 3],
    /// Lowercase SHA-256 hex digest of the source `.cube` bytes.
    pub digest: String,
    pub title: String,
    pub comments: Vec<String>,
}

impl CubeLut {
    /// Builds an identity `dimension³` 3D LUT over `[0, 1]³`.
    pub fn identity(dimension: usize) -> Self {
        let dim = dimension.clamp(2, 65);
        let mut data = Vec::with_capacity(dim * dim * dim);
        let denom = (dim - 1) as f32;
        for b in 0..dim {
            for g in 0..dim {
                for r in 0..dim {
                    data.push([r as f32 / denom, g as f32 / denom, b as f32 / denom, 1.0]);
                }
            }
        }
        let mut hasher = Sha256::new();
        hasher.update(format!("identity:{dim}").as_bytes());
        let digest = hex_lower(&hasher.finalize());
        Self {
            dimension: dim,
            data,
            domain_min: [0.0, 0.0, 0.0],
            domain_max: [1.0, 1.0, 1.0],
            digest,
            title: format!("Identity {dim}"),
            comments: Vec::new(),
        }
    }

    /// Loads and parses a `.cube` file from disk.
    pub fn load_file(path: &Path) -> Result<Self, LutError> {
        let bytes = std::fs::read(path).map_err(|e| LutError::Io(e.to_string()))?;
        let fallback = path.file_stem().and_then(|s| s.to_str()).unwrap_or("LUT");
        Self::parse_bytes(&bytes, fallback)
    }

    /// Parses `.cube` file bytes (supports CRLF/LF, BOM, tabs, comments, `TITLE`, `DOMAIN_MIN`, `DOMAIN_MAX`).
    pub fn parse_bytes(bytes: &[u8], fallback_name: &str) -> Result<Self, LutError> {
        let digest = hex_lower(&Sha256::digest(bytes));
        let text = match std::str::from_utf8(bytes) {
            Ok(s) => s.to_owned(),
            Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
        };
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);

        let mut dimension: Option<usize> = None;
        let mut domain_min = [0.0f32; 3];
        let mut domain_max = [1.0f32; 3];
        let mut title: Option<String> = None;
        let mut comments = Vec::new();
        let mut data: Vec<[f32; 4]> = Vec::new();

        for (idx, raw_line) in text.lines().enumerate() {
            let line_no = idx + 1;
            let (before_hash, after_hash) = match raw_line.split_once('#') {
                Some((a, b)) => (a, Some(b)),
                None => (raw_line, None),
            };
            let trimmed = before_hash.trim();
            if trimmed.is_empty() {
                if let Some(c) = after_hash
                    && data.is_empty()
                {
                    let ct = c.trim();
                    if !ct.is_empty() {
                        comments.push(ct.to_owned());
                    }
                }
                continue;
            }
            let mut fields = trimmed.split_whitespace();
            let Some(head) = fields.next() else {
                continue;
            };
            match head.to_ascii_uppercase().as_str() {
                "TITLE" => {
                    let rest = trimmed[head.len()..].trim().trim_matches('"').trim();
                    if !rest.is_empty() {
                        title = Some(rest.to_owned());
                    }
                }
                "LUT_1D_SIZE" => return Err(LutError::OneDimensional),
                "LUT_3D_SIZE" => {
                    let size: usize = fields
                        .next()
                        .and_then(|s| s.parse().ok())
                        .ok_or(LutError::MalformedEntry { line: line_no })?;
                    if !(2..=65).contains(&size) {
                        return Err(LutError::UnsupportedSize(size));
                    }
                    dimension = Some(size);
                    data.reserve(size * size * size);
                }
                "DOMAIN_MIN" => {
                    domain_min = parse_triple(fields, line_no)?;
                }
                "DOMAIN_MAX" => {
                    domain_max = parse_triple(fields, line_no)?;
                }
                _ => {
                    if dimension.is_none() {
                        return Err(LutError::MissingSize);
                    }
                    let all_fields = trimmed.split_whitespace();
                    let rgb = parse_triple(all_fields, line_no)?;
                    data.push([rgb[0], rgb[1], rgb[2], 1.0]);
                }
            }
        }

        let dim = dimension.ok_or(LutError::MissingSize)?;
        let expected = dim * dim * dim;
        if data.len() != expected {
            return Err(LutError::WrongEntryCount { expected, found: data.len() });
        }

        Ok(Self {
            dimension: dim,
            data,
            domain_min,
            domain_max,
            digest,
            title: title.unwrap_or_else(|| fallback_name.to_owned()),
            comments,
        })
    }

    pub fn has_unit_domain(&self) -> bool {
        self.domain_min == [0.0, 0.0, 0.0] && self.domain_max == [1.0, 1.0, 1.0]
    }

    /// Evaluates the 3D LUT using exact 6-tetrahedra tetrahedral interpolation.
    /// Input `rgb` is in the LUT's declared domain (`domain_min..domain_max`).
    #[inline]
    pub fn sample_tetrahedral(&self, rgb: [f32; 3]) -> [f32; 3] {
        let dim = self.dimension;
        let max_idx = (dim - 1) as f32;
        let norm = |v: f32, lo: f32, hi: f32| -> f32 {
            let span = hi - lo;
            if span <= 1e-7 { 0.0 } else { ((v - lo) / span).clamp(0.0, 1.0) }
        };
        let u = norm(rgb[0], self.domain_min[0], self.domain_max[0]) * max_idx;
        let v = norm(rgb[1], self.domain_min[1], self.domain_max[1]) * max_idx;
        let w = norm(rgb[2], self.domain_min[2], self.domain_max[2]) * max_idx;

        let i0 = (u.floor() as usize).min(dim - 2);
        let j0 = (v.floor() as usize).min(dim - 2);
        let k0 = (w.floor() as usize).min(dim - 2);
        let fx = u - i0 as f32;
        let fy = v - j0 as f32;
        let fz = w - k0 as f32;

        let at = |i: usize, j: usize, k: usize| -> [f32; 3] {
            let p = self.data[(k * dim + j) * dim + i];
            [p[0], p[1], p[2]]
        };

        let c000 = at(i0, j0, k0);
        let c111 = at(i0 + 1, j0 + 1, k0 + 1);

        let combine = |a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3], wa: f32, wb: f32, wc: f32| -> [f32; 3] {
            [
                a[0] + wa * (b[0] - a[0]) + wb * (c[0] - b[0]) + wc * (d[0] - c[0]),
                a[1] + wa * (b[1] - a[1]) + wb * (c[1] - b[1]) + wc * (d[1] - c[1]),
                a[2] + wa * (b[2] - a[2]) + wb * (c[2] - b[2]) + wc * (d[2] - c[2]),
            ]
        };

        if fx >= fy {
            if fy >= fz {
                let c100 = at(i0 + 1, j0, k0);
                let c110 = at(i0 + 1, j0 + 1, k0);
                combine(c000, c100, c110, c111, fx, fy, fz)
            } else if fx >= fz {
                let c100 = at(i0 + 1, j0, k0);
                let c101 = at(i0 + 1, j0, k0 + 1);
                combine(c000, c100, c101, c111, fx, fz, fy)
            } else {
                let c001 = at(i0, j0, k0 + 1);
                let c101 = at(i0 + 1, j0, k0 + 1);
                combine(c000, c001, c101, c111, fz, fx, fy)
            }
        } else if fz > fy {
            let c001 = at(i0, j0, k0 + 1);
            let c011 = at(i0, j0 + 1, k0 + 1);
            combine(c000, c001, c011, c111, fz, fy, fx)
        } else if fz > fx {
            let c010 = at(i0, j0 + 1, k0);
            let c011 = at(i0, j0 + 1, k0 + 1);
            combine(c000, c010, c011, c111, fy, fz, fx)
        } else {
            let c010 = at(i0, j0 + 1, k0);
            let c110 = at(i0 + 1, j0 + 1, k0);
            combine(c000, c010, c110, c111, fy, fx, fz)
        }
    }
}

fn parse_triple<'a>(mut fields: impl Iterator<Item = &'a str>, line: usize) -> Result<[f32; 3], LutError> {
    let r: f32 = fields
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or(LutError::MalformedEntry { line })?;
    let g: f32 = fields
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or(LutError::MalformedEntry { line })?;
    let b: f32 = fields
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or(LutError::MalformedEntry { line })?;
    Ok([r, g, b])
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

// ---- Gamuts & Log Curves (exact vendor constants from Swift LogCurve.swift & ColorGamut.swift) ---

#[derive(Clone, Copy, Debug)]
struct Chromaticity(f64, f64);

impl Chromaticity {
    const D65: Self = Self(0.3127, 0.3290);

    fn xyz(self) -> [f64; 3] {
        [self.0 / self.1, 1.0, (1.0 - self.0 - self.1) / self.1]
    }
}

#[derive(Clone, Copy, Debug)]
struct Gamut {
    r: Chromaticity,
    g: Chromaticity,
    b: Chromaticity,
}

impl Gamut {
    const REC709: Self = Self { r: Chromaticity(0.640, 0.330), g: Chromaticity(0.300, 0.600), b: Chromaticity(0.150, 0.060) };
    const REC2020: Self = Self { r: Chromaticity(0.708, 0.292), g: Chromaticity(0.170, 0.797), b: Chromaticity(0.131, 0.046) };
    const SGAMUT3: Self = Self { r: Chromaticity(0.730, 0.280), g: Chromaticity(0.140, 0.855), b: Chromaticity(0.100, -0.050) };
    const VGAMUT: Self = Self { r: Chromaticity(0.730, 0.280), g: Chromaticity(0.165, 0.840), b: Chromaticity(0.100, -0.030) };
    const CINEMA: Self = Self { r: Chromaticity(0.740, 0.270), g: Chromaticity(0.170, 1.140), b: Chromaticity(0.080, -0.100) };
    const DGAMUT: Self = Self { r: Chromaticity(0.710, 0.310), g: Chromaticity(0.210, 0.880), b: Chromaticity(0.090, -0.080) };

    fn to_xyz(self) -> [[f64; 3]; 3] {
        let rx = self.r.xyz();
        let gx = self.g.xyz();
        let bx = self.b.xyz();
        let p = [[rx[0], gx[0], bx[0]], [rx[1], gx[1], bx[1]], [rx[2], gx[2], bx[2]]];
        let inv = mat3_inv(p);
        let w = Chromaticity::D65.xyz();
        let s = mat3_mul_vec(inv, w);
        [
            [p[0][0] * s[0], p[0][1] * s[1], p[0][2] * s[2]],
            [p[1][0] * s[0], p[1][1] * s[1], p[1][2] * s[2]],
            [p[2][0] * s[0], p[2][1] * s[1], p[2][2] * s[2]],
        ]
    }

    fn matrix_to(self, other: Self) -> [[f64; 3]; 3] {
        mat3_mul(mat3_inv(other.to_xyz()), self.to_xyz())
    }
}

fn mat3_mul(a: [[f64; 3]; 3], b: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mut out = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            out[i][j] = a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j];
        }
    }
    out
}

fn mat3_mul_vec(m: [[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

fn mat3_inv(m: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let [a, b, c] = m[0];
    let [d, e, f] = m[1];
    let [g, h, i] = m[2];
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    [
        [(e * i - f * h) / det, (c * h - b * i) / det, (b * f - c * e) / det],
        [(f * g - d * i) / det, (a * i - c * g) / det, (c * d - a * f) / det],
        [(d * h - e * g) / det, (b * g - a * h) / det, (a * e - b * d) / det],
    ]
}

/// Converts scene-linear Rec.709 RGB <-> all 9 [`LutDomain`] camera/display working spaces.
pub struct LutAdapter;

impl LutAdapter {
    /// Numeric ID shared with `pointwise.wgsl`.
    pub const fn domain_id(domain: LutDomain) -> u32 {
        match domain {
            LutDomain::DisplaySrgb => 0,
            LutDomain::AppleLog => 1,
            LutDomain::SonySLog3 => 2,
            LutDomain::SonySLog2 => 3,
            LutDomain::PanasonicVLog => 4,
            LutDomain::CanonCLog3 => 5,
            LutDomain::NikonNLog => 6,
            LutDomain::FujiFLog2 => 7,
            LutDomain::DjiDLogM => 8,
        }
    }

    pub const fn domain_raw_name(domain: LutDomain) -> &'static str {
        match domain {
            LutDomain::DisplaySrgb => "displaySRGB",
            LutDomain::AppleLog => "appleLog",
            LutDomain::SonySLog3 => "sonySLog3",
            LutDomain::SonySLog2 => "sonySLog2",
            LutDomain::PanasonicVLog => "panasonicVLog",
            LutDomain::CanonCLog3 => "canonCLog3",
            LutDomain::NikonNLog => "nikonNLog",
            LutDomain::FujiFLog2 => "fujiFLog2",
            LutDomain::DjiDLogM => "djiDLogM",
        }
    }

    /// 3×3 row-major matrix converting linear Rec.709/sRGB -> `domain`'s linear camera gamut.
    pub fn rec709_to_domain_gamut_f32(domain: LutDomain) -> [[f32; 3]; 3] {
        let g = match domain {
            LutDomain::DisplaySrgb => return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            LutDomain::AppleLog | LutDomain::NikonNLog | LutDomain::FujiFLog2 => Gamut::REC2020,
            LutDomain::SonySLog3 | LutDomain::SonySLog2 => Gamut::SGAMUT3,
            LutDomain::PanasonicVLog => Gamut::VGAMUT,
            LutDomain::CanonCLog3 => Gamut::CINEMA,
            LutDomain::DjiDLogM => Gamut::DGAMUT,
        };
        let m = Gamut::REC709.matrix_to(g);
        [
            [m[0][0] as f32, m[0][1] as f32, m[0][2] as f32],
            [m[1][0] as f32, m[1][1] as f32, m[1][2] as f32],
            [m[2][0] as f32, m[2][1] as f32, m[2][2] as f32],
        ]
    }

    /// 3×3 row-major matrix converting `domain`'s linear camera gamut -> linear Rec.709/sRGB.
    pub fn domain_gamut_to_rec709_f64(domain: LutDomain) -> [[f64; 3]; 3] {
        let g = match domain {
            LutDomain::DisplaySrgb => return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            LutDomain::AppleLog | LutDomain::NikonNLog | LutDomain::FujiFLog2 => Gamut::REC2020,
            LutDomain::SonySLog3 | LutDomain::SonySLog2 => Gamut::SGAMUT3,
            LutDomain::PanasonicVLog => Gamut::VGAMUT,
            LutDomain::CanonCLog3 => Gamut::CINEMA,
            LutDomain::DjiDLogM => Gamut::DGAMUT,
        };
        g.matrix_to(Gamut::REC709)
    }

    /// Scalar log/display encode: scene-linear (in domain's gamut) -> normalised code value.
    #[inline]
    pub fn encode_curve_f32(l: f32, domain: LutDomain) -> f32 {
        match domain {
            LutDomain::DisplaySrgb => {
                let x = l.max(0.0);
                if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 }
            }
            LutDomain::AppleLog => {
                const R0: f32 = -0.05641088;
                const RT: f32 = 0.01;
                const SIGMA: f32 = 47.287112;
                const BETA: f32 = 0.00964052;
                const GAMMA: f32 = 0.08550479;
                const DELTA: f32 = 0.69336945;
                if l >= RT {
                    GAMMA * (l + BETA).log2() + DELTA
                } else if l >= R0 {
                    SIGMA * (l - R0) * (l - R0)
                } else {
                    0.0
                }
            }
            LutDomain::SonySLog3 => {
                if l >= 0.01125 {
                    (420.0 + ((l + 0.01) / 0.19).log10() * 261.5) / 1023.0
                } else {
                    (l * (171.210_3 - 95.0) / 0.01125 + 95.0) / 1023.0
                }
            }
            LutDomain::SonySLog2 => {
                let x = (l * (155.0 / 219.0)) / 0.9;
                let full = if x >= 0.0 {
                    0.432699 * (x + 0.037584).log10() + 0.646596
                } else {
                    x * 5.0 + 0.030001223
                };
                (64.0 + full * 876.0) / 1023.0
            }
            LutDomain::PanasonicVLog => {
                if l < 0.01 {
                    5.6 * l + 0.125
                } else {
                    0.241514 * (l + 0.00873).log10() + 0.598206
                }
            }
            LutDomain::CanonCLog3 => {
                let x = l / 0.9;
                let full = if x < -0.014 {
                    -0.428_899_1 * (-x * 14.98325 + 1.0).log10() + 0.07623209
                } else if x <= 0.014 {
                    2.3069815 * x + 0.07305936
                } else {
                    0.428_899_1 * (x * 14.98325 + 1.0).log10() + 0.06988663
                };
                (64.0 + full * 876.0) / 1023.0
            }
            LutDomain::NikonNLog => {
                const A: f32 = 650.0 / 1023.0;
                const B: f32 = 0.0075;
                const C: f32 = 150.0 / 1023.0;
                const D: f32 = 619.0 / 1023.0;
                if l < 0.328 {
                    let v = l + B;
                    A * v.signum() * v.abs().powf(1.0 / 3.0)
                } else {
                    C * l.ln() + D
                }
            }
            LutDomain::FujiFLog2 => {
                if l < 0.000889 {
                    8.799461 * l + 0.092864
                } else {
                    0.245281 * (5.555556 * l + 0.064829).log10() + 0.384316
                }
            }
            LutDomain::DjiDLogM => {
                if l <= 0.0078 {
                    6.025 * l + 0.0929
                } else {
                    (l * 0.9892 + 0.0108).log10() * 0.256663 + 0.584555
                }
            }
        }
    }

    /// Scalar log/display decode: normalised code value -> scene-linear (in domain's gamut).
    pub fn decode_curve_f64(v: f64, domain: LutDomain) -> f64 {
        match domain {
            LutDomain::DisplaySrgb => {
                let x = v.max(0.0);
                if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
            }
            LutDomain::AppleLog => {
                const R0: f64 = -0.05641088;
                const RT: f64 = 0.01;
                const SIGMA: f64 = 47.28711236;
                const BETA: f64 = 0.00964052;
                const GAMMA: f64 = 0.08550479;
                const DELTA: f64 = 0.69336945;
                let pt = SIGMA * (RT - R0) * (RT - R0);
                if v >= pt {
                    ((v - DELTA) / GAMMA).exp2() - BETA
                } else if v >= 0.0 {
                    (v / SIGMA).sqrt() + R0
                } else {
                    R0
                }
            }
            LutDomain::SonySLog3 => {
                let code = v * 1023.0;
                if code >= 171.2102946929 {
                    10.0_f64.powf((code - 420.0) / 261.5) * 0.19 - 0.01
                } else {
                    (code - 95.0) * 0.01125 / (171.2102946929 - 95.0)
                }
            }
            LutDomain::SonySLog2 => {
                let full = (v * 1023.0 - 64.0) / 876.0;
                let zero_code = 0.432699 * 0.037584_f64.log10() + 0.646596;
                let linear = if full >= zero_code {
                    10.0_f64.powf((full - 0.646596) / 0.432699) - 0.037584
                } else {
                    (full - 0.030001222851889303) / 5.0
                };
                linear * 0.9 * (219.0 / 155.0)
            }
            LutDomain::PanasonicVLog => {
                if v < 0.181 {
                    (v - 0.125) / 5.6
                } else {
                    10.0_f64.powf((v - 0.598206) / 0.241514) - 0.00873
                }
            }
            LutDomain::CanonCLog3 => {
                let full = (v * 1023.0 - 64.0) / 876.0;
                let lin = if full < 0.04076162 {
                    -(10.0_f64.powf((0.07623209 - full) / 0.42889912) - 1.0) / 14.98325
                } else if full <= 0.105357102 {
                    (full - 0.073059361) / 2.3069815
                } else {
                    (10.0_f64.powf((full - 0.069886632) / 0.42889912) - 1.0) / 14.98325
                };
                lin * 0.9
            }
            LutDomain::NikonNLog => {
                const A: f64 = 650.0 / 1023.0;
                const B: f64 = 0.0075;
                const C: f64 = 150.0 / 1023.0;
                const D: f64 = 619.0 / 1023.0;
                if v < 452.0 / 1023.0 {
                    let r = v / A;
                    r * r * r - B
                } else {
                    ((v - D) / C).exp()
                }
            }
            LutDomain::FujiFLog2 => {
                if v < 0.100686685370811 {
                    (v - 0.092864) / 8.799461
                } else {
                    10.0_f64.powf((v - 0.384316) / 0.245281) / 5.555556 - 0.064829 / 5.555556
                }
            }
            LutDomain::DjiDLogM => {
                let bp = 6.025 * 0.0078 + 0.0929;
                if v <= bp {
                    (v - 0.0929) / 6.025
                } else {
                    (10.0_f64.powf((v - 0.584555) / 0.256663) - 0.0108) / 0.9892
                }
            }
        }
    }

    /// Encodes scene-linear Rec.709/sRGB -> `domain` LUT input coordinates.
    #[inline]
    pub fn encode_from_linear(linear: [f32; 3], domain: LutDomain) -> [f32; 3] {
        let m = Self::rec709_to_domain_gamut_f32(domain);
        let g = [
            m[0][0] * linear[0] + m[0][1] * linear[1] + m[0][2] * linear[2],
            m[1][0] * linear[0] + m[1][1] * linear[1] + m[1][2] * linear[2],
            m[2][0] * linear[0] + m[2][1] * linear[1] + m[2][2] * linear[2],
        ];
        [
            Self::encode_curve_f32(g[0], domain),
            Self::encode_curve_f32(g[1], domain),
            Self::encode_curve_f32(g[2], domain),
        ]
    }

    /// Decodes `domain` input coordinates -> scene-linear Rec.709/sRGB.
    pub fn decode_to_linear(code: [f64; 3], domain: LutDomain) -> [f32; 3] {
        let g = [
            Self::decode_curve_f64(code[0], domain),
            Self::decode_curve_f64(code[1], domain),
            Self::decode_curve_f64(code[2], domain),
        ];
        let m = Self::domain_gamut_to_rec709_f64(domain);
        let lin = mat3_mul_vec(m, g);
        [lin[0] as f32, lin[1] as f32, lin[2] as f32]
    }

    /// Decodes a LUT's display-referred output (sRGB for `DisplaySrgb`, BT.709 for LOG domains)
    /// back into scene-linear Rec.709/sRGB.
    #[inline]
    pub fn decode_lut_output(rgb: [f32; 3], domain: LutDomain) -> [f32; 3] {
        match domain {
            LutDomain::DisplaySrgb => [srgb_to_lin_f32(rgb[0]), srgb_to_lin_f32(rgb[1]), srgb_to_lin_f32(rgb[2])],
            _ => [bt709_to_lin_f32(rgb[0]), bt709_to_lin_f32(rgb[1]), bt709_to_lin_f32(rgb[2])],
        }
    }

    /// Encodes scene-linear Rec.709/sRGB -> display-referred `.cube` output signal.
    #[inline]
    pub fn encode_lut_output(rgb: [f32; 3], domain: LutDomain) -> [f32; 3] {
        match domain {
            LutDomain::DisplaySrgb => [lin_to_srgb_f32(rgb[0]), lin_to_srgb_f32(rgb[1]), lin_to_srgb_f32(rgb[2])],
            _ => [lin_to_bt709_f32(rgb[0]), lin_to_bt709_f32(rgb[1]), lin_to_bt709_f32(rgb[2])],
        }
    }

    /// Evaluates one LUT slot on a linear Rec.709 pixel:
    /// `linear -> domain -> tetrahedral 3D LUT -> linear -> blend(intensity)`.
    #[inline]
    pub fn apply_lut(linear: [f32; 3], lut: &CubeLut, domain: LutDomain, intensity: f32) -> [f32; 3] {
        let t = intensity.clamp(0.0, 1.0);
        if t <= 1e-6 {
            return linear;
        }
        let encoded = Self::encode_from_linear(linear, domain);
        let sampled = lut.sample_tetrahedral(encoded);
        let graded = Self::decode_lut_output(sampled, domain);
        [
            linear[0] + (graded[0] - linear[0]) * t,
            linear[1] + (graded[1] - linear[1]) * t,
            linear[2] + (graded[2] - linear[2]) * t,
        ]
    }
}

#[inline]
fn srgb_to_lin_f32(v: f32) -> f32 {
    let x = v.max(0.0);
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

#[inline]
fn lin_to_srgb_f32(v: f32) -> f32 {
    let x = v.max(0.0);
    if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 }
}

#[inline]
fn bt709_to_lin_f32(v: f32) -> f32 {
    let x = v.max(0.0);
    if x < 0.081 { x / 4.5 } else { ((x + 0.099) / 1.099).powf(1.0 / 0.45) }
}

#[inline]
fn lin_to_bt709_f32(v: f32) -> f32 {
    let x = v.max(0.0);
    if x < 0.018 { 4.5 * x } else { 1.099 * x.powf(0.45) - 0.099 }
}

// ---- LUT Resolution & Bundled spektrafilm Registry --------------------------------

/// Resolves a `.cube` 3D LUT by its lowercase SHA-256 hex digest.
pub trait LutResolver: Send + Sync {
    fn resolve(&self, digest: &str) -> Option<Arc<CubeLut>>;
}

/// Simple in-memory LUT resolver keyed by SHA-256 digest.
#[derive(Default)]
pub struct MemoryLutResolver {
    map: HashMap<String, Arc<CubeLut>>,
}

impl MemoryLutResolver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, lut: Arc<CubeLut>) {
        self.map.insert(lut.digest.clone(), lut);
    }

    pub fn insert_with_digest(&mut self, digest: impl Into<String>, lut: Arc<CubeLut>) {
        self.map.insert(digest.into(), lut);
    }
}

impl LutResolver for MemoryLutResolver {
    fn resolve(&self, digest: &str) -> Option<Arc<CubeLut>> {
        self.map.get(digest).cloned()
    }
}

/// Attribution block in `App/Mirume/Resources/FilmLuts/manifest.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilmLutAttribution {
    pub citation: String,
    pub license: String,
    pub source: String,
    pub terms: String,
    pub url: String,
}

/// Metadata entry for one bundled `spektrafilm` film emulation `.cube` LUT.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilmLutMeta {
    pub digest: String,
    pub film: String,
    pub name: String,
    pub resolution: usize,
    pub scanned: bool,
    pub input_space: String,
    pub output_space: String,
    #[serde(default)]
    pub spektrafilm_version: String,
}

#[derive(Clone, Debug, Deserialize)]
struct FilmLutManifest {
    attribution: FilmLutAttribution,
    luts: Vec<FilmLutMeta>,
}

/// Registry of the 20 bundled `spektrafilm` Film Emulation `.cube` LUTs.
pub struct FilmLutRegistry {
    dir: PathBuf,
    attribution: FilmLutAttribution,
    entries: Vec<FilmLutMeta>,
    by_digest: HashMap<String, usize>,
    cache: Mutex<HashMap<String, Arc<CubeLut>>>,
}

impl FilmLutRegistry {
    /// Loads `manifest.json` from `dir`, caching `.cube` files on first access.
    pub fn load_from_dir(dir: &Path) -> Result<Self, LutError> {
        let manifest_path = dir.join("manifest.json");
        let raw = std::fs::read_to_string(&manifest_path).map_err(|e| LutError::Io(e.to_string()))?;
        let manifest: FilmLutManifest =
            serde_json::from_str(&raw).map_err(|e| LutError::Io(format!("manifest parse: {e}")))?;
        let mut by_digest = HashMap::with_capacity(manifest.luts.len());
        for (i, meta) in manifest.luts.iter().enumerate() {
            by_digest.insert(meta.digest.clone(), i);
        }
        Ok(Self {
            dir: dir.to_path_buf(),
            attribution: manifest.attribution,
            entries: manifest.luts,
            by_digest,
            cache: Mutex::new(HashMap::new()),
        })
    }

    /// Discovers bundled `FilmLuts` from:
    /// 1. `MIRUME_RESOURCES_DIR/FilmLuts` (Flatpak / custom override)
    /// 2. `<exe_dir>/resources/FilmLuts` & `<exe_dir>/Resources/FilmLuts` (Windows / Linux tar.gz)
    /// 3. `<exe_dir>/../Resources/FilmLuts` (macOS `.app` bundle)
    /// 4. `<exe_dir>/../share/mirume/FilmLuts` (Linux AppImage / FHS)
    /// 5. Repository fallback `CARGO_MANIFEST_DIR/../../App/Mirume/Resources/FilmLuts`.
    pub fn load_bundled() -> Result<Self, LutError> {
        let mut candidates = Vec::new();
        if let Ok(res_dir) = std::env::var("MIRUME_RESOURCES_DIR")
            && !res_dir.is_empty()
        {
            candidates.push(PathBuf::from(res_dir).join("FilmLuts"));
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(exe_dir) = exe.parent()
        {
            candidates.push(exe_dir.join("resources").join("FilmLuts"));
            candidates.push(exe_dir.join("Resources").join("FilmLuts"));
            if let Some(parent) = exe_dir.parent() {
                candidates.push(parent.join("Resources").join("FilmLuts"));
                candidates.push(parent.join("share").join("mirume").join("FilmLuts"));
            }
        }
        candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../App/Mirume/Resources/FilmLuts"));

        for dir in candidates {
            if dir.join("manifest.json").is_file() {
                return Self::load_from_dir(&dir);
            }
        }
        Err(LutError::Io("bundled FilmLuts directory not found".to_owned()))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn attribution(&self) -> &FilmLutAttribution {
        &self.attribution
    }

    pub fn entries(&self) -> &[FilmLutMeta] {
        &self.entries
    }

    pub fn meta_by_digest(&self, digest: &str) -> Option<&FilmLutMeta> {
        self.by_digest.get(digest).map(|&i| &self.entries[i])
    }

    pub fn meta_by_name(&self, name: &str) -> Option<&FilmLutMeta> {
        self.entries.iter().find(|e| e.name.eq_ignore_ascii_case(name) || e.film.eq_ignore_ascii_case(name))
    }

    pub fn load_cube(&self, digest: &str) -> Option<Arc<CubeLut>> {
        let meta = self.meta_by_digest(digest)?;
        if let Ok(guard) = self.cache.lock()
            && let Some(hit) = guard.get(digest)
        {
            return Some(Arc::clone(hit));
        }
        let path = self.dir.join(format!("{digest}.cube"));
        let mut cube = CubeLut::load_file(&path).ok()?;
        if cube.title.is_empty() || cube.title == digest {
            cube.title = meta.name.clone();
        }
        let arc = Arc::new(cube);
        if let Ok(mut guard) = self.cache.lock() {
            guard.insert(digest.to_owned(), Arc::clone(&arc));
        }
        Some(arc)
    }
}

impl LutResolver for FilmLutRegistry {
    fn resolve(&self, digest: &str) -> Option<Arc<CubeLut>> {
        self.load_cube(digest)
    }
}

/// Lazily loaded global registry of the 20 bundled `spektrafilm` film emulations.
pub fn bundled_film_luts() -> Option<&'static FilmLutRegistry> {
    static REGISTRY: OnceLock<Option<FilmLutRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| FilmLutRegistry::load_bundled().ok()).as_ref()
}

// ---- 4-Slot Tetrahedral LUT Stack ------------------------------------------------

/// Maximum GPU 3D LUT slots evaluated in `pointwise.wgsl` (4 user `.cube` slots + 1 `LookMatch` slot).
pub const MAX_GPU_LUT_SLOTS: usize = LutEntry::MAX_STACK + 1;

/// One active slot in a resolved [`LutStack`].
#[derive(Clone, Debug)]
pub struct ResolvedLutSlot {
    pub lut: Arc<CubeLut>,
    pub domain: LutDomain,
    /// `0..=1`
    pub intensity: f32,
}

/// Resolved 4-slot chained 3D LUT stack evaluated identically on CPU and GPU.
#[derive(Clone, Debug, Default)]
pub struct LutStack {
    pub slots: Vec<ResolvedLutSlot>,
}

/// GPU metadata for one LUT slot in `pointwise.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct GpuLutSlot {
    /// `[data_offset_texels, dimension, domain_id, intensity]`
    pub meta: [f32; 4],
    /// `[domain_min.r, domain_min.g, domain_min.b, 0]`
    pub dmin: [f32; 4],
    /// `[domain_max.r, domain_max.g, domain_max.b, 0]`
    pub dmax: [f32; 4],
    /// Row 0 of `rec709 -> domain_gamut`
    pub mat0: [f32; 4],
    /// Row 1 of `rec709 -> domain_gamut`
    pub mat1: [f32; 4],
    /// Row 2 of `rec709 -> domain_gamut`
    pub mat2: [f32; 4],
}

impl LutStack {
    /// Resolves up to [`LutEntry::MAX_STACK`] = 4 enabled entries, skipping disabled,
    /// zero-intensity, or missing entries. Falls back to [`bundled_film_luts`] when
    /// `resolver` does not contain a digest.
    pub fn resolve(entries: &[LutEntry], resolver: Option<&dyn LutResolver>) -> Self {
        let mut slots = Vec::with_capacity(LutEntry::MAX_STACK);
        for entry in entries.iter().take(LutEntry::MAX_STACK) {
            if !entry.is_enabled || entry.intensity <= 0.0 || entry.digest.is_empty() {
                continue;
            }
            let lut = resolver
                .and_then(|r| r.resolve(&entry.digest))
                .or_else(|| bundled_film_luts().and_then(|reg| reg.resolve(&entry.digest)));
            if let Some(lut) = lut {
                slots.push(ResolvedLutSlot {
                    lut,
                    domain: entry.input_domain,
                    intensity: (entry.intensity / 100.0).clamp(0.0, 1.0) as f32,
                });
            }
        }
        Self { slots }
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Stable cache key for GPU buffer upload.
    pub fn cache_key(&self) -> Vec<(String, u32, u32)> {
        self.slots
            .iter()
            .map(|s| (s.lut.digest.clone(), LutAdapter::domain_id(s.domain), s.intensity.to_bits()))
            .collect()
    }

    /// Evaluates all chained slots on one scene-linear Rec.709 pixel.
    #[inline]
    pub fn apply_pixel(&self, mut rgb: [f32; 3]) -> [f32; 3] {
        for slot in &self.slots {
            rgb = LutAdapter::apply_lut(rgb, &slot.lut, slot.domain, slot.intensity);
        }
        rgb
    }

    /// Appends a pre-baked `33³` `LookMatch` residual [`CubeLut`] in display-sRGB domain.
    pub fn push_look_match(&mut self, lut: Arc<CubeLut>) {
        if self.slots.len() < MAX_GPU_LUT_SLOTS {
            self.slots.push(ResolvedLutSlot {
                lut,
                domain: LutDomain::DisplaySrgb,
                intensity: 1.0,
            });
        }
    }

    /// Packs up to [`MAX_GPU_LUT_SLOTS`] = 5 slots into fixed `[GpuLutSlot; 5]` metadata + concatenated `[f32; 4]` LUT storage buffer.
    pub fn pack_gpu(&self) -> ([GpuLutSlot; MAX_GPU_LUT_SLOTS], Vec<[f32; 4]>) {
        let mut meta = [GpuLutSlot::default(); MAX_GPU_LUT_SLOTS];
        let mut data = Vec::new();
        for (i, slot) in self.slots.iter().take(MAX_GPU_LUT_SLOTS).enumerate() {
            let offset = data.len() as f32;
            let m = LutAdapter::rec709_to_domain_gamut_f32(slot.domain);
            meta[i] = GpuLutSlot {
                meta: [offset, slot.lut.dimension as f32, LutAdapter::domain_id(slot.domain) as f32, slot.intensity],
                dmin: [slot.lut.domain_min[0], slot.lut.domain_min[1], slot.lut.domain_min[2], 0.0],
                dmax: [slot.lut.domain_max[0], slot.lut.domain_max[1], slot.lut.domain_max[2], 0.0],
                mat0: [m[0][0], m[0][1], m[0][2], 0.0],
                mat1: [m[1][0], m[1][1], m[1][2], 0.0],
                mat2: [m[2][0], m[2][1], m[2][2], 0.0],
            };
            data.extend_from_slice(&slot.lut.data);
        }
        if data.is_empty() {
            // Storage buffer must be non-empty for wgpu bindings.
            data.push([0.0, 0.0, 0.0, 1.0]);
        }
        (meta, data)
    }
}

// ---- ExportLUT (.cube Baker & Writer) --------------------------------------------

/// Options for baking & exporting an [`EditRecipe`] as a `.cube` 3D LUT.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportLutOptions {
    /// Cube dimension (`2..=65`, default `33`; Lumix realtime mode requires `<= 33`).
    pub size: usize,
    pub title: Option<String>,
    /// Emits `#LUMIXPHOTOSTYLE` as line 1 for Panasonic Lumix Real Time LUT cameras.
    pub lumix_realtime_lut: bool,
    pub domain: LutDomain,
    pub comments: Vec<String>,
}

impl Default for ExportLutOptions {
    fn default() -> Self {
        Self {
            size: 33,
            title: None,
            lumix_realtime_lut: false,
            domain: LutDomain::DisplaySrgb,
            comments: Vec::new(),
        }
    }
}

impl ExportLutOptions {
    /// Returns a copy of `self` carrying the `spektrafilm` CC BY-SA 4.0 attribution
    /// & license header comments whenever any active LUT in `recipe` references a
    /// bundled (or comment-tagged) `spektrafilm` LUT.
    pub fn with_spektrafilm_attribution(&self, recipe: &EditRecipe, resolver: Option<&dyn LutResolver>) -> Self {
        let attr = spektrafilm_attribution_comments(recipe, resolver);
        if attr.is_empty() {
            return self.clone();
        }
        let mut out = self.clone();
        let mut merged = Vec::with_capacity(attr.len() + self.comments.len());
        for line in attr {
            if !merged.contains(&line) {
                merged.push(line);
            }
        }
        for line in &self.comments {
            if !merged.contains(line) {
                merged.push(line.clone());
            }
        }
        out.comments = merged;
        out
    }
}

/// Returns clean `.cube` attribution comment lines (without leading `#`) carrying the
/// `spektrafilm` CC BY-SA 4.0 attribution & license notice whenever any active
/// [`LutEntry`] in `recipe` references a bundled `spektrafilm` LUT digest/film or
/// resolves to a `.cube` carrying `spektrafilm` provenance comments.
pub fn spektrafilm_attribution_comments(recipe: &EditRecipe, resolver: Option<&dyn LutResolver>) -> Vec<String> {
    let Some(entries) = recipe.luts.as_deref() else {
        return Vec::new();
    };
    let registry = bundled_film_luts();
    let mut matched_films: Vec<String> = Vec::new();
    let mut version: Option<String> = None;
    let mut any_spektrafilm = false;

    for entry in entries.iter().take(LutEntry::MAX_STACK) {
        if !entry.is_enabled || entry.intensity <= 0.0 || entry.digest.is_empty() {
            continue;
        }
        if let Some(reg) = registry
            && let Some(meta) = reg.meta_by_digest(&entry.digest)
        {
            any_spektrafilm = true;
            if version.is_none() && !meta.spektrafilm_version.is_empty() {
                version = Some(meta.spektrafilm_version.clone());
            }
            if !matched_films.contains(&meta.name) {
                matched_films.push(meta.name.clone());
            }
            continue;
        }
        // Also detect spektrafilm provenance when a custom resolver returns a spektrafilm cube
        // or the entry's digest/name explicitly references spektrafilm.
        let resolved_has_tag = resolver
            .and_then(|r| r.resolve(&entry.digest))
            .is_some_and(|cube| {
                cube.comments
                    .iter()
                    .any(|c| c.to_ascii_lowercase().contains("spektrafilm"))
            });
        let entry_has_tag = entry.digest.to_ascii_lowercase().contains("spektrafilm")
            || entry.name.to_ascii_lowercase().contains("spektrafilm");
        if resolved_has_tag || entry_has_tag {
            any_spektrafilm = true;
            let label = if entry.name.is_empty() { &entry.digest } else { &entry.name };
            if !matched_films.iter().any(|f| f == label) {
                matched_films.push(label.to_owned());
            }
        }
    }

    if !any_spektrafilm {
        return Vec::new();
    }

    let url = registry
        .map(|r| r.attribution().url.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("https://github.com/andreavolpato/spektrafilm");
    let ver_suffix = version.as_deref().map_or_else(String::new, |v| format!(" {v}"));
    let films_suffix = if matched_films.is_empty() {
        String::new()
    } else {
        format!(" ({})", matched_films.join(", "))
    };

    vec![
        format!("Derived from spektrafilm{ver_suffix} by Andrea Volpato{films_suffix}"),
        url.to_owned(),
        "Licensed under CC BY-SA 4.0 (https://creativecommons.org/licenses/by-sa/4.0/) - see SPEKTRAFILM_LICENSE.txt"
            .to_owned(),
    ]
}

/// Strips non-pointwise / spatial / geometry / decoder stages from `recipe`,
/// returning `(reduced_recipe, excluded_tool_names)` matching Swift `ExportLUT.bakeableRecipe`.
pub fn bakeable_recipe(whole: &EditRecipe) -> (EditRecipe, Vec<String>) {
    let mut r = whole.normalized();
    let mut excluded = Vec::new();

    macro_rules! drop_opt {
        ($field:ident, $name:literal) => {
            if r.$field.is_some() {
                excluded.push($name.to_owned());
                r.$field = None;
            }
        };
    }

    drop_opt!(noise_reduction, "noiseReduction");
    drop_opt!(lens, "lens");
    drop_opt!(base, "base");
    drop_opt!(white_balance, "whiteBalance");
    drop_opt!(high_dynamic_range, "highDynamicRange");
    drop_opt!(dehaze, "dehaze");
    drop_opt!(clarity, "clarity");
    drop_opt!(moire, "moire");
    drop_opt!(smoothing, "smoothing");
    if let Some(m) = r.monochrome.as_mut()
        && m.has_structure()
    {
        excluded.push("monochrome".to_owned());
        m.reset_structure();
        if m.is_identity() {
            r.monochrome = None;
        }
    }
    drop_opt!(adaptive_tone, "adaptiveTone");
    drop_opt!(protection, "protection");
    drop_opt!(layers, "layers");
    drop_opt!(mask_layers, "layers");
    drop_opt!(sharpening, "sharpening");
    drop_opt!(purple_fringe, "purpleFringe");
    drop_opt!(geometry, "geometry");
    drop_opt!(keystone, "keystone");
    drop_opt!(vignette, "vignette");
    r.vignette_geometry = None;
    drop_opt!(burn_edges, "burnEdges");
    drop_opt!(grain, "grain");
    r.grain_style = None;

    (r, excluded)
}

/// Bakes a `.cube` 3D LUT by evaluating `eval_linear_rgb` at every lattice point of `options.size³`.
pub fn bake_lut_with_eval(
    options: &ExportLutOptions,
    mut eval_linear_rgb: impl FnMut([f32; 3]) -> [f32; 3],
) -> Result<CubeLut, LutError> {
    if !(2..=65).contains(&options.size) {
        return Err(LutError::UnsupportedSize(options.size));
    }
    if options.lumix_realtime_lut && options.size > 33 {
        return Err(LutError::LumixSizeExceeded(options.size));
    }
    let dim = options.size;
    let step = 1.0 / (dim - 1) as f64;
    let mut data = Vec::with_capacity(dim * dim * dim);

    for b in 0..dim {
        for g in 0..dim {
            for r in 0..dim {
                let code = [r as f64 * step, g as f64 * step, b as f64 * step];
                let lin_in = LutAdapter::decode_to_linear(code, options.domain);
                let lin_out = eval_linear_rgb(lin_in);
                let disp = LutAdapter::encode_lut_output(lin_out, options.domain);
                data.push([disp[0], disp[1], disp[2], 1.0]);
            }
        }
    }

    let mut cube = CubeLut {
        dimension: dim,
        data,
        domain_min: [0.0, 0.0, 0.0],
        domain_max: [1.0, 1.0, 1.0],
        digest: String::new(),
        title: options.title.clone().unwrap_or_default(),
        comments: options.comments.clone(),
    };
    let text = format_cube(&cube, options);
    cube.digest = hex_lower(&Sha256::digest(text.as_bytes()));
    Ok(cube)
}

/// Formats a [`CubeLut`] into canonical Iridas `.cube` text (including `#LUMIXPHOTOSTYLE` when requested).
pub fn format_cube(cube: &CubeLut, options: &ExportLutOptions) -> String {
    let mut lines: Vec<String> = Vec::with_capacity(cube.data.len() + 16);
    if options.lumix_realtime_lut {
        lines.push("#LUMIXPHOTOSTYLE".to_owned());
    }
    if let Some(title) = &options.title {
        let safe = title.trim().replace('"', "'").replace(['\n', '\r'], " ");
        if !safe.is_empty() {
            lines.push(format!("TITLE \"{safe}\""));
        }
    }
    lines.push(format!("# Input domain: {}", LutAdapter::domain_raw_name(options.domain)));
    let mut emitted_comments: Vec<String> = Vec::new();
    let mut push_comment = |raw: &str| {
        let flat = raw.replace("\r\n", " ").replace(['\n', '\r'], " ");
        let trimmed = flat.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("LUMIXPHOTOSTYLE")
            || trimmed.starts_with("Input domain:")
        {
            return;
        }
        if !emitted_comments.iter().any(|existing| existing == trimmed) {
            emitted_comments.push(trimmed.to_owned());
            lines.push(format!("# {trimmed}"));
        }
    };
    for c in &cube.comments {
        push_comment(c);
    }
    for c in &options.comments {
        push_comment(c);
    }
    lines.push(format!("LUT_3D_SIZE {}", cube.dimension));
    if !cube.has_unit_domain() {
        lines.push(format!(
            "DOMAIN_MIN {} {} {}",
            fmt_f32(cube.domain_min[0]),
            fmt_f32(cube.domain_min[1]),
            fmt_f32(cube.domain_min[2]),
        ));
        lines.push(format!(
            "DOMAIN_MAX {} {} {}",
            fmt_f32(cube.domain_max[0]),
            fmt_f32(cube.domain_max[1]),
            fmt_f32(cube.domain_max[2]),
        ));
    }
    for entry in &cube.data {
        lines.push(format!("{} {} {}", fmt_f32(entry[0]), fmt_f32(entry[1]), fmt_f32(entry[2])));
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

#[inline]
fn fmt_f32(v: f32) -> String {
    // 9 significant digits round-trips f32 exactly.
    let v = if v.is_finite() { v } else { 0.0 };
    if v == 0.0 {
        return "0".to_owned();
    }
    format!("{v:.7}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

/// Writes formatted `.cube` bytes through [`WriteGate::create_new`], enforcing source protection.
pub fn write_cube_file(
    path: &Path,
    cube: &CubeLut,
    options: &ExportLutOptions,
    gate: &WriteGate,
) -> Result<usize, LutExportError> {
    let checked = gate.check(path)?;
    let bytes = format_cube(cube, options).into_bytes();
    let mut file = gate.create_new(&checked)?;
    file.write_all(&bytes).map_err(WriteError::Io)?;
    file.sync_all().map_err(WriteError::Io)?;
    Ok(bytes.len())
}

/// Bakes `recipe`'s pointwise colour stages (exposure, levels, curves, colour editor,
/// skin tone, colour balance, black & white, 4-slot LUT stack, and darkroom toning)
/// into a `.cube` [`CubeLut`] over an `N³` lattice (`options.size`, default `33`).
/// Returns `(cube, excluded_tool_names)`.
pub fn bake_export_lut(
    recipe: &EditRecipe,
    options: &ExportLutOptions,
    resolver: Option<&dyn LutResolver>,
) -> Result<(CubeLut, Vec<String>), LutError> {
    let (reduced, excluded) = bakeable_recipe(recipe);
    let effective_options = options.with_spektrafilm_attribution(&reduced, resolver);
    let plan = crate::pointwise::Stage3Plan::from_recipe(&reduced, resolver, true, true, false);
    let cube =
        bake_lut_with_eval(&effective_options, |rgb| crate::pointwise::eval_recipe_pointwise_rgb(rgb, &reduced, &plan))?;
    Ok((cube, excluded))
}

/// Bakes `recipe` into a `.cube` 3D LUT and writes it through [`WriteGate`].
/// Returns `(bytes_written, excluded_tool_names)`.
pub fn write_export_lut(
    path: &Path,
    recipe: &EditRecipe,
    options: &ExportLutOptions,
    resolver: Option<&dyn LutResolver>,
    gate: &WriteGate,
) -> Result<(usize, Vec<String>), LutExportError> {
    let _checked = gate.check(path)?;
    let (cube, excluded) = bake_export_lut(recipe, options, resolver)?;
    let bytes = write_cube_file(path, &cube, options, gate)?;
    Ok((bytes, excluded))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spektrafilm_export_emits_cc_by_sa_attribution_and_preserves_lumix_line_one() {
        let reg = bundled_film_luts().expect("bundled spektrafilm registry");
        let film = &reg.entries()[0];

        let recipe = EditRecipe {
            luts: Some(vec![LutEntry {
                digest: film.digest.clone(),
                name: film.name.clone(),
                input_domain: LutDomain::DisplaySrgb,
                intensity: 85.0,
                is_enabled: true,
            }]),
            ..Default::default()
        };

        let opts = ExportLutOptions {
            size: 17,
            title: Some("Portra Derivative".into()),
            lumix_realtime_lut: true,
            domain: LutDomain::DisplaySrgb,
            comments: vec!["Exported for Lumix S9".into()],
        };

        let (baked, _excluded) = bake_export_lut(&recipe, &opts, None).expect("bake_export_lut");
        let text = format_cube(&baked, &opts);

        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "#LUMIXPHOTOSTYLE", "line 1 must remain #LUMIXPHOTOSTYLE");
        assert_eq!(lines[1], "TITLE \"Portra Derivative\"");
        assert_eq!(lines[2], "# Input domain: displaySRGB");
        assert!(
            text.contains("# Derived from spektrafilm") && text.contains(&film.name),
            "expected spektrafilm attribution line:\n{text}"
        );
        assert!(
            text.contains("CC BY-SA 4.0") && text.contains("SPEKTRAFILM_LICENSE.txt"),
            "expected CC BY-SA 4.0 license notice:\n{text}"
        );
        assert!(text.contains("# Exported for Lumix S9"));

        // Must parse back cleanly as a valid 3D .cube LUT with matching dimension and entry count.
        let parsed = CubeLut::parse_bytes(text.as_bytes(), "fallback").expect("valid .cube parse");
        assert_eq!(parsed.dimension, 17);
        assert_eq!(parsed.title, "Portra Derivative");
        assert_eq!(parsed.data.len(), 17 * 17 * 17);
        assert!(parsed.comments.iter().any(|c| c == "LUMIXPHOTOSTYLE"));
        assert!(parsed.comments.iter().any(|c| c.contains("CC BY-SA 4.0")));

        // Disabled spektrafilm LUT must NOT emit attribution.
        let mut disabled_recipe = recipe.clone();
        disabled_recipe.luts.as_mut().unwrap()[0].is_enabled = false;
        assert!(spektrafilm_attribution_comments(&disabled_recipe, None).is_empty());
        let (no_attr_cube, _) = bake_export_lut(&disabled_recipe, &opts, None).expect("bake disabled");
        let no_attr_text = format_cube(&no_attr_cube, &opts);
        assert!(!no_attr_text.contains("CC BY-SA 4.0"));
    }
}
