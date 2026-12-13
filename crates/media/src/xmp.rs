//! `.xmp` sidecar reading and surgical atomic writing (CLAUDE.md invariant 3).
//!
//! Ratings and color labels are written to `.xmp` sidecars **only**, never
//! embedded into source media files. When updating an existing sidecar
//! (Lightroom, Capture One, Bridge, darktable, Immich), every foreign property
//! (`crs:`, `dc:subject`, `lr:hierarchicalSubject`, IPTC, EXIF) is preserved
//! untouched.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use mirume_fsio::SourceFs;

pub const XMP_NAMESPACE: &str = "http://ns.adobe.com/xap/1.0/";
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

/// Parses `xmp:Rating`, `xmp:Label`, and `dc:subject` keywords from XMP XML.
pub fn parse_xmp(xml: &str) -> SidecarMetadata {
    let rating = extract_prop(xml, "xmp:Rating")
        .and_then(|s| s.trim().parse::<i8>().ok())
        .filter(|r| (-1..=5).contains(r));
    let label = extract_prop(xml, "xmp:Label")
        .map(|s| xml_unescape(s.trim()))
        .filter(|s| !s.is_empty());
    let keywords = extract_dc_subject(xml);
    SidecarMetadata { rating, label, keywords }
}

/// Surgically updates `xmp:Rating` and `xmp:Label` in an XMP string while
/// preserving every foreign property byte-for-byte.
///
/// Returns `None` when nothing would change (or when no sidecar exists and both
/// `rating` and `label` are `None`, so an empty sidecar is never created).
pub fn merge_rating(existing_xml: Option<&str>, rating: Option<i8>, label: Option<&str>) -> Result<Option<String>, XmpError> {
    if let Some(r) = rating
        && !(-1..=5).contains(&r)
    {
        return Err(XmpError::InvalidRating(r));
    }
    let label = label.map(str::trim).filter(|s| !s.is_empty());

    match existing_xml {
        None => {
            if rating.is_none() && label.is_none() {
                return Ok(None);
            }
            Ok(Some(new_xmp_document(rating, label)))
        }
        Some(xml) => {
            let current = parse_xmp(xml);
            if current.rating == rating && current.label.as_deref() == label {
                return Ok(None);
            }
            let mut out = xml.to_owned();
            out = remove_element(&out, "xmp:Rating");
            out = remove_element(&out, "xmp:Label");
            out = remove_attribute(&out, "xmp:Rating");
            out = remove_attribute(&out, "xmp:Label");

            let Some((open_start, open_end)) = find_rdf_description_open_tag(&out) else {
                return Err(XmpError::Unreadable);
            };
            let tag_slice = &out[open_start..open_end];
            let needs_ns = (rating.is_some() || label.is_some()) && !tag_slice.contains("xmlns:xmp=");

            let mut inject = String::new();
            if needs_ns {
                inject.push_str(&format!(" xmlns:xmp=\"{XMP_NAMESPACE}\""));
            }
            if let Some(r) = rating {
                inject.push_str(&format!(" xmp:Rating=\"{r}\""));
            }
            if let Some(l) = label {
                inject.push_str(&format!(" xmp:Label=\"{}\"", xml_escape(l)));
            }

            // Insert attributes right before `>` or `/>` of `<rdf:Description ...>`.
            let insert_at = if out[..open_end].ends_with("/>") { open_end - 2 } else { open_end - 1 };
            out.insert_str(insert_at, &inject);
            Ok(Some(out))
        }
    }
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
    // Hard guard: a sidecar is never its media file and must end in `.xmp`.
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

fn new_xmp_document(rating: Option<i8>, label: Option<&str>) -> String {
    let mut attrs = String::new();
    if let Some(r) = rating {
        attrs.push_str(&format!("\n   xmp:Rating=\"{r}\""));
    }
    if let Some(l) = label {
        attrs.push_str(&format!("\n   xmp:Label=\"{}\"", xml_escape(l)));
    }
    format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Mirume\">\n\
         \x20<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
         \x20 <rdf:Description rdf:about=\"\"\n\
         \x20  xmlns:xmp=\"{XMP_NAMESPACE}\"{attrs}/>\n\
         \x20</rdf:RDF>\n\
         </x:xmpmeta>\n"
    )
}

fn find_rdf_description_open_tag(xml: &str) -> Option<(usize, usize)> {
    let start = xml.find("<rdf:Description")?;
    let mut in_quote: Option<u8> = None;
    let bytes = xml.as_bytes();
    for (i, &b) in bytes.iter().enumerate().skip(start) {
        match in_quote {
            Some(q) if b == q => in_quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => in_quote = Some(b),
            None if b == b'>' => return Some((start, i + 1)),
            None => {}
        }
    }
    None
}

fn extract_prop<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    // 1) Attribute form: `xmp:Rating="4"` or `'4'`
    let attr_prefix = format!("{name}=");
    if let Some(mut pos) = xml.find(&attr_prefix) {
        pos += attr_prefix.len();
        let rest = &xml[pos..];
        if let Some(&q) = rest.as_bytes().first().filter(|&&b| b == b'"' || b == b'\'')
            && let Some(end) = rest[1..].find(q as char)
        {
            return Some(&rest[1..1 + end]);
        }
    }
    // 2) Element form: `<xmp:Rating>4</xmp:Rating>`
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    if let Some(s) = xml.find(&open) {
        let body = &xml[s + open.len()..];
        if let Some(e) = body.find(&close) {
            return Some(&body[..e]);
        }
    }
    None
}

fn extract_dc_subject(xml: &str) -> Vec<String> {
    let Some(s) = xml.find("<dc:subject") else { return Vec::new() };
    let rest = &xml[s..];
    let Some(e) = rest.find("</dc:subject>") else { return Vec::new() };
    let block = &rest[..e];
    let mut out = Vec::new();
    let mut cursor = block;
    while let Some(li) = cursor.find("<rdf:li") {
        let after = &cursor[li..];
        let Some(gt) = after.find('>') else { break };
        let body = &after[gt + 1..];
        let Some(end) = body.find("</rdf:li>") else { break };
        let val = xml_unescape(body[..end].trim());
        if !val.is_empty() {
            out.push(val);
        }
        cursor = &body[end + "</rdf:li>".len()..];
    }
    out
}

fn remove_attribute(xml: &str, name: &str) -> String {
    let mut out = xml.to_owned();
    let pat = format!("{name}=");
    while let Some(pos) = out.find(&pat) {
        let val_start = pos + pat.len();
        let rest = &out[val_start..];
        let Some(&q) = rest.as_bytes().first().filter(|&&b| b == b'"' || b == b'\'') else { break };
        let Some(end_rel) = rest[1..].find(q as char) else { break };
        let end = val_start + 1 + end_rel + 1;
        // Also strip one leading whitespace run so formatting stays tidy.
        let mut start = pos;
        while start > 0 && matches!(out.as_bytes()[start - 1], b' ' | b'\t' | b'\n' | b'\r') {
            start -= 1;
        }
        out.replace_range(start..end, "");
    }
    out
}

fn remove_element(xml: &str, name: &str) -> String {
    let mut out = xml.to_owned();
    let open = format!("<{name}");
    let close = format!("</{name}>");
    while let Some(pos) = out.find(&open) {
        let Some(end_rel) = out[pos..].find(&close) else { break };
        let end = pos + end_rel + close.len();
        let mut start = pos;
        while start > 0 && matches!(out.as_bytes()[start - 1], b' ' | b'\t') {
            start -= 1;
        }
        let end = if out[end..].starts_with('\n') { end + 1 } else { end };
        out.replace_range(start..end, "");
    }
    out
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn xml_unescape(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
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
   xmlns:xmp="http://ns.adobe.com/xap/1.0/"
   crs:Exposure2012="+0.50"
   crs:Contrast2012="+12"
   xmp:Rating="3">
   <dc:subject>
    <rdf:Bag>
     <rdf:li>Hafen</rdf:li>
     <rdf:li>Winter</rdf:li>
    </rdf:Bag>
   </dc:subject>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
"#;

    #[test]
    fn parses_and_surgically_updates_preserving_foreign_properties() {
        let meta = parse_xmp(LIGHTROOM_XMP);
        assert_eq!(meta.rating, Some(3));
        assert_eq!(meta.label, None);
        assert_eq!(meta.keywords, ["Hafen", "Winter"]);

        // Updating rating preserves every Lightroom crs: property and dc:subject bag.
        let updated = merge_rating(Some(LIGHTROOM_XMP), Some(5), Some("Blue")).unwrap().unwrap();
        assert!(updated.contains("crs:Exposure2012=\"+0.50\""));
        assert!(updated.contains("crs:Contrast2012=\"+12\""));
        assert!(updated.contains("<rdf:li>Hafen</rdf:li>"));
        let reparsed = parse_xmp(&updated);
        assert_eq!(reparsed.rating, Some(5));
        assert_eq!(reparsed.label.as_deref(), Some("Blue"));
        assert_eq!(reparsed.keywords, ["Hafen", "Winter"]);

        // No-op write returns None.
        assert!(merge_rating(Some(&updated), Some(5), Some("Blue")).unwrap().is_none());
    }

    #[test]
    fn writes_new_sidecar_without_touching_original_media() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("IMG_0001.ARW");
        std::fs::write(&raw, b"ORIGINAL-RAW-BYTES").unwrap();

        // Disabled policy writes nothing.
        assert_eq!(write_rating(&raw, Some(4), None, SidecarWritePolicy::Disabled).unwrap(), XmpOutcome::Disabled);
        assert!(!dir.path().join("IMG_0001.xmp").exists());

        // Empty rating creates no sidecar.
        assert_eq!(write_rating(&raw, None, None, SidecarWritePolicy::Enabled).unwrap(), XmpOutcome::Unchanged);
        assert!(!dir.path().join("IMG_0001.xmp").exists());

        // Writing a rating creates IMG_0001.xmp and leaves IMG_0001.ARW untouched.
        assert_eq!(write_rating(&raw, Some(4), Some("Green"), SidecarWritePolicy::Enabled).unwrap(), XmpOutcome::Written);
        assert_eq!(std::fs::read(&raw).unwrap(), b"ORIGINAL-RAW-BYTES");

        let read_back = read_sidecar(&LocalFs, &dir.path().join("IMG_0001.xmp")).unwrap().unwrap();
        assert_eq!(read_back.rating, Some(4));
        assert_eq!(read_back.label.as_deref(), Some("Green"));
    }
}
