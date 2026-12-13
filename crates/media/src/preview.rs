//! Bounded-read embedded-preview locator and extractor.
//!
//! Reads source files strictly through [`SourceFile`] (read-only). For RAW
//! formats (TIFF-based ARW/CR2/NEF/DNG/ORF/PEF/RW2, Fujifilm RAF, Canon CR3),
//! a 256 KiB prefix (or top-level box seeks for CR3) locates every embedded
//! JPEG preview, then one contiguous ranged read fetches the chosen preview.
//! A 50 MB RAW on a NAS is never read whole.

use std::collections::HashSet;
use std::io::{self, Read, Seek, SeekFrom};

use mirume_core::MediaKind;
use mirume_fsio::{SourceFile, read_prefix};

/// Initial bounded prefix read for container headers and IFDs.
pub const PREFIX_BYTES: usize = 256 * 1024;
/// Fallback prefix read when an IFD runs past 256 KiB.
pub const LARGE_PREFIX_BYTES: usize = 1024 * 1024;
/// Safety cap on a single embedded preview read (32 MiB).
const MAX_PREVIEW_BYTES: u64 = 32 * 1024 * 1024;
/// Safety cap on a `moov` box read (8 MiB).
const MAX_MOOV_BYTES: u64 = 8 * 1024 * 1024;
/// Safety cap on a single IFD read when seeking past the prefix (64 KiB).
const MAX_IFD_BYTES: usize = 64 * 1024;
/// Maximum number of IFDs visited per file (prevents loops in hostile files).
const MAX_IFDS: usize = 64;
/// Grid thumbnail target edge (used to prefer medium previews over full-size).
pub const GRID_MIN_PREVIEW_EDGE: u32 = 512;

/// Why a preview is being requested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewPurpose {
    /// Grid tile (≤512 px): prefer a medium embedded preview (~300 KB) over a
    /// full-size 4–6 MB preview to save ~10× NAS bandwidth, while skipping
    /// tiny 160×120 EXIF thumbnails when a better preview exists.
    Grid,
    /// Full-screen instant viewer: prefer the largest embedded preview.
    Viewer,
}

/// How many bytes and read calls preview location/extraction used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadCost {
    pub bytes: u64,
    pub reads: u32,
}

/// Byte range of an embedded preview inside a source file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreviewSpan {
    pub offset: u64,
    pub length: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

impl PreviewSpan {
    fn long_edge(&self) -> Option<u32> {
        Some(self.width?.max(self.height?))
    }

    fn area(&self) -> u64 {
        match (self.width, self.height) {
            (Some(w), Some(h)) => u64::from(w) * u64::from(h),
            _ => 0,
        }
    }
}

/// Container format detected from file header bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    Jpeg,
    Heif,
    Cr3,
    Raf,
    TiffRaw,
    Raster,
    Video,
    Unknown,
}

/// Extracted embedded JPEG preview bytes plus container orientation.
#[derive(Clone, Debug)]
pub struct EmbeddedJpeg {
    pub bytes: Vec<u8>,
    /// EXIF orientation (`1..=8`) from the container or preview header.
    pub orientation: u16,
    pub span: PreviewSpan,
    pub cost: ReadCost,
}

/// Detects the container format from the leading bytes and extension-based kind.
pub fn detect_container(head: &[u8], kind: MediaKind) -> Container {
    if head.starts_with(&[0xFF, 0xD8]) {
        return Container::Jpeg;
    }
    if head.starts_with(b"FUJIFILMCCD-RAW") {
        return Container::Raf;
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        let brand = &head[8..12];
        if brand == b"crx " {
            return Container::Cr3;
        }
        if matches!(brand, b"heic" | b"heix" | b"mif1" | b"msf1" | b"heim" | b"heis" | b"avif" | b"hevc") {
            return Container::Heif;
        }
        if kind == MediaKind::Video {
            return Container::Video;
        }
    }
    if kind == MediaKind::Video {
        return Container::Video;
    }
    if is_tiff_magic(head) {
        return match kind {
            MediaKind::Raw => Container::TiffRaw,
            _ => Container::Raster,
        };
    }
    if kind == MediaKind::Image {
        return Container::Raster;
    }
    Container::Unknown
}

fn is_tiff_magic(head: &[u8]) -> bool {
    matches!(head.get(0..4), Some(b"II*\0" | b"MM\0*" | b"IIU\0" | b"IIRO" | b"IIRS"))
}

/// Locates and reads the best embedded JPEG preview from a RAW file using
/// bounded reads. Returns `Ok(None)` when the file has no embedded JPEG preview.
pub fn extract_raw_preview(
    file: &mut SourceFile,
    purpose: PreviewPurpose,
) -> io::Result<Option<EmbeddedJpeg>> {
    let file_len = file.len()?;
    if file_len < 16 {
        return Ok(None);
    }

    let mut cost = ReadCost::default();
    let mut head = vec![0u8; PREFIX_BYTES.min(file_len as usize)];
    let n = read_prefix(file, &mut head)?;
    cost.bytes += n as u64;
    cost.reads += 1;
    head.truncate(n);

    if head.starts_with(b"FUJIFILMCCD-RAW") {
        return extract_raf(file, &head, file_len, cost);
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" && &head[8..12] == b"crx " {
        return extract_cr3(file, file_len, purpose, cost);
    }
    if is_tiff_magic(&head) {
        return extract_tiff_raw(file, &mut head, file_len, purpose, cost);
    }
    Ok(None)
}

/// Reads EXIF orientation (`1..=8`) from the APP1 Exif segment of a JPEG slice.
pub fn jpeg_orientation(jpeg: &[u8]) -> Option<u16> {
    if !jpeg.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut at = 2usize;
    while at + 4 <= jpeg.len() {
        if jpeg[at] != 0xFF {
            break;
        }
        let marker = jpeg[at + 1];
        if marker == 0xFF {
            at += 1;
            continue;
        }
        if marker == 0xD8 || (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            at += 2;
            continue;
        }
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        let len = be16(&jpeg[at + 2..at + 4]) as usize;
        if len < 2 {
            break;
        }
        let body = at + 4;
        let end = at + 2 + len;
        if marker == 0xE1 && end <= jpeg.len() && jpeg.get(body..body + 6) == Some(b"Exif\0\0") {
            let tiff = &jpeg[body + 6..end];
            if let Some(o) = tiff_ifd0_orientation(tiff) {
                return Some(o);
            }
        }
        at = end;
    }
    None
}

/// Chooses the best preview span from a list of candidates.
pub fn choose_preview(candidates: &[PreviewSpan], purpose: PreviewPurpose) -> Option<PreviewSpan> {
    let valid: Vec<PreviewSpan> = candidates.iter().copied().filter(|c| c.length >= 64 && c.length <= MAX_PREVIEW_BYTES).collect();
    if valid.is_empty() {
        return None;
    }
    match purpose {
        PreviewPurpose::Viewer => valid
            .into_iter()
            .max_by(|a, b| a.area().cmp(&b.area()).then_with(|| a.length.cmp(&b.length))),
        PreviewPurpose::Grid => {
            // Prefer the smallest candidate that covers the 512 px grid tile.
            let sized_enough: Vec<PreviewSpan> = valid
                .iter()
                .copied()
                .filter(|c| c.long_edge().is_some_and(|e| e >= GRID_MIN_PREVIEW_EDGE))
                .collect();
            if let Some(best) = sized_enough
                .into_iter()
                .min_by(|a, b| a.area().cmp(&b.area()).then_with(|| a.length.cmp(&b.length)))
            {
                return Some(best);
            }
            // If dimensions were omitted in IFDs, prefer the smallest candidate ≥ 16 KiB
            // (skips tiny 160×120 EXIF thumbnails when a real medium preview exists).
            let large_enough: Vec<PreviewSpan> = valid.iter().copied().filter(|c| c.length >= 16_384).collect();
            if let Some(best) = large_enough.into_iter().min_by_key(|c| c.length) {
                return Some(best);
            }
            // Otherwise fall back to the largest available preview.
            valid
                .into_iter()
                .max_by(|a, b| a.area().cmp(&b.area()).then_with(|| a.length.cmp(&b.length)))
        }
    }
}

/// Reads a single preview span from `file` (or slices it directly from `head`
/// if it already sits inside the prefix buffer) and verifies JPEG SOI.
fn read_jpeg_span(
    file: &mut SourceFile,
    head: Option<&[u8]>,
    file_len: u64,
    span: PreviewSpan,
    cost: &mut ReadCost,
) -> io::Result<Option<Vec<u8>>> {
    if span.length < 4 || span.length > MAX_PREVIEW_BYTES {
        return Ok(None);
    }
    let Some(end) = span.offset.checked_add(span.length) else {
        return Ok(None);
    };
    if end > file_len {
        return Ok(None);
    }
    let bytes = if let Some(prefix) = head
        && end <= prefix.len() as u64
    {
        prefix[span.offset as usize..end as usize].to_vec()
    } else {
        let mut buf = vec![0u8; span.length as usize];
        file.seek(SeekFrom::Start(span.offset))?;
        let n = read_full(file, &mut buf)?;
        cost.bytes += n as u64;
        cost.reads += 1;
        buf.truncate(n);
        buf
    };
    if !bytes.starts_with(&[0xFF, 0xD8]) {
        // Some vendor preview tags prepend a small header before JPEG SOI.
        if let Some(pos) = bytes.windows(3).take(64).position(|w| w == [0xFF, 0xD8, 0xFF]) {
            return Ok(Some(bytes[pos..].to_vec()));
        }
        return Ok(None);
    }
    Ok(Some(bytes))
}

// ---- Fujifilm RAF ----

fn extract_raf(
    file: &mut SourceFile,
    head: &[u8],
    file_len: u64,
    mut cost: ReadCost,
) -> io::Result<Option<EmbeddedJpeg>> {
    if head.len() < 92 {
        return Ok(None);
    }
    let offset = u64::from(be32(&head[84..88]));
    let length = u64::from(be32(&head[88..92]));
    let span = PreviewSpan { offset, length, width: None, height: None };
    let Some(bytes) = read_jpeg_span(file, Some(head), file_len, span, &mut cost)? else {
        return Ok(None);
    };
    let orientation = jpeg_orientation(&bytes).unwrap_or(1);
    Ok(Some(EmbeddedJpeg { bytes, orientation, span, cost }))
}

// ---- Canon CR3 ----

const CANON_MOOV_UUID: [u8; 16] = [
    0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48,
];
const CANON_PRVW_UUID: [u8; 16] = [
    0xea, 0xf4, 0x2b, 0x5e, 0x1c, 0x98, 0x4b, 0x88, 0xb9, 0xfb, 0xb7, 0xdc, 0x40, 0x6e, 0x4d, 0x16,
];

fn extract_cr3(
    file: &mut SourceFile,
    file_len: u64,
    purpose: PreviewPurpose,
    mut cost: ReadCost,
) -> io::Result<Option<EmbeddedJpeg>> {
    let mut at = 0u64;
    let mut orientation = None;
    let mut candidates: Vec<PreviewSpan> = Vec::new();

    for _ in 0..64 {
        if at + 8 > file_len {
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
        let mut header = 8u64;
        if size == 1 && n == 16 {
            size = be64(&h[8..16]);
            header = 16;
        } else if size == 0 {
            size = file_len - at;
        }
        if size < header || at.checked_add(size).is_none_or(|e| e > file_len) {
            break;
        }
        let kind = &h[4..8];
        let body_start = at + header;
        let body_len = size - header;

        if kind == b"moov" && body_len <= MAX_MOOV_BYTES {
            let mut moov = vec![0u8; body_len as usize];
            file.seek(SeekFrom::Start(body_start))?;
            let n = read_full(file, &mut moov)?;
            cost.bytes += n as u64;
            cost.reads += 1;
            moov.truncate(n);
            parse_cr3_moov(&moov, &mut orientation, &mut candidates);
        } else if kind == b"uuid" && body_len >= 40 {
            // Check only the 16-byte UUID + PRVW box header without reading mdat.
            let probe_len = body_len.min(64) as usize;
            let mut probe = vec![0u8; probe_len];
            file.seek(SeekFrom::Start(body_start))?;
            let n = read_full(file, &mut probe)?;
            cost.bytes += n as u64;
            cost.reads += 1;
            probe.truncate(n);
            if probe.len() >= 16 && probe[..16] == CANON_PRVW_UUID {
                // Inside this uuid box: 8-byte padding or direct child boxes (`PRVW`).
                parse_cr3_prvw_uuid(&probe[16..], body_start + 16, &mut candidates);
            }
        }
        at += size;
    }

    // Try candidates in preference order; skip non-JPEG tracks (e.g. HDR PQ HEVC).
    let mut remaining = candidates;
    while let Some(span) = choose_preview(&remaining, purpose) {
        if let Some(bytes) = read_jpeg_span(file, None, file_len, span, &mut cost)? {
            let orient = orientation.or_else(|| jpeg_orientation(&bytes)).unwrap_or(1);
            return Ok(Some(EmbeddedJpeg { bytes, orientation: orient, span, cost }));
        }
        remaining.retain(|c| *c != span);
    }
    Ok(None)
}

fn parse_cr3_prvw_uuid(after_uuid: &[u8], base_offset: u64, out: &mut Vec<PreviewSpan>) {
    // Canon puts 8 zero bytes then a `PRVW` box (or `PRVW` directly).
    for start in [0usize, 8usize] {
        if after_uuid.len() >= start + 24 && &after_uuid[start + 4..start + 8] == b"PRVW" {
            // PRVW body (after 8-byte box header):
            // +0..6: unknown/version, +6..8: width (BE u16), +8..10: height (BE u16),
            // +10..12: unknown, +12..16: jpeg_size (BE u32), +16..: JPEG data.
            let body = &after_uuid[start + 8..];
            if body.len() >= 16 {
                let w = u32::from(be16(&body[6..8]));
                let h = u32::from(be16(&body[8..10]));
                let len = u64::from(be32(&body[12..16]));
                let jpeg_offset = base_offset + start as u64 + 8 + 16;
                if len >= 64 {
                    out.push(PreviewSpan {
                        offset: jpeg_offset,
                        length: len,
                        width: (w > 0).then_some(w),
                        height: (h > 0).then_some(h),
                    });
                }
            }
            break;
        }
    }
}

fn parse_cr3_moov(moov: &[u8], orientation: &mut Option<u16>, out: &mut Vec<PreviewSpan>) {
    for (kind, body) in isobmff_boxes(moov) {
        match kind {
            b"uuid" if body.len() >= 16 && body[..16] == CANON_MOOV_UUID => {
                for (k, b) in isobmff_boxes(&body[16..]) {
                    if k == b"CMT1" && orientation.is_none() {
                        *orientation = tiff_ifd0_orientation(b);
                    }
                }
            }
            b"trak" => {
                if let Some(span) = parse_cr3_jpeg_trak(body) {
                    out.push(span);
                }
            }
            _ => {}
        }
    }
}

/// Extracts sample 0's `(offset, length, w, h)` from a CR3 preview `trak`
/// (`stsd` entry `jpeg` or `CRAW` with single JPEG sample in `stsz` + `stco`/`co64`).
fn parse_cr3_jpeg_trak(trak: &[u8]) -> Option<PreviewSpan> {
    let mut is_jpeg_or_video = false;
    let mut width = None;
    let mut height = None;
    let mut offset = None;
    let mut length = None;

    for (kind, body) in isobmff_boxes(trak) {
        if kind != b"mdia" {
            continue;
        }
        for (k, mb) in isobmff_boxes(body) {
            if k != b"minf" {
                continue;
            }
            for (k2, b2) in isobmff_boxes(mb) {
                if k2 != b"stbl" {
                    continue;
                }
                for (k3, b3) in isobmff_boxes(b2) {
                    match k3 {
                        b"stsd" if b3.len() >= 16 => {
                            let fourcc = &b3[12..16];
                            if matches!(fourcc, b"jpeg" | b"CRAW" | b"CTMD") {
                                is_jpeg_or_video = fourcc != b"CTMD";
                            }
                            // Visual sample entry: width at +32..34, height at +34..36 from entry start (+8).
                            if b3.len() >= 44 && is_jpeg_or_video {
                                let w = u32::from(be16(&b3[40..42]));
                                let h = u32::from(be16(&b3[42..44]));
                                if w > 0 && h > 0 {
                                    width = Some(w);
                                    height = Some(h);
                                }
                            }
                        }
                        b"stsz" if b3.len() >= 12 => {
                            let sample_size = be32(&b3[4..8]);
                            let count = be32(&b3[8..12]);
                            if sample_size > 0 {
                                length = Some(u64::from(sample_size));
                            } else if count >= 1 && b3.len() >= 16 {
                                length = Some(u64::from(be32(&b3[12..16])));
                            }
                        }
                        b"stco" if b3.len() >= 12 => {
                            let count = be32(&b3[4..8]);
                            if count >= 1 {
                                offset = Some(u64::from(be32(&b3[8..12])));
                            }
                        }
                        b"co64" if b3.len() >= 16 => {
                            let count = be32(&b3[4..8]);
                            if count >= 1 {
                                offset = Some(be64(&b3[8..16]));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    if is_jpeg_or_video {
        Some(PreviewSpan { offset: offset?, length: length?, width, height })
    } else {
        None
    }
}

fn isobmff_boxes(data: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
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

// ---- TIFF-based RAWs (DNG, ARW, CR2, NEF, ORF, PEF, RW2, SRW, RWL...) ----

#[derive(Clone, Copy, Debug)]
enum Endian {
    Little,
    Big,
}

impl Endian {
    fn u16(self, b: &[u8]) -> u16 {
        match self {
            Self::Little => u16::from_le_bytes([b[0], b[1]]),
            Self::Big => u16::from_be_bytes([b[0], b[1]]),
        }
    }
    fn u32(self, b: &[u8]) -> u32 {
        match self {
            Self::Little => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            Self::Big => u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
        }
    }
}

fn tiff_header(buf: &[u8]) -> Option<(Endian, u64)> {
    if buf.len() < 8 {
        return None;
    }
    let endian = match &buf[0..4] {
        b"II*\0" | b"IIU\0" | b"IIRO" | b"IIRS" => Endian::Little,
        b"MM\0*" => Endian::Big,
        _ => return None,
    };
    // Panasonic RW2 (`IIU\0`) stores the first IFD offset at bytes 4..8, same as TIFF.
    let first_ifd = u64::from(endian.u32(&buf[4..8]));
    Some((endian, first_ifd))
}

fn tiff_ifd0_orientation(tiff: &[u8]) -> Option<u16> {
    let (endian, first_ifd) = tiff_header(tiff)?;
    let at = usize::try_from(first_ifd).ok()?;
    if at + 2 > tiff.len() {
        return None;
    }
    let count = usize::from(endian.u16(&tiff[at..at + 2])).min(512);
    for i in 0..count {
        let e = at + 2 + i * 12;
        if e + 12 > tiff.len() {
            break;
        }
        let tag = endian.u16(&tiff[e..e + 2]);
        if tag == 0x0112 {
            let ty = endian.u16(&tiff[e + 2..e + 4]);
            let val = if ty == 3 { endian.u16(&tiff[e + 8..e + 10]) } else { endian.u32(&tiff[e + 8..e + 12]) as u16 };
            if (1..=8).contains(&val) {
                return Some(val);
            }
        }
    }
    None
}

fn extract_tiff_raw(
    file: &mut SourceFile,
    head: &mut Vec<u8>,
    file_len: u64,
    purpose: PreviewPurpose,
    mut cost: ReadCost,
) -> io::Result<Option<EmbeddedJpeg>> {
    let Some((endian, first_ifd)) = tiff_header(head) else {
        return Ok(None);
    };
    let is_rw2 = head.starts_with(b"IIU\0");
    let mut orientation = None;
    let mut candidates = Vec::new();
    let mut visited = HashSet::new();
    let mut queue = vec![first_ifd];
    let mut grew_prefix = false;

    while let Some(ifd_offset) = queue.pop() {
        if ifd_offset == 0 || ifd_offset >= file_len || visited.len() >= MAX_IFDS || !visited.insert(ifd_offset) {
            continue;
        }

        // If this IFD sits just past our 256 KiB prefix, expand once to 1 MiB.
        if ifd_offset + 256 > head.len() as u64 && ifd_offset < LARGE_PREFIX_BYTES as u64 && !grew_prefix && file_len > head.len() as u64 {
            let target = LARGE_PREFIX_BYTES.min(file_len as usize);
            head.resize(target, 0);
            let n = read_prefix(file, head)?;
            cost.bytes += n as u64;
            cost.reads += 1;
            head.truncate(n);
            grew_prefix = true;
        }

        // Slice the IFD from `head` if present, or perform one targeted bounded read.
        let owned_slice;
        let (buf, base_in_buf): (&[u8], u64) = if ifd_offset < head.len() as u64 {
            (head.as_slice(), 0)
        } else {
            let want = MAX_IFD_BYTES.min((file_len - ifd_offset) as usize);
            let mut tmp = vec![0u8; want];
            file.seek(SeekFrom::Start(ifd_offset))?;
            let n = read_full(file, &mut tmp)?;
            cost.bytes += n as u64;
            cost.reads += 1;
            tmp.truncate(n);
            owned_slice = tmp;
            (owned_slice.as_slice(), ifd_offset)
        };

        let local = (ifd_offset - base_in_buf) as usize;
        if local + 2 > buf.len() {
            continue;
        }
        let count = usize::from(endian.u16(&buf[local..local + 2])).min(512);
        let entries_end = local + 2 + count * 12;
        if entries_end > buf.len() {
            continue;
        }

        let mut width: Option<u32> = None;
        let mut height: Option<u32> = None;
        let mut compression: Option<u32> = None;
        let mut jpeg_off: Option<u64> = None;
        let mut jpeg_len: Option<u64> = None;
        let mut strip_off: Option<u64> = None;
        let mut strip_len: Option<u64> = None;
        let mut strip_count: u32 = 0;

        for i in 0..count {
            let e = local + 2 + i * 12;
            let tag = endian.u16(&buf[e..e + 2]);
            let ty = endian.u16(&buf[e + 2..e + 4]);
            let cnt = endian.u32(&buf[e + 4..e + 8]);
            let val_bytes = &buf[e + 8..e + 12];

            let single_u32 = || -> Option<u32> {
                match ty {
                    3 => Some(u32::from(endian.u16(&val_bytes[0..2]))),
                    4 | 13 => Some(endian.u32(val_bytes)),
                    1 => Some(u32::from(val_bytes[0])),
                    _ => None,
                }
            };

            match tag {
                // Orientation (IFD0 wins)
                0x0112 if orientation.is_none() => {
                    if let Some(v) = single_u32().filter(|&v| (1..=8).contains(&v)) {
                        orientation = Some(v as u16);
                    }
                }
                0x0100 => width = single_u32().filter(|&v| v > 0),
                0x0101 => height = single_u32().filter(|&v| v > 0),
                0x0103 => compression = single_u32(),
                // JPEGInterchangeFormat / Length
                0x0201 => jpeg_off = single_u32().map(u64::from),
                0x0202 => jpeg_len = single_u32().map(u64::from),
                // StripOffsets / StripByteCounts (single-strip JPEG previews, e.g. CR2/DNG/NEF)
                0x0111 if cnt == 1 => {
                    strip_off = single_u32().map(u64::from);
                    strip_count = cnt;
                }
                0x0117 if cnt == 1 => {
                    strip_len = single_u32().map(u64::from);
                }
                // SubIFDs: array of IFD offsets
                0x014A => {
                    if cnt == 1 {
                        if let Some(off) = single_u32() {
                            queue.push(u64::from(off));
                        }
                    } else if cnt <= 16 {
                        let ptr = u64::from(endian.u32(val_bytes));
                        if ptr >= base_in_buf {
                            let p = (ptr - base_in_buf) as usize;
                            for j in 0..cnt as usize {
                                if p + (j + 1) * 4 <= buf.len() {
                                    queue.push(u64::from(endian.u32(&buf[p + j * 4..p + (j + 1) * 4])));
                                }
                            }
                        }
                    }
                }
                // ExifIFD pointer (some RAWs store orientation or preview tags here)
                0x8769 if cnt == 1 => {
                    if let Some(off) = single_u32() {
                        queue.push(u64::from(off));
                    }
                }
                // Panasonic RW2 / Leica RWL JpgFromRaw (tag 0x002E: blob of JPEG bytes)
                0x002E if cnt >= 64 => {
                    let elem_size: u64 = match ty {
                        3 => 2,
                        4 => 4,
                        _ => 1,
                    };
                    let byte_len = u64::from(cnt).saturating_mul(elem_size);
                    let off = u64::from(endian.u32(val_bytes));
                    candidates.push(PreviewSpan { offset: off, length: byte_len, width: None, height: None });
                }
                _ => {}
            }
        }

        if let (Some(off), Some(len)) = (jpeg_off, jpeg_len) {
            candidates.push(PreviewSpan { offset: off, length: len, width, height });
        }
        // Compression 6 (old JPEG) or 7 (new JPEG) with a single strip is an embedded JPEG preview.
        if strip_count == 1
            && matches!(compression, Some(6 | 7))
            && let (Some(off), Some(len)) = (strip_off, strip_len)
        {
            candidates.push(PreviewSpan { offset: off, length: len, width, height });
        }

        // Follow next-IFD pointer (IFD1, IFD2, ...).
        if entries_end + 4 <= buf.len() {
            let next_ifd = u64::from(endian.u32(&buf[entries_end..entries_end + 4]));
            if next_ifd != 0 {
                queue.push(next_ifd);
            }
        }
    }

    // Try candidates in preference order; reject any candidate that isn't a real JPEG
    // (for example, a Lossless JPEG RAW strip whose compression tag is 7).
    let mut remaining = candidates;
    while let Some(span) = choose_preview(&remaining, purpose) {
        if let Some(bytes) = read_jpeg_span(file, Some(head), file_len, span, &mut cost)? {
            // Confirm it is a baseline/progressive preview JPEG (SOF0..SOF2), not a
            // lossless JPEG RAW tile (SOF3 = 0xC3) which zune-jpeg cannot display.
            if !is_lossless_jpeg(&bytes) {
                let orient = orientation.or_else(|| jpeg_orientation(&bytes)).unwrap_or(1);
                return Ok(Some(EmbeddedJpeg { bytes, orientation: orient, span, cost }));
            }
        }
        remaining.retain(|c| *c != span);
    }

    // Bounded fallback scan for vendor RAWs (such as newer Panasonic RW2 variants)
    // whose embedded JPEG sits inside the leading 1 MiB header under a private tag.
    if !grew_prefix && file_len > head.len() as u64 {
        let target = LARGE_PREFIX_BYTES.min(file_len as usize);
        head.resize(target, 0);
        let n = read_prefix(file, head)?;
        cost.bytes += n as u64;
        cost.reads += 1;
        head.truncate(n);
    }
    if let Some((off, bytes)) = scan_embedded_jpeg(head, is_rw2) {
        let span = PreviewSpan { offset: off as u64, length: bytes.len() as u64, width: None, height: None };
        let orient = orientation.or_else(|| jpeg_orientation(&bytes)).unwrap_or(1);
        return Ok(Some(EmbeddedJpeg { bytes, orientation: orient, span, cost }));
    }
    Ok(None)
}

/// Scans an already-read RAW header prefix for a displayable embedded JPEG
/// (`FF D8 FF E0/E1/DB ... FF D9`), preferring the largest valid preview.
fn scan_embedded_jpeg(buf: &[u8], prefer_largest: bool) -> Option<(usize, Vec<u8>)> {
    let mut best: Option<(usize, usize)> = None;
    let mut i = 16usize;
    while i + 4 < buf.len() {
        if buf[i] == 0xFF
            && buf[i + 1] == 0xD8
            && buf[i + 2] == 0xFF
            && matches!(buf[i + 3], 0xE0 | 0xE1 | 0xDB)
            && let Some(end) = find_jpeg_eoi(&buf[i..])
            && end >= 4096
            && !is_lossless_jpeg(&buf[i..i + end])
        {
            let take = match best {
                None => true,
                Some((_, prev_len)) => prefer_largest && end > prev_len,
            };
            if take {
                best = Some((i, end));
            }
            i += end;
            continue;
        }
        i += 1;
    }
    best.map(|(off, len)| (off, buf[off..off + len].to_vec()))
}

/// Finds the end offset (inclusive of `FF D9`) of a JPEG starting at `bytes[0]`.
fn find_jpeg_eoi(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut at = 2usize;
    let mut in_entropy = false;
    while at + 1 < bytes.len() {
        if !in_entropy {
            if bytes[at] != 0xFF {
                return None;
            }
            let m = bytes[at + 1];
            if m == 0xFF {
                at += 1;
                continue;
            }
            if m == 0xD9 {
                return Some(at + 2);
            }
            if m == 0xD8 || (0xD0..=0xD7).contains(&m) || m == 0x01 {
                at += 2;
                continue;
            }
            if at + 4 > bytes.len() {
                return None;
            }
            let len = be16(&bytes[at + 2..at + 4]) as usize;
            if len < 2 || at + 2 + len > bytes.len() {
                return None;
            }
            at += 2 + len;
            if m == 0xDA {
                in_entropy = true;
            }
        } else if bytes[at] == 0xFF {
            let next = bytes[at + 1];
            if next == 0x00 || (0xD0..=0xD7).contains(&next) {
                at += 2;
            } else if next == 0xD9 {
                return Some(at + 2);
            } else if next == 0xFF {
                at += 1;
            } else {
                in_entropy = false;
            }
        } else {
            at += 1;
        }
    }
    None
}

/// Checks whether a JPEG bitstream uses lossless SOF3 (used by CR2/DNG RAW data,
/// not displayable previews).
fn is_lossless_jpeg(bytes: &[u8]) -> bool {
    let mut at = 2usize;
    let limit = bytes.len().min(64 * 1024);
    while at + 4 <= limit {
        if bytes[at] != 0xFF {
            break;
        }
        let m = bytes[at + 1];
        if m == 0xFF {
            at += 1;
            continue;
        }
        if m == 0xD8 || (0xD0..=0xD7).contains(&m) || m == 0x01 {
            at += 2;
            continue;
        }
        if matches!(m, 0xC3 | 0xC7 | 0xCB | 0xCF) {
            return true;
        }
        if matches!(m, 0xC0..=0xC2 | 0xC5..=0xC6 | 0xC9..=0xCA | 0xCD..=0xCE | 0xDA | 0xD9) {
            return false;
        }
        let len = be16(&bytes[at + 2..at + 4]) as usize;
        if len < 2 {
            break;
        }
        at += 2 + len;
    }
    false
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
mod tests {
    use super::*;
    use mirume_fsio::{LocalFs, SourceFs};

    fn tiny_jpeg(w: u16, h: u16) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xC0, 0, 17, 8];
        out.extend_from_slice(&h.to_be_bytes());
        out.extend_from_slice(&w.to_be_bytes());
        out.extend_from_slice(&[3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        // Pad to >64 bytes so span validation accepts it.
        out.extend_from_slice(&[0xFF, 0xFE, 0, 64]);
        out.extend(std::iter::repeat_n(0x42, 62));
        out.extend_from_slice(&[0xFF, 0xD9]);
        out
    }

    /// Builds a synthetic TIFF-based RAW with a small IFD1 thumbnail and a
    /// larger SubIFD preview (plus a large tail of raw sensor padding).
    fn synthetic_tiff_raw(orientation: u16) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let small = tiny_jpeg(160, 120);
        let medium = tiny_jpeg(1616, 1080);

        // Layout:
        // 0..8: TIFF header (II*\0, IFD0 at 8)
        // 8..: IFD0 (Orientation + SubIFDs -> sub_at; next -> ifd1_at)
        // sub_at..: SubIFD (Width 1616, Height 1080, JPEGInterchangeFormat, Length)
        // ifd1_at..: IFD1 (Width 160, Height 120, JPEGInterchangeFormat, Length)
        // data_at: small jpeg, then 512 KiB of padding, then medium jpeg
        let ifd0_at = 8u32;
        let ifd0_len = 2 + 2 * 12 + 4;
        let sub_at = ifd0_at + ifd0_len;
        let sub_len = 2 + 4 * 12 + 4;
        let ifd1_at = sub_at + sub_len;
        let ifd1_len = 2 + 4 * 12 + 4;
        let small_at = ifd1_at + ifd1_len;
        let medium_at = small_at + small.len() as u32 + 512 * 1024;

        let mut out = Vec::new();
        out.extend_from_slice(b"II*\0");
        out.extend_from_slice(&ifd0_at.to_le_bytes());

        // IFD0: 2 entries (0x0112 Orientation, 0x014A SubIFDs)
        out.extend_from_slice(&2u16.to_le_bytes());
        write_entry_le(&mut out, 0x0112, 3, 1, u32::from(orientation));
        write_entry_le(&mut out, 0x014A, 4, 1, sub_at);
        out.extend_from_slice(&ifd1_at.to_le_bytes());

        // SubIFD: 4 entries
        out.extend_from_slice(&4u16.to_le_bytes());
        write_entry_le(&mut out, 0x0100, 4, 1, 1616);
        write_entry_le(&mut out, 0x0101, 4, 1, 1080);
        write_entry_le(&mut out, 0x0201, 4, 1, medium_at);
        write_entry_le(&mut out, 0x0202, 4, 1, medium.len() as u32);
        out.extend_from_slice(&0u32.to_le_bytes());

        // IFD1: 4 entries
        out.extend_from_slice(&4u16.to_le_bytes());
        write_entry_le(&mut out, 0x0100, 4, 1, 160);
        write_entry_le(&mut out, 0x0101, 4, 1, 120);
        write_entry_le(&mut out, 0x0201, 4, 1, small_at);
        write_entry_le(&mut out, 0x0202, 4, 1, small.len() as u32);
        out.extend_from_slice(&0u32.to_le_bytes());

        assert_eq!(out.len() as u32, small_at);
        out.extend_from_slice(&small);
        out.resize(medium_at as usize, 0);
        out.extend_from_slice(&medium);
        // Append 2 MiB of dummy RAW data to prove we never read the whole file.
        out.extend(std::iter::repeat_n(0xAA, 2 * 1024 * 1024));
        (out, small, medium)
    }

    fn write_entry_le(out: &mut Vec<u8>, tag: u16, ty: u16, count: u32, val: u32) {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&ty.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&val.to_le_bytes());
    }

    #[test]
    fn tiff_raw_extracts_medium_preview_with_bounded_reads() {
        let (raw, _small, medium) = synthetic_tiff_raw(6);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.arw");
        std::fs::write(&path, &raw).unwrap();

        let mut f = LocalFs.open(&path).unwrap();
        let preview = extract_raw_preview(&mut f, PreviewPurpose::Grid).unwrap().unwrap();
        assert_eq!(preview.bytes, medium);
        assert_eq!(preview.orientation, 6);
        assert_eq!(preview.cost.reads, 2, "prefix + one ranged read for the preview");
        assert!(preview.cost.bytes < 300 * 1024, "never read the 2 MiB raw payload: {}", preview.cost.bytes);
    }

    #[test]
    fn raf_extracts_embedded_jpeg() {
        let jpg = tiny_jpeg(2048, 1365);
        let mut raf = vec![0u8; 160];
        raf[..15].copy_from_slice(b"FUJIFILMCCD-RAW");
        raf[84..88].copy_from_slice(&160u32.to_be_bytes());
        raf[88..92].copy_from_slice(&(jpg.len() as u32).to_be_bytes());
        raf.extend_from_slice(&jpg);
        raf.extend(std::iter::repeat_n(0x55, 1024 * 1024));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fuji.raf");
        std::fs::write(&path, &raf).unwrap();
        let mut f = LocalFs.open(&path).unwrap();
        let preview = extract_raw_preview(&mut f, PreviewPurpose::Viewer).unwrap().unwrap();
        assert_eq!(preview.bytes, jpg);
        assert_eq!(preview.cost.reads, 1, "preview already inside the 256 KiB prefix");
    }

    #[test]
    fn cr3_extracts_prvw_box() {
        let jpg = tiny_jpeg(1620, 1080);
        let mut prvw_body = vec![0u8; 16];
        prvw_body[6..8].copy_from_slice(&1620u16.to_be_bytes());
        prvw_body[8..10].copy_from_slice(&1080u16.to_be_bytes());
        prvw_body[12..16].copy_from_slice(&(jpg.len() as u32).to_be_bytes());
        prvw_body.extend_from_slice(&jpg);
        let mut prvw_box = ((8 + prvw_body.len()) as u32).to_be_bytes().to_vec();
        prvw_box.extend_from_slice(b"PRVW");
        prvw_box.extend_from_slice(&prvw_body);

        let mut uuid_body = CANON_PRVW_UUID.to_vec();
        uuid_body.extend_from_slice(&[0u8; 8]);
        uuid_body.extend_from_slice(&prvw_box);
        let mut uuid_box = ((8 + uuid_body.len()) as u32).to_be_bytes().to_vec();
        uuid_box.extend_from_slice(b"uuid");
        uuid_box.extend_from_slice(&uuid_body);

        let mut cr3 = 24u32.to_be_bytes().to_vec();
        cr3.extend_from_slice(b"ftypcrx \0\0\0\x01crx isom");
        cr3.extend_from_slice(&uuid_box);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("canon.cr3");
        std::fs::write(&path, &cr3).unwrap();
        let mut f = LocalFs.open(&path).unwrap();
        let preview = extract_raw_preview(&mut f, PreviewPurpose::Grid).unwrap().unwrap();
        assert_eq!(preview.bytes, jpg);
        assert_eq!((preview.span.width, preview.span.height), (Some(1620), Some(1080)));
    }

    #[test]
    fn choose_preview_prefers_medium_for_grid_and_largest_for_viewer() {
        let c = [
            PreviewSpan { offset: 0, length: 8_000, width: Some(160), height: Some(120) },
            PreviewSpan { offset: 1, length: 280_000, width: Some(1616), height: Some(1080) },
            PreviewSpan { offset: 2, length: 4_500_000, width: Some(6000), height: Some(4000) },
        ];
        assert_eq!(choose_preview(&c, PreviewPurpose::Grid).unwrap().offset, 1);
        assert_eq!(choose_preview(&c, PreviewPurpose::Viewer).unwrap().offset, 2);
    }

    #[test]
    fn rw2_extracts_jpg_from_raw_and_fallback_scan() {
        // Build a synthetic >4 KiB JPEG so both tag 0x002E and the bounded SOI/EOI scan accept it.
        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        jpg.extend_from_slice(b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        jpg.extend_from_slice(&[0xFF, 0xC0, 0, 17, 8]);
        jpg.extend_from_slice(&1280u16.to_be_bytes());
        jpg.extend_from_slice(&1920u16.to_be_bytes());
        jpg.extend_from_slice(&[3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00]);
        jpg.extend(std::iter::repeat_n(0x42, 5000));
        jpg.extend_from_slice(&[0xFF, 0xD9]);

        // 1) Standard Panasonic RW2 (`IIU\0`) with IFD0 at 0x18 and tag 0x002E (`JpgFromRaw`).
        let ifd0_at = 24u32;
        let jpg_at = ifd0_at + 2 + 2 * 12 + 4 + 16;
        let mut rw2 = Vec::new();
        rw2.extend_from_slice(b"IIU\0");
        rw2.extend_from_slice(&ifd0_at.to_le_bytes());
        rw2.resize(ifd0_at as usize, 0);
        rw2.extend_from_slice(&2u16.to_le_bytes());
        write_entry_le(&mut rw2, 0x0112, 3, 1, 6);
        write_entry_le(&mut rw2, 0x002E, 7, jpg.len() as u32, jpg_at);
        rw2.extend_from_slice(&0u32.to_le_bytes());
        rw2.resize(jpg_at as usize, 0);
        rw2.extend_from_slice(&jpg);

        let dir = tempfile::tempdir().unwrap();
        let p1 = dir.path().join("lumix.rw2");
        std::fs::write(&p1, &rw2).unwrap();
        let mut f1 = LocalFs.open(&p1).unwrap();
        let prev1 = extract_raw_preview(&mut f1, PreviewPurpose::Viewer).unwrap().unwrap();
        assert_eq!(prev1.bytes, jpg);
        assert_eq!(prev1.orientation, 6);

        // 2) Vendor RW2 variant without tag 0x002E -> bounded SOI/EOI scan still finds the JPEG.
        let mut rw2_private = vec![0u8; 64];
        rw2_private[0..4].copy_from_slice(b"IIU\0");
        rw2_private[4..8].copy_from_slice(&24u32.to_le_bytes());
        rw2_private.extend_from_slice(&jpg);
        let p2 = dir.path().join("lumix_private.rw2");
        std::fs::write(&p2, &rw2_private).unwrap();
        let mut f2 = LocalFs.open(&p2).unwrap();
        let prev2 = extract_raw_preview(&mut f2, PreviewPurpose::Grid).unwrap().unwrap();
        assert_eq!(prev2.bytes, jpg);
    }
}
