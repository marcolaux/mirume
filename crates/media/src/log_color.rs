//! Display-only LOG colour math (invariant 2: never transcodes or modifies
//! source files; produces GPU 3D LUTs evaluated between decode and display).
//!
//! Every curve constant and primary chromaticity is transcribed verbatim from
//! the vendor's published specification (matching `Sources/MirumeMedia/Log/`).

/// A CIE 1931 xy chromaticity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Chromaticity {
    pub x: f64,
    pub y: f64,
}

impl Chromaticity {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    /// CIE D65 white point shared by every gamut in this module so white -> white
    /// conversions are exact without unintended chromatic adaptation.
    pub const D65: Self = Self::new(0.3127, 0.3290);

    pub fn xyz(self) -> [f64; 3] {
        [self.x / self.y, 1.0, (1.0 - self.x - self.y) / self.y]
    }
}

/// A 3×3 matrix stored in row-major order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mat3(pub [[f64; 3]; 3]);

impl Mat3 {
    pub fn mul_vec(self, v: [f64; 3]) -> [f64; 3] {
        let m = self.0;
        [
            m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
            m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
            m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
        ]
    }

    pub fn mul_mat(self, rhs: Self) -> Self {
        let a = self.0;
        let b = rhs.0;
        let mut out = [[0.0; 3]; 3];
        for r in 0..3 {
            for c in 0..3 {
                out[r][c] = a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c];
            }
        }
        Self(out)
    }

    pub fn inverse(self) -> Self {
        let m = self.0;
        let c00 = m[1][1] * m[2][2] - m[1][2] * m[2][1];
        let c01 = -(m[1][0] * m[2][2] - m[1][2] * m[2][0]);
        let c02 = m[1][0] * m[2][1] - m[1][1] * m[2][0];
        let c10 = -(m[0][1] * m[2][2] - m[0][2] * m[2][1]);
        let c11 = m[0][0] * m[2][2] - m[0][2] * m[2][0];
        let c12 = -(m[0][0] * m[2][1] - m[0][1] * m[2][0]);
        let c20 = m[0][1] * m[1][2] - m[0][2] * m[1][1];
        let c21 = -(m[0][0] * m[1][2] - m[0][2] * m[1][0]);
        let c22 = m[0][0] * m[1][1] - m[0][1] * m[1][0];
        let det = m[0][0] * c00 + m[0][1] * c01 + m[0][2] * c02;
        let inv = 1.0 / det;
        Self([
            [c00 * inv, c10 * inv, c20 * inv],
            [c01 * inv, c11 * inv, c21 * inv],
            [c02 * inv, c12 * inv, c22 * inv],
        ])
    }

    pub fn to_f32(self) -> [[f32; 3]; 3] {
        let m = self.0;
        [
            [m[0][0] as f32, m[0][1] as f32, m[0][2] as f32],
            [m[1][0] as f32, m[1][1] as f32, m[1][2] as f32],
            [m[2][0] as f32, m[2][1] as f32, m[2][2] as f32],
        ]
    }
}

/// Source or destination RGB primaries.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorGamut {
    pub red: Chromaticity,
    pub green: Chromaticity,
    pub blue: Chromaticity,
    pub white: Chromaticity,
}

impl ColorGamut {
    pub const fn new(red: Chromaticity, green: Chromaticity, blue: Chromaticity) -> Self {
        Self { red, green, blue, white: Chromaticity::D65 }
    }

    pub const REC709: Self = Self::new(Chromaticity::new(0.640, 0.330), Chromaticity::new(0.300, 0.600), Chromaticity::new(0.150, 0.060));
    pub const REC2020: Self = Self::new(Chromaticity::new(0.708, 0.292), Chromaticity::new(0.170, 0.797), Chromaticity::new(0.131, 0.046));
    pub const S_GAMUT3: Self = Self::new(Chromaticity::new(0.730, 0.280), Chromaticity::new(0.140, 0.855), Chromaticity::new(0.100, -0.050));
    pub const S_GAMUT3_CINE: Self = Self::new(Chromaticity::new(0.766, 0.275), Chromaticity::new(0.225, 0.800), Chromaticity::new(0.089, -0.087));
    pub const V_GAMUT: Self = Self::new(Chromaticity::new(0.730, 0.280), Chromaticity::new(0.165, 0.840), Chromaticity::new(0.100, -0.030));
    pub const CINEMA_GAMUT: Self = Self::new(Chromaticity::new(0.740, 0.270), Chromaticity::new(0.170, 1.140), Chromaticity::new(0.080, -0.100));
    pub const D_GAMUT: Self = Self::new(Chromaticity::new(0.710, 0.310), Chromaticity::new(0.210, 0.880), Chromaticity::new(0.090, -0.080));

    /// Normalised primary matrix: linear RGB in this gamut -> CIE XYZ.
    pub fn to_xyz(self) -> Mat3 {
        let r = self.red.xyz();
        let g = self.green.xyz();
        let b = self.blue.xyz();
        let primaries = Mat3([[r[0], g[0], b[0]], [r[1], g[1], b[1]], [r[2], g[2], b[2]]]);
        let s = primaries.inverse().mul_vec(self.white.xyz());
        Mat3([
            [r[0] * s[0], g[0] * s[1], b[0] * s[2]],
            [r[1] * s[0], g[1] * s[1], b[1] * s[2]],
            [r[2] * s[0], g[2] * s[1], b[2] * s[2]],
        ])
    }

    pub fn from_xyz(self) -> Mat3 {
        self.to_xyz().inverse()
    }

    /// Linear RGB in this gamut -> linear RGB in `other` (both D65).
    pub fn matrix_to(self, other: Self) -> Mat3 {
        other.from_xyz().mul_mat(self.to_xyz())
    }
}

/// Transfer-curve half of a camera log profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LogCurve {
    AppleLog,
    SonySLog2,
    SonySLog3,
    PanasonicVLog,
    CanonCLog3,
    DjiDLog,
    NikonNLog,
    FujiFLog2,
}

impl LogCurve {
    pub const ALL: [Self; 8] = [
        Self::AppleLog,
        Self::SonySLog2,
        Self::SonySLog3,
        Self::PanasonicVLog,
        Self::CanonCLog3,
        Self::DjiDLog,
        Self::NikonNLog,
        Self::FujiFLog2,
    ];

    /// Normalised code value (`0.0..=1.0`) -> scene-linear reflectance (`0.18` = 18% grey).
    pub fn scene_linear(self, v: f64, bit_depth: u32) -> f64 {
        match self {
            Self::AppleLog => {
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
            Self::SonySLog2 => {
                let full = legal_to_full(v, bit_depth);
                slog_scene_linear(full) * 219.0 / 155.0
            }
            Self::SonySLog3 => {
                let code = v * 1023.0;
                if code >= 171.2102946929 {
                    10f64.powf((code - 420.0) / 261.5) * (0.18 + 0.01) - 0.01
                } else {
                    (code - 95.0) * 0.01125 / (171.2102946929 - 95.0)
                }
            }
            Self::PanasonicVLog => {
                const CUT2: f64 = 0.181;
                const B: f64 = 0.00873;
                const C: f64 = 0.241514;
                const D: f64 = 0.598206;
                if v < CUT2 { (v - 0.125) / 5.6 } else { 10f64.powf((v - D) / C) - B }
            }
            Self::CanonCLog3 => {
                const SCALE: f64 = 0.42889912;
                const SLOPE: f64 = 14.98325;
                const NEG_OFF: f64 = 0.07623209;
                const POS_OFF: f64 = 0.069886632;
                const LIN_SLOPE: f64 = 2.3069815;
                const LIN_OFF: f64 = 0.073059361;
                const LOW_BRK: f64 = 0.04076162;
                const HI_BRK: f64 = 0.105357102;
                let full = legal_to_full(v, bit_depth);
                let linear = if full < LOW_BRK {
                    -(10f64.powf((NEG_OFF - full) / SCALE) - 1.0) / SLOPE
                } else if full <= HI_BRK {
                    (full - LIN_OFF) / LIN_SLOPE
                } else {
                    (10f64.powf((full - POS_OFF) / SCALE) - 1.0) / SLOPE
                };
                linear * 0.9
            }
            Self::DjiDLog => {
                let bp = 6.025 * 0.0078 + 0.0929;
                if v <= bp { (v - 0.0929) / 6.025 } else { (10f64.powf((v - 0.584555) / 0.256663) - 0.0108) / 0.9892 }
            }
            Self::NikonNLog => {
                const CUT2: f64 = 452.0 / 1023.0;
                const A: f64 = 650.0 / 1023.0;
                const B: f64 = 0.0075;
                const C: f64 = 150.0 / 1023.0;
                const D: f64 = 619.0 / 1023.0;
                if v < CUT2 {
                    let root = v / A;
                    root * root * root - B
                } else {
                    ((v - D) / C).exp()
                }
            }
            Self::FujiFLog2 => {
                const CUT2: f64 = 0.100686685370811;
                const A: f64 = 5.555556;
                const B: f64 = 0.064829;
                const C: f64 = 0.245281;
                const D: f64 = 0.384316;
                const E: f64 = 8.799461;
                const F: f64 = 0.092864;
                if v < CUT2 { (v - F) / E } else { 10f64.powf((v - D) / C) / A - B / A }
            }
        }
    }

    /// Scene-linear reflectance -> normalised code value (for anchor pinning and round-trip tests).
    pub fn code_value(self, l: f64, bit_depth: u32) -> f64 {
        match self {
            Self::AppleLog => {
                const R0: f64 = -0.05641088;
                const RT: f64 = 0.01;
                const SIGMA: f64 = 47.28711236;
                const BETA: f64 = 0.00964052;
                const GAMMA: f64 = 0.08550479;
                const DELTA: f64 = 0.69336945;
                if l >= RT {
                    GAMMA * (l + BETA).log2() + DELTA
                } else if l >= R0 {
                    SIGMA * (l - R0) * (l - R0)
                } else {
                    0.0
                }
            }
            Self::SonySLog2 => full_to_legal(slog_code_value(l * 155.0 / 219.0), bit_depth),
            Self::SonySLog3 => {
                if l >= 0.01125 {
                    (420.0 + ((l + 0.01) / (0.18 + 0.01)).log10() * 261.5) / 1023.0
                } else {
                    (l * (171.2102946929 - 95.0) / 0.01125 + 95.0) / 1023.0
                }
            }
            Self::PanasonicVLog => {
                const CUT1: f64 = 0.01;
                const B: f64 = 0.00873;
                const C: f64 = 0.241514;
                const D: f64 = 0.598206;
                if l < CUT1 { 5.6 * l + 0.125 } else { C * (l + B).log10() + D }
            }
            Self::CanonCLog3 => {
                const SCALE: f64 = 0.42889912;
                const SLOPE: f64 = 14.98325;
                const NEG_OFF: f64 = 0.07623209;
                const POS_OFF: f64 = 0.069886632;
                const LIN_SLOPE: f64 = 2.3069815;
                const LIN_OFF: f64 = 0.073059361;
                let x = l / 0.9;
                let full = if x < -0.014 {
                    -SCALE * (-x * SLOPE + 1.0).log10() + NEG_OFF
                } else if x <= 0.014 {
                    LIN_SLOPE * x + LIN_OFF
                } else {
                    SCALE * (x * SLOPE + 1.0).log10() + POS_OFF
                };
                full_to_legal(full, bit_depth)
            }
            Self::DjiDLog => {
                if l <= 0.0078 { 6.025 * l + 0.0929 } else { (l * 0.9892 + 0.0108).log10() * 0.256663 + 0.584555 }
            }
            Self::NikonNLog => {
                const CUT1: f64 = 0.328;
                const A: f64 = 650.0 / 1023.0;
                const B: f64 = 0.0075;
                const C: f64 = 150.0 / 1023.0;
                const D: f64 = 619.0 / 1023.0;
                if l < CUT1 { A * (l + B).cbrt() } else { C * l.ln() + D }
            }
            Self::FujiFLog2 => {
                const CUT1: f64 = 0.000889;
                const A: f64 = 5.555556;
                const B: f64 = 0.064829;
                const C: f64 = 0.245281;
                const D: f64 = 0.384316;
                const E: f64 = 8.799461;
                const F: f64 = 0.092864;
                if l < CUT1 { E * l + F } else { C * (A * l + B).log10() + D }
            }
        }
    }
}

fn slog_code_value(reflectance: f64) -> f64 {
    let x = reflectance / 0.9;
    if x >= 0.0 { 0.432699 * (x + 0.037584).log10() + 0.616596 + 0.03 } else { x * 5.0 + 0.030001222851889303 }
}

fn slog_scene_linear(full: f64) -> f64 {
    let zero = slog_code_value(0.0);
    let linear = if full >= zero {
        10f64.powf((full - 0.616596 - 0.03) / 0.432699) - 0.037584
    } else {
        (full - 0.030001222851889303) / 5.0
    };
    linear * 0.9
}

fn full_to_legal(v: f64, bit_depth: u32) -> f64 {
    let scale = f64::from(1u32 << bit_depth.saturating_sub(8));
    let maximum = f64::from((1u32 << bit_depth) - 1);
    (16.0 * scale + v * 219.0 * scale) / maximum
}

fn legal_to_full(v: f64, bit_depth: u32) -> f64 {
    let scale = f64::from(1u32 << bit_depth.saturating_sub(8));
    let maximum = f64::from((1u32 << bit_depth) - 1);
    (v * maximum - 16.0 * scale) / (219.0 * scale)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LogProfile {
    AppleLog,
    AppleLog2,
    SonySLog3,
    SonySLog3Cine,
    SonySLog2,
    PanasonicVLog,
    CanonCLog3,
    DjiDLog,
    DjiDLogM,
    NikonNLog,
    FujiFLog2,
    UserLut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLutRequirement {
    UnpublishedCurve,
    UnpublishedGamut,
    UserSupplied,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LogProfileSupport {
    Analytic { curve: LogCurve, gamut: ColorGamut },
    RequiresLut(LogLutRequirement),
}

impl LogProfile {
    pub fn support(self) -> LogProfileSupport {
        match self {
            Self::AppleLog => LogProfileSupport::Analytic { curve: LogCurve::AppleLog, gamut: ColorGamut::REC2020 },
            Self::AppleLog2 => LogProfileSupport::RequiresLut(LogLutRequirement::UnpublishedGamut),
            Self::SonySLog3 => LogProfileSupport::Analytic { curve: LogCurve::SonySLog3, gamut: ColorGamut::S_GAMUT3 },
            Self::SonySLog3Cine => LogProfileSupport::Analytic { curve: LogCurve::SonySLog3, gamut: ColorGamut::S_GAMUT3_CINE },
            Self::SonySLog2 => LogProfileSupport::Analytic { curve: LogCurve::SonySLog2, gamut: ColorGamut::S_GAMUT3 },
            Self::PanasonicVLog => LogProfileSupport::Analytic { curve: LogCurve::PanasonicVLog, gamut: ColorGamut::V_GAMUT },
            Self::CanonCLog3 => LogProfileSupport::Analytic { curve: LogCurve::CanonCLog3, gamut: ColorGamut::CINEMA_GAMUT },
            Self::DjiDLog => LogProfileSupport::Analytic { curve: LogCurve::DjiDLog, gamut: ColorGamut::D_GAMUT },
            Self::DjiDLogM => LogProfileSupport::RequiresLut(LogLutRequirement::UnpublishedCurve),
            Self::NikonNLog => LogProfileSupport::Analytic { curve: LogCurve::NikonNLog, gamut: ColorGamut::REC2020 },
            Self::FujiFLog2 => LogProfileSupport::Analytic { curve: LogCurve::FujiFLog2, gamut: ColorGamut::REC2020 },
            Self::UserLut => LogProfileSupport::RequiresLut(LogLutRequirement::UserSupplied),
        }
    }
}

/// Display rendering parameters for neutral technical LOG conversion.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayRendering {
    pub exposure_gain: f64,
    pub shoulder_start: f64,
    pub highlight_desaturation: f64,
}

impl Default for DisplayRendering {
    fn default() -> Self {
        Self { exposure_gain: 1.0, shoulder_start: 0.30, highlight_desaturation: 0.35 }
    }
}

/// Display-only conversion from a camera LOG profile to Rec.709 (linear or OETF).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LogToRec709 {
    pub profile: LogProfile,
    pub curve: LogCurve,
    pub source_gamut: ColorGamut,
    pub rendering: DisplayRendering,
    matrix: Mat3,
}

impl LogToRec709 {
    pub fn new(profile: LogProfile, rendering: DisplayRendering) -> Option<Self> {
        let LogProfileSupport::Analytic { curve, gamut } = profile.support() else {
            return None;
        };
        let matrix = gamut.matrix_to(ColorGamut::REC709);
        Some(Self { profile, curve, source_gamut: gamut, rendering, matrix })
    }

    /// Normalised camera code values -> display-linear Rec.709 (`0..=1`), ready
    /// for our `Rgba16Float` ExtendedSrgbLinear swapchain.
    pub fn display_linear_rec709(&self, rgb: [f64; 3]) -> [f64; 3] {
        let lin = [
            self.curve.scene_linear(rgb[0], 10) * self.rendering.exposure_gain,
            self.curve.scene_linear(rgb[1], 10) * self.rendering.exposure_gain,
            self.curve.scene_linear(rgb[2], 10) * self.rendering.exposure_gain,
        ];
        let conv = self.matrix.mul_vec(lin);
        let clamped = [conv[0].max(0.0), conv[1].max(0.0), conv[2].max(0.0)];
        let graded = self.desaturate_highlights(clamped);
        [self.shoulder(graded[0]), self.shoulder(graded[1]), self.shoulder(graded[2])]
    }

    /// Normalised camera code values -> BT.709 OETF signal (`0..=1`).
    pub fn rec709_signal(&self, rgb: [f64; 3]) -> [f64; 3] {
        let lin = self.display_linear_rec709(rgb);
        [oetf709(lin[0]), oetf709(lin[1]), oetf709(lin[2])]
    }

    fn desaturate_highlights(&self, rgb: [f64; 3]) -> [f64; 3] {
        if self.rendering.highlight_desaturation <= 0.0 {
            return rgb;
        }
        let luma = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
        let knee = self.rendering.shoulder_start;
        if luma <= knee {
            return rgb;
        }
        let t = ((luma - knee) / knee.max(1e-9)).min(1.0);
        let amount = self.rendering.highlight_desaturation * (t * t * (3.0 - 2.0 * t));
        [
            rgb[0] + (luma - rgb[0]) * amount,
            rgb[1] + (luma - rgb[1]) * amount,
            rgb[2] + (luma - rgb[2]) * amount,
        ]
    }

    fn shoulder(&self, x: f64) -> f64 {
        let knee = self.rendering.shoulder_start;
        if x <= knee || knee >= 1.0 {
            return x.min(1.0);
        }
        let headroom = 1.0 - knee;
        knee + headroom * (1.0 - (-(x - knee) / headroom).exp())
    }

    /// Generates a `dim × dim × dim` RGBA32F 3D LUT outputting **display-linear
    /// Rec.709** (red varying fastest), ready for direct upload to a 3D GPU
    /// texture sampled on the `Rgba16Float` surface.
    pub fn linear_lut_3d(&self, dim: usize) -> CubeLut {
        let dim = dim.max(2);
        let mut data = Vec::with_capacity(dim * dim * dim * 4);
        let step = 1.0 / (dim - 1) as f64;
        for b in 0..dim {
            for g in 0..dim {
                for r in 0..dim {
                    let lin = self.display_linear_rec709([r as f64 * step, g as f64 * step, b as f64 * step]);
                    data.push(lin[0].clamp(0.0, 1.0) as f32);
                    data.push(lin[1].clamp(0.0, 1.0) as f32);
                    data.push(lin[2].clamp(0.0, 1.0) as f32);
                    data.push(1.0);
                }
            }
        }
        CubeLut { size: dim as u32, domain_min: [0.0; 3], domain_max: [1.0; 3], rgba_f32: data }
    }
}

pub fn oetf709(x: f64) -> f64 {
    if x < 0.018 { 4.5 * x } else { 1.099 * x.powf(0.45) - 0.099 }
}

/// A 3D colour lookup table (red varies fastest, packed RGBA32F).
#[derive(Clone, Debug)]
pub struct CubeLut {
    pub size: u32,
    pub domain_min: [f32; 3],
    pub domain_max: [f32; 3],
    pub rgba_f32: Vec<f32>,
}

/// Parses an Adobe / DaVinci Resolve `.cube` 3D LUT file.
pub fn parse_cube_lut(text: &str) -> Result<CubeLut, String> {
    let mut size: Option<usize> = None;
    let mut domain_min = [0.0f32; 3];
    let mut domain_max = [1.0f32; 3];
    let mut rgba = Vec::new();

    for raw_line in text.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else { continue };
        match first {
            "TITLE" | "LUT_1D_SIZE" => continue,
            "LUT_3D_SIZE" => {
                let n: usize = parts.next().ok_or("missing LUT_3D_SIZE")?.parse().map_err(|_| "bad LUT_3D_SIZE")?;
                if !(2..=129).contains(&n) {
                    return Err(format!("LUT_3D_SIZE {n} out of range"));
                }
                size = Some(n);
                rgba.reserve(n * n * n * 4);
            }
            "DOMAIN_MIN" => {
                domain_min = parse_vec3(&mut parts)?;
            }
            "DOMAIN_MAX" => {
                domain_max = parse_vec3(&mut parts)?;
            }
            num => {
                let r: f32 = num.parse().map_err(|_| format!("bad LUT entry {num:?}"))?;
                let g: f32 = parts.next().ok_or("short LUT entry")?.parse().map_err(|_| "bad LUT g")?;
                let b: f32 = parts.next().ok_or("short LUT entry")?.parse().map_err(|_| "bad LUT b")?;
                rgba.extend_from_slice(&[r, g, b, 1.0]);
            }
        }
    }

    let size = size.ok_or("missing LUT_3D_SIZE")?;
    let expected = size * size * size * 4;
    if rgba.len() != expected {
        return Err(format!("expected {} entries, found {}", size * size * size, rgba.len() / 4));
    }
    Ok(CubeLut { size: size as u32, domain_min, domain_max, rgba_f32: rgba })
}

fn parse_vec3<'a>(parts: &mut impl Iterator<Item = &'a str>) -> Result<[f32; 3], String> {
    let a: f32 = parts.next().ok_or("short DOMAIN")?.parse().map_err(|_| "bad DOMAIN")?;
    let b: f32 = parts.next().ok_or("short DOMAIN")?.parse().map_err(|_| "bad DOMAIN")?;
    let c: f32 = parts.next().ok_or("short DOMAIN")?.parse().map_err(|_| "bad DOMAIN")?;
    Ok([a, b, c])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_eight_curves_round_trip_and_hit_published_anchors() {
        for curve in LogCurve::ALL {
            for target in [0.0, 0.18, 1.0, 4.0] {
                let code = curve.code_value(target, 10);
                let back = curve.scene_linear(code, 10);
                assert!((back - target).abs() < 1e-4, "{curve:?} at {target}: code={code}, back={back}");
            }
        }
        // S-Log3 published 18% grey is code 420/1023.
        assert!((LogCurve::SonySLog3.code_value(0.18, 10) - 420.0 / 1023.0).abs() < 1e-6);
        // V-Log published 18% grey is ~0.4233.
        assert!((LogCurve::PanasonicVLog.code_value(0.18, 10) - 0.4233).abs() < 1e-3);
        // Neutral LogToRec709 keeps 18% grey exact (below shoulder knee 0.30).
        let conv = LogToRec709::new(LogProfile::SonySLog3, DisplayRendering::default()).unwrap();
        let g = LogCurve::SonySLog3.code_value(0.18, 10);
        let out = conv.display_linear_rec709([g, g, g]);
        for c in out {
            assert!((c - 0.18).abs() < 1e-4, "18% grey drifted to {c}");
        }
    }

    #[test]
    fn all_gamut_matrices_preserve_d65_white_exact() {
        for g in [
            ColorGamut::REC709,
            ColorGamut::REC2020,
            ColorGamut::S_GAMUT3,
            ColorGamut::S_GAMUT3_CINE,
            ColorGamut::V_GAMUT,
            ColorGamut::CINEMA_GAMUT,
            ColorGamut::D_GAMUT,
        ] {
            let m = g.matrix_to(ColorGamut::REC709);
            let w = m.mul_vec([1.0, 1.0, 1.0]);
            for c in w {
                assert!((c - 1.0).abs() < 1e-10, "white drifted: {w:?}");
            }
        }
    }

    #[test]
    fn cube_lut_parser_and_generator() {
        let conv = LogToRec709::new(LogProfile::PanasonicVLog, DisplayRendering::default()).unwrap();
        let lut = conv.linear_lut_3d(17);
        assert_eq!(lut.size, 17);
        assert_eq!(lut.rgba_f32.len(), 17 * 17 * 17 * 4);

        let text = "\
            # comment\n\
            TITLE \"Identity\"\n\
            LUT_3D_SIZE 2\n\
            0 0 0\n1 0 0\n0 1 0\n1 1 0\n\
            0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
        let parsed = parse_cube_lut(text).unwrap();
        assert_eq!(parsed.size, 2);
        assert_eq!(parsed.rgba_f32.len(), 32);
        assert_eq!(&parsed.rgba_f32[28..32], &[1.0, 1.0, 1.0, 1.0]);
    }
}
