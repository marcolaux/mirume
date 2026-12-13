//! Pass B: capture date, camera, size and orientation from bounded reads.
//!
//! A small container walker finds the EXIF block (JPEG APP1, TIFF-based RAW,
//! RAF's embedded JPEG, CR3's CMT boxes, HEIF through kamadak-exif) or the
//! QuickTime `moov` box, and kamadak-exif parses the EXIF. Every read is a
//! range of the file through the read-only `SourceFile`: a 256 KiB prefix,
//! then 1 MiB if the EXIF did not fit, then box headers by seeking. A NAS
//! file is never read whole.
//!
//! The values follow the Swift library's `file_metadata` columns, so both
//! read the same rows: dates are seconds since 1970, a capture date without
//! an EXIF offset is taken as UTC (`EXIFDateParsing.swift`), and the source
//! is 2 for EXIF `DateTimeOriginal`, 1 for a container date.

use std::io::{self, Read, Seek, SeekFrom};

use mirume_core::{FileMetadata as Metadata, MediaKind};
use mirume_fsio::{SourceFile, read_prefix};

pub const PREFIX: usize = 256 * 1024;
pub const LARGER_PREFIX: usize = 1024 * 1024;
/// The largest `moov` box read whole. Longer clips carry bigger sample
/// tables; past this only the headers are lost.
const MAX_MOOV: u64 = 8 * 1024 * 1024;
const MAC_EPOCH_OFFSET: f64 = 2_082_844_800.0;

pub const SOURCE_CONTAINER: i32 = 1;
pub const SOURCE_EXIF: i32 = 2;

#[derive(Debug, Default, Clone, Copy)]
pub struct ReadCost {
    pub bytes: u64,
    pub reads: u32,
}

/// Reads what it can. A file it cannot understand gives empty metadata, not
/// an error; an I/O error is returned (the file went away, the NAS dropped).
pub fn extract(file: &mut SourceFile, kind: MediaKind, buf: &mut Vec<u8>) -> io::Result<(Metadata, ReadCost)> {
    let mut cost = ReadCost::default();
    buf.resize(PREFIX, 0);
    let n = read_prefix(file, buf)?;
    cost.bytes += n as u64;
    cost.reads += 1;
    buf.truncate(n);
    let head = buf.as_slice();
    let is_raf = head.starts_with(b"FUJIFILMCCD-RAW");
    let mut meta = Metadata::default();
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        let brand = &head[8..12];
        if brand == b"crx " {
            isobmff(file, &mut meta, &mut cost, true)?;
        } else if matches!(brand, b"heic" | b"heix" | b"mif1" | b"msf1" | b"heim" | b"heis" | b"avif" | b"hevc") {
            heif(file, &mut meta, &mut cost)?;
        } else {
            isobmff(file, &mut meta, &mut cost, false)?;
        }
        return Ok((meta, cost));
    }
    if kind == MediaKind::Video {
        // MTS/M2TS, AVI, MXF, BRAW, R3D: no container date in M1.
        return Ok((meta, cost));
    }
    let parsed = exif_from_prefix(head, &mut meta);
    if !parsed && n == PREFIX {
        // The EXIF ran past the prefix (a long MakerNote): one larger read.
        buf.resize(LARGER_PREFIX, 0);
        let n = read_prefix(file, buf)?;
        cost.bytes += n as u64;
        cost.reads += 1;
        buf.truncate(n);
        exif_from_prefix(buf, &mut meta);
    }
    if is_raf {
        raf(file, buf, &mut meta, &mut cost)?;
    }
    Ok((meta, cost))
}

/// Finds and parses EXIF in a prefix. Returns whether EXIF was parsed, or
/// that there is none to find (so a larger read would not help).
fn exif_from_prefix(head: &[u8], meta: &mut Metadata) -> bool {
    if head.starts_with(&[0xFF, 0xD8]) {
        return jpeg(head, meta);
    }
    if let Some(tiff) = tiff_view(head) {
        return apply_tiff(tiff, meta);
    }
    if head.starts_with(b"\x89PNG") || (head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP")) {
        let mut c = io::Cursor::new(head);
        if let Ok(exif) = exif::Reader::new().read_from_container(&mut c) {
            apply_exif(&exif, meta);
        }
        if head.starts_with(b"\x89PNG") && head.len() >= 24 {
            meta.pixel_width.get_or_insert(be32(&head[16..20]));
            meta.pixel_height.get_or_insert(be32(&head[20..24]));
        }
        return true;
    }
    true
}

/// TIFF and the RAW formats built on it. Panasonic (`IIU\0`) and Olympus
/// (`IIRO`, `IIRS`) change the magic number, so it is put back for the parser.
fn tiff_view(head: &[u8]) -> Option<std::borrow::Cow<'_, [u8]>> {
    let magic = head.get(0..4)?;
    match magic {
        b"II*\0" | b"MM\0*" => Some(std::borrow::Cow::Borrowed(head)),
        b"IIU\0" | b"IIRO" | b"IIRS" => {
            let mut v = head.to_vec();
            v[2] = 0x2A;
            v[3] = 0;
            Some(std::borrow::Cow::Owned(v))
        }
        _ => None,
    }
}

fn apply_tiff(tiff: std::borrow::Cow<'_, [u8]>, meta: &mut Metadata) -> bool {
    match exif::Reader::new().read_raw(tiff.into_owned()) {
        Ok(exif) => {
            apply_exif(&exif, meta);
            true
        }
        Err(_) => false,
    }
}

/// JPEG: the APP1 `Exif` segment, and the frame size from the SOF marker.
fn jpeg(head: &[u8], meta: &mut Metadata) -> bool {
    let mut at = 2;
    let mut exif_done = false;
    let mut truncated = false;
    while at + 4 <= head.len() {
        if head[at] != 0xFF {
            break;
        }
        let marker = head[at + 1];
        if marker == 0xFF {
            at += 1;
            continue;
        }
        if marker == 0xD8 || (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            at += 2;
            continue;
        }
        let len = be16(&head[at + 2..at + 4]) as usize;
        let body = at + 4;
        let end = at + 2 + len;
        if marker == 0xE1 && !exif_done && head.get(body..body + 6) == Some(b"Exif\0\0") {
            if end > head.len() {
                truncated = true;
            } else if apply_tiff(std::borrow::Cow::Borrowed(&head[body + 6..end]), meta) {
                exif_done = true;
            }
        }
        if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) && body + 5 <= head.len() {
            // SOF: precision, height, width. The EXIF size wins when present.
            let h = be16(&head[body + 1..body + 3]);
            let w = be16(&head[body + 3..body + 5]);
            if meta.pixel_width.is_none() && w > 0 && h > 0 {
                meta.pixel_width = Some(u32::from(w));
                meta.pixel_height = Some(u32::from(h));
            }
            return !truncated;
        }
        if marker == 0xDA {
            break;
        }
        at = end;
    }
    !truncated
}

/// Fujifilm RAF: the header points at an embedded JPEG with the EXIF.
fn raf(file: &mut SourceFile, buf: &[u8], meta: &mut Metadata, cost: &mut ReadCost) -> io::Result<()> {
    if buf.len() < 92 {
        return Ok(());
    }
    let offset = u64::from(be32(&buf[84..88]));
    let len = (be32(&buf[88..92]) as usize).min(PREFIX);
    let mut jpg = vec![0u8; len];
    file.seek(SeekFrom::Start(offset))?;
    let n = read_full(file, &mut jpg)?;
    cost.bytes += n as u64;
    cost.reads += 1;
    jpg.truncate(n);
    // The EXIF's pixel size names the picture; without it the preview's frame
    // size stands in, which has the right shape at least.
    jpeg(&jpg, meta);
    Ok(())
}

fn heif(file: &mut SourceFile, meta: &mut Metadata, cost: &mut ReadCost) -> io::Result<()> {
    file.seek(SeekFrom::Start(0))?;
    let mut counting = Counting { inner: file, bytes: 0, reads: 0 };
    let mut reader = io::BufReader::with_capacity(64 * 1024, &mut counting);
    if let Ok(exif) = exif::Reader::new().read_from_container(&mut reader) {
        apply_exif(&exif, meta);
    }
    drop(reader);
    cost.bytes += counting.bytes;
    cost.reads += counting.reads;
    Ok(())
}

struct Counting<'a> {
    inner: &'a mut SourceFile,
    bytes: u64,
    reads: u32,
}

impl Read for Counting<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.bytes += n as u64;
        self.reads += 1;
        Ok(n)
    }
}

impl Seek for Counting<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

/// QuickTime, MP4 and CR3: walk the top-level boxes by their headers (a
/// seek each), read `moov`, and take the date, duration, frame size and
/// codec. CR3 keeps its EXIF in `moov/uuid/CMT1..2`.
fn isobmff(file: &mut SourceFile, meta: &mut Metadata, cost: &mut ReadCost, cr3: bool) -> io::Result<()> {
    let len = file.len()?;
    let mut at = 0u64;
    for _ in 0..64 {
        if at + 8 > len {
            break;
        }
        let mut h = [0u8; 16];
        file.seek(SeekFrom::Start(at))?;
        let n = read_full(file, &mut h)?;
        cost.bytes += n as u64;
        cost.reads += 1;
        if n < 8 {
            break;
        }
        let mut size = u64::from(be32(&h[0..4]));
        let mut header = 8;
        if size == 1 && n == 16 {
            size = be64(&h[8..16]);
            header = 16;
        } else if size == 0 {
            size = len - at;
        }
        if size < header {
            break;
        }
        if &h[4..8] == b"moov" {
            let body = size - header;
            if body > MAX_MOOV {
                break;
            }
            let mut moov = vec![0u8; body as usize];
            file.seek(SeekFrom::Start(at + header))?;
            let n = read_full(file, &mut moov)?;
            cost.bytes += n as u64;
            cost.reads += 1;
            moov.truncate(n);
            parse_moov(&moov, meta, cr3);
            break;
        }
        at += size;
    }
    Ok(())
}

fn boxes(data: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut at = 0usize;
    std::iter::from_fn(move || {
        if at + 8 > data.len() {
            return None;
        }
        let mut size = be32(&data[at..at + 4]) as usize;
        let kind = &data[at + 4..at + 8];
        let mut header = 8;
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

const CANON_UUID: [u8; 16] = [0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48];

fn parse_moov(moov: &[u8], meta: &mut Metadata, cr3: bool) {
    for (kind, body) in boxes(moov) {
        match kind {
            b"mvhd" if !cr3 => mvhd(body, meta),
            b"trak" if !cr3 => trak(body, meta),
            b"uuid" if cr3 && body.len() >= 16 && body[..16] == CANON_UUID => {
                for (k, b) in boxes(&body[16..]) {
                    if matches!(k, b"CMT1" | b"CMT2") {
                        apply_tiff(std::borrow::Cow::Borrowed(b), meta);
                    }
                }
            }
            _ => {}
        }
    }
}

fn mvhd(b: &[u8], meta: &mut Metadata) {
    let Some(&version) = b.first() else { return };
    let (created, timescale, duration) = if version == 1 && b.len() >= 32 {
        (be64(&b[4..12]) as f64, be32(&b[20..24]), be64(&b[24..32]) as f64)
    } else if b.len() >= 20 {
        (f64::from(be32(&b[4..8])), be32(&b[12..16]), f64::from(be32(&b[16..20])))
    } else {
        return;
    };
    if created > 0.0 {
        meta.capture_date = Some(created - MAC_EPOCH_OFFSET);
        meta.capture_date_source = Some(SOURCE_CONTAINER);
    }
    if timescale > 0 {
        meta.duration_seconds = Some(duration / f64::from(timescale));
    }
}

fn trak(b: &[u8], meta: &mut Metadata) {
    let mut size = None;
    let mut is_video = false;
    let mut codec = None;
    for (kind, body) in boxes(b) {
        match kind {
            b"tkhd" if body.len() >= 84 => {
                // Width and height are 16.16 fixed point at the end.
                let w = be32(&body[body.len() - 8..body.len() - 4]) >> 16;
                let h = be32(&body[body.len() - 4..]) >> 16;
                size = Some((w, h));
            }
            b"mdia" => {
                for (k, mb) in boxes(body) {
                    if k == b"hdlr" && mb.len() >= 12 && &mb[8..12] == b"vide" {
                        is_video = true;
                    }
                    if k == b"minf" {
                        for (k2, b2) in boxes(mb) {
                            if k2 == b"stbl" {
                                for (k3, b3) in boxes(b2) {
                                    // stsd: version/flags, count, then the first entry's size and format.
                                    if k3 == b"stsd" && b3.len() >= 16 {
                                        codec = Some(String::from_utf8_lossy(&b3[12..16]).into_owned());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if is_video && meta.pixel_width.is_none() {
        if let Some((w, h)) = size.filter(|&(w, h)| w > 0 && h > 0) {
            meta.pixel_width = Some(w);
            meta.pixel_height = Some(h);
        }
        meta.codec_four_cc = codec;
    }
}

fn field(exif: &exif::Exif, number: u16) -> Option<&exif::Field> {
    // By number, whatever the IFD: CR3's CMT2 holds the EXIF IFD as a plain TIFF IFD0.
    exif.fields().find(|f| f.ifd_num == exif::In::PRIMARY && f.tag.number() == number)
}

fn ascii(exif: &exif::Exif, number: u16) -> Option<String> {
    match &field(exif, number)?.value {
        exif::Value::Ascii(v) => {
            let s = String::from_utf8_lossy(v.first()?).trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_owned();
            (!s.is_empty()).then_some(s)
        }
        _ => None,
    }
}

fn uint(exif: &exif::Exif, number: u16) -> Option<u32> {
    field(exif, number)?.value.get_uint(0)
}

fn rational(exif: &exif::Exif, number: u16) -> Option<f64> {
    match &field(exif, number)?.value {
        exif::Value::Rational(v) => v.first().filter(|r| r.denom != 0).map(|r| r.to_f64()),
        exif::Value::SRational(v) => v.first().filter(|r| r.denom != 0).map(|r| r.to_f64()),
        _ => None,
    }
}

fn apply_exif(exif: &exif::Exif, meta: &mut Metadata) {
    if let Some(dt) = ascii(exif, 0x9003).and_then(|s| parse_exif_date(&s)) {
        let offset = ascii(exif, 0x9011).and_then(|s| parse_offset(&s));
        meta.capture_date = Some(dt - f64::from(offset.unwrap_or(0)));
        meta.capture_date_source = Some(SOURCE_EXIF);
        meta.utc_offset_seconds = offset;
    }
    meta.camera_make = meta.camera_make.take().or_else(|| ascii(exif, 0x010F));
    meta.camera_model = meta.camera_model.take().or_else(|| ascii(exif, 0x0110));
    meta.lens_model = meta.lens_model.take().or_else(|| ascii(exif, 0xA434));
    if meta.orientation.is_none() {
        meta.orientation = uint(exif, 0x0112).and_then(|o| u16::try_from(o).ok()).filter(|o| (1..=8).contains(o));
    }
    if let (Some(w), Some(h)) = (uint(exif, 0xA002), uint(exif, 0xA003))
        && w > 0
        && h > 0
    {
        meta.pixel_width = Some(w);
        meta.pixel_height = Some(h);
    } else if meta.pixel_width.is_none() {
        // TIFF-based RAWs (DNG, RW2, ARW, NEF) often omit Exif PixelX/YDimension
        // and carry dimensions in ImageWidth (0x0100) / ImageLength (0x0101).
        // Pick the largest width/height pair across IFDs to skip small IFD0 thumbnails.
        let best_w = exif
            .fields()
            .filter(|f| f.tag.number() == 0x0100)
            .filter_map(|f| f.value.get_uint(0))
            .max();
        let best_h = exif
            .fields()
            .filter(|f| f.tag.number() == 0x0101)
            .filter_map(|f| f.value.get_uint(0))
            .max();
        if let (Some(w), Some(h)) = (best_w, best_h)
            && w > 0
            && h > 0
        {
            meta.pixel_width = Some(w);
            meta.pixel_height = Some(h);
        }
    }
    meta.iso = meta.iso.or_else(|| uint(exif, 0x8827));
    meta.exposure_time_seconds = meta.exposure_time_seconds.or_else(|| rational(exif, 0x829A));
    meta.f_number = meta.f_number.or_else(|| rational(exif, 0x829D));
    meta.focal_length_mm = meta.focal_length_mm.or_else(|| rational(exif, 0x920A));
}

/// `YYYY:MM:DD HH:MM:SS` as seconds since 1970, read as UTC.
pub fn parse_exif_date(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> { std::str::from_utf8(b.get(r)?).ok()?.trim().parse().ok() };
    let (y, mo, d, h, mi, sec) = (num(0..4)?, num(5..7)?, num(8..10)?, num(11..13)?, num(14..16)?, num(17..19)?);
    if y < 1800 || !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    Some((days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec) as f64)
}

/// `+HH:MM` or `-HH:MM` as seconds east of UTC.
pub fn parse_offset(s: &str) -> Option<i32> {
    let b = s.trim().as_bytes();
    if b.len() < 6 || b[3] != b':' {
        return None;
    }
    let sign = match b[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let h: i32 = std::str::from_utf8(&b[1..3]).ok()?.parse().ok()?;
    let m: i32 = std::str::from_utf8(&b[4..6]).ok()?.parse().ok()?;
    (h <= 14 && m < 60).then_some(sign * (h * 3600 + m * 60))
}

/// Days from 1970-01-01 (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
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
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[..8]);
    u64::from_be_bytes(a)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::fixtures;
    use mirume_fsio::{LocalFs, SourceFs};

    fn read(bytes: &[u8], name: &str) -> Metadata {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join(name);
        std::fs::write(&p, bytes).unwrap();
        let mut f = LocalFs.open(&p).unwrap();
        let kind = MediaKind::from_name(name).unwrap();
        extract(&mut f, kind, &mut Vec::new()).unwrap().0
    }

    #[test]
    fn dates() {
        assert_eq!(parse_exif_date("2024:06:01 12:30:15"), Some(1_717_245_015.0));
        assert_eq!(parse_exif_date("1970:01:01 00:00:00"), Some(0.0));
        assert_eq!(parse_exif_date("0000:00:00 00:00:00"), None);
        assert_eq!(parse_offset("+02:00"), Some(7200));
        assert_eq!(parse_offset("-05:30"), Some(-19800));
        assert_eq!(parse_offset("Z"), None);
    }

    #[test]
    fn jpeg_exif_and_size() {
        let jpg = fixtures::jpeg_with_exif("2024:06:01 12:30:15", Some("+02:00"), "Sony", "ILCE-7M3", 6000, 4000, 6);
        let m = read(&jpg, "a.jpg");
        assert_eq!(m.capture_date, Some(1_717_245_015.0 - 7200.0));
        assert_eq!(m.capture_date_source, Some(SOURCE_EXIF));
        assert_eq!(m.utc_offset_seconds, Some(7200));
        assert_eq!(m.camera_make.as_deref(), Some("Sony"));
        assert_eq!(m.camera_model.as_deref(), Some("ILCE-7M3"));
        assert_eq!((m.pixel_width, m.pixel_height), (Some(6000), Some(4000)));
        assert_eq!(m.orientation, Some(6));
    }

    #[test]
    fn tiff_raw_and_panasonic_magic() {
        let tiff = fixtures::tiff_with_exif("2023:01:02 03:04:05", "Panasonic", "DC-S9", b"II*\0");
        let m = read(&tiff, "a.dng");
        assert_eq!(m.capture_date, parse_exif_date("2023:01:02 03:04:05"));
        let mut rw2 = tiff.clone();
        rw2[2] = b'U';
        let m = read(&rw2, "a.rw2");
        assert_eq!(m.camera_model.as_deref(), Some("DC-S9"));
    }

    #[test]
    fn quicktime_date_duration_size() {
        let mov = fixtures::quicktime(1_717_245_015, 25 * 600, 600, 3840, 2160, b"hvc1", true);
        let m = read(&mov, "c.mov");
        assert_eq!(m.capture_date, Some(1_717_245_015.0));
        assert_eq!(m.capture_date_source, Some(SOURCE_CONTAINER));
        assert_eq!(m.duration_seconds, Some(25.0));
        assert_eq!((m.pixel_width, m.pixel_height), (Some(3840), Some(2160)));
        assert_eq!(m.codec_four_cc.as_deref(), Some("hvc1"));
    }

    #[test]
    fn garbage_is_empty_not_an_error() {
        assert_eq!(read(b"not a picture at all", "x.jpg"), Metadata::default());
        assert_eq!(read(&[0xFF, 0xD8, 0xFF, 0xE1, 0xFF, 0xFF, b'E'], "y.jpg"), Metadata::default());
        assert_eq!(read(b"\0\0\0\x08ftyp", "z.mp4"), Metadata::default());
    }
}
