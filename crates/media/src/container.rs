//! Shared low-level binary container helpers for ISOBMFF/QuickTime boxes,
//! TIFF/RAW IFD headers, JPEG marker segments, and bounded file reads.
//!
//! Used by [`crate::full_meta`], [`crate::preview`], and [`crate::log_detect`]
//! so binary header walking has one audited, bounded implementation.

use std::io::{self, Read, Seek, SeekFrom};

use mirume_fsio::SourceFile;

/// Safety cap on a `moov` box read (8 MiB).
pub(crate) const MAX_MOOV_BYTES: u64 = 8 * 1024 * 1024;
/// Maximum number of top-level ISOBMFF boxes walked per file.
pub(crate) const MAX_TOP_LEVEL_BOXES: usize = 64;

/// Canon CR3 `moov`-level UUID box holding `CMT1` / `CMT2` EXIF TIFF blocks.
pub(crate) const CANON_CR3_MOOV_UUID: [u8; 16] = [
    0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48,
];

// ---- Endianness & bounded I/O ----

#[inline]
pub(crate) fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

#[inline]
pub(crate) fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
pub(crate) fn be64(b: &[u8]) -> u64 {
    u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

/// Byte order of a TIFF / EXIF IFD structure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Endian {
    Little,
    Big,
}

impl Endian {
    #[inline]
    pub(crate) fn u16(self, b: &[u8]) -> u16 {
        match self {
            Self::Little => u16::from_le_bytes([b[0], b[1]]),
            Self::Big => u16::from_be_bytes([b[0], b[1]]),
        }
    }

    #[inline]
    pub(crate) fn u32(self, b: &[u8]) -> u32 {
        match self {
            Self::Little => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            Self::Big => u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
        }
    }
}

/// Reads until `buf` is filled or EOF is reached, retrying on `Interrupted`.
pub(crate) fn read_full(file: &mut SourceFile, buf: &mut [u8]) -> io::Result<usize> {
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

// ---- ISOBMFF / QuickTime box walking ----

/// Header metadata for one top-level ISOBMFF / QuickTime box in a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TopLevelBox {
    pub kind: [u8; 4],
    pub body_offset: u64,
    pub body_len: u64,
    pub next_offset: u64,
}

/// Reads the 8- or 16-byte header of the top-level ISOBMFF box at `at`.
///
/// Returns `(Some(box_header), bytes_read, reads)` on a valid bounded box, or
/// `(None, bytes_read, reads)` when EOF is reached or the box size is invalid.
pub(crate) fn read_top_level_box_header(
    file: &mut SourceFile,
    at: u64,
    file_len: u64,
) -> io::Result<(Option<TopLevelBox>, u64, u32)> {
    if at + 8 > file_len {
        return Ok((None, 0, 0));
    }
    let mut h = [0u8; 16];
    file.seek(SeekFrom::Start(at))?;
    let n = read_full(file, &mut h)?;
    let bytes = n as u64;
    if n < 8 {
        return Ok((None, bytes, 1));
    }
    let mut size = u64::from(be32(&h[0..4]));
    let mut header = 8u64;
    if size == 1 && n == 16 {
        size = be64(&h[8..16]);
        header = 16;
    } else if size == 0 {
        size = file_len - at;
    }
    let Some(next_offset) = at.checked_add(size) else {
        return Ok((None, bytes, 1));
    };
    if size < header || next_offset > file_len {
        return Ok((None, bytes, 1));
    }
    Ok((
        Some(TopLevelBox {
            kind: [h[4], h[5], h[6], h[7]],
            body_offset: at + header,
            body_len: size - header,
            next_offset,
        }),
        bytes,
        1,
    ))
}

/// Iterates over contiguous ISOBMFF boxes `(fourcc, body)` inside an in-memory slice.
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
        if size < header {
            return None;
        }
        let end = at.checked_add(size).filter(|&e| e <= data.len())?;
        let body = &data[at + header..end];
        at = end;
        Some((kind, body))
    })
}

/// Locates and reads the top-level `moov` box body (bounded to [`MAX_MOOV_BYTES`]).
pub(crate) fn read_moov_box(file: &mut SourceFile) -> io::Result<Vec<u8>> {
    let len = file.len()?;
    let mut at = 0u64;
    for _ in 0..MAX_TOP_LEVEL_BOXES {
        let (Some(bx), _, _) = read_top_level_box_header(file, at, len)? else {
            break;
        };
        if &bx.kind == b"moov" {
            if bx.body_len > MAX_MOOV_BYTES {
                return Err(io::Error::other("moov box exceeds 8 MiB limit"));
            }
            let mut buf = vec![0u8; bx.body_len as usize];
            file.seek(SeekFrom::Start(bx.body_offset))?;
            let got = read_full(file, &mut buf)?;
            buf.truncate(got);
            return Ok(buf);
        }
        at = bx.next_offset;
    }
    Err(io::Error::new(io::ErrorKind::NotFound, "moov box not found"))
}

// ---- TIFF / RAW header & IFD binary parsing ----

/// Returns `true` if `head` starts with a standard TIFF or vendor TIFF-based RAW
/// magic (`II*\0`, `MM\0*`, Panasonic `IIU\0`, Olympus `IIRO` / `IIRS`).
pub(crate) fn is_tiff_magic(head: &[u8]) -> bool {
    matches!(head.get(0..4), Some(b"II*\0" | b"MM\0*" | b"IIU\0" | b"IIRO" | b"IIRS"))
}

/// Recognizes TIFF / vendor TIFF-RAW magic and normalizes Panasonic/Olympus
/// magic bytes in place to standard `II*\0` so `kamadak-exif` can parse them.
pub(crate) fn normalize_tiff_header_in_place(head: &mut [u8]) -> bool {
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

/// Parses a TIFF (or Panasonic/Olympus TIFF-RAW) 8-byte header into `(endian, first_ifd_offset)`.
pub(crate) fn tiff_header(buf: &[u8]) -> Option<(Endian, u64)> {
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

/// A parsed 12-byte TIFF IFD entry.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TiffIfdEntry<'a> {
    pub tag: u16,
    pub ty: u16,
    pub count: u32,
    pub val_bytes: &'a [u8],
}

impl TiffIfdEntry<'_> {
    /// Decodes an inline scalar BYTE (1), SHORT (3), LONG (4), or IFD (13) value.
    pub(crate) fn single_u32(&self, endian: Endian) -> Option<u32> {
        match self.ty {
            3 => Some(u32::from(endian.u16(&self.val_bytes[0..2]))),
            4 | 13 => Some(endian.u32(self.val_bytes)),
            1 => Some(u32::from(self.val_bytes[0])),
            _ => None,
        }
    }
}

/// Parsed TIFF IFD header at `local` inside `buf`.
pub(crate) struct TiffIfd<'a> {
    endian: Endian,
    buf: &'a [u8],
    local: usize,
    count: usize,
}

impl<'a> TiffIfd<'a> {
    /// Parses the 2-byte entry count of an IFD starting at `local` (capped at 512 entries).
    pub(crate) fn parse(buf: &'a [u8], local: usize, endian: Endian) -> Option<Self> {
        if local + 2 > buf.len() {
            return None;
        }
        let count = usize::from(endian.u16(&buf[local..local + 2])).min(512);
        Some(Self { endian, buf, local, count })
    }

    /// Byte offset immediately following the `count` 12-byte entries.
    pub(crate) fn entries_end(&self) -> usize {
        self.local + 2 + self.count * 12
    }

    /// Whether all `count` entries fit inside `buf`.
    pub(crate) fn has_all_entries(&self) -> bool {
        self.entries_end() <= self.buf.len()
    }

    /// Iterates over entries that fit within `buf`.
    pub(crate) fn entries(&self) -> impl Iterator<Item = TiffIfdEntry<'a>> + '_ {
        let endian = self.endian;
        let buf = self.buf;
        let local = self.local;
        (0..self.count).map_while(move |i| {
            let e = local + 2 + i * 12;
            if e + 12 > buf.len() {
                return None;
            }
            Some(TiffIfdEntry {
                tag: endian.u16(&buf[e..e + 2]),
                ty: endian.u16(&buf[e + 2..e + 4]),
                count: endian.u32(&buf[e + 4..e + 8]),
                val_bytes: &buf[e + 8..e + 12],
            })
        })
    }

    /// Reads the trailing 4-byte next-IFD offset if present and non-zero.
    pub(crate) fn next_ifd_offset(&self) -> Option<u64> {
        let end = self.entries_end();
        if end + 4 > self.buf.len() {
            return None;
        }
        let next = u64::from(self.endian.u32(&self.buf[end..end + 4]));
        (next != 0).then_some(next)
    }
}

/// Reads EXIF orientation (`1..=8`) directly from IFD0 of a TIFF slice.
pub(crate) fn tiff_ifd0_orientation(tiff: &[u8]) -> Option<u16> {
    let (endian, first_ifd) = tiff_header(tiff)?;
    let at = usize::try_from(first_ifd).ok()?;
    let ifd = TiffIfd::parse(tiff, at, endian)?;
    for entry in ifd.entries() {
        if entry.tag == 0x0112 {
            let val = if entry.ty == 3 {
                endian.u16(&entry.val_bytes[0..2])
            } else {
                endian.u32(entry.val_bytes) as u16
            };
            if (1..=8).contains(&val) {
                return Some(val);
            }
        }
    }
    None
}

// ---- JPEG marker/segment walking ----

/// Iterates over `(marker, payload)` segments before SOS (`0xDA`) / EOI (`0xD9`)
/// in a JPEG slice starting with `FF D8`.
pub(crate) fn iter_jpeg_segments(data: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let valid = data.starts_with(&[0xFF, 0xD8]);
    let mut at = if valid { 2usize } else { data.len() };
    std::iter::from_fn(move || {
        while at + 4 <= data.len() {
            if data[at] != 0xFF {
                at = data.len();
                return None;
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
            if marker == 0xDA || marker == 0xD9 {
                at = data.len();
                return None;
            }
            let len = be16(&data[at + 2..at + 4]) as usize;
            if len < 2 {
                at = data.len();
                return None;
            }
            let body = at + 4;
            let end = at + 2 + len;
            if end > data.len() {
                at = data.len();
                return None;
            }
            at = end;
            return Some((marker, &data[body..end]));
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iter_boxes_handles_standard_extended_and_eof_sizes() {
        let mut buf = Vec::new();
        // Standard 8-byte header box "ftyp"
        buf.extend_from_slice(&12u32.to_be_bytes());
        buf.extend_from_slice(b"ftyp");
        buf.extend_from_slice(b"isom");
        // Extended 16-byte header box "free" (size == 1)
        buf.extend_from_slice(&1u32.to_be_bytes());
        buf.extend_from_slice(b"free");
        buf.extend_from_slice(&18u64.to_be_bytes());
        buf.extend_from_slice(&[1, 2]);
        // EOF-sized box "mdat" (size == 0)
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(b"mdat");
        buf.extend_from_slice(&[9, 8, 7]);

        let parsed: Vec<(&[u8], &[u8])> = iter_boxes(&buf).collect();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0], (&b"ftyp"[..], &b"isom"[..]));
        assert_eq!(parsed[1], (&b"free"[..], &[1u8, 2][..]));
        assert_eq!(parsed[2], (&b"mdat"[..], &[9u8, 8, 7][..]));
    }

    #[test]
    fn iter_boxes_does_not_overflow_on_huge_64bit_size() {
        let mut buf = Vec::new();
        // Valid 8-byte box so `at` is non-zero before the overflowing box.
        buf.extend_from_slice(&8u32.to_be_bytes());
        buf.extend_from_slice(b"free");
        // Malformed 64-bit box with size = u64::MAX - 3 (would overflow `at + size`).
        buf.extend_from_slice(&1u32.to_be_bytes());
        buf.extend_from_slice(b"mdat");
        buf.extend_from_slice(&(u64::MAX - 3).to_be_bytes());

        let parsed: Vec<(&[u8], &[u8])> = iter_boxes(&buf).collect();
        assert_eq!(parsed, vec![(&b"free"[..], &[][..])]);
    }

    #[test]
    fn tiff_header_and_ifd0_orientation_work_for_both_endians_and_vendor_magics() {
        // Big-endian TIFF with orientation = 8
        let mut be = Vec::new();
        be.extend_from_slice(b"MM\0*");
        be.extend_from_slice(&8u32.to_be_bytes());
        be.extend_from_slice(&1u16.to_be_bytes());
        be.extend_from_slice(&0x0112u16.to_be_bytes());
        be.extend_from_slice(&3u16.to_be_bytes());
        be.extend_from_slice(&1u32.to_be_bytes());
        be.extend_from_slice(&8u16.to_be_bytes());
        be.extend_from_slice(&0u16.to_be_bytes());
        be.extend_from_slice(&0u32.to_be_bytes());

        assert!(is_tiff_magic(&be));
        assert_eq!(tiff_header(&be), Some((Endian::Big, 8)));
        assert_eq!(tiff_ifd0_orientation(&be), Some(8));

        // Olympus ORF magic normalizes in place to standard II*\0
        let mut orf = b"IIRO\x08\0\0\0".to_vec();
        assert!(is_tiff_magic(&orf));
        assert!(normalize_tiff_header_in_place(&mut orf));
        assert_eq!(&orf[0..4], b"II*\0");
    }

    #[test]
    fn iter_jpeg_segments_skips_padding_and_stops_at_sos() {
        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xFF, 0xE1, 0x00, 0x06, b'E', b'x', b'i', b'f'];
        jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xD9]);
        let segs: Vec<(u8, &[u8])> = iter_jpeg_segments(&jpg).collect();
        assert_eq!(segs, vec![(0xE1, &b"Exif"[..])]);
    }
}
