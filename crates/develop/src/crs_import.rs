//! Lightroom / Adobe Camera Raw XMP (`crs:`) importer and reverse mapper.
//!
//! Ported from Swift `MirumeDevelop/CRSImport.swift`, `MirumeDevelop/CRSMapping.swift`,
//! and `MirumeMedia/XMPSidecar.swift` (using `quick-xml`).

use std::collections::BTreeMap;
use std::sync::OnceLock;

use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};
use sha2::{Digest, Sha256};

use crate::recipe::{
    BlackAndWhite, Clarity, ColorAdjustment, ColorBalance, ColorBalanceZone, ColorBand, ColorEditor, CurvePoint,
    Curves, Dehaze, EditRecipe, Exposure, Geometry, GrainFull, GrainKind, HighDynamicRange, Keystone,
    LensCorrection, NoiseReduction, NormalizedRect, PurpleFringe, Sharpening, VignetteFull, WhiteBalance,
    curve_points_are_identity,
};

pub const CRS_NAMESPACE: &str = "http://ns.adobe.com/camera-raw-settings/1.0/";
pub const OWN_NAMESPACE: &str = "http://ns.laux.wtf/mirume/1.0/";
pub const RDF_NAMESPACE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
pub const CRS_HASH_KEY: &str = "crsHash";

/// One XMP property value: plain text or an ordered list (`rdf:Seq`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum XmpValue {
    Text(String),
    List(Vec<String>),
}

/// Map of `crs:` property names (without the `crs:` prefix) to their values.
pub type CrsValues = BTreeMap<String, XmpValue>;

/// Ownership state of the `crs:` develop settings in an XMP sidecar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DevelopState {
    /// No `crs:` develop settings present.
    None,
    /// `crs:` matches `mirume:crsHash` exactly (ours, unmodified).
    Ours,
    /// `crs:` written or modified by another application (e.g., Lightroom / ACR).
    Foreign,
}

/// Internal parsed snapshot of an XMP document's `crs:` and `mirume:crsHash` fields.
struct ParsedXmp {
    values: CrsValues,
    structured_names: Vec<String>,
    mirume_crs_hash: Option<String>,
}

fn parse_xmp_crs(xmp_bytes: &[u8]) -> Result<ParsedXmp, quick_xml::Error> {
    let mut reader = Reader::from_reader(xmp_bytes);
    reader.config_mut().trim_text(false);

    let mut ns_stack: Vec<BTreeMap<String, String>> = vec![BTreeMap::from([
        ("crs".to_owned(), CRS_NAMESPACE.to_owned()),
        ("mirume".to_owned(), OWN_NAMESPACE.to_owned()),
        ("rdf".to_owned(), RDF_NAMESPACE.to_owned()),
    ])];

    let mut values: CrsValues = BTreeMap::new();
    let mut structured_names: Vec<String> = Vec::new();
    let mut mirume_crs_hash: Option<String> = None;

    // Track state while inside a top-level `crs:<Name>` or `mirume:crsHash` element.
    enum ActiveProp {
        Crs {
            name: String,
            depth: usize,
            text: String,
            in_seq: bool,
            in_li: bool,
            li_text: String,
            li_structured: bool,
            items: Vec<String>,
            is_structured: bool,
        },
        MirumeHash {
            depth: usize,
            text: String,
        },
    }

    let mut active: Option<ActiveProp> = None;
    let mut depth: usize = 0;

    fn resolve_qname<'a>(qname: &'a str, ns_stack: &[BTreeMap<String, String>]) -> (Option<String>, &'a str) {
        if let Some((prefix, local)) = qname.split_once(':') {
            for frame in ns_stack.iter().rev() {
                if let Some(uri) = frame.get(prefix) {
                    return (Some(uri.clone()), local);
                }
            }
            (None, local)
        } else {
            (None, qname)
        }
    }

    let mut buf = Vec::new();
    loop {
        let ev = reader.read_event_into(&mut buf)?;
        match ev {
            Event::Eof => break,
            Event::Start(ref e) => {
                depth += 1;
                let mut frame = BTreeMap::new();
                let mut attrs: Vec<(String, String)> = Vec::new();
                for attr in e.attributes().flatten() {
                    let key = String::from_utf8_lossy(attr.key.as_ref()).into_owned();
                    let val = attr
                        .normalized_value(XmlVersion::default())
                        .map(|c| c.into_owned())
                        .unwrap_or_else(|_| String::from_utf8_lossy(&attr.value).into_owned());
                    if let Some(prefix) = key.strip_prefix("xmlns:") {
                        frame.insert(prefix.to_owned(), val);
                    } else {
                        attrs.push((key, val));
                    }
                }
                ns_stack.push(frame);

                let qname_bytes = e.name();
                let qname = String::from_utf8_lossy(qname_bytes.as_ref()).into_owned();
                let (ns_uri, local) = resolve_qname(&qname, &ns_stack);

                // Extract attribute-form properties on rdf:Description (or any element when outside an active prop).
                if active.is_none() {
                    for (ak, av) in &attrs {
                        let (a_ns, a_local) = resolve_qname(ak, &ns_stack);
                        if a_ns.as_deref() == Some(CRS_NAMESPACE) {
                            values.insert(a_local.to_owned(), XmpValue::Text(av.clone()));
                        } else if a_ns.as_deref() == Some(OWN_NAMESPACE) && a_local == CRS_HASH_KEY {
                            mirume_crs_hash = Some(av.clone());
                        }
                    }

                    // Check if this element itself is a top-level `crs:*` or `mirume:crsHash` element.
                    if ns_uri.as_deref() == Some(CRS_NAMESPACE) {
                        let is_resource = attrs.iter().any(|(k, v)| {
                            let (ans, al) = resolve_qname(k, &ns_stack);
                            ans.as_deref() == Some(RDF_NAMESPACE) && al == "parseType" && v == "Resource"
                        });
                        active = Some(ActiveProp::Crs {
                            name: local.to_owned(),
                            depth,
                            text: String::new(),
                            in_seq: false,
                            in_li: false,
                            li_text: String::new(),
                            li_structured: false,
                            items: Vec::new(),
                            is_structured: is_resource,
                        });
                    } else if ns_uri.as_deref() == Some(OWN_NAMESPACE) && local == CRS_HASH_KEY {
                        active = Some(ActiveProp::MirumeHash { depth, text: String::new() });
                    }
                } else if let Some(ActiveProp::Crs {
                    depth: prop_depth,
                    in_seq,
                    in_li,
                    li_text,
                    li_structured,
                    is_structured,
                    ..
                }) = active.as_mut()
                {
                    if depth == *prop_depth + 1 {
                        if ns_uri.as_deref() == Some(RDF_NAMESPACE) && local == "Seq" {
                            *in_seq = true;
                        } else {
                            // rdf:Description, rdf:Bag, rdf:Alt, or structured nested child.
                            *is_structured = true;
                        }
                    } else if *in_seq && depth == *prop_depth + 2 {
                        if ns_uri.as_deref() == Some(RDF_NAMESPACE) && local == "li" {
                            let has_resource = attrs.iter().any(|(k, v)| {
                                let (ans, al) = resolve_qname(k, &ns_stack);
                                (ans.as_deref() == Some(RDF_NAMESPACE) && al == "parseType" && v == "Resource")
                                    || ans.as_deref() == Some(CRS_NAMESPACE)
                            });
                            *in_li = true;
                            li_text.clear();
                            *li_structured = has_resource;
                            if has_resource {
                                *is_structured = true;
                            }
                        } else {
                            *is_structured = true;
                        }
                    } else {
                        // Deeper child inside <rdf:li> (e.g. <rdf:Description> inside a mask sequence).
                        *li_structured = true;
                        *is_structured = true;
                    }
                }
            }
            Event::Empty(ref e) => {
                let mut frame = BTreeMap::new();
                let mut attrs: Vec<(String, String)> = Vec::new();
                for attr in e.attributes().flatten() {
                    let key = String::from_utf8_lossy(attr.key.as_ref()).into_owned();
                    let val = attr
                        .normalized_value(XmlVersion::default())
                        .map(|c| c.into_owned())
                        .unwrap_or_else(|_| String::from_utf8_lossy(&attr.value).into_owned());
                    if let Some(prefix) = key.strip_prefix("xmlns:") {
                        frame.insert(prefix.to_owned(), val);
                    } else {
                        attrs.push((key, val));
                    }
                }
                ns_stack.push(frame);

                let qname_bytes = e.name();
                let qname = String::from_utf8_lossy(qname_bytes.as_ref()).into_owned();
                let (ns_uri, local) = resolve_qname(&qname, &ns_stack);

                if active.is_none() {
                    for (ak, av) in &attrs {
                        let (a_ns, a_local) = resolve_qname(ak, &ns_stack);
                        if a_ns.as_deref() == Some(CRS_NAMESPACE) {
                            values.insert(a_local.to_owned(), XmpValue::Text(av.clone()));
                        } else if a_ns.as_deref() == Some(OWN_NAMESPACE) && a_local == CRS_HASH_KEY {
                            mirume_crs_hash = Some(av.clone());
                        }
                    }
                    if ns_uri.as_deref() == Some(CRS_NAMESPACE) {
                        if attrs.is_empty() {
                            values.insert(local.to_owned(), XmpValue::Text(String::new()));
                        } else {
                            structured_names.push(local.to_owned());
                        }
                    }
                } else if let Some(ActiveProp::Crs { is_structured, in_seq, items, depth: prop_depth, .. }) =
                    active.as_mut()
                {
                    if *in_seq && depth == *prop_depth + 1 && ns_uri.as_deref() == Some(RDF_NAMESPACE) && local == "li"
                    {
                        if attrs.is_empty() {
                            items.push(String::new());
                        } else {
                            *is_structured = true;
                        }
                    } else {
                        *is_structured = true;
                    }
                }

                ns_stack.pop();
            }
            Event::Text(ref e) => {
                if let Some(prop) = active.as_mut() {
                    let txt = e
                        .xml_content(XmlVersion::default())
                        .map(|c| c.into_owned())
                        .unwrap_or_else(|_| String::from_utf8_lossy(e.as_ref()).into_owned());
                    match prop {
                        ActiveProp::Crs { in_li, li_text, text, in_seq, .. } => {
                            if *in_li {
                                li_text.push_str(&txt);
                            } else if !*in_seq {
                                text.push_str(&txt);
                            }
                        }
                        ActiveProp::MirumeHash { text, .. } => {
                            text.push_str(&txt);
                        }
                    }
                }
            }
            Event::CData(ref e) => {
                if let Some(prop) = active.as_mut() {
                    let txt = String::from_utf8_lossy(e.as_ref()).into_owned();
                    match prop {
                        ActiveProp::Crs { in_li, li_text, text, in_seq, .. } => {
                            if *in_li {
                                li_text.push_str(&txt);
                            } else if !*in_seq {
                                text.push_str(&txt);
                            }
                        }
                        ActiveProp::MirumeHash { text, .. } => {
                            text.push_str(&txt);
                        }
                    }
                }
            }
            Event::End(_) => {
                let mut finish = false;
                if let Some(prop) = active.as_mut() {
                    match prop {
                        ActiveProp::Crs {
                            depth: prop_depth,
                            in_seq,
                            in_li,
                            li_text,
                            li_structured,
                            items,
                            ..
                        } => {
                            if depth == *prop_depth {
                                finish = true;
                            } else if *in_li && depth == *prop_depth + 2 {
                                if !*li_structured {
                                    items.push(std::mem::take(li_text));
                                }
                                *in_li = false;
                                *li_structured = false;
                            } else if *in_seq && depth == *prop_depth + 1 {
                                // Closing </rdf:Seq> — keep in_seq = true so finalizer knows it was a list!
                            }
                        }
                        ActiveProp::MirumeHash { depth: prop_depth, .. } => {
                            if depth == *prop_depth {
                                finish = true;
                            }
                        }
                    }
                }
                if finish && let Some(prop) = active.take() {
                    match prop {
                        ActiveProp::Crs { name, text, in_seq, items, is_structured, .. } => {
                            if is_structured {
                                structured_names.push(name);
                            } else if in_seq {
                                values.insert(name, XmpValue::List(items));
                            } else {
                                values.insert(name, XmpValue::Text(text));
                            }
                        }
                        ActiveProp::MirumeHash { text, .. } => {
                            let trimmed = text.trim().to_owned();
                            if !trimmed.is_empty() {
                                mirume_crs_hash = Some(trimmed);
                            }
                        }
                    }
                }
                if ns_stack.len() > 1 {
                    ns_stack.pop();
                }
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(ParsedXmp { values, structured_names, mirume_crs_hash })
}

/// Extracts all top-level text and ordered-list `crs:` develop properties from XMP bytes.
/// Structured `crs:` properties (masks, looks) are omitted, matching `XMPSidecar.developSettings`.
pub fn extract_crs_settings(xmp_bytes: &[u8]) -> Result<CrsValues, quick_xml::Error> {
    Ok(parse_xmp_crs(xmp_bytes)?.values)
}

/// Canonical string form of `crs:` values (`key=value` / `key=[a|b|c]`, sorted by key, `\n`-joined).
/// Matches Swift `XMPSidecar.canonical(_:)`.
pub fn canonical_crs(values: &CrsValues) -> String {
    let mut parts = Vec::with_capacity(values.len());
    for (key, value) in values {
        match value {
            XmpValue::Text(t) => parts.push(format!("{key}={t}")),
            XmpValue::List(items) => parts.push(format!("{key}=[{}]", items.join("|"))),
        }
    }
    parts.join("\n")
}

/// 16-byte truncated SHA-256 hex digest (32 lowercase hex chars), matching `XMPSidecar.hash`.
pub fn crs_hash(canonical: &str) -> String {
    let digest = Sha256::digest(canonical.as_bytes());
    mirume_core::team::hex_lower(&digest[..16])
}

/// Determines who owns the `crs:` develop settings in an XMP document by comparing
/// `mirume:crsHash` against the canonical `crs:` hash (`XMPSidecar.state(of:)`).
pub fn develop_state(xmp_bytes: &[u8]) -> Result<DevelopState, quick_xml::Error> {
    let parsed = parse_xmp_crs(xmp_bytes)?;
    if parsed.values.is_empty() && parsed.structured_names.is_empty() {
        return Ok(DevelopState::None);
    }
    let mut combined = parsed.values;
    let has_structured = !parsed.structured_names.is_empty();
    for name in parsed.structured_names {
        combined.insert(name, XmpValue::Text("\u{1}structured".to_owned()));
    }
    let mut canon = canonical_crs(&combined);
    if has_structured {
        canon = format!("\u{1}structured{canon}");
    }
    if parsed.mirume_crs_hash.as_deref() == Some(crs_hash(&canon).as_str()) {
        Ok(DevelopState::Ours)
    } else {
        Ok(DevelopState::Foreign)
    }
}

// ---- CRSImport: crs: values -> EditRecipe ----------------------------------------

const BAND_NAMES: [(ColorBand, &str); 8] = [
    (ColorBand::Red, "Red"),
    (ColorBand::Orange, "Orange"),
    (ColorBand::Yellow, "Yellow"),
    (ColorBand::Green, "Green"),
    (ColorBand::Cyan, "Aqua"),
    (ColorBand::Blue, "Blue"),
    (ColorBand::Purple, "Purple"),
    (ColorBand::Magenta, "Magenta"),
];

/// Converts Lightroom / ACR `crs:` develop settings into a normalized [`EditRecipe`].
///
/// Mirrors Swift `CRSImport.recipe(from:isRAW:orientation:)`.
pub fn recipe_from_crs(values: &CrsValues, is_raw: bool, orientation: Option<u16>) -> EditRecipe {
    let mut recipe = EditRecipe::default();

    // White balance (Kelvin is RAW-only in Lightroom).
    if is_raw
        && text(values, "WhiteBalance").as_deref() != Some("As Shot")
        && let Some(kelvin) = number(values, "Temperature")
    {
        recipe.white_balance = Some(WhiteBalance {
            temperature: Some(kelvin.clamp(WhiteBalance::TEMP_MIN, WhiteBalance::TEMP_MAX)),
            tint: number(values, "Tint").map(|t| t.clamp(WhiteBalance::TINT_MIN, WhiteBalance::TINT_MAX)),
        });
    }

    // Exposure, contrast, saturation.
    let mut exposure = Exposure::default();
    let mut touched = false;
    if let Some(v) = number(values, "Exposure2012") {
        exposure.exposure = v.clamp(-4.0, 4.0);
        touched = true;
    }
    if let Some(v) = number(values, "Contrast2012") {
        exposure.contrast = v.clamp(-100.0, 100.0);
        touched = true;
    }
    if let Some(v) = number(values, "Saturation") {
        exposure.saturation = v.clamp(-100.0, 100.0);
        touched = true;
    }
    if touched {
        recipe.exposure = Some(exposure);
    }

    // HDR: Lightroom Highlights2012 is sign-inverted vs Mirume/Capture One.
    let mut hdr = HighDynamicRange::default();
    touched = false;
    if let Some(v) = number(values, "Highlights2012") {
        hdr.highlights = (-v).clamp(-100.0, 100.0);
        touched = true;
    }
    if let Some(v) = number(values, "Shadows2012") {
        hdr.shadows = v.clamp(-100.0, 100.0);
        touched = true;
    }
    if let Some(v) = number(values, "Whites2012") {
        hdr.whites = v.clamp(-100.0, 100.0);
        touched = true;
    }
    if let Some(v) = number(values, "Blacks2012") {
        hdr.blacks = v.clamp(-100.0, 100.0);
        touched = true;
    }
    if touched {
        recipe.high_dynamic_range = Some(hdr);
    }

    // Clarity & Texture (structure).
    let mut clarity = Clarity::default();
    touched = false;
    if let Some(v) = number(values, "Clarity2012") {
        clarity.amount = v.clamp(-100.0, 100.0);
        touched = true;
    }
    if let Some(v) = number(values, "Texture") {
        clarity.structure = v.clamp(-100.0, 100.0);
        touched = true;
    }
    if touched {
        recipe.clarity = Some(clarity);
    }

    if let Some(v) = number(values, "Dehaze") {
        recipe.dehaze = Some(Dehaze { amount: v.clamp(-100.0, 100.0) });
    }

    recipe.set_curves(import_curves(values));
    recipe.color_editor = import_color_editor(values);

    let grayscale = flag(values, "ConvertToGrayscale").unwrap_or(false);
    recipe.color_balance = import_color_balance(values, !grayscale);
    if grayscale {
        recipe.black_and_white = Some(import_black_and_white(values));
    }

    import_detail(values, &mut recipe);
    import_optics(values, orientation, &mut recipe);

    recipe.normalized()
}

fn import_curves(values: &CrsValues) -> Option<Curves> {
    let mut curves = Curves::default();
    let mut any = false;
    for (key, target) in [
        ("ToneCurvePV2012", &mut curves.rgb),
        ("ToneCurvePV2012Red", &mut curves.red),
        ("ToneCurvePV2012Green", &mut curves.green),
        ("ToneCurvePV2012Blue", &mut curves.blue),
    ] {
        let Some(XmpValue::List(items)) = values.get(key) else { continue };
        let mut points: Vec<CurvePoint> = Vec::new();
        for item in items {
            let parts: Vec<&str> = item.split(',').map(str::trim).collect();
            if parts.len() != 2 {
                continue;
            }
            let (Ok(x), Ok(y)) = (parts[0].parse::<f64>(), parts[1].parse::<f64>()) else {
                continue;
            };
            if !x.is_finite() || !y.is_finite() {
                continue;
            }
            points.push(CurvePoint::new((x / 255.0).clamp(0.0, 1.0), (y / 255.0).clamp(0.0, 1.0)));
        }
        points.sort_by(|a, b| a.x.total_cmp(&b.x));
        let mut deduped: Vec<CurvePoint> = Vec::with_capacity(points.len());
        for pt in points {
            if deduped.last().is_none_or(|prev| pt.x > prev.x) {
                deduped.push(pt);
            }
        }
        if deduped.len() >= 2 {
            *target = deduped;
            any = true;
        }
    }
    any.then_some(curves)
}

fn import_color_editor(values: &CrsValues) -> Option<ColorEditor> {
    let mut editor = ColorEditor::default();
    for (band, name) in BAND_NAMES {
        let mut adj = ColorAdjustment::default();
        if let Some(v) = number(values, &format!("HueAdjustment{name}")) {
            adj.hue = v.clamp(-100.0, 100.0) / 100.0 * 30.0;
        }
        if let Some(v) = number(values, &format!("SaturationAdjustment{name}")) {
            adj.saturation = v.clamp(-100.0, 100.0);
        }
        if let Some(v) = number(values, &format!("LuminanceAdjustment{name}")) {
            adj.lightness = v.clamp(-100.0, 100.0);
        }
        editor.set_band(band, adj);
    }
    if editor.is_identity() { None } else { Some(editor) }
}

fn import_color_balance(values: &CrsValues, split_toning: bool) -> Option<ColorBalance> {
    let zone = |hue: &str, sat: &str, lum: &str| -> ColorBalanceZone {
        let mut z = ColorBalanceZone::default();
        if let Some(v) = number(values, hue) {
            z.hue = oklch_hue_from_hsl(v);
        }
        if let Some(v) = number(values, sat) {
            z.amount = v.clamp(0.0, 100.0);
        }
        if let Some(v) = number(values, lum) {
            z.lightness = v.clamp(-100.0, 100.0);
        }
        z
    };
    let mut balance = ColorBalance::default();
    if split_toning {
        balance.shadows = zone("SplitToningShadowHue", "SplitToningShadowSaturation", "ColorGradeShadowLum");
        balance.highlights = zone("SplitToningHighlightHue", "SplitToningHighlightSaturation", "ColorGradeHighlightLum");
    } else {
        if let Some(v) = number(values, "ColorGradeShadowLum") {
            balance.shadows.lightness = v.clamp(-100.0, 100.0);
        }
        if let Some(v) = number(values, "ColorGradeHighlightLum") {
            balance.highlights.lightness = v.clamp(-100.0, 100.0);
        }
    }
    balance.midtones = zone("ColorGradeMidtoneHue", "ColorGradeMidtoneSat", "ColorGradeMidtoneLum");
    balance.master = zone("ColorGradeGlobalHue", "ColorGradeGlobalSat", "ColorGradeGlobalLum");
    if balance.is_identity() { None } else { Some(balance) }
}

fn import_black_and_white(values: &CrsValues) -> BlackAndWhite {
    let mix = |name: &str| number(values, &format!("GrayMixer{name}")).unwrap_or(0.0).clamp(-100.0, 100.0);
    let mut mono = BlackAndWhite {
        enabled: true,
        red: mix("Red"),
        yellow: mix("Yellow"),
        green: mix("Green"),
        cyan: mix("Aqua"),
        blue: mix("Blue"),
        magenta: mix("Magenta"),
        ..Default::default()
    };
    if let Some(v) = number(values, "SplitToningHighlightSaturation") {
        mono.highlight_saturation = v.clamp(0.0, 100.0);
    }
    if let Some(v) = number(values, "SplitToningHighlightHue") {
        mono.highlight_hue = oklch_hue_from_hsl(v);
    }
    if let Some(v) = number(values, "SplitToningShadowSaturation") {
        mono.shadow_saturation = v.clamp(0.0, 100.0);
    }
    if let Some(v) = number(values, "SplitToningShadowHue") {
        mono.shadow_hue = oklch_hue_from_hsl(v);
    }
    mono
}

fn import_detail(values: &CrsValues, recipe: &mut EditRecipe) {
    if let Some(v) = number(values, "Sharpness")
        && v > 0.0
    {
        let mut s = Sharpening { amount: (v / 0.15).clamp(0.0, 1000.0), ..Default::default() };
        if let Some(r) = number(values, "SharpenRadius") {
            s.radius = r.clamp(Sharpening::RADIUS_MIN, Sharpening::RADIUS_MAX);
        }
        if let Some(m) = number(values, "SharpenEdgeMasking") {
            s.threshold = (m / 10.0).clamp(Sharpening::THRESHOLD_MIN, Sharpening::THRESHOLD_MAX);
        }
        recipe.sharpening = Some(s);
    }

    let mut noise = NoiseReduction::default();
    let mut touched = false;
    if let Some(v) = number(values, "LuminanceSmoothing") {
        noise.luminance = Some(v.clamp(0.0, 100.0));
        touched = true;
    }
    if let Some(v) = number(values, "ColorNoiseReduction") {
        noise.color = Some(v.clamp(0.0, 100.0));
        touched = true;
    }
    if let Some(v) = number(values, "LuminanceNoiseReductionDetail") {
        noise.detail = Some(v.clamp(0.0, 100.0));
        touched = true;
    }
    if touched {
        recipe.noise_reduction = Some(noise);
    }

    if let Some(v) = number(values, "GrainAmount")
        && v > 0.0
    {
        let granularity = number(values, "GrainSize").map_or(50.0, |s| s.clamp(0.0, 100.0));
        let roughness = number(values, "GrainFrequency").unwrap_or(25.0);
        let kind = if roughness < 32.5 {
            GrainKind::Fine
        } else if roughness < 57.5 {
            GrainKind::Soft
        } else {
            GrainKind::Harsh
        };
        recipe.set_grain_full(Some(GrainFull {
            kind,
            amount: v.clamp(0.0, 100.0),
            granularity,
            hardness: 0.0,
            seed: 0,
        }));
    }

    if let Some(v) = number(values, "DefringePurpleAmount")
        && v > 0.0
    {
        recipe.purple_fringe = Some(PurpleFringe { amount: (v * 5.0).clamp(0.0, 100.0) });
    }

    if let Some(amount) = number(values, "PostCropVignetteAmount") {
        let mut vf = VignetteFull { amount: amount.clamp(-100.0, 100.0), ..Default::default() };
        if let Some(v) = number(values, "PostCropVignetteMidpoint") {
            vf.midpoint = v.clamp(0.0, 100.0);
        }
        if let Some(v) = number(values, "PostCropVignetteRoundness") {
            vf.roundness = v.clamp(-100.0, 100.0);
        }
        if let Some(v) = number(values, "PostCropVignetteFeather") {
            vf.feather = v.clamp(0.0, 100.0);
        }
        recipe.set_vignette_full(Some(vf));
    }
}

fn import_optics(values: &CrsValues, orientation: Option<u16>, recipe: &mut EditRecipe) {
    let mut lens = LensCorrection::default();
    let mut touched = false;
    if let Some(v) = number(values, "LensManualDistortionAmount") {
        lens.distortion = v.clamp(-100.0, 100.0);
        touched = true;
    }
    if let Some(v) = number(values, "VignetteAmount") {
        lens.light_falloff = v.clamp(-100.0, 100.0);
        touched = true;
    }
    if touched {
        recipe.lens = Some(lens);
    }

    let mut keystone = Keystone::default();
    touched = false;
    if let Some(v) = number(values, "PerspectiveVertical") {
        keystone.vertical = v.clamp(-100.0, 100.0);
        touched = true;
    }
    if let Some(v) = number(values, "PerspectiveHorizontal") {
        keystone.horizontal = v.clamp(-100.0, 100.0);
        touched = true;
    }
    if touched {
        recipe.keystone = Some(keystone);
    }

    // Lightroom's crop is in the camera's unrotated frame: only import for upright files.
    if orientation.unwrap_or(1) != 1 {
        return;
    }
    let mut geom = Geometry::default();
    let mut framed = false;
    if let Some(angle) = number(values, "CropAngle")
        && angle.abs() >= 0.005
    {
        geom.angle = angle.clamp(-45.0, 45.0);
        framed = true;
    }
    if flag(values, "HasCrop").unwrap_or(false)
        && let (Some(top), Some(left), Some(bottom), Some(right)) = (
            number(values, "CropTop"),
            number(values, "CropLeft"),
            number(values, "CropBottom"),
            number(values, "CropRight"),
        )
    {
        let t = top.clamp(0.0, 1.0);
        let l = left.clamp(0.0, 1.0);
        let b = bottom.clamp(0.0, 1.0);
        let r = right.clamp(0.0, 1.0);
        if b - t > 0.001 && r - l > 0.001 {
            let rect = NormalizedRect::new(l, t, r - l, b - t);
            let whole = rect.x < 1e-4 && rect.y < 1e-4 && rect.width > 0.9999 && rect.height > 0.9999;
            if !whole {
                geom.crop = Some(rect);
                framed = true;
            }
        }
    }
    if framed {
        recipe.geometry = Some(geom);
    }
}

// ---- CRSMapping: EditRecipe -> crs: values ---------------------------------------

/// Converts a normalized [`EditRecipe`] into Lightroom / ACR `crs:` values
/// (inverse of [`recipe_from_crs`], ported from Swift `CRSMapping.swift`).
pub fn crs_values_from_recipe(recipe: &EditRecipe, is_raw: bool, orientation: Option<u16>) -> CrsValues {
    let recipe = recipe.normalized();
    if recipe.is_identity() {
        return CrsValues::new();
    }
    let mut v = CrsValues::new();
    v.insert("Version".into(), XmpValue::Text("15.0".into()));
    v.insert("ProcessVersion".into(), XmpValue::Text("11.0".into()));
    v.insert("HasSettings".into(), XmpValue::Text("True".into()));

    if is_raw
        && let Some(wb) = recipe.white_balance
        && let Some(temp) = wb.temperature
    {
        v.insert("WhiteBalance".into(), XmpValue::Text("Custom".into()));
        v.insert("Temperature".into(), fmt_int(temp));
        v.insert("Tint".into(), fmt_signed(wb.tint.unwrap_or(0.0)));
    }
    if let Some(exp) = recipe.exposure {
        if exp.exposure != 0.0 {
            v.insert("Exposure2012".into(), XmpValue::Text(format!("{:+.2}", exp.exposure)));
        }
        if exp.contrast != 0.0 {
            v.insert("Contrast2012".into(), fmt_signed(exp.contrast));
        }
        if exp.saturation != 0.0 {
            v.insert("Saturation".into(), fmt_signed(exp.saturation));
        }
    }
    if let Some(hdr) = recipe.high_dynamic_range {
        if hdr.highlights != 0.0 {
            v.insert("Highlights2012".into(), fmt_signed(-hdr.highlights));
        }
        if hdr.shadows != 0.0 {
            v.insert("Shadows2012".into(), fmt_signed(hdr.shadows));
        }
        if hdr.whites != 0.0 {
            v.insert("Whites2012".into(), fmt_signed(hdr.whites));
        }
        if hdr.blacks != 0.0 {
            v.insert("Blacks2012".into(), fmt_signed(hdr.blacks));
        }
    }
    if let Some(cl) = recipe.clarity {
        if cl.amount != 0.0 {
            v.insert("Clarity2012".into(), fmt_signed(cl.amount));
        }
        if cl.structure != 0.0 {
            v.insert("Texture".into(), fmt_signed(cl.structure));
        }
    }
    if let Some(dh) = recipe.dehaze
        && dh.amount != 0.0
    {
        v.insert("Dehaze".into(), fmt_signed(dh.amount));
    }

    if let Some(curves) = recipe.curves_all() {
        let mut any = false;
        for (key, list) in [
            ("ToneCurvePV2012", &curves.rgb),
            ("ToneCurvePV2012Red", &curves.red),
            ("ToneCurvePV2012Green", &curves.green),
            ("ToneCurvePV2012Blue", &curves.blue),
        ] {
            if !curve_points_are_identity(list) {
                let items = list
                    .iter()
                    .map(|p| format!("{}, {}", (p.x * 255.0).round() as i64, (p.y * 255.0).round() as i64))
                    .collect();
                v.insert(key.into(), XmpValue::List(items));
                any = true;
            }
        }
        if any {
            v.insert("ToneCurveName2012".into(), XmpValue::Text("Custom".into()));
        }
    }

    if let Some(ref editor) = recipe.color_editor {
        for (band, name) in BAND_NAMES {
            let adj = editor.band(band);
            if adj.is_identity() {
                continue;
            }
            v.insert(format!("HueAdjustment{name}"), fmt_signed(adj.hue / 30.0 * 100.0));
            v.insert(format!("SaturationAdjustment{name}"), fmt_signed(adj.saturation));
            v.insert(format!("LuminanceAdjustment{name}"), fmt_signed(adj.lightness));
        }
    }

    if let Some(balance) = recipe.color_balance
        && !balance.is_identity()
    {
        for (z, hue, sat, lum) in [
            (balance.shadows, "SplitToningShadowHue", "SplitToningShadowSaturation", "ColorGradeShadowLum"),
            (balance.highlights, "SplitToningHighlightHue", "SplitToningHighlightSaturation", "ColorGradeHighlightLum"),
            (balance.midtones, "ColorGradeMidtoneHue", "ColorGradeMidtoneSat", "ColorGradeMidtoneLum"),
            (balance.master, "ColorGradeGlobalHue", "ColorGradeGlobalSat", "ColorGradeGlobalLum"),
        ] {
            if !z.is_identity() {
                v.insert(hue.into(), fmt_int(hsl_hue_from_oklch(z.hue)));
                v.insert(sat.into(), fmt_int(z.amount));
                v.insert(lum.into(), fmt_signed(z.lightness));
            }
        }
        v.insert("ColorGradeBlending".into(), XmpValue::Text("50".into()));
    }

    if let Some(mono) = recipe.black_and_white
        && mono.enabled
    {
        v.insert("ConvertToGrayscale".into(), XmpValue::Text("True".into()));
        for (name, val) in [
            ("Red", mono.red),
            ("Orange", (mono.red + mono.yellow) / 2.0),
            ("Yellow", mono.yellow),
            ("Green", mono.green),
            ("Aqua", mono.cyan),
            ("Blue", mono.blue),
            ("Purple", (mono.blue + mono.magenta) / 2.0),
            ("Magenta", mono.magenta),
        ] {
            if val != 0.0 {
                v.insert(format!("GrayMixer{name}"), fmt_signed(val));
            }
        }
        if recipe.color_balance.is_none() {
            if mono.highlight_saturation > 0.0 {
                v.insert("SplitToningHighlightHue".into(), fmt_int(hsl_hue_from_oklch(mono.highlight_hue)));
                v.insert("SplitToningHighlightSaturation".into(), fmt_int(mono.highlight_saturation));
            }
            if mono.shadow_saturation > 0.0 {
                v.insert("SplitToningShadowHue".into(), fmt_int(hsl_hue_from_oklch(mono.shadow_hue)));
                v.insert("SplitToningShadowSaturation".into(), fmt_int(mono.shadow_saturation));
            }
        }
    }

    if let Some(s) = recipe.sharpening
        && s.amount > 0.0
    {
        v.insert("Sharpness".into(), fmt_int((s.amount * 0.15).min(150.0)));
        v.insert("SharpenRadius".into(), XmpValue::Text(format!("{:+.1}", s.radius.clamp(0.5, 3.0))));
        v.insert("SharpenDetail".into(), XmpValue::Text("25".into()));
        v.insert("SharpenEdgeMasking".into(), fmt_int((s.threshold * 10.0).min(100.0)));
    }
    if let Some(nr) = recipe.noise_reduction {
        if let Some(l) = nr.luminance {
            v.insert("LuminanceSmoothing".into(), fmt_int(l));
        }
        if let Some(c) = nr.color {
            v.insert("ColorNoiseReduction".into(), fmt_int(c));
        }
        if let Some(d) = nr.detail {
            v.insert("LuminanceNoiseReductionDetail".into(), fmt_int(d));
        }
    }
    if let Some(gf) = recipe.grain_full()
        && gf.amount > 0.0
    {
        v.insert("GrainAmount".into(), fmt_int(gf.amount));
        v.insert("GrainSize".into(), fmt_int(gf.granularity));
        let roughness = match gf.kind {
            GrainKind::Fine => 25.0,
            GrainKind::Soft => 40.0,
            GrainKind::Harsh => 75.0,
            GrainKind::Film => 50.0,
        };
        v.insert("GrainFrequency".into(), fmt_int(roughness));
    }
    if let Some(pf) = recipe.purple_fringe
        && pf.amount > 0.0
    {
        v.insert("DefringePurpleAmount".into(), fmt_int(pf.amount / 5.0));
        v.insert("DefringePurpleHueLo".into(), XmpValue::Text("30".into()));
        v.insert("DefringePurpleHueHi".into(), XmpValue::Text("70".into()));
    }
    if let Some(vf) = recipe.vignette_full()
        && !vf.is_identity()
    {
        v.insert("PostCropVignetteAmount".into(), fmt_signed(vf.amount));
        v.insert("PostCropVignetteMidpoint".into(), fmt_int(vf.midpoint));
        v.insert("PostCropVignetteRoundness".into(), fmt_signed(vf.roundness));
        v.insert("PostCropVignetteFeather".into(), fmt_int(vf.feather));
        v.insert("PostCropVignetteStyle".into(), XmpValue::Text("1".into()));
    }
    if let Some(lens) = recipe.lens {
        if lens.distortion != 0.0 {
            v.insert("LensManualDistortionAmount".into(), fmt_signed(lens.distortion));
        }
        if lens.light_falloff != 0.0 {
            v.insert("VignetteAmount".into(), fmt_signed(lens.light_falloff));
        }
    }
    if let Some(ks) = recipe.keystone
        && !ks.is_identity()
    {
        v.insert("PerspectiveUpright".into(), XmpValue::Text("0".into()));
        v.insert("PerspectiveVertical".into(), fmt_signed(ks.vertical));
        v.insert("PerspectiveHorizontal".into(), fmt_signed(ks.horizontal));
    }
    if let Some(g) = recipe.geometry
        && g.quarter_turns % 4 == 0
        && !g.flip_horizontal
        && !g.flip_vertical
        && orientation.unwrap_or(1) == 1
        && let Some(crop) = g.crop.or_else(|| (g.angle != 0.0).then_some(NormalizedRect::FULL))
    {
        v.insert("HasCrop".into(), XmpValue::Text("True".into()));
        v.insert("CropTop".into(), XmpValue::Text(format!("{:.6}", crop.y)));
        v.insert("CropLeft".into(), XmpValue::Text(format!("{:.6}", crop.x)));
        v.insert("CropBottom".into(), XmpValue::Text(format!("{:.6}", crop.y + crop.height)));
        v.insert("CropRight".into(), XmpValue::Text(format!("{:.6}", crop.x + crop.width)));
        v.insert("CropAngle".into(), XmpValue::Text(format!("{:.2}", g.angle)));
        v.insert("CropConstrainToWarp".into(), XmpValue::Text("1".into()));
    }

    v
}

// ---- Parsing & Hue conversion helpers --------------------------------------------

fn number(values: &CrsValues, key: &str) -> Option<f64> {
    let XmpValue::Text(raw) = values.get(key)? else { return None };
    let mut s = raw.trim().to_owned();
    if let Some(rest) = s.strip_prefix('+') {
        s = rest.to_owned();
    }
    if !s.contains('.') && s.matches(',').count() == 1 {
        s = s.replace(',', ".");
    }
    let v = s.parse::<f64>().ok()?;
    v.is_finite().then_some(v)
}

fn text(values: &CrsValues, key: &str) -> Option<String> {
    let XmpValue::Text(raw) = values.get(key)? else { return None };
    Some(raw.trim().to_owned())
}

fn flag(values: &CrsValues, key: &str) -> Option<bool> {
    match text(values, key)?.to_ascii_lowercase().as_str() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

fn fmt_signed(value: f64) -> XmpValue {
    let n = value.round() as i64;
    XmpValue::Text(if n > 0 { format!("+{n}") } else { format!("{n}") })
}

fn fmt_int(value: f64) -> XmpValue {
    XmpValue::Text(format!("{}", value.round() as i64))
}

/// Converts an OKLCh hue angle (degrees) to Lightroom's HSL hue angle (degrees),
/// matching `CRSMapping.hslHue(oklchHue:)` exactly.
pub fn hsl_hue_from_oklch(degrees: f64) -> f64 {
    let h = degrees * std::f64::consts::PI / 180.0;
    let l_val = 0.7;
    let c_val = 0.1;
    let a = c_val * h.cos();
    let b = c_val * h.sin();
    let l = (l_val + 0.3963377774 * a + 0.2158037573 * b).powi(3);
    let m = (l_val - 0.1055613458 * a - 0.0638541728 * b).powi(3);
    let s = (l_val - 0.0894841775 * a - 1.2914855480 * b).powi(3);
    let linear_r = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
    let linear_g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
    let linear_b = -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s;

    let encode = |x: f64| x.clamp(0.0, 1.0).powf(1.0 / 2.2);
    let (r, g, bl) = (encode(linear_r), encode(linear_g), encode(linear_b));
    let max_c = r.max(g).max(bl);
    let min_c = r.min(g).min(bl);
    let d = max_c - min_c;
    if d <= 1e-9 {
        return 0.0;
    }
    let mut hue = if (max_c - r).abs() <= 1e-12 {
        (g - bl) / d
    } else if (max_c - g).abs() <= 1e-12 {
        (bl - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    hue *= 60.0;
    if hue < 0.0 { hue + 360.0 } else { hue }
}

/// Inverts [`hsl_hue_from_oklch`] by quarter-degree table search, matching `CRSImport.oklchHue(forHSLHue:)`.
pub fn oklch_hue_from_hsl(hsl: f64) -> f64 {
    if !hsl.is_finite() {
        return 0.0;
    }
    static TABLE: OnceLock<Vec<f64>> = OnceLock::new();
    let table = TABLE.get_or_init(|| (0..1440).map(|i| hsl_hue_from_oklch(i as f64 / 4.0)).collect());
    let target = hsl.rem_euclid(360.0);
    let mut best = 0usize;
    let mut best_dist = f64::INFINITY;
    for (idx, &val) in table.iter().enumerate() {
        let d = (val - target).abs();
        let dist = d.min(360.0 - d);
        if dist < best_dist {
            best_dist = dist;
            best = idx;
        }
    }
    best as f64 / 4.0
}
