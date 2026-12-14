//! Non-destructive `.xmp` sidecar reading and surgical `quick-xml` rewriting
//! (CLAUDE.md invariant 3; mirrors `Sources/MirumeMedia/XMPSidecar.swift`).
//!
//! Ratings, color labels, `dc:subject` tags (+ `lr:hierarchicalSubject`
//! leaf-sync), and `mirume:crsHash` are written to `.xmp` sidecars **only**,
//! never embedded into source media files. Every foreign namespace, attribute,
//! and nested element (`crs:`, `exif:`, `tiff:`, `Iptc4xmpCore:`, `photoshop:`,
//! `aux:`, etc.) is streamed through untouched.

use std::collections::{BTreeMap, HashSet};
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};

use mirume_fsio::SourceFs;
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
use quick_xml::{Reader, Writer};
use sha2::{Digest, Sha256};

pub const XMP_NAMESPACE: &str = "http://ns.adobe.com/xap/1.0/";
pub const DC_NAMESPACE: &str = "http://purl.org/dc/elements/1.1/";
pub const LR_NAMESPACE: &str = "http://ns.adobe.com/lightroom/1.0/";
pub const CRS_NAMESPACE: &str = "http://ns.adobe.com/camera-raw-settings/1.0/";
pub const MIRUME_NAMESPACE: &str = "http://ns.laux.wtf/mirume/1.0/";
pub const RDF_NAMESPACE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

const MAX_XMP_BYTES: u64 = 4 * 1024 * 1024;

/// Metadata extracted from a single `.xmp` sidecar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SidecarMetadata {
    /// `-1` = rejected, `0..=5` = star rating.
    pub rating: Option<i8>,
    /// Color label name (e.g. `"Red"`, `"Yellow"`, `"Green"`, `"Blue"`, `"Purple"`).
    pub label: Option<String>,
    /// `dc:subject` keywords in file order.
    pub keywords: Vec<String>,
}

/// Extended metadata extracted from an `.xmp` sidecar, including
/// `lr:hierarchicalSubject` and `mirume:crsHash`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FullSidecarMetadata {
    pub rating: Option<i8>,
    pub label: Option<String>,
    pub keywords: Vec<String>,
    pub hierarchical_keywords: Option<Vec<String>>,
    pub crs_hash: Option<String>,
}

/// How to update `xmp:Label` in [`XmpPatch`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LabelPatch {
    /// Preserve any existing `xmp:Label` untouched.
    #[default]
    Keep,
    /// Explicitly remove any existing `xmp:Label`.
    Clear,
    /// Set `xmp:Label` to this value (trimmed; empty treated as [`Self::Clear`]).
    Set(String),
}

/// How to update `xmp:Rating` in [`XmpPatch`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RatingPatch {
    /// Preserve any existing `xmp:Rating` untouched.
    #[default]
    Keep,
    /// Explicitly remove any existing `xmp:Rating`.
    Clear,
    /// Set `xmp:Rating`: `-1` = rejected, `1..=5` = stars, `0` = clear rating.
    Set(i8),
}

/// How to update `mirume:crsHash` in [`XmpPatch`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CrsHashPatch {
    #[default]
    Keep,
    Clear,
    Set(String),
}

/// Surgical patch applied by [`merge_xmp`] / [`merge_metadata`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct XmpPatch {
    pub rating: RatingPatch,
    pub label: LabelPatch,
    /// `Some(tags)` replaces `dc:subject` (and leaf-syncs `lr:hierarchicalSubject`
    /// if present); `None` preserves existing keywords untouched.
    pub keywords: Option<Vec<String>>,
    pub crs_hash: CrsHashPatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XmpOutcome {
    Written,
    Unchanged,
    Disabled,
}

/// Explicit opt-in policy for writing `.xmp` sidecars beside source media.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidecarWritePolicy {
    /// Sidecar writing is off: nothing is written to disk.
    Disabled,
    /// User opted in to writing `.xmp` sidecars beside media files (never originals).
    Enabled,
}

#[derive(Debug)]
pub enum XmpError {
    Io(io::Error),
    InvalidTarget(PathBuf),
    InvalidRating(i8),
    Unreadable,
}

impl std::fmt::Display for XmpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::InvalidTarget(p) => write!(f, "refused: {} is not a valid .xmp sidecar path", p.display()),
            Self::InvalidRating(r) => write!(f, "rating {r} out of range (-1..=5)"),
            Self::Unreadable => write!(f, "sidecar is not valid UTF-8 XMP"),
        }
    }
}

impl std::error::Error for XmpError {}

impl From<io::Error> for XmpError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Resolves the sidecar path for `media`: prefers an existing `IMG_1234.xmp`
/// (Adobe naming), then an existing `IMG_1234.CR3.xmp`, else `IMG_1234.xmp`.
pub fn sidecar_path_for(media: &Path) -> PathBuf {
    let adobe = media.with_extension("xmp");
    if adobe.exists() {
        return adobe;
    }
    let mut full_os = media.as_os_str().to_os_string();
    full_os.push(".xmp");
    let full = PathBuf::from(full_os);
    if full.exists() {
        return full;
    }
    adobe
}

/// Reads an `.xmp` sidecar through read-only [`SourceFs`]. Returns `Ok(None)`
/// if no sidecar exists.
pub fn read_sidecar(fs: &dyn SourceFs, sidecar: &Path) -> Result<Option<SidecarMetadata>, XmpError> {
    let mut f = match fs.open(sidecar) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(XmpError::Io(e)),
    };
    let len = f.len()?;
    if len > MAX_XMP_BYTES {
        return Err(XmpError::Unreadable);
    }
    let mut buf = Vec::with_capacity(len as usize);
    f.read_to_end(&mut buf)?;
    let xml = String::from_utf8(buf).map_err(|_| XmpError::Unreadable)?;
    Ok(Some(parse_xmp(&xml)))
}

/// Parses `xmp:Rating`, `xmp:Label`, and `dc:subject` keywords from XMP XML
/// using `quick-xml` (handles both RDF attribute and child-element forms).
pub fn parse_xmp(xml: &str) -> SidecarMetadata {
    let full = parse_xmp_full(xml);
    SidecarMetadata { rating: full.rating, label: full.label, keywords: full.keywords }
}

/// Parses `xmp:Rating`, `xmp:Label`, `dc:subject`, `lr:hierarchicalSubject`,
/// and `mirume:crsHash` from XMP XML using `quick-xml`.
pub fn parse_xmp_full(xml: &str) -> FullSidecarMetadata {
    let mut reader = Reader::from_str(xml);
    let mut out = FullSidecarMetadata::default();

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ActiveProp {
        Rating,
        Label,
        CrsHash,
        DcSubject,
        LrHierarchical,
    }

    let mut active_prop: Option<ActiveProp> = None;
    let mut in_li = false;
    let mut text_buf = String::new();
    let mut saw_dc_li = false;
    let mut saw_lr_li = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                let is_start = matches!(xml.as_bytes().get(reader.buffer_position() as usize - 2), Some(&b) if b != b'/');
                let name_bytes = e.name().as_ref().to_vec();
                let qname = String::from_utf8_lossy(&name_bytes);

                // Inspect RDF attributes on `<rdf:Description ...>` (or any description element).
                for attr in e.attributes().flatten() {
                    let k = String::from_utf8_lossy(attr.key.as_ref());
                    let Ok(raw_val) = reader.decoder().decode(attr.value.as_ref()) else { continue };
                    let val = match quick_xml::escape::unescape(raw_val.as_ref()) {
                        Ok(u) => u.into_owned(),
                        Err(_) => raw_val.into_owned(),
                    };
                    let v = val.trim();
                    match k.as_ref() {
                        "xmp:Rating" => {
                            if let Ok(r) = v.parse::<i8>()
                                && (-1..=5).contains(&r)
                            {
                                out.rating = Some(r);
                            }
                        }
                        "xmp:Label" => {
                            if !v.is_empty() {
                                out.label = Some(v.to_owned());
                            }
                        }
                        "mirume:crsHash" if !v.is_empty() => {
                            out.crs_hash = Some(v.to_owned());
                        }
                        _ => {}
                    }
                }

                // Child-element form (only track text/children for non-self-closing Start tags).
                if is_start {
                    match qname.as_ref() {
                        "xmp:Rating" => {
                            active_prop = Some(ActiveProp::Rating);
                            text_buf.clear();
                        }
                        "xmp:Label" => {
                            active_prop = Some(ActiveProp::Label);
                            text_buf.clear();
                        }
                        "mirume:crsHash" => {
                            active_prop = Some(ActiveProp::CrsHash);
                            text_buf.clear();
                        }
                        "dc:subject" => {
                            active_prop = Some(ActiveProp::DcSubject);
                            saw_dc_li = false;
                            text_buf.clear();
                        }
                        "lr:hierarchicalSubject" => {
                            active_prop = Some(ActiveProp::LrHierarchical);
                            out.hierarchical_keywords.get_or_insert_with(Vec::new);
                            saw_lr_li = false;
                            text_buf.clear();
                        }
                        "rdf:li" if matches!(active_prop, Some(ActiveProp::DcSubject | ActiveProp::LrHierarchical)) => {
                            in_li = true;
                            text_buf.clear();
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if active_prop.is_some()
                    && let Ok(t) = e.decode()
                {
                    match quick_xml::escape::unescape(t.as_ref()) {
                        Ok(u) => text_buf.push_str(&u),
                        Err(_) => text_buf.push_str(&t),
                    }
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if active_prop.is_some()
                    && let Ok(name) = e.decode()
                {
                    match name.as_ref() {
                        "amp" => text_buf.push('&'),
                        "lt" => text_buf.push('<'),
                        "gt" => text_buf.push('>'),
                        "quot" => text_buf.push('"'),
                        "apos" => text_buf.push('\''),
                        other => {
                            if let Ok(Some(ch)) = e.resolve_char_ref() {
                                text_buf.push(ch);
                            } else {
                                text_buf.push('&');
                                text_buf.push_str(other);
                                text_buf.push(';');
                            }
                        }
                    }
                }
            }
            Ok(Event::CData(e)) => {
                if active_prop.is_some()
                    && let Ok(t) = std::str::from_utf8(e.as_ref())
                {
                    text_buf.push_str(t);
                }
            }
            Ok(Event::End(ref e)) => {
                let name_bytes = e.name().as_ref().to_vec();
                let qname = String::from_utf8_lossy(&name_bytes);
                match qname.as_ref() {
                    "rdf:li" if in_li => {
                        let val = text_buf.trim().to_owned();
                        if !val.is_empty() {
                            match active_prop {
                                Some(ActiveProp::DcSubject) => {
                                    saw_dc_li = true;
                                    out.keywords.push(val);
                                }
                                Some(ActiveProp::LrHierarchical) => {
                                    saw_lr_li = true;
                                    out.hierarchical_keywords.get_or_insert_with(Vec::new).push(val);
                                }
                                _ => {}
                            }
                        }
                        in_li = false;
                        text_buf.clear();
                    }
                    "xmp:Rating" if active_prop == Some(ActiveProp::Rating) => {
                        if let Ok(r) = text_buf.trim().parse::<i8>()
                            && (-1..=5).contains(&r)
                        {
                            out.rating = Some(r);
                        }
                        active_prop = None;
                        text_buf.clear();
                    }
                    "xmp:Label" if active_prop == Some(ActiveProp::Label) => {
                        let v = text_buf.trim().to_owned();
                        if !v.is_empty() {
                            out.label = Some(v);
                        }
                        active_prop = None;
                        text_buf.clear();
                    }
                    "mirume:crsHash" if active_prop == Some(ActiveProp::CrsHash) => {
                        let v = text_buf.trim().to_owned();
                        if !v.is_empty() {
                            out.crs_hash = Some(v);
                        }
                        active_prop = None;
                        text_buf.clear();
                    }
                    "dc:subject" if active_prop == Some(ActiveProp::DcSubject) => {
                        if !saw_dc_li {
                            let v = text_buf.trim().to_owned();
                            if !v.is_empty() {
                                out.keywords.push(v);
                            }
                        }
                        active_prop = None;
                        text_buf.clear();
                    }
                    "lr:hierarchicalSubject" if active_prop == Some(ActiveProp::LrHierarchical) => {
                        if !saw_lr_li {
                            let v = text_buf.trim().to_owned();
                            if !v.is_empty() {
                                out.hierarchical_keywords.get_or_insert_with(Vec::new).push(v);
                            }
                        }
                        active_prop = None;
                        text_buf.clear();
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    out
}

/// Computes the 16-byte lowercase hex `mirume:crsHash` digest over canonical
/// `crs:` develop key-value entries (matches Swift `XMPSidecar.hash`).
pub fn compute_crs_hash(entries: &BTreeMap<String, Vec<String>>) -> String {
    let mut canonical = String::new();
    for (idx, (k, vals)) in entries.iter().enumerate() {
        if idx > 0 {
            canonical.push('\n');
        }
        if vals.len() == 1 {
            canonical.push_str(&format!("{k}={}", vals[0]));
        } else {
            canonical.push_str(&format!("{k}=[{}]", vals.join("|")));
        }
    }
    let digest = Sha256::digest(canonical.as_bytes());
    digest[..16].iter().map(|b| format!("{b:02x}")).collect()
}

/// Surgically updates `xmp:Rating` (and optionally `xmp:Label`) in an XMP
/// string while preserving every foreign property AND preserving any existing
/// `xmp:Label` when `label` is `None`.
///
/// To explicitly clear an existing `xmp:Label`, use [`merge_metadata`] /
/// [`merge_xmp`] with [`LabelPatch::Clear`].
pub fn merge_rating(
    existing_xml: Option<&str>,
    rating: Option<i8>,
    label: Option<&str>,
) -> Result<Option<String>, XmpError> {
    let rating_patch = match rating {
        None => RatingPatch::Clear,
        Some(0) => RatingPatch::Set(0),
        Some(r) => RatingPatch::Set(r),
    };
    let label_patch = match label.map(str::trim).filter(|s| !s.is_empty()) {
        Some(l) => LabelPatch::Set(l.to_owned()),
        // Backwards-compatible & non-destructive: `None` preserves existing `xmp:Label`!
        None => LabelPatch::Keep,
    };
    merge_xmp(
        existing_xml,
        &XmpPatch { rating: rating_patch, label: label_patch, keywords: None, crs_hash: CrsHashPatch::Keep },
    )
}

/// Alias for [`merge_xmp`] supporting explicit `Rating`, `Label` (`Keep`/`Clear`/`Set`),
/// `dc:subject` (+ `lr:hierarchicalSubject` leaf-sync), and `mirume:crsHash`.
pub fn merge_metadata(existing_xml: Option<&str>, patch: &XmpPatch) -> Result<Option<String>, XmpError> {
    merge_xmp(existing_xml, patch)
}

/// Surgically merges `crs:` develop attributes + `mirume:crsHash` into an existing
/// `.xmp` sidecar (or creates a minimal valid XMP packet if `existing_xml` is `None`),
/// preserving EVERY foreign namespace, attribute, and child element (`iptc`, `exif`,
/// `tiff`, `xmpMM`, `dc:subject`, `xmp:Rating`, `xmp:Label`, Bridge metadata, etc.).
pub fn merge_crs_attributes(
    existing_xml: Option<&str>,
    crs_attrs: &[(&str, String)],
    crs_hash: &str,
) -> Result<String, XmpError> {
    let Some(xml) = existing_xml else {
        let mut attr_lines = String::new();
        for (k, v) in crs_attrs {
            attr_lines.push_str(&format!("\n    {k}=\"{}\"", escape_xml_attr(v)));
        }
        attr_lines.push_str(&format!("\n    mirume:crsHash=\"{}\"", escape_xml_attr(crs_hash)));
        return Ok(format!(
            "<?xpacket begin=\"\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
             <x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
              <rdf:RDF xmlns:rdf=\"{RDF_NAMESPACE}\">\n\
               <rdf:Description rdf:about=\"\"\n\
                 xmlns:crs=\"{CRS_NAMESPACE}\"\n\
                 xmlns:mirume=\"{MIRUME_NAMESPACE}\"{attr_lines}/>\n\
              </rdf:RDF>\n\
             </x:xmpmeta>\n\
             <?xpacket end=\"w\"?>"
        ));
    };

    let managed_keys: HashSet<&str> = crs_attrs.iter().map(|(k, _)| *k).collect();
    let mut reader = Reader::from_str(xml);
    let mut writer = Writer::new(Cursor::new(Vec::with_capacity(xml.len() + 512)));
    let mut found_desc = false;
    let mut desc_depth: usize = 0;
    let mut in_primary_desc = false;
    let mut skip_depth: usize = 0;
    let mut has_xmlns_crs = false;
    let mut has_xmlns_mirume = false;

    loop {
        let ev = reader.read_event().map_err(|_| XmpError::Unreadable)?;
        match ev {
            Event::Eof => break,
            Event::Start(ref e) => {
                if skip_depth > 0 {
                    skip_depth += 1;
                    continue;
                }
                let qname = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                for attr in e.attributes().flatten() {
                    match attr.key.as_ref() {
                        b"xmlns:crs" => has_xmlns_crs = true,
                        b"xmlns:mirume" => has_xmlns_mirume = true,
                        _ => {}
                    }
                }
                if !found_desc && qname == "rdf:Description" {
                    found_desc = true;
                    in_primary_desc = true;
                    desc_depth = 1;
                    let elem = build_crs_description_tag(
                        e,
                        &managed_keys,
                        crs_attrs,
                        crs_hash,
                        has_xmlns_crs,
                        has_xmlns_mirume,
                    );
                    writer.write_event(Event::Start(elem)).map_err(|_| XmpError::Unreadable)?;
                    continue;
                }
                if in_primary_desc {
                    if desc_depth == 1
                        && (managed_keys.contains(qname.as_str()) || qname == "mirume:crsHash")
                    {
                        skip_depth = 1;
                        continue;
                    }
                    desc_depth += 1;
                }
                writer.write_event(ev).map_err(|_| XmpError::Unreadable)?;
            }
            Event::Empty(ref e) => {
                if skip_depth > 0 {
                    continue;
                }
                let qname = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                for attr in e.attributes().flatten() {
                    match attr.key.as_ref() {
                        b"xmlns:crs" => has_xmlns_crs = true,
                        b"xmlns:mirume" => has_xmlns_mirume = true,
                        _ => {}
                    }
                }
                if !found_desc && qname == "rdf:Description" {
                    found_desc = true;
                    let elem = build_crs_description_tag(
                        e,
                        &managed_keys,
                        crs_attrs,
                        crs_hash,
                        has_xmlns_crs,
                        has_xmlns_mirume,
                    );
                    writer.write_event(Event::Empty(elem)).map_err(|_| XmpError::Unreadable)?;
                    continue;
                }
                if in_primary_desc
                    && desc_depth == 1
                    && (managed_keys.contains(qname.as_str()) || qname == "mirume:crsHash")
                {
                    continue;
                }
                writer.write_event(ev).map_err(|_| XmpError::Unreadable)?;
            }
            Event::End(_) => {
                if skip_depth > 0 {
                    skip_depth -= 1;
                    continue;
                }
                if in_primary_desc {
                    desc_depth -= 1;
                    if desc_depth == 0 {
                        in_primary_desc = false;
                    }
                }
                writer.write_event(ev).map_err(|_| XmpError::Unreadable)?;
            }
            other => {
                if skip_depth == 0 {
                    writer.write_event(other).map_err(|_| XmpError::Unreadable)?;
                }
            }
        }
    }
    if !found_desc {
        return Err(XmpError::Unreadable);
    }
    let bytes = writer.into_inner().into_inner();
    String::from_utf8(bytes).map_err(|_| XmpError::Unreadable)
}

fn build_crs_description_tag(
    orig: &BytesStart<'_>,
    managed_keys: &HashSet<&str>,
    crs_attrs: &[(&str, String)],
    crs_hash: &str,
    has_xmlns_crs: bool,
    has_xmlns_mirume: bool,
) -> BytesStart<'static> {
    let mut elem = BytesStart::new("rdf:Description");
    for attr in orig.attributes().flatten() {
        let k = attr.key.as_ref();
        let k_str = String::from_utf8_lossy(k);
        if managed_keys.contains(k_str.as_ref()) || k == b"mirume:crsHash" {
            continue;
        }
        elem.push_attribute((k, attr.value.as_ref()));
    }
    if !has_xmlns_crs {
        elem.push_attribute(("xmlns:crs", CRS_NAMESPACE));
    }
    if !has_xmlns_mirume {
        elem.push_attribute(("xmlns:mirume", MIRUME_NAMESPACE));
    }
    for (k, v) in crs_attrs {
        elem.push_attribute((*k, v.as_str()));
    }
    elem.push_attribute(("mirume:crsHash", crs_hash));
    elem
}

fn escape_xml_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Non-destructively merges `patch` into `existing_xml` via `quick-xml`,
/// preserving every foreign namespace, attribute, and element verbatim.
///
/// Returns `Ok(None)` when nothing would change (or when `existing_xml` is
/// `None` and the patch produces no properties, so an empty sidecar is never
/// created).
pub fn merge_xmp(existing_xml: Option<&str>, patch: &XmpPatch) -> Result<Option<String>, XmpError> {
    // Validate rating range (`-1..=5`).
    if let RatingPatch::Set(r) = patch.rating
        && !(-1..=5).contains(&r)
    {
        return Err(XmpError::InvalidRating(r));
    }

    let current = existing_xml.map(parse_xmp_full).unwrap_or_default();

    let next_rating: Option<i8> = match patch.rating {
        RatingPatch::Keep => current.rating,
        RatingPatch::Clear | RatingPatch::Set(0) => None,
        RatingPatch::Set(r) => Some(r),
    };
    let next_label: Option<String> = match &patch.label {
        LabelPatch::Keep => current.label.clone(),
        LabelPatch::Clear => None,
        LabelPatch::Set(s) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_owned())
        }
    };
    let next_keywords: Option<Vec<String>> = patch.keywords.as_ref().map(|kws| normalize_keywords(kws));
    let next_hierarchical: Option<Vec<String>> = match (&next_keywords, &current.hierarchical_keywords) {
        (Some(wanted), Some(existing_hier)) => Some(sync_hierarchical(existing_hier, wanted)),
        _ => None,
    };
    let next_crs_hash: Option<String> = match &patch.crs_hash {
        CrsHashPatch::Keep => current.crs_hash.clone(),
        CrsHashPatch::Clear => None,
        CrsHashPatch::Set(h) => {
            let t = h.trim();
            (!t.is_empty()).then(|| t.to_owned())
        }
    };

    let Some(xml) = existing_xml else {
        let has_kw = next_keywords.as_ref().is_some_and(|k| !k.is_empty());
        if next_rating.is_none() && next_label.is_none() && !has_kw && next_crs_hash.is_none() {
            return Ok(None);
        }
        return Ok(Some(build_new_xmp_document(
            next_rating,
            next_label.as_deref(),
            next_keywords.as_deref().unwrap_or(&[]),
            next_crs_hash.as_deref(),
        )?));
    };

    // Check no-op before touching the XML.
    let rating_changed = match patch.rating {
        RatingPatch::Keep => false,
        _ => current.rating != next_rating,
    };
    let label_changed = match patch.label {
        LabelPatch::Keep => false,
        _ => current.label != next_label,
    };
    let kw_changed = match &next_keywords {
        None => false,
        Some(wanted) => {
            let cur_set: HashSet<&str> = current.keywords.iter().map(String::as_str).collect();
            let want_set: HashSet<&str> = wanted.iter().map(String::as_str).collect();
            let hier_changed = match (&current.hierarchical_keywords, &next_hierarchical) {
                (Some(cur_h), Some(next_h)) => {
                    let a: HashSet<&str> = cur_h.iter().map(String::as_str).collect();
                    let b: HashSet<&str> = next_h.iter().map(String::as_str).collect();
                    a != b
                }
                _ => false,
            };
            cur_set != want_set || hier_changed
        }
    };
    let hash_changed = match patch.crs_hash {
        CrsHashPatch::Keep => false,
        _ => current.crs_hash != next_crs_hash,
    };

    if !rating_changed && !label_changed && !kw_changed && !hash_changed {
        return Ok(None);
    }

    rewrite_xmp_with_quick_xml(
        xml,
        rating_changed,
        next_rating,
        label_changed,
        next_label.as_deref(),
        kw_changed,
        next_keywords.as_deref(),
        next_hierarchical.as_deref(),
        hash_changed,
        next_crs_hash.as_deref(),
    )
    .map(Some)
}

#[allow(clippy::too_many_arguments)]
fn rewrite_xmp_with_quick_xml(
    xml: &str,
    rating_changed: bool,
    next_rating: Option<i8>,
    label_changed: bool,
    next_label: Option<&str>,
    kw_changed: bool,
    next_keywords: Option<&[String]>,
    next_hierarchical: Option<&[String]>,
    hash_changed: bool,
    next_crs_hash: Option<&str>,
) -> Result<String, XmpError> {
    let mut reader = Reader::from_str(xml);
    let mut writer = Writer::new(Cursor::new(Vec::with_capacity(xml.len() + 256)));

    let mut found_desc = false;
    let mut desc_depth: usize = 0;
    let mut in_primary_desc = false;
    let mut skip_depth: usize = 0;

    // Track namespace prefixes already declared in scope (e.g. on <rdf:RDF> or <rdf:Description>).
    let mut has_xmlns_xmp = false;
    let mut has_xmlns_dc = false;
    let mut has_xmlns_lr = false;
    let mut has_xmlns_mirume = false;

    loop {
        let ev = reader.read_event().map_err(|_| XmpError::Unreadable)?;
        match ev {
            Event::Eof => break,
            Event::Start(ref e) => {
                if skip_depth > 0 {
                    skip_depth += 1;
                    continue;
                }
                let qname = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                record_namespaces(e, &mut has_xmlns_xmp, &mut has_xmlns_dc, &mut has_xmlns_lr, &mut has_xmlns_mirume);

                if !found_desc && qname == "rdf:Description" {
                    found_desc = true;
                    in_primary_desc = true;
                    desc_depth = 1;
                    let elem = build_updated_description_tag(
                        e,
                        rating_changed,
                        next_rating,
                        label_changed,
                        next_label,
                        kw_changed,
                        next_keywords,
                        next_hierarchical,
                        hash_changed,
                        next_crs_hash,
                        has_xmlns_xmp,
                        has_xmlns_dc,
                        has_xmlns_lr,
                        has_xmlns_mirume,
                    );
                    writer.write_event(Event::Start(elem)).map_err(|_| XmpError::Unreadable)?;
                    continue;
                }

                if in_primary_desc {
                    if desc_depth == 1
                        && should_strip_child_element(
                            &qname,
                            rating_changed,
                            label_changed,
                            kw_changed,
                            next_hierarchical.is_some(),
                            hash_changed,
                        )
                    {
                        skip_depth = 1;
                        continue;
                    }
                    desc_depth += 1;
                }

                writer.write_event(ev).map_err(|_| XmpError::Unreadable)?;
            }
            Event::Empty(ref e) => {
                if skip_depth > 0 {
                    continue;
                }
                let qname = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                record_namespaces(e, &mut has_xmlns_xmp, &mut has_xmlns_dc, &mut has_xmlns_lr, &mut has_xmlns_mirume);

                if !found_desc && qname == "rdf:Description" {
                    found_desc = true;
                    let elem = build_updated_description_tag(
                        e,
                        rating_changed,
                        next_rating,
                        label_changed,
                        next_label,
                        kw_changed,
                        next_keywords,
                        next_hierarchical,
                        hash_changed,
                        next_crs_hash,
                        has_xmlns_xmp,
                        has_xmlns_dc,
                        has_xmlns_lr,
                        has_xmlns_mirume,
                    );
                    let needs_children = (kw_changed && next_keywords.is_some_and(|k| !k.is_empty()))
                        || (kw_changed && next_hierarchical.is_some_and(|h| !h.is_empty()));
                    if needs_children {
                        writer.write_event(Event::Start(elem)).map_err(|_| XmpError::Unreadable)?;
                        write_keyword_bags(&mut writer, next_keywords, next_hierarchical)?;
                        writer
                            .write_event(Event::End(BytesEnd::new("rdf:Description")))
                            .map_err(|_| XmpError::Unreadable)?;
                    } else {
                        writer.write_event(Event::Empty(elem)).map_err(|_| XmpError::Unreadable)?;
                    }
                    continue;
                }

                if in_primary_desc
                    && desc_depth == 1
                    && should_strip_child_element(
                        &qname,
                        rating_changed,
                        label_changed,
                        kw_changed,
                        next_hierarchical.is_some(),
                        hash_changed,
                    )
                {
                    continue;
                }

                writer.write_event(ev).map_err(|_| XmpError::Unreadable)?;
            }
            Event::End(ref e) => {
                if skip_depth > 0 {
                    skip_depth -= 1;
                    continue;
                }
                if in_primary_desc {
                    desc_depth -= 1;
                    if desc_depth == 0 {
                        if kw_changed {
                            write_keyword_bags(&mut writer, next_keywords, next_hierarchical)?;
                        }
                        in_primary_desc = false;
                    }
                }
                let _ = e;
                writer.write_event(ev).map_err(|_| XmpError::Unreadable)?;
            }
            other => {
                if skip_depth == 0 {
                    writer.write_event(other).map_err(|_| XmpError::Unreadable)?;
                }
            }
        }
    }

    if !found_desc {
        return Err(XmpError::Unreadable);
    }
    let bytes = writer.into_inner().into_inner();
    String::from_utf8(bytes).map_err(|_| XmpError::Unreadable)
}

fn record_namespaces(e: &BytesStart<'_>, xmp: &mut bool, dc: &mut bool, lr: &mut bool, mirume: &mut bool) {
    for attr in e.attributes().flatten() {
        match attr.key.as_ref() {
            b"xmlns:xmp" => *xmp = true,
            b"xmlns:dc" => *dc = true,
            b"xmlns:lr" => *lr = true,
            b"xmlns:mirume" => *mirume = true,
            _ => {}
        }
    }
}

fn should_strip_child_element(
    qname: &str,
    rating_changed: bool,
    label_changed: bool,
    kw_changed: bool,
    sync_lr: bool,
    hash_changed: bool,
) -> bool {
    (rating_changed && qname == "xmp:Rating")
        || (label_changed && qname == "xmp:Label")
        || (kw_changed && qname == "dc:subject")
        || (kw_changed && sync_lr && qname == "lr:hierarchicalSubject")
        || (hash_changed && qname == "mirume:crsHash")
}

#[allow(clippy::too_many_arguments)]
fn build_updated_description_tag(
    orig: &BytesStart<'_>,
    rating_changed: bool,
    next_rating: Option<i8>,
    label_changed: bool,
    next_label: Option<&str>,
    kw_changed: bool,
    next_keywords: Option<&[String]>,
    next_hierarchical: Option<&[String]>,
    hash_changed: bool,
    next_crs_hash: Option<&str>,
    has_xmlns_xmp: bool,
    has_xmlns_dc: bool,
    has_xmlns_lr: bool,
    has_xmlns_mirume: bool,
) -> BytesStart<'static> {
    let mut elem = BytesStart::new("rdf:Description");
    for attr in orig.attributes().flatten() {
        let k = attr.key.as_ref();
        if (rating_changed && k == b"xmp:Rating")
            || (label_changed && k == b"xmp:Label")
            || (hash_changed && k == b"mirume:crsHash")
        {
            continue;
        }
        elem.push_attribute((k, attr.value.as_ref()));
    }

    let need_xmp = (rating_changed && next_rating.is_some()) || (label_changed && next_label.is_some());
    if need_xmp && !has_xmlns_xmp {
        elem.push_attribute(("xmlns:xmp", XMP_NAMESPACE));
    }
    if kw_changed && next_keywords.is_some_and(|k| !k.is_empty()) && !has_xmlns_dc {
        elem.push_attribute(("xmlns:dc", DC_NAMESPACE));
    }
    if kw_changed && next_hierarchical.is_some_and(|h| !h.is_empty()) && !has_xmlns_lr {
        elem.push_attribute(("xmlns:lr", LR_NAMESPACE));
    }
    if hash_changed && next_crs_hash.is_some() && !has_xmlns_mirume {
        elem.push_attribute(("xmlns:mirume", MIRUME_NAMESPACE));
    }

    if rating_changed && let Some(r) = next_rating {
        let s = r.to_string();
        elem.push_attribute(("xmp:Rating", s.as_str()));
    }
    if label_changed && let Some(l) = next_label {
        elem.push_attribute(("xmp:Label", l));
    }
    if hash_changed && let Some(h) = next_crs_hash {
        elem.push_attribute(("mirume:crsHash", h));
    }
    elem
}

fn write_keyword_bags(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    keywords: Option<&[String]>,
    hierarchical: Option<&[String]>,
) -> Result<(), XmpError> {
    if let Some(kws) = keywords
        && !kws.is_empty()
    {
        write_rdf_bag(writer, "dc:subject", kws)?;
    }
    if let Some(hier) = hierarchical
        && !hier.is_empty()
    {
        write_rdf_bag(writer, "lr:hierarchicalSubject", hier)?;
    }
    Ok(())
}

fn write_rdf_bag(writer: &mut Writer<Cursor<Vec<u8>>>, prop_name: &str, items: &[String]) -> Result<(), XmpError> {
    writer
        .write_event(Event::Text(BytesText::new("\n   ")))
        .map_err(|_| XmpError::Unreadable)?;
    writer
        .write_event(Event::Start(BytesStart::new(prop_name)))
        .map_err(|_| XmpError::Unreadable)?;
    writer
        .write_event(Event::Text(BytesText::new("\n    ")))
        .map_err(|_| XmpError::Unreadable)?;
    writer
        .write_event(Event::Start(BytesStart::new("rdf:Bag")))
        .map_err(|_| XmpError::Unreadable)?;
    for item in items {
        writer
            .write_event(Event::Text(BytesText::new("\n     ")))
            .map_err(|_| XmpError::Unreadable)?;
        writer
            .write_event(Event::Start(BytesStart::new("rdf:li")))
            .map_err(|_| XmpError::Unreadable)?;
        writer
            .write_event(Event::Text(BytesText::new(item)))
            .map_err(|_| XmpError::Unreadable)?;
        writer
            .write_event(Event::End(BytesEnd::new("rdf:li")))
            .map_err(|_| XmpError::Unreadable)?;
    }
    writer
        .write_event(Event::Text(BytesText::new("\n    ")))
        .map_err(|_| XmpError::Unreadable)?;
    writer
        .write_event(Event::End(BytesEnd::new("rdf:Bag")))
        .map_err(|_| XmpError::Unreadable)?;
    writer
        .write_event(Event::Text(BytesText::new("\n   ")))
        .map_err(|_| XmpError::Unreadable)?;
    writer
        .write_event(Event::End(BytesEnd::new(prop_name)))
        .map_err(|_| XmpError::Unreadable)?;
    writer
        .write_event(Event::Text(BytesText::new("\n  ")))
        .map_err(|_| XmpError::Unreadable)?;
    Ok(())
}

fn build_new_xmp_document(
    rating: Option<i8>,
    label: Option<&str>,
    keywords: &[String],
    crs_hash: Option<&str>,
) -> Result<String, XmpError> {
    let mut writer = Writer::new(Cursor::new(Vec::new()));

    let mut xmpmeta = BytesStart::new("x:xmpmeta");
    xmpmeta.push_attribute(("xmlns:x", "adobe:ns:meta/"));
    xmpmeta.push_attribute(("x:xmptk", "Mirume"));
    writer.write_event(Event::Start(xmpmeta)).map_err(|_| XmpError::Unreadable)?;
    writer.write_event(Event::Text(BytesText::new("\n "))).map_err(|_| XmpError::Unreadable)?;

    let mut rdf = BytesStart::new("rdf:RDF");
    rdf.push_attribute(("xmlns:rdf", RDF_NAMESPACE));
    writer.write_event(Event::Start(rdf)).map_err(|_| XmpError::Unreadable)?;
    writer.write_event(Event::Text(BytesText::new("\n  "))).map_err(|_| XmpError::Unreadable)?;

    let mut desc = BytesStart::new("rdf:Description");
    desc.push_attribute(("rdf:about", ""));
    if rating.is_some() || label.is_some() {
        desc.push_attribute(("xmlns:xmp", XMP_NAMESPACE));
    }
    if !keywords.is_empty() {
        desc.push_attribute(("xmlns:dc", DC_NAMESPACE));
    }
    if crs_hash.is_some() {
        desc.push_attribute(("xmlns:mirume", MIRUME_NAMESPACE));
    }
    if let Some(r) = rating {
        let s = r.to_string();
        desc.push_attribute(("xmp:Rating", s.as_str()));
    }
    if let Some(l) = label {
        desc.push_attribute(("xmp:Label", l));
    }
    if let Some(h) = crs_hash {
        desc.push_attribute(("mirume:crsHash", h));
    }

    if keywords.is_empty() {
        writer.write_event(Event::Empty(desc)).map_err(|_| XmpError::Unreadable)?;
    } else {
        writer.write_event(Event::Start(desc)).map_err(|_| XmpError::Unreadable)?;
        write_rdf_bag(&mut writer, "dc:subject", keywords)?;
        writer
            .write_event(Event::End(BytesEnd::new("rdf:Description")))
            .map_err(|_| XmpError::Unreadable)?;
    }

    writer.write_event(Event::Text(BytesText::new("\n "))).map_err(|_| XmpError::Unreadable)?;
    writer
        .write_event(Event::End(BytesEnd::new("rdf:RDF")))
        .map_err(|_| XmpError::Unreadable)?;
    writer.write_event(Event::Text(BytesText::new("\n"))).map_err(|_| XmpError::Unreadable)?;
    writer
        .write_event(Event::End(BytesEnd::new("x:xmpmeta")))
        .map_err(|_| XmpError::Unreadable)?;
    writer.write_event(Event::Text(BytesText::new("\n"))).map_err(|_| XmpError::Unreadable)?;

    String::from_utf8(writer.into_inner().into_inner()).map_err(|_| XmpError::Unreadable)
}

fn normalize_keywords(keywords: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for kw in keywords {
        let trimmed = kw.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    out.sort();
    out
}

/// Keeps existing Lightroom/C1 hierarchical paths whose leaf tag is still in
/// `wanted`, drops removed leaves, and appends newly added flat tags.
pub fn sync_hierarchical(existing: &[String], wanted: &[String]) -> Vec<String> {
    if wanted.is_empty() {
        return Vec::new();
    }
    let wanted_lower: HashSet<String> = wanted.iter().map(|s| s.to_lowercase()).collect();
    let mut kept = Vec::new();
    let mut covered = HashSet::new();
    for entry in existing {
        let leaf = entry.rsplit('|').next().map(str::trim).unwrap_or(entry);
        let key = leaf.to_lowercase();
        if wanted_lower.contains(&key) {
            kept.push(entry.clone());
            covered.insert(key);
        }
    }
    for kw in wanted {
        if !covered.contains(&kw.to_lowercase()) {
            kept.push(kw.clone());
        }
    }
    normalize_keywords(&kept)
}

/// Writes `rating` and `label` to `media`'s `.xmp` sidecar atomically.
///
/// Enforces invariant 3: never touches `media`, refuses non-`.xmp` targets,
/// respects [`SidecarWritePolicy`], writes to a sibling temporary file via
/// `create_new`, fsyncs, and renames atomically.
pub fn write_rating(
    media: &Path,
    rating: Option<i8>,
    label: Option<&str>,
    policy: SidecarWritePolicy,
) -> Result<XmpOutcome, XmpError> {
    if policy == SidecarWritePolicy::Disabled {
        return Ok(XmpOutcome::Disabled);
    }
    let sidecar = sidecar_path_for(media);
    let is_xmp = sidecar.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("xmp"));
    if !is_xmp || sidecar == media {
        return Err(XmpError::InvalidTarget(sidecar));
    }
    if let (Ok(cm), Ok(cs)) = (media.canonicalize(), sidecar.canonicalize())
        && cm == cs
    {
        return Err(XmpError::InvalidTarget(sidecar));
    }

    let existing = match std::fs::read(&sidecar) {
        Ok(bytes) => {
            if bytes.len() as u64 > MAX_XMP_BYTES {
                return Err(XmpError::Unreadable);
            }
            Some(String::from_utf8(bytes).map_err(|_| XmpError::Unreadable)?)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(XmpError::Io(e)),
    };

    let Some(updated) = merge_rating(existing.as_deref(), rating, label)? else {
        return Ok(XmpOutcome::Unchanged);
    };

    let parent = sidecar.parent().ok_or_else(|| XmpError::InvalidTarget(sidecar.clone()))?;
    let name = sidecar.file_name().and_then(|n| n.to_str()).ok_or_else(|| XmpError::InvalidTarget(sidecar.clone()))?;
    let tmp = parent.join(format!(".{name}.mirume-xmp-{}", std::process::id()));

    {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        if let Err(e) = f.write_all(updated.as_bytes()).and_then(|()| f.sync_all()) {
            drop(f);
            let _ = std::fs::remove_file(&tmp);
            return Err(XmpError::Io(e));
        }
    }
    if let Err(e) = std::fs::rename(&tmp, &sidecar) {
        let _ = std::fs::remove_file(&tmp);
        return Err(XmpError::Io(e));
    }
    Ok(XmpOutcome::Written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirume_fsio::LocalFs;

    const LIGHTROOM_XMP: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Adobe XMP Core 7.0">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
   xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
   xmlns:dc="http://purl.org/dc/elements/1.1/"
   xmlns:lr="http://ns.adobe.com/lightroom/1.0/"
   xmlns:xmp="http://ns.adobe.com/xap/1.0/"
   crs:Exposure2012="+0.50"
   crs:Contrast2012="+12"
   xmp:Rating="3"
   xmp:Label="Red">
   <dc:subject>
    <rdf:Bag>
     <rdf:li>Hafen</rdf:li>
     <rdf:li>Winter</rdf:li>
    </rdf:Bag>
   </dc:subject>
   <lr:hierarchicalSubject>
    <rdf:Bag>
     <rdf:li>Places|Hamburg|Hafen</rdf:li>
     <rdf:li>Seasons|Winter</rdf:li>
    </rdf:Bag>
   </lr:hierarchicalSubject>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
"#;

    #[test]
    fn merge_rating_preserves_existing_label_and_foreign_crs_properties() {
        let meta = parse_xmp(LIGHTROOM_XMP);
        assert_eq!(meta.rating, Some(3));
        assert_eq!(meta.label.as_deref(), Some("Red"));
        assert_eq!(meta.keywords, ["Hafen", "Winter"]);

        // Passing `label: None` to `merge_rating` MUST preserve existing `xmp:Label="Red"`!
        let updated = merge_rating(Some(LIGHTROOM_XMP), Some(5), None).expect("merge").expect("changed");
        assert!(updated.contains("crs:Exposure2012=\"+0.50\""));
        assert!(updated.contains("crs:Contrast2012=\"+12\""));
        assert!(updated.contains("<rdf:li>Hafen</rdf:li>"));
        let reparsed = parse_xmp(&updated);
        assert_eq!(reparsed.rating, Some(5));
        assert_eq!(reparsed.label.as_deref(), Some("Red"), "label: None must NOT wipe existing xmp:Label");
        assert_eq!(reparsed.keywords, ["Hafen", "Winter"]);

        // No-op returns None.
        assert!(merge_rating(Some(&updated), Some(5), None).expect("noop").is_none());
    }

    #[test]
    fn merge_xmp_handles_child_elements_label_clear_keywords_leaf_sync_and_crs_hash() {
        // Child-element form input.
        let child_form = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:Exposure2012="+1.00">
   <xmp:Rating>2</xmp:Rating>
   <xmp:Label>Yellow</xmp:Label>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#;

        let parsed = parse_xmp(child_form);
        assert_eq!(parsed.rating, Some(2));
        assert_eq!(parsed.label.as_deref(), Some("Yellow"));

        // Explicitly clear label, set rating = -1 (rejected), set crsHash.
        let patched = merge_xmp(
            Some(child_form),
            &XmpPatch {
                rating: RatingPatch::Set(-1),
                label: LabelPatch::Clear,
                keywords: None,
                crs_hash: CrsHashPatch::Set("0123456789abcdef0123456789abcdef".into()),
            },
        )
        .expect("patch")
        .expect("changed");
        assert!(patched.contains("crs:Exposure2012=\"+1.00\""));
        assert!(!patched.contains("Yellow"));
        let full = parse_xmp_full(&patched);
        assert_eq!(full.rating, Some(-1));
        assert_eq!(full.label, None);
        assert_eq!(full.crs_hash.as_deref(), Some("0123456789abcdef0123456789abcdef"));

        // Setting rating = 0 clears xmp:Rating.
        let cleared = merge_xmp(
            Some(&patched),
            &XmpPatch { rating: RatingPatch::Set(0), ..XmpPatch::default() },
        )
        .expect("clear rating")
        .expect("changed");
        assert_eq!(parse_xmp(&cleared).rating, None);

        // Leaf-sync `lr:hierarchicalSubject` when updating `dc:subject`:
        // drop `Winter`, keep `Hafen` (preserving `Places|Hamburg|Hafen`), add `Night`.
        let kw_patched = merge_metadata(
            Some(LIGHTROOM_XMP),
            &XmpPatch {
                keywords: Some(vec!["Hafen".into(), "Night".into()]),
                ..XmpPatch::default()
            },
        )
        .expect("kw patch")
        .expect("changed");
        let full_kw = parse_xmp_full(&kw_patched);
        assert_eq!(full_kw.keywords, vec!["Hafen", "Night"]);
        assert_eq!(
            full_kw.hierarchical_keywords.as_deref(),
            Some(&["Night".to_owned(), "Places|Hamburg|Hafen".to_owned()][..])
        );
        assert!(kw_patched.contains("crs:Exposure2012=\"+0.50\""));
    }

    #[test]
    fn writes_new_sidecar_without_touching_original_media() {
        let dir = tempfile::tempdir().expect("tempdir");
        let raw = dir.path().join("IMG_0001.ARW");
        std::fs::write(&raw, b"ORIGINAL-RAW-BYTES").expect("write raw");

        assert_eq!(write_rating(&raw, Some(4), None, SidecarWritePolicy::Disabled).expect("dis"), XmpOutcome::Disabled);
        assert!(!dir.path().join("IMG_0001.xmp").exists());

        assert_eq!(write_rating(&raw, None, None, SidecarWritePolicy::Enabled).expect("empty"), XmpOutcome::Unchanged);
        assert!(!dir.path().join("IMG_0001.xmp").exists());

        assert_eq!(
            write_rating(&raw, Some(4), Some("Green"), SidecarWritePolicy::Enabled).expect("write"),
            XmpOutcome::Written
        );
        assert_eq!(std::fs::read(&raw).expect("read raw"), b"ORIGINAL-RAW-BYTES");

        let read_back = read_sidecar(&LocalFs, &dir.path().join("IMG_0001.xmp")).expect("read").expect("some");
        assert_eq!(read_back.rating, Some(4));
        assert_eq!(read_back.label.as_deref(), Some("Green"));
    }
}
