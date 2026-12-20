//! Tiered camera LOG profile detection (`LogDetector`), mirroring
//! `Sources/MirumeMedia/Log/{LogDetector,SonyClipMetadata,LumaFlatness}.swift`.
//!
//! - **Tier 0**: Container / format description tags (`AppleLog`, `AppleLog2`,
//!   vendor metadata atoms across all 11 camera LOG profiles, display HDR
//!   exclusions PQ/HLG, Apple device without Apple Log tag, and `colr`
//!   BT.709-on-wide-primaries mismatch heuristic).
//! - **Tier 1**: Sony `<stem>M01.XML` sidecar (or embedded XML inside MP4)
//!   parsed with `quick-xml` for `CaptureGammaEquation`.
//! - **Tier 2**: [`LumaFlatness`] poster-frame histogram refinement (only moves
//!   confidence on heuristic guesses; never initiates detection and never
//!   overrides definitive Tier 0/1 answers).

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use mirume_fsio::SourceFs;
use quick_xml::Reader;
use quick_xml::events::Event;

use crate::container::{iter_boxes, read_moov_box};
use crate::full_meta::{cicp_primaries_name, cicp_transfer_name, parse_meta_box};
use crate::log_color::LogProfile;

/// How strongly we trust a LOG detection result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LogConfidence {
    Low = 0,
    Medium = 1,
    High = 2,
}

impl LogConfidence {
    pub const fn applies_automatically(self) -> bool {
        matches!(self, Self::Medium | Self::High)
    }

    pub const fn shows_badge(self) -> bool {
        matches!(self, Self::Medium | Self::Low)
    }
}

/// How a LOG profile conclusion was reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LogProfileOrigin {
    FormatDescriptionTag,
    VendorSidecar,
    VendorAtom,
    Heuristic,
    Histogram,
    UserPerClip,
    UserPerCameraModel,
}

impl LogProfileOrigin {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FormatDescriptionTag => "formatDescriptionTag",
            Self::VendorSidecar => "vendorSidecar",
            Self::VendorAtom => "vendorAtom",
            Self::Heuristic => "heuristic",
            Self::Histogram => "histogram",
            Self::UserPerClip => "userPerClip",
            Self::UserPerCameraModel => "userPerCameraModel",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "formatDescriptionTag" => Some(Self::FormatDescriptionTag),
            "vendorSidecar" => Some(Self::VendorSidecar),
            "vendorAtom" => Some(Self::VendorAtom),
            "heuristic" => Some(Self::Heuristic),
            "histogram" => Some(Self::Histogram),
            "userPerClip" => Some(Self::UserPerClip),
            "userPerCameraModel" => Some(Self::UserPerCameraModel),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LogDetection {
    pub profile: LogProfile,
    pub confidence: LogConfidence,
    pub origin: LogProfileOrigin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogDetectionOutcome {
    Log(LogDetection),
    NotLog { origin: LogProfileOrigin },
    Unknown,
}

impl LogDetectionOutcome {
    pub const fn detection(self) -> Option<LogDetection> {
        match self {
            Self::Log(d) => Some(d),
            _ => None,
        }
    }

    pub const fn applies_automatically(self) -> bool {
        match self {
            Self::Log(d) => d.confidence.applies_automatically(),
            _ => false,
        }
    }
}

/// Color & vendor metadata evidence collected from a clip's container (Tier 0).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipColorEvidence {
    pub log_transfer_function: Option<String>,
    pub transfer_function: Option<String>,
    pub color_primaries: Option<String>,
    pub bits_per_component: Option<u32>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub metadata_strings: Vec<String>,
}

impl ClipColorEvidence {
    pub fn vendor(&self) -> String {
        let mut s = String::new();
        if let Some(m) = &self.make {
            s.push_str(&m.to_lowercase());
            s.push(' ');
        }
        if let Some(m) = &self.model {
            s.push_str(&m.to_lowercase());
        }
        s
    }

    pub fn is_ten_bit_or_deeper(&self) -> bool {
        self.bits_per_component.is_some_and(|b| b >= 10)
    }

    /// BT.709 transfer paired with Rec.2020 or P3-D65 primaries.
    pub fn has_colr_mismatch(&self) -> bool {
        let (Some(tf), Some(cp)) = (self.transfer_function.as_deref(), self.color_primaries.as_deref()) else {
            return false;
        };
        let is_709 = tf.eq_ignore_ascii_case("ITU_R_709_2") || tf == "1";
        let is_wide = cp.eq_ignore_ascii_case("ITU_R_2020")
            || cp.eq_ignore_ascii_case("P3_D65")
            || cp == "9"
            || cp == "12";
        is_709 && is_wide
    }

    /// PQ (SMPTE ST 2084) or HLG (ITU-R BT.2100) display HDR — never camera LOG.
    pub fn has_display_hdr_transfer(&self) -> bool {
        let Some(tf) = self.transfer_function.as_deref() else {
            return false;
        };
        tf.eq_ignore_ascii_case("SMPTE_ST_2084_PQ")
            || tf.eq_ignore_ascii_case("ITU_R_2100_HLG")
            || tf == "16"
            || tf == "18"
    }

    /// Apple writes the Apple Log format tag unconditionally when shooting log;
    /// an Apple clip without it is definitively not log.
    pub fn is_apple_device_without_log_tag(&self) -> bool {
        self.log_transfer_function.is_none() && self.vendor().contains("apple")
    }
}

/// Tier 1: Sony clip gamma from `<stem>M01.XML` or embedded XML.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SonyGamma {
    SLog3Cine,
    SLog3,
    SLog2,
    Rec709,
    Hlg,
}

/// Sony `CaptureGammaEquation` parser using `quick-xml` (handles both
/// attribute form `<VideoFrame captureGammaEquation="..."/>` and
/// `<Item name="CaptureGammaEquation" value="..."/>` as well as element text).
pub struct SonyClipMetadata;

impl SonyClipMetadata {
    /// Expected Sony sidecar path beside a clip (`C0001.MP4` -> `C0001M01.XML`).
    pub fn sidecar_path_for(clip: &Path) -> PathBuf {
        let stem = clip.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        clip.with_file_name(format!("{stem}M01.XML"))
    }

    /// Reads the Sony XML sidecar strictly through read-only [`SourceFs`].
    pub fn gamma_at_sidecar(fs: &dyn SourceFs, sidecar: &Path) -> Option<SonyGamma> {
        let mut f = fs.open(sidecar).ok()?;
        let len = f.len().ok()?.min(512 * 1024) as usize;
        let mut buf = Vec::with_capacity(len);
        f.read_to_end(&mut buf).ok()?;
        let text = String::from_utf8(buf.clone())
            .unwrap_or_else(|_| buf.into_iter().map(char::from).collect());
        Self::gamma_in_xml(&text)
    }

    /// Looks for `<stem>M01.XML` beside `clip` and parses its gamma.
    pub fn gamma_beside_clip(fs: &dyn SourceFs, clip: &Path) -> Option<SonyGamma> {
        Self::gamma_at_sidecar(fs, &Self::sidecar_path_for(clip))
    }

    /// Extracts `CaptureGammaEquation` from Sony NonRealTimeMeta XML via `quick-xml`.
    pub fn gamma_in_xml(xml: &str) -> Option<SonyGamma> {
        let mut reader = Reader::from_str(xml);
        let mut in_gamma_elem = false;
        let mut text_buf = String::new();

        loop {
            match reader.read_event() {
                Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                    let qname = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                    let local = qname.rsplit(':').next().unwrap_or(&qname);
                    if local.eq_ignore_ascii_case("CaptureGammaEquation") {
                        in_gamma_elem = true;
                        text_buf.clear();
                    }
                    let mut item_is_gamma = false;
                    let mut item_value: Option<String> = None;

                    for attr in e.attributes().flatten() {
                        let k = String::from_utf8_lossy(attr.key.as_ref());
                        let Ok(raw_val) = reader.decoder().decode(attr.value.as_ref()) else { continue };
                        let val = match quick_xml::escape::unescape(raw_val.as_ref()) {
                            Ok(u) => u.into_owned(),
                            Err(_) => raw_val.into_owned(),
                        };
                        let v = val.trim();
                        if k.eq_ignore_ascii_case("captureGammaEquation")
                            && let Some(g) = Self::gamma_named(v)
                        {
                            return Some(g);
                        }
                        if k.eq_ignore_ascii_case("name") && v.eq_ignore_ascii_case("CaptureGammaEquation") {
                            item_is_gamma = true;
                        }
                        if k.eq_ignore_ascii_case("value") {
                            item_value = Some(v.to_owned());
                        }
                    }
                    if item_is_gamma
                        && let Some(v) = item_value
                        && let Some(g) = Self::gamma_named(&v)
                    {
                        return Some(g);
                    }
                }
                Ok(Event::Text(e)) if in_gamma_elem => {
                    if let Ok(t) = e.decode() {
                        text_buf.push_str(&t);
                    }
                }
                Ok(Event::End(ref e)) if in_gamma_elem => {
                    let name_bytes = e.name().as_ref().to_vec();
                    let qname = String::from_utf8_lossy(&name_bytes);
                    let local = qname.rsplit(':').next().unwrap_or(&qname);
                    if local.eq_ignore_ascii_case("CaptureGammaEquation") {
                        in_gamma_elem = false;
                        if let Some(g) = Self::gamma_named(&text_buf) {
                            return Some(g);
                        }
                    }
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
        }
        None
    }

    pub fn gamma_named(raw: &str) -> Option<SonyGamma> {
        let name = raw.trim().to_lowercase();
        // Longest first: "s-log3-cine" contains "s-log3".
        if name.contains("s-log3-cine") || name.contains("slog3cine") || name.contains("s-log3.cine") {
            return Some(SonyGamma::SLog3Cine);
        }
        if name.contains("s-log3") || name.contains("slog3") {
            return Some(SonyGamma::SLog3);
        }
        if name.contains("s-log2") || name.contains("slog2") {
            return Some(SonyGamma::SLog2);
        }
        if name.starts_with("hlg") || name.contains("bt2100-hlg") {
            return Some(SonyGamma::Hlg);
        }
        if name.contains("709") {
            return Some(SonyGamma::Rec709);
        }
        None
    }
}

/// Tier 2: Poster-frame luma histogram flatness measurement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LumaFlatness {
    /// Fraction of sampled pixels with luma < 5%.
    pub shadow_fraction: f64,
    /// Fraction of sampled pixels with luma > 85%.
    pub highlight_fraction: f64,
    /// Mean Rec.709 luma in `[0.0, 1.0]`.
    pub mean_luma: f64,
}

impl LumaFlatness {
    /// Consistent with ungraded LOG footage: both tails nearly empty and mean
    /// sitting in the middle `[0.15, 0.75]`.
    pub fn looks_log(&self) -> bool {
        self.shadow_fraction < 0.01
            && self.highlight_fraction < 0.01
            && (0.15..=0.75).contains(&self.mean_luma)
    }

    /// Measures an RGBA8 decoded poster frame, striding so at most ~128×128
    /// pixels are sampled.
    pub fn measure_rgba8(width: u32, height: u32, rgba: &[u8]) -> Option<Self> {
        let w = width as usize;
        let h = height as usize;
        if w == 0 || h == 0 || rgba.len() < w * h * 4 {
            return None;
        }
        let step_x = (w / 128).max(1);
        let step_y = (h / 128).max(1);

        let mut shadows = 0usize;
        let mut highlights = 0usize;
        let mut total = 0.0f64;
        let mut count = 0usize;

        let mut y = 0usize;
        while y < h {
            let mut x = 0usize;
            while x < w {
                let off = (y * w + x) * 4;
                let luma = (0.2126 * f64::from(rgba[off])
                    + 0.7152 * f64::from(rgba[off + 1])
                    + 0.0722 * f64::from(rgba[off + 2]))
                    / 255.0;
                if luma < 0.05 {
                    shadows += 1;
                }
                if luma > 0.85 {
                    highlights += 1;
                }
                total += luma;
                count += 1;
                x += step_x;
            }
            y += step_y;
        }
        if count == 0 {
            return None;
        }
        Some(Self {
            shadow_fraction: shadows as f64 / count as f64,
            highlight_fraction: highlights as f64 / count as f64,
            mean_luma: total / count as f64,
        })
    }
}

/// Tiered camera LOG detector (Tiers 0, 1, and 2).
#[derive(Clone, Copy, Debug, Default)]
pub struct LogDetector;

impl LogDetector {
    /// End-to-end Tier 0 + Tier 1 detection on a clip file via read-only [`SourceFs`].
    pub fn detect_clip(&self, fs: &dyn SourceFs, clip_path: &Path) -> LogDetectionOutcome {
        let Some((evidence, embedded_sony)) = extract_isobmff_evidence(fs, clip_path) else {
            return LogDetectionOutcome::Unknown;
        };
        let sidecar = embedded_sony.or_else(|| {
            if evidence.vendor().contains("sony") {
                SonyClipMetadata::gamma_beside_clip(fs, clip_path)
            } else {
                None
            }
        });
        self.evaluate(&evidence, sidecar)
    }

    /// Tier 0 + Tier 1 rule engine over collected [`ClipColorEvidence`] and
    /// optional [`SonyGamma`].
    pub fn evaluate(&self, evidence: &ClipColorEvidence, sidecar: Option<SonyGamma>) -> LogDetectionOutcome {
        // 1. Explicit Apple Log format description tag.
        if let Some(tag) = evidence.log_transfer_function.as_deref() {
            let l = tag.to_lowercase();
            if l.contains("applelog2") || l.contains("apple_log_2") || l.contains("apple log 2") {
                return LogDetectionOutcome::Log(LogDetection {
                    profile: LogProfile::AppleLog2,
                    confidence: LogConfidence::High,
                    origin: LogProfileOrigin::FormatDescriptionTag,
                });
            }
            if l.contains("applelog") || l.contains("apple_log") || l.contains("apple log") {
                return LogDetectionOutcome::Log(LogDetection {
                    profile: LogProfile::AppleLog,
                    confidence: LogConfidence::High,
                    origin: LogProfileOrigin::FormatDescriptionTag,
                });
            }
        }

        // 2. Tier 1: Sony XML CaptureGammaEquation (definitive in both directions).
        if let Some(gamma) = sidecar {
            return match gamma {
                SonyGamma::SLog3Cine => LogDetectionOutcome::Log(LogDetection {
                    profile: LogProfile::SonySLog3Cine,
                    confidence: LogConfidence::High,
                    origin: LogProfileOrigin::VendorSidecar,
                }),
                SonyGamma::SLog3 => LogDetectionOutcome::Log(LogDetection {
                    profile: LogProfile::SonySLog3,
                    confidence: LogConfidence::High,
                    origin: LogProfileOrigin::VendorSidecar,
                }),
                SonyGamma::SLog2 => LogDetectionOutcome::Log(LogDetection {
                    profile: LogProfile::SonySLog2,
                    confidence: LogConfidence::High,
                    origin: LogProfileOrigin::VendorSidecar,
                }),
                SonyGamma::Rec709 | SonyGamma::Hlg => {
                    LogDetectionOutcome::NotLog { origin: LogProfileOrigin::VendorSidecar }
                }
            };
        }

        // 3. Tier 0: Vendor metadata atom explicitly naming its gamma (all 11 profiles).
        if let Some(profile) = vendor_atom_profile(&evidence.metadata_strings) {
            return LogDetectionOutcome::Log(LogDetection {
                profile,
                confidence: LogConfidence::High,
                origin: LogProfileOrigin::VendorAtom,
            });
        }

        // 4. Tier 0 negatives: Display HDR (PQ/HLG) or Apple device without Apple Log tag.
        if evidence.has_display_hdr_transfer() || evidence.is_apple_device_without_log_tag() {
            return LogDetectionOutcome::NotLog { origin: LogProfileOrigin::FormatDescriptionTag };
        }

        // 5. Tier 0 heuristic: BT.709 transfer paired with wide primaries (Rec.2020 / P3-D65).
        if evidence.has_colr_mismatch()
            && let Some(profile) = profile_for_vendor(&evidence.vendor())
        {
            let confidence = if evidence.is_ten_bit_or_deeper() { LogConfidence::Medium } else { LogConfidence::Low };
            return LogDetectionOutcome::Log(LogDetection {
                profile,
                confidence,
                origin: LogProfileOrigin::Heuristic,
            });
        }

        LogDetectionOutcome::Unknown
    }

    /// Tier 2: Refines a Tier 0 heuristic guess using poster-frame luma flatness.
    /// Never initiates detection and never alters definitive Tier 0/1 results.
    pub fn refine(&self, outcome: LogDetectionOutcome, flatness: LumaFlatness) -> LogDetectionOutcome {
        let LogDetectionOutcome::Log(det) = outcome else {
            return outcome;
        };
        if det.origin != LogProfileOrigin::Heuristic {
            return outcome;
        }
        match (det.confidence, flatness.looks_log()) {
            (LogConfidence::Low, true) => LogDetectionOutcome::Log(LogDetection {
                profile: det.profile,
                confidence: LogConfidence::Medium,
                origin: LogProfileOrigin::Histogram,
            }),
            (LogConfidence::Medium, false) => LogDetectionOutcome::Log(LogDetection {
                profile: det.profile,
                confidence: LogConfidence::Low,
                origin: LogProfileOrigin::Histogram,
            }),
            _ => outcome,
        }
    }
}

fn vendor_atom_profile(strings: &[String]) -> Option<LogProfile> {
    let joined = strings.iter().map(|s| s.to_lowercase()).collect::<Vec<_>>().join(" ");
    let mentions = |needles: &[&str]| needles.iter().any(|n| joined.contains(n));

    if mentions(&["apple log 2", "applelog2", "apple_log_2"]) {
        return Some(LogProfile::AppleLog2);
    }
    if mentions(&["apple log", "applelog", "apple_log"]) {
        return Some(LogProfile::AppleLog);
    }
    if mentions(&["d-log m", "dlogm", "d-logm", "dlog m"]) {
        return Some(LogProfile::DjiDLogM);
    }
    if mentions(&["d-log", "dlog"]) {
        return Some(LogProfile::DjiDLog);
    }
    if mentions(&["v-log", "vlog"]) {
        return Some(LogProfile::PanasonicVLog);
    }
    if mentions(&["s-log3-cine", "slog3cine", "s-log3.cine", "s-gamut3.cine"]) {
        return Some(LogProfile::SonySLog3Cine);
    }
    if mentions(&["s-log3", "slog3"]) {
        return Some(LogProfile::SonySLog3);
    }
    if mentions(&["s-log2", "slog2"]) {
        return Some(LogProfile::SonySLog2);
    }
    if mentions(&["c-log3", "clog3", "canon log 3"]) {
        return Some(LogProfile::CanonCLog3);
    }
    if mentions(&["n-log", "nlog"]) {
        return Some(LogProfile::NikonNLog);
    }
    if mentions(&["f-log2", "flog2"]) {
        return Some(LogProfile::FujiFLog2);
    }
    None
}

fn profile_for_vendor(vendor: &str) -> Option<LogProfile> {
    if vendor.contains("sony") {
        Some(LogProfile::SonySLog3)
    } else if vendor.contains("panasonic") || vendor.contains("lumix") {
        Some(LogProfile::PanasonicVLog)
    } else if vendor.contains("canon") {
        Some(LogProfile::CanonCLog3)
    } else if vendor.contains("nikon") {
        Some(LogProfile::NikonNLog)
    } else if vendor.contains("fujifilm") || vendor.contains("fuji") {
        Some(LogProfile::FujiFLog2)
    } else if vendor.contains("dji") {
        Some(LogProfile::DjiDLog)
    } else if vendor.contains("apple") {
        Some(LogProfile::AppleLog)
    } else {
        None
    }
}

/// Extracts [`ClipColorEvidence`] and any embedded Sony XML gamma directly from
/// a QuickTime / MP4 `moov` box strictly via [`SourceFs`].
pub fn extract_isobmff_evidence(fs: &dyn SourceFs, path: &Path) -> Option<(ClipColorEvidence, Option<SonyGamma>)> {
    let mut file = fs.open(path).ok()?;
    let moov = read_moov_box(&mut file).ok()?;

    let mut ev = ClipColorEvidence::default();
    let mut embedded_sony: Option<SonyGamma> = None;
    let mut meta_map: BTreeMap<String, String> = BTreeMap::new();

    for (k, b) in iter_boxes(&moov) {
        match k {
            b"trak" => {
                let mut is_video = false;
                for (tk, tb) in iter_boxes(b) {
                    if tk == b"mdia" {
                        for (mk, mb) in iter_boxes(tb) {
                            if mk == b"hdlr" && mb.len() >= 12 && &mb[8..12] == b"vide" {
                                is_video = true;
                            }
                            if mk == b"minf" {
                                for (k2, b2) in iter_boxes(mb) {
                                    if k2 == b"stbl" {
                                        for (k3, b3) in iter_boxes(b2) {
                                            if k3 == b"stsd" && is_video && b3.len() >= 94 {
                                                let entry_size = u32::from_be_bytes([b3[8], b3[9], b3[10], b3[11]]) as usize;
                                                let entry_end = (8 + entry_size).min(b3.len());
                                                let entry = &b3[8..entry_end];
                                                if entry.len() >= 86 {
                                                    let depth = u16::from_be_bytes([entry[82], entry[83]]);
                                                    if matches!(depth, 8 | 10 | 12 | 16) {
                                                        ev.bits_per_component = Some(u32::from(depth));
                                                    }
                                                    for (sk, sb) in iter_boxes(&entry[86..]) {
                                                        if sk == b"colr"
                                                            && sb.len() >= 10
                                                            && matches!(&sb[0..4], b"nclx" | b"nclc")
                                                        {
                                                            let p = u16::from_be_bytes([sb[4], sb[5]]);
                                                            let t = u16::from_be_bytes([sb[6], sb[7]]);
                                                            ev.color_primaries = Some(cicp_primaries_name(p).to_owned());
                                                            ev.transfer_function = Some(cicp_transfer_name(t).to_owned());
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            b"meta" => {
                parse_meta_box(b, &mut meta_map);
                if embedded_sony.is_none()
                    && let Ok(s) = std::str::from_utf8(b)
                    && s.contains("CaptureGammaEquation")
                {
                    embedded_sony = SonyClipMetadata::gamma_in_xml(s);
                }
            }
            b"udta" => {
                for (uk, ub) in iter_boxes(b) {
                    if uk == b"meta" {
                        parse_meta_box(ub, &mut meta_map);
                    } else if uk[0] == 0xA9 {
                        let txt = if ub.len() >= 4 && usize::from(u16::from_be_bytes([ub[0], ub[1]])) + 4 == ub.len() {
                            String::from_utf8_lossy(&ub[4..]).trim().to_owned()
                        } else {
                            String::from_utf8_lossy(ub).trim().to_owned()
                        };
                        if !txt.is_empty() {
                            if uk == [0xA9, b'm', b'a', b'k'] {
                                ev.make = Some(txt.clone());
                            } else if uk == [0xA9, b'm', b'o', b'd'] {
                                ev.model = Some(txt.clone());
                            }
                            ev.metadata_strings.push(txt.to_lowercase());
                        }
                    }
                }
            }
            b"uuid" if b.len() > 16 => {
                if embedded_sony.is_none()
                    && let Ok(s) = std::str::from_utf8(&b[16..])
                    && s.contains("CaptureGammaEquation")
                {
                    embedded_sony = SonyClipMetadata::gamma_in_xml(s);
                }
            }
            _ => {}
        }
    }

    for (k, v) in meta_map {
        let kl = k.to_lowercase();
        if kl.contains("make") && ev.make.is_none() {
            ev.make = Some(v.clone());
        }
        if kl.contains("model") && ev.model.is_none() {
            ev.model = Some(v.clone());
        }
        if kl.contains("logtransfer") {
            ev.log_transfer_function = Some(v.clone());
        }
        ev.metadata_strings.push(v.to_lowercase());
    }

    Some((ev, embedded_sony))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirume_fsio::LocalFs;

    #[test]
    fn tier0_covers_apple_vendor_atoms_hdr_exclusions_and_colr_mismatch() {
        let det = LogDetector;

        // 1. Apple Log format description tag wins with High confidence.
        let apple_log = ClipColorEvidence {
            log_transfer_function: Some("AppleLog".into()),
            make: Some("Apple".into()),
            ..ClipColorEvidence::default()
        };
        assert_eq!(
            det.evaluate(&apple_log, None),
            LogDetectionOutcome::Log(LogDetection {
                profile: LogProfile::AppleLog,
                confidence: LogConfidence::High,
                origin: LogProfileOrigin::FormatDescriptionTag,
            })
        );

        // 2. Apple device without Apple Log tag -> definitively NotLog.
        let iphone_sdr = ClipColorEvidence { make: Some("Apple".into()), ..ClipColorEvidence::default() };
        assert_eq!(
            det.evaluate(&iphone_sdr, None),
            LogDetectionOutcome::NotLog { origin: LogProfileOrigin::FormatDescriptionTag }
        );

        // 3. Display HDR PQ/HLG -> NotLog.
        let hdr_pq = ClipColorEvidence {
            transfer_function: Some("SMPTE_ST_2084_PQ".into()),
            color_primaries: Some("ITU_R_2020".into()),
            make: Some("Sony".into()),
            ..ClipColorEvidence::default()
        };
        assert_eq!(
            det.evaluate(&hdr_pq, None),
            LogDetectionOutcome::NotLog { origin: LogProfileOrigin::FormatDescriptionTag }
        );

        // 4. Vendor atoms distinguish D-Log M from D-Log, plus all major vendor profiles.
        for (atom, expected) in [
            ("DJI D-Log M", LogProfile::DjiDLogM),
            ("DJI D-Log", LogProfile::DjiDLog),
            ("Panasonic V-Log", LogProfile::PanasonicVLog),
            ("Sony S-Log3-Cine", LogProfile::SonySLog3Cine),
            ("Sony S-Log3", LogProfile::SonySLog3),
            ("Sony S-Log2", LogProfile::SonySLog2),
            ("Canon Log 3", LogProfile::CanonCLog3),
            ("Nikon N-Log", LogProfile::NikonNLog),
            ("Fujifilm F-Log2", LogProfile::FujiFLog2),
        ] {
            let ev = ClipColorEvidence { metadata_strings: vec![atom.to_lowercase()], ..ClipColorEvidence::default() };
            assert_eq!(
                det.evaluate(&ev, None),
                LogDetectionOutcome::Log(LogDetection {
                    profile: expected,
                    confidence: LogConfidence::High,
                    origin: LogProfileOrigin::VendorAtom,
                }),
                "atom {atom}"
            );
        }

        // 5. colr mismatch (BT.709 on Rec.2020): 10-bit -> Medium, 8-bit -> Low.
        let mismatch_10 = ClipColorEvidence {
            transfer_function: Some("ITU_R_709_2".into()),
            color_primaries: Some("ITU_R_2020".into()),
            bits_per_component: Some(10),
            make: Some("Panasonic".into()),
            ..ClipColorEvidence::default()
        };
        let out_10 = det.evaluate(&mismatch_10, None);
        assert_eq!(
            out_10,
            LogDetectionOutcome::Log(LogDetection {
                profile: LogProfile::PanasonicVLog,
                confidence: LogConfidence::Medium,
                origin: LogProfileOrigin::Heuristic,
            })
        );
        assert!(out_10.applies_automatically());

        let mismatch_8 = ClipColorEvidence { bits_per_component: Some(8), ..mismatch_10 };
        let out_8 = det.evaluate(&mismatch_8, None);
        assert_eq!(out_8.detection().expect("det").confidence, LogConfidence::Low);
        assert!(!out_8.applies_automatically());
    }

    #[test]
    fn tier1_sony_xml_and_tier2_luma_flatness_refinement() {
        let dir = tempfile::tempdir().expect("tempdir");
        let clip = dir.path().join("C0001.MP4");
        let xml_path = dir.path().join("C0001M01.XML");
        std::fs::write(&clip, b"").expect("write clip");
        std::fs::write(
            &xml_path,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<NonRealTimeMeta xmlns="urn:schemas-professionalDisc:nonRealTimeMeta:ver.2.00">
  <AcquisitionRecord>
    <Group name="CameraUnitMetadataSet">
      <Item name="CaptureGammaEquation" value="rec709-xvycc"/>
    </Group>
  </AcquisitionRecord>
</NonRealTimeMeta>"#,
        )
        .expect("write rec709 xml");
        assert_eq!(SonyClipMetadata::gamma_beside_clip(&LocalFs, &clip), Some(SonyGamma::Rec709));

        let slog3_xml = r#"<NonRealTimeMeta><VideoFrame captureGammaEquation="s-log3-cine"/></NonRealTimeMeta>"#;
        assert_eq!(SonyClipMetadata::gamma_in_xml(slog3_xml), Some(SonyGamma::SLog3Cine));

        let det = LogDetector;
        let sony_ev = ClipColorEvidence { make: Some("Sony".into()), ..ClipColorEvidence::default() };
        assert_eq!(
            det.evaluate(&sony_ev, Some(SonyGamma::SLog3Cine)),
            LogDetectionOutcome::Log(LogDetection {
                profile: LogProfile::SonySLog3Cine,
                confidence: LogConfidence::High,
                origin: LogProfileOrigin::VendorSidecar,
            })
        );
        assert_eq!(
            det.evaluate(&sony_ev, Some(SonyGamma::Rec709)),
            LogDetectionOutcome::NotLog { origin: LogProfileOrigin::VendorSidecar }
        );

        // Tier 2: flat mid-grey frame (luma ~0.45) upgrades Low heuristic -> Medium/Histogram.
        let flat_rgba = [115u8, 115, 115, 255].repeat(32 * 32);
        let flat = LumaFlatness::measure_rgba8(32, 32, &flat_rgba).expect("flat");
        assert!(flat.looks_log());

        let low_guess = LogDetectionOutcome::Log(LogDetection {
            profile: LogProfile::SonySLog3,
            confidence: LogConfidence::Low,
            origin: LogProfileOrigin::Heuristic,
        });
        let upgraded = det.refine(low_guess, flat);
        assert_eq!(
            upgraded,
            LogDetectionOutcome::Log(LogDetection {
                profile: LogProfile::SonySLog3,
                confidence: LogConfidence::Medium,
                origin: LogProfileOrigin::Histogram,
            })
        );

        // Contrast-y frame (50% black, 50% white) downgrades Medium heuristic -> Low/Histogram.
        let mut contrast_rgba = Vec::with_capacity(32 * 32 * 4);
        for i in 0..(32 * 32) {
            let v = if i % 2 == 0 { 0u8 } else { 255u8 };
            contrast_rgba.extend_from_slice(&[v, v, v, 255]);
        }
        let contrast = LumaFlatness::measure_rgba8(32, 32, &contrast_rgba).expect("contrast");
        assert!(!contrast.looks_log());
        let med_guess = LogDetectionOutcome::Log(LogDetection {
            profile: LogProfile::SonySLog3,
            confidence: LogConfidence::Medium,
            origin: LogProfileOrigin::Heuristic,
        });
        assert_eq!(det.refine(med_guess, contrast).detection().expect("det").confidence, LogConfidence::Low);

        // Tier 2 NEVER initiates a detection from Unknown.
        assert_eq!(det.refine(LogDetectionOutcome::Unknown, flat), LogDetectionOutcome::Unknown);
    }
}
