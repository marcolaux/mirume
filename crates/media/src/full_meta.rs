//! On-demand complete metadata reader (`MetadataReader`), mirroring
//! `App/Mirume/Services/MetadataReader.swift`.
//!
//! - 48-entry thread-safe LRU cache keyed by `(file_key, size)` so arrowing
//!   back across recently viewed frames costs zero I/O.
//! - Reads strictly via read-only [`SourceFs`] (never opens source files for
//!   writing, bounded reads on NAS).
//! - Covers EXIF, TIFF, IPTC (JPEG APP13 `8BIM` `0x0404` & TIFF tag `33723`
//!   IIM), signed GPS `Location` (`lat, lon, alt`), MakerNotes summary, and
//!   ISOBMFF QuickTime/MP4 per-track (`Video Track`, `Audio Track`, `Timecode`
//!   `HH:MM:SS:FF`, `colr`, `udta`/`ilst`) metadata groups.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Mutex;

use mirume_core::MediaKind;
use mirume_fsio::{SourceFile, SourceFs, read_prefix};

const CACHE_CAPACITY: usize = 48;
const STILL_PREFIX_BYTES: usize = 1024 * 1024;
const MAX_MOOV_BYTES: u64 = 8 * 1024 * 1024;
const MAC_EPOCH_OFFSET: f64 = 2_082_844_800.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetadataEntry {
    /// Prettified display label (e.g. `DateTimeOriginal` -> `Date Time Original`).
    pub label: String,
    /// Raw file key for cross-referencing with exiftool / vendor specs.
    pub key: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetadataGroup {
    pub name: String,
    pub entries: Vec<MetadataEntry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FullMetadata {
    pub groups: Vec<MetadataGroup>,
    pub failure: Option<String>,
}

impl FullMetadata {
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    pub fn group(&self, name: &str) -> Option<&MetadataGroup> {
        self.groups.iter().find(|g| g.name == name)
    }
}

#[derive(Default)]
struct LruState {
    map: HashMap<(i64, u64), FullMetadata>,
    order: VecDeque<(i64, u64)>,
}

impl LruState {
    fn get(&mut self, key: (i64, u64)) -> Option<FullMetadata> {
        let val = self.map.get(&key)?.clone();
        if let Some(pos) = self.order.iter().position(|k| *k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key);
        Some(val)
    }

    fn insert(&mut self, key: (i64, u64), val: FullMetadata) {
        if let Some(pos) = self.order.iter().position(|k| *k == key) {
            self.order.remove(pos);
        }
        self.map.insert(key, val);
        self.order.push_back(key);
        while self.order.len() > CACHE_CAPACITY {
            if let Some(evicted) = self.order.pop_front() {
                self.map.remove(&evicted);
            }
        }
    }
}

/// Thread-safe on-demand metadata reader with a 48-entry `(file_key, size)` LRU cache
/// and a reusable prefix read buffer to avoid per-file 1 MiB heap churn.
pub struct MetadataReader {
    lru: Mutex<LruState>,
    scratch: Mutex<Vec<u8>>,
}

impl Default for MetadataReader {
    fn default() -> Self {
        Self::new()
    }
}

impl MetadataReader {
    pub const CAPACITY: usize = CACHE_CAPACITY;

    pub fn new() -> Self {
        Self { lru: Mutex::new(LruState::default()), scratch: Mutex::new(Vec::new()) }
    }

    /// Reads (or returns cached) complete metadata for one file via `fs`.
    pub fn read(
        &self,
        fs: &dyn SourceFs,
        file_key: i64,
        size: u64,
        path: &Path,
        kind: MediaKind,
    ) -> FullMetadata {
        let cache_key = (file_key, size);
        if let Some(hit) = self.lru.lock().unwrap_or_else(|e| e.into_inner()).get(cache_key) {
            return hit;
        }
        let mut scratch_buf = std::mem::take(&mut *self.scratch.lock().unwrap_or_else(|e| e.into_inner()));
        let result = read_uncached_with_buf(fs, path, kind, &mut scratch_buf);
        if scratch_buf.capacity() <= STILL_PREFIX_BYTES {
            let mut slot = self.scratch.lock().unwrap_or_else(|e| e.into_inner());
            if slot.capacity() < scratch_buf.capacity() {
                *slot = scratch_buf;
            }
        }
        self.lru
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(cache_key, result.clone());
        result
    }

    pub fn cached_len(&self) -> usize {
        self.lru.lock().unwrap_or_else(|e| e.into_inner()).map.len()
    }

    pub fn clear_cache(&self) {
        let mut g = self.lru.lock().unwrap_or_else(|e| e.into_inner());
        g.map.clear();
        g.order.clear();
    }
}

/// Reads complete metadata without consulting any cache.
pub fn read_uncached(fs: &dyn SourceFs, path: &Path, kind: MediaKind) -> FullMetadata {
    let mut buf = Vec::new();
    read_uncached_with_buf(fs, path, kind, &mut buf)
}

fn read_uncached_with_buf(fs: &dyn SourceFs, path: &Path, kind: MediaKind, buf: &mut Vec<u8>) -> FullMetadata {
    if kind == MediaKind::Sidecar {
        return FullMetadata {
            groups: Vec::new(),
            failure: Some("This kind of file carries no readable metadata.".into()),
        };
    }
    let mut file = match fs.open(path) {
        Ok(f) => f,
        Err(_) => {
            return FullMetadata { groups: Vec::new(), failure: Some("The file could not be opened.".into()) };
        }
    };
    let file_size = file.len().unwrap_or(0);
    match kind {
        MediaKind::Image | MediaKind::Raw => read_still_metadata(&mut file, file_size, buf),
        MediaKind::Video => read_video_metadata(&mut file, file_size),
        MediaKind::Sidecar => FullMetadata::default(),
    }
}

// ---- Stills: EXIF, TIFF, GPS Location, IPTC IIM, MakerNotes ----

fn read_still_metadata(file: &mut SourceFile, file_size: u64, buf: &mut Vec<u8>) -> FullMetadata {
    let target_len = if file_size > 0 {
        (file_size as usize).min(STILL_PREFIX_BYTES)
    } else {
        STILL_PREFIX_BYTES
    };
    buf.resize(target_len, 0);
    let n = match read_prefix(file, buf) {
        Ok(n) => n,
        Err(_) => {
            return FullMetadata { groups: Vec::new(), failure: Some("The file could not be read.".into()) };
        }
    };
    buf.truncate(n);

    let mut image_entries: BTreeMap<String, String> = BTreeMap::new();
    image_entries.insert("FileSize".into(), format!("{file_size} bytes"));

    let mut exif_entries: BTreeMap<String, String> = BTreeMap::new();
    let mut tiff_entries: BTreeMap<String, String> = BTreeMap::new();
    let mut gps_entries: BTreeMap<String, String> = BTreeMap::new();
    let mut iptc_entries: BTreeMap<String, String> = BTreeMap::new();
    let mut maker_entries: BTreeMap<String, String> = BTreeMap::new();

    let mut parsed_exif: Option<exif::Exif> = None;

    if buf.starts_with(&[0xFF, 0xD8]) {
        image_entries.insert("FileFormat".into(), "JPEG".into());
        parse_jpeg_segments(buf, &mut image_entries, &mut parsed_exif, &mut iptc_entries);
    } else if buf.starts_with(b"\x89PNG") {
        image_entries.insert("FileFormat".into(), "PNG".into());
        if buf.len() >= 24 {
            image_entries.insert("PixelWidth".into(), be32(&buf[16..20]).to_string());
            image_entries.insert("PixelHeight".into(), be32(&buf[20..24]).to_string());
        }
        let mut cursor = io::Cursor::new(buf.as_slice());
        parsed_exif = exif::Reader::new().read_from_container(&mut cursor).ok();
    } else if buf.len() >= 12 && &buf[4..8] == b"ftyp" {
        let brand = String::from_utf8_lossy(&buf[8..12]).trim().to_owned();
        image_entries.insert("FileFormat".into(), brand.clone());
        if brand == "crx" {
            if let Ok(moov) = read_moov_box(file) {
                extract_cr3_exif(&moov, &mut parsed_exif);
            }
        } else {
            let _ = file.seek(SeekFrom::Start(0));
            let mut reader = io::BufReader::with_capacity(64 * 1024, file);
            parsed_exif = exif::Reader::new().read_from_container(&mut reader).ok();
        }
    } else if buf.starts_with(b"FUJIFILMCCD-RAW") && buf.len() >= 92 {
        image_entries.insert("FileFormat".into(), "Fujifilm RAF".into());
        let off = u64::from(be32(&buf[84..88]));
        let len = (be32(&buf[88..92]) as usize).min(STILL_PREFIX_BYTES);
        buf.resize(len, 0);
        if file.seek(SeekFrom::Start(off)).is_ok()
            && let Ok(got) = read_full(file, buf)
        {
            buf.truncate(got);
            parse_jpeg_segments(buf, &mut image_entries, &mut parsed_exif, &mut iptc_entries);
        }
    } else if normalize_tiff_header_in_place(buf) {
        image_entries.insert("FileFormat".into(), "TIFF / RAW".into());
        let mut cursor = io::Cursor::new(buf.as_slice());
        parsed_exif = exif::Reader::new().read_from_container(&mut cursor).ok();
    } else {
        let mut cursor = io::Cursor::new(buf.as_slice());
        parsed_exif = exif::Reader::new().read_from_container(&mut cursor).ok();
    }

    let mut location_group: Option<MetadataGroup> = None;

    if let Some(ref ex) = parsed_exif {
        location_group = build_location_group(ex);
        for f in ex.fields() {
            if f.ifd_num != exif::In::PRIMARY {
                continue;
            }
            let tag_num = f.tag.number();
            let raw_key = f.tag.to_string();

            // Tag 33723 (0x83BB): IPTC-NAA embedded inside TIFF/RAW.
            if tag_num == 0x83BB {
                let raw_bytes: Vec<u8> = match &f.value {
                    exif::Value::Undefined(b, _) | exif::Value::Byte(b) => b.clone(),
                    exif::Value::Long(words) => words.iter().flat_map(|w| w.to_be_bytes()).collect(),
                    _ => Vec::new(),
                };
                if !raw_bytes.is_empty() {
                    parse_iptc_iim(&raw_bytes, &mut iptc_entries);
                }
                continue;
            }

            // Tag 0x927C: MakerNote summary.
            if tag_num == 0x927C {
                if let exif::Value::Undefined(bytes, _) = &f.value {
                    let vendor = identify_maker_note_vendor(bytes);
                    maker_entries.insert("Vendor".into(), vendor.to_owned());
                    maker_entries.insert("ByteLength".into(), format!("{} bytes", bytes.len()));
                }
                continue;
            }

            let val_str = truncate_value(&f.display_value().with_unit(ex).to_string());
            if val_str.is_empty() {
                continue;
            }

            match f.tag.context() {
                exif::Context::Gps => {
                    gps_entries.insert(raw_key, val_str);
                }
                exif::Context::Tiff => {
                    if tag_num == 0x0100 {
                        image_entries.entry("PixelWidth".into()).or_insert_with(|| val_str.clone());
                    } else if tag_num == 0x0101 {
                        image_entries.entry("PixelHeight".into()).or_insert_with(|| val_str.clone());
                    }
                    tiff_entries.insert(raw_key, val_str);
                }
                _ => {
                    if tag_num == 0xA002 {
                        image_entries.insert("PixelWidth".into(), val_str.clone());
                    } else if tag_num == 0xA003 {
                        image_entries.insert("PixelHeight".into(), val_str.clone());
                    }
                    exif_entries.insert(raw_key, val_str);
                }
            }
        }
    }

    let mut groups = Vec::new();
    push_group(&mut groups, "Image", image_entries);
    if let Some(loc) = location_group {
        groups.push(loc);
    }
    push_group(&mut groups, "EXIF", exif_entries);
    push_group(&mut groups, "TIFF", tiff_entries);
    push_group(&mut groups, "GPS", gps_entries);
    push_group(&mut groups, "IPTC", iptc_entries);
    push_group(&mut groups, "MakerNotes", maker_entries);

    sort_groups(&mut groups);
    if groups.is_empty() {
        FullMetadata { groups, failure: Some("No metadata could be read from this file.".into()) }
    } else {
        FullMetadata { groups, failure: None }
    }
}

fn parse_jpeg_segments(
    data: &[u8],
    image_entries: &mut BTreeMap<String, String>,
    parsed_exif: &mut Option<exif::Exif>,
    iptc_entries: &mut BTreeMap<String, String>,
) {
    let mut at = 2usize;
    while at + 4 <= data.len() {
        if data[at] != 0xFF {
            break;
        }
        let marker = data[at + 1];
        if marker == 0xFF {
            at += 1;
            continue;
        }
        if marker == 0xD8 || (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            at += 2;
            continue;
        }
        let len = be16(&data[at + 2..at + 4]) as usize;
        let body = at + 4;
        let end = at + 2 + len;
        if end > data.len() {
            break;
        }
        // APP1: EXIF
        if marker == 0xE1 && parsed_exif.is_none() && data.get(body..body + 6) == Some(b"Exif\0\0") {
            *parsed_exif = exif::Reader::new().read_raw(data[body + 6..end].to_vec()).ok();
        }
        // APP13: Photoshop 3.0 -> 8BIM resource 0x0404 (IPTC-NAA)
        if marker == 0xED && data.get(body..body + 14) == Some(b"Photoshop 3.0\0") {
            parse_photoshop_8bim(&data[body + 14..end], iptc_entries);
        }
        // SOF markers for dimensions
        if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) && body + 5 <= end {
            let h = be16(&data[body + 1..body + 3]);
            let w = be16(&data[body + 3..body + 5]);
            if w > 0 && h > 0 {
                image_entries.entry("PixelWidth".into()).or_insert_with(|| w.to_string());
                image_entries.entry("PixelHeight".into()).or_insert_with(|| h.to_string());
            }
        }
        if marker == 0xDA {
            break;
        }
        at = end;
    }
}

/// Parses Photoshop `8BIM` image resource blocks looking for resource ID `0x0404` (IPTC-NAA).
pub fn parse_photoshop_8bim(data: &[u8], out: &mut BTreeMap<String, String>) {
    let mut at = 0usize;
    while at + 12 <= data.len() {
        if &data[at..at + 4] != b"8BIM" {
            break;
        }
        let res_id = be16(&data[at + 4..at + 6]);
        let name_len = data[at + 6] as usize;
        // Pascal string padded to even total length (1 + name_len).
        let name_total = (1 + name_len + 1) & !1;
        let size_at = at + 6 + name_total;
        if size_at + 4 > data.len() {
            break;
        }
        let res_size = be32(&data[size_at..size_at + 4]) as usize;
        let payload_start = size_at + 4;
        let payload_end = payload_start.saturating_add(res_size);
        if payload_end > data.len() {
            break;
        }
        if res_id == 0x0404 {
            parse_iptc_iim(&data[payload_start..payload_end], out);
        }
        at = payload_end + (res_size & 1);
    }
}

/// Parses IPTC-IIM record 2 datasets (`0x1C 0x02 <dataset> <be16 len> <payload>`).
pub fn parse_iptc_iim(data: &[u8], out: &mut BTreeMap<String, String>) {
    let mut keywords: Vec<String> = Vec::new();
    let mut at = 0usize;
    while at + 5 <= data.len() {
        if data[at] != 0x1C {
            at += 1;
            continue;
        }
        let record = data[at + 1];
        let dataset = data[at + 2];
        let raw_len = be16(&data[at + 3..at + 5]) as usize;
        let (len, payload_start) = if raw_len & 0x8000 != 0 {
            let ext_bytes = raw_len & 0x7FFF;
            if ext_bytes == 0 || ext_bytes > 4 || at + 5 + ext_bytes > data.len() {
                break;
            }
            let mut l = 0usize;
            for &b in &data[at + 5..at + 5 + ext_bytes] {
                l = (l << 8) | usize::from(b);
            }
            (l, at + 5 + ext_bytes)
        } else {
            (raw_len, at + 5)
        };
        let payload_end = payload_start.saturating_add(len);
        if payload_end > data.len() {
            break;
        }
        if record == 2 {
            let text = String::from_utf8_lossy(&data[payload_start..payload_end]).trim().to_owned();
            if !text.is_empty() {
                if dataset == 25 {
                    keywords.push(text);
                } else {
                    let key = iptc_dataset_name(dataset);
                    out.insert(key.to_owned(), truncate_value(&text));
                }
            }
        }
        at = payload_end;
    }
    if !keywords.is_empty() {
        out.insert("Keywords".into(), truncate_value(&keywords.join(", ")));
    }
}

fn iptc_dataset_name(dataset: u8) -> &'static str {
    match dataset {
        5 => "ObjectName",
        15 => "Category",
        20 => "SupplementalCategories",
        40 => "SpecialInstructions",
        55 => "DateCreated",
        60 => "TimeCreated",
        80 => "Byline",
        85 => "BylineTitle",
        90 => "City",
        92 => "Sublocation",
        95 => "ProvinceState",
        100 => "CountryPrimaryLocationCode",
        101 => "CountryPrimaryLocationName",
        103 => "OriginalTransmissionReference",
        105 => "Headline",
        110 => "Credit",
        115 => "Source",
        116 => "CopyrightNotice",
        120 => "CaptionAbstract",
        122 => "WriterEditor",
        _ => "IptcField",
    }
}

fn build_location_group(ex: &exif::Exif) -> Option<MetadataGroup> {
    let lat_field = ex.get_field(exif::Tag::GPSLatitude, exif::In::PRIMARY)?;
    let lon_field = ex.get_field(exif::Tag::GPSLongitude, exif::In::PRIMARY)?;
    let lat = dms_to_decimal(&lat_field.value)?;
    let lon = dms_to_decimal(&lon_field.value)?;

    let lat_ref = ex
        .get_field(exif::Tag::GPSLatitudeRef, exif::In::PRIMARY)
        .and_then(|f| ascii_value(&f.value))
        .unwrap_or_else(|| "N".into());
    let lon_ref = ex
        .get_field(exif::Tag::GPSLongitudeRef, exif::In::PRIMARY)
        .and_then(|f| ascii_value(&f.value))
        .unwrap_or_else(|| "E".into());

    let signed_lat = if lat_ref.eq_ignore_ascii_case("S") { -lat.abs() } else { lat.abs() };
    let signed_lon = if lon_ref.eq_ignore_ascii_case("W") { -lon.abs() } else { lon.abs() };

    let mut entries = vec![MetadataEntry {
        label: "Coordinates".into(),
        key: "Coordinates".into(),
        value: format!("{signed_lat:.6}, {signed_lon:.6}"),
    }];

    if let Some(alt_field) = ex.get_field(exif::Tag::GPSAltitude, exif::In::PRIMARY)
        && let Some(alt) = first_rational(&alt_field.value)
    {
        let below = ex
            .get_field(exif::Tag::GPSAltitudeRef, exif::In::PRIMARY)
            .and_then(|f| f.value.get_uint(0))
            == Some(1);
        let signed_alt = if below { -alt.abs() } else { alt.abs() };
        entries.push(MetadataEntry {
            label: "Altitude".into(),
            key: "Altitude".into(),
            value: format!("{signed_alt:.1} m"),
        });
    }

    Some(MetadataGroup { name: "Location".into(), entries })
}

fn dms_to_decimal(val: &exif::Value) -> Option<f64> {
    match val {
        exif::Value::Rational(v) if v.len() >= 3 => {
            if v[0].denom == 0 || v[1].denom == 0 || v[2].denom == 0 {
                return None;
            }
            Some(v[0].to_f64() + v[1].to_f64() / 60.0 + v[2].to_f64() / 3600.0)
        }
        exif::Value::Rational(v) if !v.is_empty() && v[0].denom != 0 => Some(v[0].to_f64()),
        _ => None,
    }
}

fn first_rational(val: &exif::Value) -> Option<f64> {
    match val {
        exif::Value::Rational(v) => v.first().filter(|r| r.denom != 0).map(|r| r.to_f64()),
        exif::Value::SRational(v) => v.first().filter(|r| r.denom != 0).map(|r| r.to_f64()),
        _ => None,
    }
}

fn ascii_value(val: &exif::Value) -> Option<String> {
    match val {
        exif::Value::Ascii(v) => {
            let s = String::from_utf8_lossy(v.first()?).trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_owned();
            (!s.is_empty()).then_some(s)
        }
        _ => None,
    }
}

fn identify_maker_note_vendor(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"SONY DSC") || bytes.starts_with(b"SONY CAM") {
        "Sony"
    } else if bytes.starts_with(b"Nikon") {
        "Nikon"
    } else if bytes.starts_with(b"FUJIFILM") {
        "Fujifilm"
    } else if bytes.starts_with(b"Panasonic") {
        "Panasonic"
    } else if bytes.starts_with(b"Apple iOS") {
        "Apple"
    } else if bytes.starts_with(b"OLYMP") || bytes.starts_with(b"OM SYSTEM") {
        "OM System / Olympus"
    } else if bytes.starts_with(b"LEICA") {
        "Leica"
    } else if bytes.starts_with(b"Canon") {
        "Canon"
    } else {
        "Camera Vendor"
    }
}

fn normalize_tiff_header_in_place(head: &mut [u8]) -> bool {
    let Some(magic) = head.get(0..4) else {
        return false;
    };
    match magic {
        b"II*\0" | b"MM\0*" => true,
        b"IIU\0" | b"IIRO" | b"IIRS" => {
            head[2] = 0x2A;
            head[3] = 0;
            true
        }
        _ => false,
    }
}

const CANON_CR3_UUID: [u8; 16] =
    [0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48];

fn extract_cr3_exif(moov: &[u8], out: &mut Option<exif::Exif>) {
    for (kind, body) in iter_boxes(moov) {
        if kind == b"uuid" && body.len() >= 16 && body[..16] == CANON_CR3_UUID {
            for (k, b) in iter_boxes(&body[16..]) {
                if matches!(k, b"CMT1" | b"CMT2")
                    && out.is_none()
                    && let Ok(ex) = exif::Reader::new().read_raw(b.to_vec())
                {
                    *out = Some(ex);
                }
            }
        }
    }
}

// ---- Video: ISOBMFF QuickTime / MP4 per-track, Timecode, colr, udta/ilst ----

fn read_video_metadata(file: &mut SourceFile, file_size: u64) -> FullMetadata {
    let moov = match read_moov_box(file) {
        Ok(b) => b,
        Err(_) => {
            return FullMetadata {
                groups: Vec::new(),
                failure: Some("No QuickTime / MP4 metadata box found in this clip.".into()),
            };
        }
    };

    let mut groups: Vec<MetadataGroup> = Vec::new();
    let mut clip_entries: BTreeMap<String, String> = BTreeMap::new();
    clip_entries.insert("FileSize".into(), format!("{file_size} bytes"));

    let mut udta_entries: BTreeMap<String, String> = BTreeMap::new();
    let mut qt_meta_entries: BTreeMap<String, String> = BTreeMap::new();
    let mut video_idx = 0usize;
    let mut audio_idx = 0usize;

    for (kind, body) in iter_boxes(&moov) {
        match kind {
            b"mvhd" => parse_mvhd_entries(body, &mut clip_entries),
            b"trak" => {
                if let Some(group) = parse_track_group(body, file, &mut video_idx, &mut audio_idx) {
                    groups.push(group);
                }
            }
            b"udta" => parse_udta_box(body, &mut udta_entries, &mut qt_meta_entries),
            b"meta" => parse_meta_box(body, &mut qt_meta_entries),
            _ => {}
        }
    }

    push_group(&mut groups, "Clip", clip_entries);
    push_group(&mut groups, "QuickTime", qt_meta_entries);
    push_group(&mut groups, "User Data", udta_entries);
    sort_groups(&mut groups);

    if groups.is_empty() {
        FullMetadata { groups, failure: Some("No metadata could be read from this file.".into()) }
    } else {
        FullMetadata { groups, failure: None }
    }
}

pub(crate) fn read_moov_box(file: &mut SourceFile) -> io::Result<Vec<u8>> {
    let len = file.len()?;
    let mut at = 0u64;
    for _ in 0..64 {
        if at + 8 > len {
            break;
        }
        let mut h = [0u8; 16];
        file.seek(SeekFrom::Start(at))?;
        let n = read_full(file, &mut h)?;
        if n < 8 {
            break;
        }
        let mut size = u64::from(be32(&h[0..4]));
        let mut header = 8u64;
        if size == 1 && n == 16 {
            size = be64(&h[8..16]);
            header = 16;
        } else if size == 0 {
            size = len - at;
        }
        if size < header || at + size > len {
            break;
        }
        if &h[4..8] == b"moov" {
            let body = size - header;
            if body > MAX_MOOV_BYTES {
                return Err(io::Error::other("moov box exceeds 8 MiB limit"));
            }
            let mut buf = vec![0u8; body as usize];
            file.seek(SeekFrom::Start(at + header))?;
            let got = read_full(file, &mut buf)?;
            buf.truncate(got);
            return Ok(buf);
        }
        at += size;
    }
    Err(io::Error::new(io::ErrorKind::NotFound, "moov box not found"))
}

fn parse_mvhd_entries(b: &[u8], out: &mut BTreeMap<String, String>) {
    let Some(&ver) = b.first() else { return };
    let (created, timescale, duration) = if ver == 1 && b.len() >= 32 {
        (be64(&b[4..12]) as f64, be32(&b[20..24]), be64(&b[24..32]) as f64)
    } else if b.len() >= 20 {
        (f64::from(be32(&b[4..8])), be32(&b[12..16]), f64::from(be32(&b[16..20])))
    } else {
        return;
    };
    if timescale > 0 {
        out.insert("Duration".into(), format!("{:.2} s", duration / f64::from(timescale)));
        out.insert("Timescale".into(), timescale.to_string());
    }
    if created > MAC_EPOCH_OFFSET {
        let unix = created - MAC_EPOCH_OFFSET;
        out.insert("CreationDate".into(), mirume_core::smart_album::format_iso8601_utc(unix));
    }
}

fn parse_track_group(
    trak: &[u8],
    file: &mut SourceFile,
    video_idx: &mut usize,
    audio_idx: &mut usize,
) -> Option<MetadataGroup> {
    let mut handler: Option<[u8; 4]> = None;
    let mut tkhd_dims: Option<(u32, u32)> = None;
    let mut mdhd_timescale: u32 = 0;
    let mut mdhd_duration: u64 = 0;
    let mut language: Option<String> = None;
    let mut entries: BTreeMap<String, String> = BTreeMap::new();
    let mut tmcd_info: Option<TmcdInfo> = None;
    let mut first_chunk_offset: Option<u64> = None;
    let mut sample_count: u64 = 0;

    for (k, b) in iter_boxes(trak) {
        if k == b"tkhd" && b.len() >= 84 {
            let w = be32(&b[b.len() - 8..b.len() - 4]) >> 16;
            let h = be32(&b[b.len() - 4..]) >> 16;
            if w > 0 && h > 0 {
                tkhd_dims = Some((w, h));
            }
        } else if k == b"mdia" {
            for (mk, mb) in iter_boxes(b) {
                match mk {
                    b"mdhd" => {
                        if let Some(&ver) = mb.first() {
                            if ver == 1 && mb.len() >= 34 {
                                mdhd_timescale = be32(&mb[20..24]);
                                mdhd_duration = be64(&mb[24..32]);
                                language = decode_iso639(be16(&mb[32..34]));
                            } else if mb.len() >= 22 {
                                mdhd_timescale = be32(&mb[12..16]);
                                mdhd_duration = u64::from(be32(&mb[16..20]));
                                language = decode_iso639(be16(&mb[20..22]));
                            }
                        }
                    }
                    b"hdlr" if mb.len() >= 12 => {
                        handler = Some([mb[8], mb[9], mb[10], mb[11]]);
                    }
                    b"minf" => {
                        for (k2, b2) in iter_boxes(mb) {
                            if k2 == b"stbl" {
                                for (k3, b3) in iter_boxes(b2) {
                                    match k3 {
                                        b"stsd" => parse_stsd(b3, &mut entries, &mut tmcd_info),
                                        b"stts" if b3.len() >= 16 => {
                                            let count = be32(&b3[4..8]) as usize;
                                            let mut total = 0u64;
                                            let mut pos = 8usize;
                                            for _ in 0..count.min(1024) {
                                                if pos + 8 > b3.len() {
                                                    break;
                                                }
                                                total += u64::from(be32(&b3[pos..pos + 4]));
                                                pos += 8;
                                            }
                                            sample_count = total;
                                        }
                                        b"stco" if b3.len() >= 12 => {
                                            let count = be32(&b3[4..8]);
                                            if count > 0 {
                                                first_chunk_offset = Some(u64::from(be32(&b3[8..12])));
                                            }
                                        }
                                        b"co64" if b3.len() >= 16 => {
                                            let count = be32(&b3[4..8]);
                                            if count > 0 {
                                                first_chunk_offset = Some(be64(&b3[8..16]));
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    let h = handler?;
    let name = match &h {
        b"vide" => {
            *video_idx += 1;
            if *video_idx == 1 { "Video Track".to_owned() } else { format!("Video Track {}", *video_idx) }
        }
        b"soun" => {
            *audio_idx += 1;
            if *audio_idx == 1 { "Audio Track".to_owned() } else { format!("Audio Track {}", *audio_idx) }
        }
        b"tmcd" => "Timecode".to_owned(),
        other => format!("Track ({})", String::from_utf8_lossy(other).trim()),
    };

    if let Some((w, h_px)) = tkhd_dims {
        entries.entry("Dimensions".into()).or_insert_with(|| format!("{w} × {h_px}"));
    }
    if mdhd_timescale > 0 && mdhd_duration > 0 && sample_count > 0 && &h == b"vide" {
        let dur_s = mdhd_duration as f64 / f64::from(mdhd_timescale);
        if dur_s > 0.0 {
            entries.insert("FrameRate".into(), format!("{:.3} fps", sample_count as f64 / dur_s));
        }
    }
    if let Some(lang) = language {
        entries.insert("Language".into(), lang);
    }
    if &h == b"tmcd"
        && let (Some(info), Some(offset)) = (tmcd_info, first_chunk_offset)
        && file.seek(SeekFrom::Start(offset)).is_ok()
    {
        let mut raw = [0u8; 4];
        if read_full(file, &mut raw).unwrap_or(0) == 4 {
            let frame_num = be32(&raw);
            entries.insert("StartTimecode".into(), format_timecode(frame_num, info.num_frames, info.drop_frame));
        }
    }

    let mut list = Vec::new();
    push_group(&mut list, &name, entries);
    list.into_iter().next()
}

#[derive(Clone, Copy)]
struct TmcdInfo {
    drop_frame: bool,
    num_frames: u8,
}

fn parse_stsd(stsd: &[u8], entries: &mut BTreeMap<String, String>, tmcd_info: &mut Option<TmcdInfo>) {
    if stsd.len() < 16 {
        return;
    }
    let entry_size = be32(&stsd[8..12]) as usize;
    let fourcc = &stsd[12..16];
    let codec = String::from_utf8_lossy(fourcc).trim().to_owned();
    if !codec.is_empty() {
        entries.insert("Codec".into(), codec);
    }
    let entry_end = (8 + entry_size).min(stsd.len());
    let entry = &stsd[8..entry_end];

    if fourcc == b"tmcd" && entry.len() >= 34 {
        // QuickTime Timecode Sample Description: flags @20..24, timescale @24..28,
        // frame_duration @28..32, number_of_frames @32.
        let flags = be32(&entry[20..24]);
        let num_frames = entry[32].max(1);
        *tmcd_info = Some(TmcdInfo { drop_frame: (flags & 0x0001) != 0, num_frames });
        entries.insert("NominalFrameRate".into(), format!("{num_frames} fps"));
        return;
    }

    // Visual sample entry: width @32..34, height @34..36, depth @82..84, sub-boxes from byte 86.
    if entry.len() >= 86 {
        let w = be16(&entry[32..34]);
        let h = be16(&entry[34..36]);
        if w > 0 && h > 0 {
            entries.insert("EncodedDimensions".into(), format!("{w} × {h}"));
        }
        let depth = be16(&entry[82..84]);
        if matches!(depth, 8 | 10 | 12 | 16 | 24 | 32) {
            entries.insert("BitDepth".into(), depth.to_string());
        }
        for (k, b) in iter_boxes(&entry[86..]) {
            if k == b"colr" && b.len() >= 10 && matches!(&b[0..4], b"nclx" | b"nclc") {
                let primaries = be16(&b[4..6]);
                let transfer = be16(&b[6..8]);
                let matrix = be16(&b[8..10]);
                entries.insert("ColorPrimaries".into(), cicp_primaries_name(primaries).to_owned());
                entries.insert("TransferFunction".into(), cicp_transfer_name(transfer).to_owned());
                entries.insert("MatrixCoefficients".into(), cicp_matrix_name(matrix).to_owned());
                if &b[0..4] == b"nclx" && b.len() >= 11 {
                    let full = (b[10] & 0x80) != 0;
                    entries.insert("FullRange".into(), if full { "Yes" } else { "No" }.to_owned());
                }
            }
        }
    }

    // Audio sample entry: channels @24..26, sample_size @26..28, sample_rate (16.16) @32..36.
    if entry.len() >= 36 && matches!(fourcc, b"mp4a" | b"lpcm" | b"sowt" | b"twos" | b"in24" | b"in32" | b"fl32" | b"aac " | b"alac" | b"Opus") {
        let channels = be16(&entry[24..26]);
        let sample_rate = be32(&entry[32..36]) >> 16;
        if channels > 0 && channels <= 16 {
            entries.insert("Channels".into(), channels.to_string());
        }
        if sample_rate >= 8_000 {
            entries.insert("SampleRate".into(), format!("{sample_rate} Hz"));
        }
    }
}

pub(crate) fn format_timecode(frame_count: u32, fps: u8, drop_frame: bool) -> String {
    let fps_u = u32::from(fps.max(1));
    let frames = frame_count % fps_u;
    let total_secs = frame_count / fps_u;
    let secs = total_secs % 60;
    let mins = (total_secs / 60) % 60;
    let hours = total_secs / 3600;
    let sep = if drop_frame { ';' } else { ':' };
    format!("{hours:02}:{mins:02}:{secs:02}{sep}{frames:02}")
}

fn parse_udta_box(udta: &[u8], udta_out: &mut BTreeMap<String, String>, meta_out: &mut BTreeMap<String, String>) {
    for (k, b) in iter_boxes(udta) {
        if k == b"meta" {
            parse_meta_box(b, meta_out);
        } else if k[0] == 0xA9 || matches!(k, b"make" | b"modl" | b"name" | b"day " | b"swr " | b"xyz ") {
            // Classic QuickTime international text atom (2-byte len + 2-byte lang + UTF-8/Latin1)
            // or raw UTF-8 string atom.
            let text = if b.len() >= 4 && usize::from(be16(&b[0..2])) + 4 == b.len() {
                String::from_utf8_lossy(&b[4..]).trim().to_owned()
            } else {
                String::from_utf8_lossy(b).trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_owned()
            };
            if !text.is_empty() {
                let key = udta_atom_name(k);
                udta_out.insert(key, truncate_value(&text));
            }
        }
    }
}

pub(crate) fn parse_meta_box(meta: &[u8], out: &mut BTreeMap<String, String>) {
    // ISOBMFF `meta` is a FullBox (4-byte version/flags) before child boxes,
    // while QuickTime `meta` sometimes omits the 4-byte header. Detect both.
    let children = if meta.len() >= 12 && &meta[4..8] == b"hdlr" {
        meta
    } else if meta.len() >= 4 {
        &meta[4..]
    } else {
        return;
    };

    let mut keys: Vec<String> = Vec::new();
    let mut ilst_body: Option<&[u8]> = None;

    for (k, b) in iter_boxes(children) {
        if k == b"keys" && b.len() >= 8 {
            let count = be32(&b[4..8]) as usize;
            let mut pos = 8usize;
            for _ in 0..count.min(1024) {
                if pos + 8 > b.len() {
                    break;
                }
                let entry_len = be32(&b[pos..pos + 4]) as usize;
                if entry_len < 8 || pos + entry_len > b.len() {
                    break;
                }
                let name = String::from_utf8_lossy(&b[pos + 8..pos + entry_len]).into_owned();
                keys.push(name);
                pos += entry_len;
            }
        } else if k == b"ilst" {
            ilst_body = Some(b);
        }
    }

    if let Some(ilst) = ilst_body {
        for (item_k, item_b) in iter_boxes(ilst) {
            let key_name = {
                let idx = be32(item_k) as usize;
                if idx >= 1 && idx <= keys.len() {
                    keys[idx - 1].clone()
                } else {
                    udta_atom_name(item_k)
                }
            };
            for (dk, db) in iter_boxes(item_b) {
                if dk == b"data" && db.len() >= 8 {
                    let data_type = be32(&db[0..4]);
                    let payload = &db[8..];
                    let val = match data_type {
                        1 | 2 => String::from_utf8_lossy(payload).trim().to_owned(),
                        21 | 22 if payload.len() == 4 => be32(payload).to_string(),
                        21 | 22 if payload.len() == 1 => payload[0].to_string(),
                        _ => String::from_utf8_lossy(payload).trim().to_owned(),
                    };
                    if !val.is_empty() {
                        out.insert(key_name.clone(), truncate_value(&val));
                    }
                }
            }
        }
    }
}

fn udta_atom_name(k: &[u8]) -> String {
    match k {
        [0xA9, b'n', b'a', b'm'] => "Title".into(),
        [0xA9, b'd', b'a', b'y'] => "CreationDate".into(),
        [0xA9, b't', b'o', b'o'] => "Encoder".into(),
        [0xA9, b'm', b'a', b'k'] => "Make".into(),
        [0xA9, b'm', b'o', b'd'] => "Model".into(),
        [0xA9, b'x', b'y', b'z'] => "LocationISO6709".into(),
        [0xA9, b's', b'w', b'r'] => "Software".into(),
        other => String::from_utf8_lossy(other).trim().to_owned(),
    }
}

fn decode_iso639(packed: u16) -> Option<String> {
    if packed == 0 || packed == 0x55C4 {
        return None;
    }
    let c1 = (((packed >> 10) & 0x1F) as u8) + 0x60;
    let c2 = (((packed >> 5) & 0x1F) as u8) + 0x60;
    let c3 = ((packed & 0x1F) as u8) + 0x60;
    if c1.is_ascii_lowercase() && c2.is_ascii_lowercase() && c3.is_ascii_lowercase() {
        Some(String::from_utf8_lossy(&[c1, c2, c3]).into_owned())
    } else {
        None
    }
}

pub(crate) fn cicp_primaries_name(code: u16) -> &'static str {
    match code {
        1 => "ITU_R_709_2",
        5 => "EBU_3213",
        6 => "SMPTE_C",
        9 => "ITU_R_2020",
        11 => "DCI_P3",
        12 => "P3_D65",
        _ => "Unknown",
    }
}

pub(crate) fn cicp_transfer_name(code: u16) -> &'static str {
    match code {
        1 => "ITU_R_709_2",
        6 => "SMPTE_170M",
        13 => "sRGB",
        14 | 15 => "ITU_R_2020",
        16 => "SMPTE_ST_2084_PQ",
        18 => "ITU_R_2100_HLG",
        _ => "Unknown",
    }
}

fn cicp_matrix_name(code: u16) -> &'static str {
    match code {
        1 => "ITU_R_709_2",
        6 => "SMPTE_170M",
        9 => "ITU_R_2020",
        _ => "Unknown",
    }
}

// ---- Formatting & Sorting ----

fn push_group(groups: &mut Vec<MetadataGroup>, name: &str, map: BTreeMap<String, String>) {
    if map.is_empty() {
        return;
    }
    let mut entries: Vec<MetadataEntry> = map
        .into_iter()
        .map(|(key, value)| MetadataEntry { label: prettify_key(&key), key, value })
        .collect();
    entries.sort_by(|a, b| a.label.cmp(&b.label).then_with(|| a.key.cmp(&b.key)));
    groups.push(MetadataGroup { name: name.to_owned(), entries });
}

const GROUP_ORDER: &[&str] = &[
    "Image",
    "Clip",
    "Video Track",
    "Audio Track",
    "Timecode",
    "EXIF",
    "TIFF",
    "Location",
    "GPS",
    "EXIF Aux",
    "IPTC",
];

fn sort_groups(groups: &mut [MetadataGroup]) {
    groups.sort_by(|a, b| group_rank(&a.name).cmp(&group_rank(&b.name)).then_with(|| a.name.cmp(&b.name)));
}

fn group_rank(name: &str) -> usize {
    if let Some(pos) = GROUP_ORDER.iter().position(|prefix| name.starts_with(prefix)) {
        return pos;
    }
    if name.starts_with("Maker") {
        return GROUP_ORDER.len() + 1;
    }
    GROUP_ORDER.len()
}

/// `DateTimeOriginal` -> `Date Time Original`, `ISOSpeedRatings` -> `ISO Speed Ratings`.
pub fn prettify_key(raw: &str) -> String {
    let stripped = raw.trim_matches(|c| c == '{' || c == '}');
    let mut out = String::with_capacity(stripped.len() + 4);
    let chars: Vec<char> = stripped.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        if i == 0 {
            out.push(ch);
            continue;
        }
        let prev = chars[i - 1];
        let starts_word = ch.is_uppercase() && !prev.is_uppercase() && prev != ' ' && prev != '.';
        let ends_acronym = ch.is_lowercase() && prev.is_uppercase() && i >= 2 && chars[i - 2].is_uppercase();
        if starts_word {
            out.push(' ');
            out.push(ch);
        } else if ends_acronym {
            let last = out.pop();
            out.push(' ');
            if let Some(l) = last {
                out.push(l);
            }
            out.push(ch);
        } else {
            out.push(ch);
        }
    }
    out
}

fn truncate_value(s: &str) -> String {
    let collapsed = s.replace('\n', " ");
    let trimmed = collapsed.trim();
    if trimmed.chars().count() <= 240 {
        trimmed.to_owned()
    } else {
        let mut out: String = trimmed.chars().take(240).collect();
        out.push('…');
        out
    }
}

pub(crate) fn iter_boxes(data: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut at = 0usize;
    std::iter::from_fn(move || {
        if at + 8 > data.len() {
            return None;
        }
        let mut size = be32(&data[at..at + 4]) as usize;
        let kind = &data[at + 4..at + 8];
        let mut header = 8usize;
        if size == 1 {
            if at + 16 > data.len() {
                return None;
            }
            size = usize::try_from(be64(&data[at + 8..at + 16])).ok()?;
            header = 16;
        } else if size == 0 {
            size = data.len() - at;
        }
        if size < header || at + size > data.len() {
            return None;
        }
        let body = &data[at + header..at + size];
        at += size;
        Some((kind, body))
    })
}

fn read_full(file: &mut SourceFile, buf: &mut [u8]) -> io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(total)
}

fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}
fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}
fn be64(b: &[u8]) -> u64 {
    u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirume_fsio::LocalFs;

    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + body.len());
        out.extend_from_slice(&((8 + body.len()) as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    fn build_tiff_with_gps_and_makernote() -> Vec<u8> {
        // Little-endian TIFF with IFD0: Make, GPS IFD pointer, Exif IFD pointer.
        let mut buf = Vec::new();
        buf.extend_from_slice(b"II*\0");
        buf.extend_from_slice(&8u32.to_le_bytes()); // IFD0 offset

        // Reserve IFD0 (3 entries: Make=0x010F, ExifIFD=0x8769, GPSIFD=0x8825)
        let ifd0_entries = 3u16;
        buf.extend_from_slice(&ifd0_entries.to_le_bytes());
        let ifd0_start = buf.len();
        buf.resize(ifd0_start + 3 * 12 + 4, 0);

        // Make string
        let make_off = buf.len() as u32;
        buf.extend_from_slice(b"Sony\0");
        if buf.len() % 2 == 1 {
            buf.push(0);
        }

        // Exif IFD (1 entry: MakerNote 0x927C = "SONY DSC\0\0\0\0")
        let exif_ifd_off = buf.len() as u32;
        buf.extend_from_slice(&1u16.to_le_bytes());
        let mn_off = (buf.len() + 12 + 4) as u32;
        // tag 0x927C, type UNDEFINED (7), count 12, offset mn_off
        buf.extend_from_slice(&0x927Cu16.to_le_bytes());
        buf.extend_from_slice(&7u16.to_le_bytes());
        buf.extend_from_slice(&12u32.to_le_bytes());
        buf.extend_from_slice(&mn_off.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes()); // next IFD
        buf.extend_from_slice(b"SONY DSC\0\0\0\0");

        // GPS IFD (6 entries: LatRef='S', Lat=33d 51m 24s, LonRef='W', Lon=151d 12m 0s, AltRef=1, Alt=15/1)
        let gps_ifd_off = buf.len() as u32;
        buf.extend_from_slice(&6u16.to_le_bytes());
        let gps_entries_pos = buf.len();
        buf.resize(gps_entries_pos + 6 * 12 + 4, 0);

        let lat_off = buf.len() as u32;
        for (n, d) in [(33u32, 1u32), (51, 1), (24, 1)] {
            buf.extend_from_slice(&n.to_le_bytes());
            buf.extend_from_slice(&d.to_le_bytes());
        }
        let lon_off = buf.len() as u32;
        for (n, d) in [(151u32, 1u32), (12, 1), (0, 1)] {
            buf.extend_from_slice(&n.to_le_bytes());
            buf.extend_from_slice(&d.to_le_bytes());
        }
        let alt_off = buf.len() as u32;
        buf.extend_from_slice(&15u32.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());

        let write_entry = |b: &mut [u8], pos: usize, tag: u16, typ: u16, cnt: u32, val: [u8; 4]| {
            b[pos..pos + 2].copy_from_slice(&tag.to_le_bytes());
            b[pos + 2..pos + 4].copy_from_slice(&typ.to_le_bytes());
            b[pos + 4..pos + 8].copy_from_slice(&cnt.to_le_bytes());
            b[pos + 8..pos + 12].copy_from_slice(&val);
        };

        // Patch IFD0
        write_entry(&mut buf, ifd0_start, 0x010F, 2, 5, make_off.to_le_bytes());
        write_entry(&mut buf, ifd0_start + 12, 0x8769, 4, 1, exif_ifd_off.to_le_bytes());
        write_entry(&mut buf, ifd0_start + 24, 0x8825, 4, 1, gps_ifd_off.to_le_bytes());

        // Patch GPS IFD
        write_entry(&mut buf, gps_entries_pos, 0x0001, 2, 2, *b"S\0\0\0");
        write_entry(&mut buf, gps_entries_pos + 12, 0x0002, 5, 3, lat_off.to_le_bytes());
        write_entry(&mut buf, gps_entries_pos + 24, 0x0003, 2, 2, *b"W\0\0\0");
        write_entry(&mut buf, gps_entries_pos + 36, 0x0004, 5, 3, lon_off.to_le_bytes());
        write_entry(&mut buf, gps_entries_pos + 48, 0x0005, 1, 1, [1, 0, 0, 0]);
        write_entry(&mut buf, gps_entries_pos + 60, 0x0006, 5, 1, alt_off.to_le_bytes());

        buf
    }

    #[test]
    fn reads_gps_location_iptc_app13_makernote_and_caches_in_lru() {
        let tiff = build_tiff_with_gps_and_makernote();

        // Build APP13 IPTC block: Headline="Harbor Sunrise", Keywords="Port", "Dawn"
        let mut iptc = Vec::new();
        for (ds, val) in [(105u8, "Harbor Sunrise"), (25u8, "Port"), (25u8, "Dawn"), (116u8, "Copyright Studio")] {
            iptc.extend_from_slice(&[0x1C, 0x02, ds]);
            iptc.extend_from_slice(&(val.len() as u16).to_be_bytes());
            iptc.extend_from_slice(val.as_bytes());
        }
        let mut app13_body = Vec::new();
        app13_body.extend_from_slice(b"Photoshop 3.0\0");
        app13_body.extend_from_slice(b"8BIM");
        app13_body.extend_from_slice(&0x0404u16.to_be_bytes());
        app13_body.extend_from_slice(&[0u8, 0u8]); // empty pascal name padded to 2 bytes
        app13_body.extend_from_slice(&(iptc.len() as u32).to_be_bytes());
        app13_body.extend_from_slice(&iptc);

        // Assemble minimal JPEG with APP1 (EXIF) + APP13 (IPTC) + SOF0 + EOI
        let mut jpg = vec![0xFF, 0xD8];
        let mut app1 = Vec::new();
        app1.extend_from_slice(b"Exif\0\0");
        app1.extend_from_slice(&tiff);
        jpg.extend_from_slice(&[0xFF, 0xE1]);
        jpg.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
        jpg.extend_from_slice(&app1);

        jpg.extend_from_slice(&[0xFF, 0xED]);
        jpg.extend_from_slice(&((app13_body.len() + 2) as u16).to_be_bytes());
        jpg.extend_from_slice(&app13_body);

        jpg.extend_from_slice(&[0xFF, 0xD9]);

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("shot.jpg");
        std::fs::write(&path, &jpg).expect("write jpg");

        let reader = MetadataReader::new();
        let meta = reader.read(&LocalFs, 42, jpg.len() as u64, &path, MediaKind::Image);
        assert!(meta.failure.is_none());

        let loc = meta.group("Location").expect("Location group");
        assert!(loc.entries.iter().any(|e| e.key == "Coordinates" && e.value == "-33.856667, -151.200000"));
        assert!(loc.entries.iter().any(|e| e.key == "Altitude" && e.value == "-15.0 m"));

        let iptc_grp = meta.group("IPTC").expect("IPTC group");
        assert!(iptc_grp.entries.iter().any(|e| e.key == "Headline" && e.value == "Harbor Sunrise"));
        assert!(iptc_grp.entries.iter().any(|e| e.key == "Keywords" && e.value == "Port, Dawn"));

        let mn = meta.group("MakerNotes").expect("MakerNotes group");
        assert!(mn.entries.iter().any(|e| e.key == "Vendor" && e.value == "Sony"));
        // MakerNotes must be sorted last.
        assert_eq!(meta.groups.last().map(|g| g.name.as_str()), Some("MakerNotes"));

        // Cached hit survives even if path is removed.
        std::fs::remove_file(&path).expect("rm");
        let cached = reader.read(&LocalFs, 42, jpg.len() as u64, &path, MediaKind::Image);
        assert_eq!(cached, meta);
        assert_eq!(reader.cached_len(), 1);
    }

    #[test]
    fn reads_mp4_video_colr_timecode_and_udta_metadata() {
        let mut ftyp_body = Vec::new();
        ftyp_body.extend_from_slice(b"qt  ");
        ftyp_body.extend_from_slice(&0u32.to_be_bytes());
        let ftyp = mp4_box(b"ftyp", &ftyp_body);

        // mdat holding a 4-byte timecode sample (frame 90_000 at 25 fps = 01:00:00:00)
        let mdat_data_offset = (ftyp.len() + 8) as u32;
        let mdat = mp4_box(b"mdat", &90_000u32.to_be_bytes());

        // mvhd: timescale=600, duration=6000 (10.0s)
        let mut mvhd_body = vec![0u8; 20];
        mvhd_body[12..16].copy_from_slice(&600u32.to_be_bytes());
        mvhd_body[16..20].copy_from_slice(&6000u32.to_be_bytes());
        let mvhd = mp4_box(b"mvhd", &mvhd_body);

        // Video track with colr (nclx: primaries=9 Rec.2020, transfer=1 BT.709, matrix=9, full=1)
        let mut colr_body = Vec::new();
        colr_body.extend_from_slice(b"nclx");
        colr_body.extend_from_slice(&9u16.to_be_bytes());
        colr_body.extend_from_slice(&1u16.to_be_bytes());
        colr_body.extend_from_slice(&9u16.to_be_bytes());
        colr_body.push(0x80);
        let colr = mp4_box(b"colr", &colr_body);

        let mut v_entry = vec![0u8; 86];
        v_entry[4..8].copy_from_slice(b"hvc1");
        v_entry[32..34].copy_from_slice(&3840u16.to_be_bytes());
        v_entry[34..36].copy_from_slice(&2160u16.to_be_bytes());
        v_entry[82..84].copy_from_slice(&10u16.to_be_bytes());
        v_entry.extend_from_slice(&colr);
        let v_entry_len = v_entry.len() as u32;
        v_entry[0..4].copy_from_slice(&v_entry_len.to_be_bytes());

        let mut stsd_v = vec![0u8; 8];
        stsd_v[4..8].copy_from_slice(&1u32.to_be_bytes());
        stsd_v.extend_from_slice(&v_entry);

        let mut hdlr_v = vec![0u8; 16];
        hdlr_v[8..12].copy_from_slice(b"vide");
        let stbl_v = mp4_box(b"stbl", &mp4_box(b"stsd", &stsd_v));
        let minf_v = mp4_box(b"minf", &stbl_v);
        let mdia_v = mp4_box(b"mdia", &[mp4_box(b"hdlr", &hdlr_v), minf_v].concat());
        let trak_v = mp4_box(b"trak", &mdia_v);

        // Timecode track pointing at mdat_data_offset (25 fps, non-drop)
        let mut tmcd_entry = vec![0u8; 34];
        tmcd_entry[0..4].copy_from_slice(&34u32.to_be_bytes());
        tmcd_entry[4..8].copy_from_slice(b"tmcd");
        tmcd_entry[32] = 25;
        let mut stsd_tc = vec![0u8; 8];
        stsd_tc[4..8].copy_from_slice(&1u32.to_be_bytes());
        stsd_tc.extend_from_slice(&tmcd_entry);

        let mut stco_tc = vec![0u8; 12];
        stco_tc[4..8].copy_from_slice(&1u32.to_be_bytes());
        stco_tc[8..12].copy_from_slice(&mdat_data_offset.to_be_bytes());

        let mut hdlr_tc = vec![0u8; 16];
        hdlr_tc[8..12].copy_from_slice(b"tmcd");
        let stbl_tc = mp4_box(b"stbl", &[mp4_box(b"stsd", &stsd_tc), mp4_box(b"stco", &stco_tc)].concat());
        let trak_tc = mp4_box(b"trak", &mp4_box(b"mdia", &[mp4_box(b"hdlr", &hdlr_tc), mp4_box(b"minf", &stbl_tc)].concat()));

        // udta with ©mak = "Sony"
        let mut mak_body = Vec::new();
        mak_body.extend_from_slice(&4u16.to_be_bytes());
        mak_body.extend_from_slice(&0u16.to_be_bytes());
        mak_body.extend_from_slice(b"Sony");
        let udta = mp4_box(b"udta", &mp4_box(&[0xA9, b'm', b'a', b'k'], &mak_body));

        let moov = mp4_box(b"moov", &[mvhd, trak_v, trak_tc, udta].concat());
        let mov = [ftyp, mdat, moov].concat();

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("clip.mov");
        std::fs::write(&path, &mov).expect("write mov");

        let meta = read_uncached(&LocalFs, &path, MediaKind::Video);
        let clip = meta.group("Clip").expect("Clip group");
        assert!(clip.entries.iter().any(|e| e.key == "Duration" && e.value == "10.00 s"));

        let vid = meta.group("Video Track").expect("Video Track");
        assert!(vid.entries.iter().any(|e| e.key == "Codec" && e.value == "hvc1"));
        assert!(vid.entries.iter().any(|e| e.key == "ColorPrimaries" && e.value == "ITU_R_2020"));
        assert!(vid.entries.iter().any(|e| e.key == "TransferFunction" && e.value == "ITU_R_709_2"));

        let tc = meta.group("Timecode").expect("Timecode");
        assert!(tc.entries.iter().any(|e| e.key == "StartTimecode" && e.value == "01:00:00:00"));

        let ud = meta.group("User Data").expect("User Data");
        assert!(ud.entries.iter().any(|e| e.key == "Make" && e.value == "Sony"));
    }

    #[test]
    fn tiff_and_orf_headers_parse_in_place_and_reuse_scratch_buffer() {
        let tiff = build_tiff_with_gps_and_makernote();
        let mut orf = tiff.clone();
        // Olympus ORF magic (`IIRO`) must be patched to standard TIFF (`II*\0`) in place.
        orf[2] = b'R';
        orf[3] = b'O';

        let dir = tempfile::tempdir().expect("tempdir");
        let tiff_path = dir.path().join("frame.tif");
        let orf_path = dir.path().join("frame.orf");
        std::fs::write(&tiff_path, &tiff).expect("write tiff");
        std::fs::write(&orf_path, &orf).expect("write orf");

        let reader = MetadataReader::new();
        let m1 = reader.read(&LocalFs, 1, tiff.len() as u64, &tiff_path, MediaKind::Raw);
        let m2 = reader.read(&LocalFs, 2, orf.len() as u64, &orf_path, MediaKind::Raw);

        assert!(m1.failure.is_none());
        assert!(m2.failure.is_none());
        assert_eq!(m1.group("Location"), m2.group("Location"));
        assert!(
            m2.group("MakerNotes")
                .is_some_and(|g| g.entries.iter().any(|e| e.key == "Vendor" && e.value == "Sony"))
        );
        // Reusable scratch buffer retained after reads (never exceeding STILL_PREFIX_BYTES).
        let cap = reader.scratch.lock().unwrap().capacity();
        assert!(cap >= tiff.len() && cap <= STILL_PREFIX_BYTES);
    }
}
