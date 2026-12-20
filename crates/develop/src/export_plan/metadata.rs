//! EXIF, IPTC, GPS, and XMP extraction, filtering, orientation normalization,
//! and container metadata injection (JPEG, PNG, TIFF, macOS ImageIO HEIC).

use std::collections::HashSet;

#[cfg(target_os = "macos")]
use image::ImageEncoder;
use img_parts::png::Png;
use img_parts::{Bytes, DynImage, ImageEXIF, ImageICC};

use crate::export::ExportError;

use super::types::{ExportColorSpace, ExportMetadataPolicy};

/// Extracts clean, compact TIFF EXIF (+ optional IPTC/GPS) bytes from a JPEG, PNG, TIFF,
/// DNG, ARW, NEF, RW2, ORF, CR3, RAF, or HEIC source byte slice (if any).
///
/// - For TIFF-based RAWs (`.DNG`, `.ARW`, `.NEF`), strips all raw sensor strip/tile/SubIFD
///   and DNG data tags (`0x0111, 0x0117, 0x0142..=0x0145, 0x014A, 0xC612..=0xC7B5`, etc.)
///   so multi-megabyte RAW tags never blow up JPEG APP1.
/// - On macOS, falls back to `ImageIO` (`CGImageSourceCopyPropertiesAtIndex`) for `.CR3`,
///   `.RAF`, `.HEIC`, `.RW2`, `.ORF`, and vendor SubIFD RAWs.
pub fn extract_source_exif_bytes(source_bytes: &[u8]) -> Option<Vec<u8>> {
    #[cfg(target_os = "macos")]
    let has_app13_iptc = source_bytes.starts_with(&[0xFF, 0xD8])
        && source_bytes.windows(13).any(|w| w == b"Photoshop 3.0");
    #[cfg(not(target_os = "macos"))]
    let has_app13_iptc = false;

    if !has_app13_iptc
        && let Ok(Some(dyn_img)) = DynImage::from_bytes(Bytes::copy_from_slice(source_bytes))
        && let Some(exif) = dyn_img.exif()
    {
        return sanitize_raw_tiff_to_exif(&exif).or_else(|| Some(exif.to_vec()));
    }

    // Classic TIFF / TIFF-based RAW header (`II*\0` or `MM\0*`: TIFF, DNG, ARW, NEF, CR2).
    if source_bytes.len() >= 8
        && (&source_bytes[0..4] == b"II\x2A\0" || &source_bytes[0..4] == b"MM\0\x2A")
        && let Some((sanitized, has_exif_sub)) = sanitize_raw_tiff_to_exif_with_info(source_bytes)
    {
        #[cfg(target_os = "macos")]
        if !has_exif_sub
            && source_bytes.len() > 512
            && let Some(via_io) = extract_exif_via_imageio_macos(source_bytes)
        {
            return Some(via_io);
        }
        let _ = has_exif_sub;
        return Some(sanitized);
    }

    #[cfg(target_os = "macos")]
    if let Some(via_io) = extract_exif_via_imageio_macos(source_bytes) {
        return Some(via_io);
    }

    // Fallback for JPEG with APP13 if ImageIO wasn't used or returned None.
    if let Ok(Some(dyn_img)) = DynImage::from_bytes(Bytes::copy_from_slice(source_bytes))
        && let Some(exif) = dyn_img.exif()
    {
        return sanitize_raw_tiff_to_exif(&exif).or_else(|| Some(exif.to_vec()));
    }

    None
}

/// Returns `true` for raw image data, strip/tile layout, SubIFD, embedded preview, CFA,
/// source ICC, and DNG specification tags (`0xC612..=0xC7B5`) that must never be copied
/// into exported still EXIF headers.
fn is_raw_or_raster_ifd0_strip_tag(tag: u16) -> bool {
    matches!(
        tag,
        0x00FE // NewSubfileType
            | 0x00FF // SubfileType
            | 0x0100..=0x0106 // ImageWidth, ImageLength, BitsPerSample, Compression, PhotometricInterpretation
            | 0x0111 // StripOffsets
            | 0x0115..=0x0119 // SamplesPerPixel, RowsPerStrip, StripByteCounts, Min/MaxSampleValue
            | 0x011C // PlanarConfiguration
            | 0x0122 | 0x0123 // GrayResponseUnit/Curve
            | 0x013D..=0x013F // Predictor, WhitePoint, PrimaryChromaticities
            | 0x0142..=0x0145 // TileWidth, TileLength, TileOffsets, TileByteCounts
            | 0x014A // SubIFDs (DNG / ARW / NEF raw sensor SubIFDs)
            | 0x0152 | 0x0153 // ExtraSamples, SampleFormat
            | 0x0201 | 0x0202 // JPEGInterchangeFormat, JPEGInterchangeFormatLength
            | 0x0211..=0x0214 // YCbCrCoefficients/SubSampling/Positioning/ReferenceBlackWhite
            | 0x828D..=0x828F // CFARepeatPatternDim, CFAPattern, BatteryLevel
            | 0x8773 // InterColorProfile (output ICC is embedded separately)
            | 0x9216 | 0x9217 // TIFF/EP StandardID, SensingMethod
            | 0xC4A5 // PrintIM
            | 0xC612..=0xC7B5 // All DNG tags, ColorMatrix, LinearizationTable, OpcodeList1..3, etc.
    )
}

fn sanitize_raw_tiff_to_exif(raw_tiff: &[u8]) -> Option<Vec<u8>> {
    sanitize_raw_tiff_to_exif_with_info(raw_tiff).map(|(b, _)| b)
}

fn sanitize_raw_tiff_to_exif_with_info(raw_tiff: &[u8]) -> Option<(Vec<u8>, bool)> {
    let tiff = raw_tiff.strip_prefix(b"Exif\0\0").unwrap_or(raw_tiff);
    if tiff.len() < 8 {
        return None;
    }
    let little = match &tiff[0..4] {
        b"II\x2A\0" => true,
        b"MM\0\x2A" => false,
        _ => return None,
    };
    let s = tiff.get(4..8)?;
    let ifd0_off = (if little {
        u32::from_le_bytes([s[0], s[1], s[2], s[3]])
    } else {
        u32::from_be_bytes([s[0], s[1], s[2], s[3]])
    }) as usize;
    let entries = parse_ifd_entries(tiff, ifd0_off, little)?;

    const TAG_GPS_IFD: u16 = 0x8825;
    const TAG_EXIF_IFD: u16 = 0x8769;
    const TAG_IPTC: u16 = 0x83BB;
    const TAG_XMP: u16 = 0x02BC;

    let mut clean_ifd0: Vec<RawIfdEntry> = Vec::new();
    let mut exif_sub: Option<Vec<RawIfdEntry>> = None;
    let mut gps_sub: Option<Vec<RawIfdEntry>> = None;

    for entry in entries {
        if is_raw_or_raster_ifd0_strip_tag(entry.tag) {
            continue;
        }
        if entry.tag == TAG_EXIF_IFD {
            if let Some(sub_off) = entry.value_as_u32(little)
                && let Some(mut sub) = parse_ifd_entries(tiff, sub_off as usize, little)
            {
                sub.retain(|e| !is_raw_or_raster_ifd0_strip_tag(e.tag) && e.data.len() <= 32_768);
                sub.sort_by_key(|e| e.tag);
                exif_sub = Some(sub);
            }
            continue;
        }
        if entry.tag == TAG_GPS_IFD {
            if let Some(sub_off) = entry.value_as_u32(little)
                && let Some(mut sub) = parse_ifd_entries(tiff, sub_off as usize, little)
            {
                sub.retain(|e| e.data.len() <= 8_192);
                sub.sort_by_key(|e| e.tag);
                gps_sub = Some(sub);
            }
            continue;
        }
        let max_len = if matches!(entry.tag, TAG_IPTC | TAG_XMP) { 32_768 } else { 16_384 };
        if entry.data.len() > max_len {
            continue;
        }
        clean_ifd0.push(entry);
    }

    let has_exif_sub = exif_sub.as_ref().is_some_and(|s| !s.is_empty());
    if clean_ifd0.is_empty() && !has_exif_sub && gps_sub.as_ref().is_none_or(Vec::is_empty) {
        return None;
    }

    let mut ifd0_for_ser = clean_ifd0.clone();
    let mut out = serialize_exif_tiff(&mut ifd0_for_ser, exif_sub.as_deref(), gps_sub.as_deref(), little);
    // Guard JPEG APP1 64 KiB ceiling by dropping MakerNote (0x927C) & XMP (0x02BC) if oversized.
    if out.len() > 60_000 {
        clean_ifd0.retain(|e| e.tag != TAG_XMP);
        if let Some(ref mut sub) = exif_sub {
            sub.retain(|e| e.tag != 0x927C);
        }
        out = serialize_exif_tiff(&mut clean_ifd0, exif_sub.as_deref(), gps_sub.as_deref(), little);
    }
    Some((out, has_exif_sub))
}

/// Filters a raw TIFF EXIF payload (`II*\0...` or `MM\0*...`, with or without
/// leading `Exif\0\0`) according to [`ExportMetadataPolicy`]:
/// - Always strips raw strip/tile/SubIFD/DNG data tags (`0x0111, 0x0117, 0x0142..=0x0145, 0x014A, 0xC612..=0xC7B5`).
/// - Always forces `Orientation` (tag `0x0112`) = `1` (since exported pixels are upright).
/// - Under `StripGps` / `CopyrightAndCameraOnly`, removes GPS IFD pointer (`0x8825`).
/// - Under `CopyrightAndCameraOnly`, keeps only camera/copyright/exposure/ExifIFD/Orientation tags.
/// - Under `None`, returns `None`.
pub fn filter_exif_tiff_bytes(
    raw_exif: &[u8],
    policy: ExportMetadataPolicy,
    width: u32,
    height: u32,
    color_space: ExportColorSpace,
) -> Option<Vec<u8>> {
    if policy == ExportMetadataPolicy::None {
        return None;
    }
    let stripped = raw_exif.strip_prefix(b"Exif\0\0").unwrap_or(raw_exif);
    let converted;
    let tiff = if stripped.len() >= 8 && (&stripped[0..4] == b"II\x2A\0" || &stripped[0..4] == b"MM\0\x2A") {
        stripped
    } else {
        converted = extract_source_exif_bytes(raw_exif)?;
        converted.strip_prefix(b"Exif\0\0").unwrap_or(&converted)
    };
    if tiff.len() < 8 {
        return None;
    }
    let little = match &tiff[0..4] {
        b"II\x2A\0" => true,
        b"MM\0\x2A" => false,
        _ => return None,
    };

    let read_u32 = |off: usize| -> Option<u32> {
        let s = tiff.get(off..off + 4)?;
        Some(if little {
            u32::from_le_bytes([s[0], s[1], s[2], s[3]])
        } else {
            u32::from_be_bytes([s[0], s[1], s[2], s[3]])
        })
    };

    let ifd0_off = read_u32(4)? as usize;
    let entries = parse_ifd_entries(tiff, ifd0_off, little)?;

    const TAG_ORIENTATION: u16 = 0x0112;
    const TAG_GPS_IFD: u16 = 0x8825;
    const TAG_EXIF_IFD: u16 = 0x8769;
    const TAG_XMP: u16 = 0x02BC;
    const TAG_IPTC: u16 = 0x83BB;

    let mut filtered_ifd0: Vec<RawIfdEntry> = Vec::new();
    let mut exif_sub_entries: Option<Vec<RawIfdEntry>> = None;
    let mut gps_sub_entries: Option<Vec<RawIfdEntry>> = None;

    for entry in entries {
        if is_raw_or_raster_ifd0_strip_tag(entry.tag) {
            continue;
        }
        if entry.tag == TAG_GPS_IFD {
            if policy == ExportMetadataPolicy::All
                && let Some(sub_off) = entry.value_as_u32(little)
                && let Some(mut sub) = parse_ifd_entries(tiff, sub_off as usize, little)
            {
                sub.retain(|e| e.data.len() <= 8_192);
                gps_sub_entries = Some(sub);
            }
            continue;
        }
        if entry.tag == TAG_XMP
            && matches!(policy, ExportMetadataPolicy::StripGps | ExportMetadataPolicy::CopyrightAndCameraOnly)
        {
            // Strip embedded XMP packet that may contain exif:GPSLatitude / photoshop:City.
            continue;
        }
        if policy == ExportMetadataPolicy::CopyrightAndCameraOnly && !is_camera_or_copyright_ifd0_tag(entry.tag) {
            continue;
        }
        if entry.tag == TAG_ORIENTATION {
            // Rewritten below to 1.
            continue;
        }
        if entry.tag == TAG_EXIF_IFD {
            if let Some(sub_off) = entry.value_as_u32(little)
                && let Some(mut sub) = parse_ifd_entries(tiff, sub_off as usize, little)
            {
                sub.retain(|e| !is_raw_or_raster_ifd0_strip_tag(e.tag) && e.data.len() <= 32_768);
                exif_sub_entries = Some(sub);
            }
            continue;
        }
        let max_len = if matches!(entry.tag, TAG_IPTC | TAG_XMP) { 32_768 } else { 16_384 };
        if entry.data.len() > max_len {
            continue;
        }
        filtered_ifd0.push(entry);
    }

    // Always write Orientation = 1 (SHORT, count 1).
    filtered_ifd0.push(RawIfdEntry::short_u16(TAG_ORIENTATION, 1, little));

    // Update Exif SubIFD pixel dimensions & ColorSpace if present.
    if let Some(ref mut sub) = exif_sub_entries {
        sub.retain(|e| !matches!(e.tag, 0xA001..=0xA003));
        sub.push(RawIfdEntry::short_u16(0xA001, color_space.exif_color_space_tag(), little));
        sub.push(RawIfdEntry::long_u32(0xA002, width, little));
        sub.push(RawIfdEntry::long_u32(0xA003, height, little));
        sub.sort_by_key(|e| e.tag);
    }
    if let Some(ref mut gps) = gps_sub_entries {
        gps.sort_by_key(|e| e.tag);
    }

    // Re-serialize a compact, strictly valid TIFF EXIF block (IFD0 + optional Exif & GPS SubIFDs).
    let mut ifd0_try = filtered_ifd0.clone();
    let mut out = serialize_exif_tiff(
        &mut ifd0_try,
        exif_sub_entries.as_deref(),
        gps_sub_entries.as_deref(),
        little,
    );
    if out.len() > 60_000 {
        filtered_ifd0.retain(|e| e.tag != TAG_XMP);
        if let Some(ref mut sub) = exif_sub_entries {
            sub.retain(|e| e.tag != 0x927C);
        }
        out = serialize_exif_tiff(
            &mut filtered_ifd0,
            exif_sub_entries.as_deref(),
            gps_sub_entries.as_deref(),
            little,
        );
    }
    Some(out)
}

/// Validates that `exif_bytes` can be parsed by `kamadak-exif` and reports whether
/// any GPS tag is present (useful for verification & diagnostics).
pub fn exif_has_gps_tags(exif_bytes: &[u8]) -> bool {
    let tiff = exif_bytes.strip_prefix(b"Exif\0\0").unwrap_or(exif_bytes);
    let Ok(parsed) = exif::Reader::new().read_raw(tiff.to_vec()) else {
        return false;
    };
    parsed.fields().any(|f| {
        matches!(
            f.tag,
            exif::Tag::GPSLatitude
                | exif::Tag::GPSLatitudeRef
                | exif::Tag::GPSLongitude
                | exif::Tag::GPSLongitudeRef
                | exif::Tag::GPSAltitude
                | exif::Tag::GPSInfoIFDPointer
        )
    })
}

fn is_camera_or_copyright_ifd0_tag(tag: u16) -> bool {
    matches!(
        tag,
        0x010F // Make
            | 0x0110 // Model
            | 0x0112 // Orientation
            | 0x0131 // Software
            | 0x0132 // DateTime
            | 0x013B // Artist
            | 0x8298 // Copyright
            | 0x8769 // ExifIFDPointer
    )
}

#[derive(Clone, Debug)]
struct RawIfdEntry {
    tag: u16,
    typ: u16,
    count: u32,
    data: Vec<u8>,
}

impl RawIfdEntry {
    fn short_u16(tag: u16, val: u16, little: bool) -> Self {
        let b = if little { val.to_le_bytes() } else { val.to_be_bytes() };
        Self { tag, typ: 3, count: 1, data: b.to_vec() }
    }

    fn long_u32(tag: u16, val: u32, little: bool) -> Self {
        let b = if little { val.to_le_bytes() } else { val.to_be_bytes() };
        Self { tag, typ: 4, count: 1, data: b.to_vec() }
    }

    fn value_as_u32(&self, little: bool) -> Option<u32> {
        if self.data.len() < 4 {
            return None;
        }
        Some(if little {
            u32::from_le_bytes([self.data[0], self.data[1], self.data[2], self.data[3]])
        } else {
            u32::from_be_bytes([self.data[0], self.data[1], self.data[2], self.data[3]])
        })
    }
}

fn tiff_type_size(typ: u16) -> Option<usize> {
    match typ {
        1 | 2 | 6 | 7 => Some(1),
        3 | 8 => Some(2),
        4 | 9 | 11 => Some(4),
        5 | 10 | 12 => Some(8),
        _ => None,
    }
}

fn parse_ifd_entries(tiff: &[u8], offset: usize, little: bool) -> Option<Vec<RawIfdEntry>> {
    let count_bytes = tiff.get(offset..offset + 2)?;
    let count = if little {
        u16::from_le_bytes([count_bytes[0], count_bytes[1]])
    } else {
        u16::from_be_bytes([count_bytes[0], count_bytes[1]])
    } as usize;
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let base = offset + 2 + i * 12;
        let rec = tiff.get(base..base + 12)?;
        let tag = if little { u16::from_le_bytes([rec[0], rec[1]]) } else { u16::from_be_bytes([rec[0], rec[1]]) };
        let typ = if little { u16::from_le_bytes([rec[2], rec[3]]) } else { u16::from_be_bytes([rec[2], rec[3]]) };
        let cnt = if little {
            u32::from_le_bytes([rec[4], rec[5], rec[6], rec[7]])
        } else {
            u32::from_be_bytes([rec[4], rec[5], rec[6], rec[7]])
        };
        let Some(unit) = tiff_type_size(typ) else {
            continue;
        };
        let byte_len = (cnt as usize).checked_mul(unit)?;
        let data = if byte_len <= 4 {
            rec[8..8 + byte_len].to_vec()
        } else {
            let val_off = if little {
                u32::from_le_bytes([rec[8], rec[9], rec[10], rec[11]])
            } else {
                u32::from_be_bytes([rec[8], rec[9], rec[10], rec[11]])
            } as usize;
            let Some(slice) = tiff.get(val_off..val_off + byte_len) else {
                continue;
            };
            slice.to_vec()
        };
        entries.push(RawIfdEntry { tag, typ, count: cnt, data });
    }
    Some(entries)
}

fn serialize_exif_tiff(
    ifd0: &mut Vec<RawIfdEntry>,
    exif_sub: Option<&[RawIfdEntry]>,
    gps_sub: Option<&[RawIfdEntry]>,
    little: bool,
) -> Vec<u8> {
    let has_exif = exif_sub.is_some_and(|s| !s.is_empty());
    let has_gps = gps_sub.is_some_and(|s| !s.is_empty());
    if has_exif {
        ifd0.push(RawIfdEntry::long_u32(0x8769, 0, little));
    }
    if has_gps {
        ifd0.push(RawIfdEntry::long_u32(0x8825, 0, little));
    }
    ifd0.sort_by_key(|e| e.tag);

    let mut out = Vec::new();
    if little {
        out.extend_from_slice(b"II\x2A\0");
        out.extend_from_slice(&8u32.to_le_bytes());
    } else {
        out.extend_from_slice(b"MM\0\x2A");
        out.extend_from_slice(&8u32.to_be_bytes());
    }

    let ifd0_size = 2 + ifd0.len() * 12 + 4;
    let ifd0_data_start = 8 + ifd0_size;
    let mut extra_ifd0 = Vec::new();
    let mut exif_ptr_patch_pos = None;
    let mut gps_ptr_patch_pos = None;

    write_u16(&mut out, ifd0.len() as u16, little);
    for entry in ifd0.iter() {
        write_u16(&mut out, entry.tag, little);
        write_u16(&mut out, entry.typ, little);
        write_u32(&mut out, entry.count, little);
        if entry.tag == 0x8769 && has_exif {
            exif_ptr_patch_pos = Some(out.len());
            write_u32(&mut out, 0, little);
        } else if entry.tag == 0x8825 && has_gps {
            gps_ptr_patch_pos = Some(out.len());
            write_u32(&mut out, 0, little);
        } else if entry.data.len() <= 4 {
            let mut inline = [0u8; 4];
            inline[..entry.data.len()].copy_from_slice(&entry.data);
            out.extend_from_slice(&inline);
        } else {
            let off = (ifd0_data_start + extra_ifd0.len()) as u32;
            write_u32(&mut out, off, little);
            extra_ifd0.extend_from_slice(&entry.data);
            if extra_ifd0.len() % 2 == 1 {
                extra_ifd0.push(0);
            }
        }
    }
    // Next IFD offset = 0.
    write_u32(&mut out, 0, little);
    out.extend_from_slice(&extra_ifd0);

    if let (Some(sub), Some(patch_pos)) = (exif_sub, exif_ptr_patch_pos) {
        append_sub_ifd(&mut out, sub, patch_pos, little);
    }
    if let (Some(sub), Some(patch_pos)) = (gps_sub, gps_ptr_patch_pos) {
        append_sub_ifd(&mut out, sub, patch_pos, little);
    }

    out
}

fn append_sub_ifd(out: &mut Vec<u8>, sub: &[RawIfdEntry], patch_pos: usize, little: bool) {
    if out.len() % 2 == 1 {
        out.push(0);
    }
    let sub_off = out.len() as u32;
    let ptr_bytes = if little { sub_off.to_le_bytes() } else { sub_off.to_be_bytes() };
    out[patch_pos..patch_pos + 4].copy_from_slice(&ptr_bytes);

    let sub_size = 2 + sub.len() * 12 + 4;
    let sub_data_start = out.len() + sub_size;
    let mut extra_sub = Vec::new();
    write_u16(out, sub.len() as u16, little);
    for entry in sub {
        write_u16(out, entry.tag, little);
        write_u16(out, entry.typ, little);
        write_u32(out, entry.count, little);
        if entry.data.len() <= 4 {
            let mut inline = [0u8; 4];
            inline[..entry.data.len()].copy_from_slice(&entry.data);
            out.extend_from_slice(&inline);
        } else {
            let off = (sub_data_start + extra_sub.len()) as u32;
            write_u32(out, off, little);
            extra_sub.extend_from_slice(&entry.data);
            if extra_sub.len() % 2 == 1 {
                extra_sub.push(0);
            }
        }
    }
    write_u32(out, 0, little);
    out.extend_from_slice(&extra_sub);
}

fn write_u16(buf: &mut Vec<u8>, v: u16, little: bool) {
    if little {
        buf.extend_from_slice(&v.to_le_bytes());
    } else {
        buf.extend_from_slice(&v.to_be_bytes());
    }
}

fn write_u32(buf: &mut Vec<u8>, v: u32, little: bool) {
    if little {
        buf.extend_from_slice(&v.to_le_bytes());
    } else {
        buf.extend_from_slice(&v.to_be_bytes());
    }
}

pub(super) fn strip_ifd0_tag(exif_bytes: &[u8], remove_tag: u16) -> Option<Vec<u8>> {
    let tiff = exif_bytes.strip_prefix(b"Exif\0\0").unwrap_or(exif_bytes);
    if tiff.len() < 8 {
        return None;
    }
    let little = match &tiff[0..4] {
        b"II\x2A\0" => true,
        b"MM\0\x2A" => false,
        _ => return None,
    };
    let s = tiff.get(4..8)?;
    let ifd0_off = (if little {
        u32::from_le_bytes([s[0], s[1], s[2], s[3]])
    } else {
        u32::from_be_bytes([s[0], s[1], s[2], s[3]])
    }) as usize;
    let entries = parse_ifd_entries(tiff, ifd0_off, little)?;
    if !entries.iter().any(|e| e.tag == remove_tag) {
        return None;
    }
    let mut ifd0 = Vec::new();
    let mut exif_sub = None;
    let mut gps_sub = None;
    for entry in entries {
        if entry.tag == remove_tag {
            continue;
        }
        if entry.tag == 0x8769 {
            exif_sub = entry
                .value_as_u32(little)
                .and_then(|off| parse_ifd_entries(tiff, off as usize, little));
            continue;
        }
        if entry.tag == 0x8825 {
            gps_sub = entry
                .value_as_u32(little)
                .and_then(|off| parse_ifd_entries(tiff, off as usize, little));
            continue;
        }
        ifd0.push(entry);
    }
    Some(serialize_exif_tiff(&mut ifd0, exif_sub.as_deref(), gps_sub.as_deref(), little))
}

fn convert_ifd_entry_to_little_endian(entry: &RawIfdEntry, src_little: bool) -> RawIfdEntry {
    if src_little {
        return entry.clone();
    }
    let mut data = entry.data.clone();
    match entry.typ {
        3 | 8 => {
            for chunk in data.as_chunks_mut::<2>().0 {
                chunk.reverse();
            }
        }
        4 | 9 | 11 => {
            for chunk in data.as_chunks_mut::<4>().0 {
                chunk.reverse();
            }
        }
        5 | 10 => {
            for chunk in data.as_chunks_mut::<8>().0 {
                chunk[0..4].reverse();
                chunk[4..8].reverse();
            }
        }
        12 => {
            for chunk in data.as_chunks_mut::<8>().0 {
                chunk.reverse();
            }
        }
        _ => {}
    }
    RawIfdEntry {
        tag: entry.tag,
        typ: entry.typ,
        count: entry.count,
        data,
    }
}

/// Injects filtered camera/EXIF/IPTC/GPS metadata tags into a little-endian classic TIFF
/// produced by `TiffEncoder`, preserving the encoder's exact pixel strips and `moxcms`
/// ICC profile tag (`0x8773`) byte-for-byte.
pub(super) fn inject_tiff_metadata(mut tiff_bytes: Vec<u8>, filtered_exif: &[u8]) -> Result<Vec<u8>, ExportError> {
    if tiff_bytes.len() < 8 || &tiff_bytes[0..4] != b"II\x2A\0" {
        return Ok(tiff_bytes);
    }
    let orig_ifd0_off = u32::from_le_bytes([tiff_bytes[4], tiff_bytes[5], tiff_bytes[6], tiff_bytes[7]]) as usize;
    let Some(cnt_b) = tiff_bytes.get(orig_ifd0_off..orig_ifd0_off + 2) else {
        return Ok(tiff_bytes);
    };
    let orig_count = u16::from_le_bytes([cnt_b[0], cnt_b[1]]) as usize;

    let exif_tiff = filtered_exif.strip_prefix(b"Exif\0\0").unwrap_or(filtered_exif);
    if exif_tiff.len() < 8 {
        return Ok(tiff_bytes);
    }
    let exif_little = match &exif_tiff[0..4] {
        b"II\x2A\0" => true,
        b"MM\0\x2A" => false,
        _ => return Ok(tiff_bytes),
    };
    let exif_ifd0_off = {
        let s = &exif_tiff[4..8];
        (if exif_little {
            u32::from_le_bytes([s[0], s[1], s[2], s[3]])
        } else {
            u32::from_be_bytes([s[0], s[1], s[2], s[3]])
        }) as usize
    };
    let Some(meta_entries_raw) = parse_ifd_entries(exif_tiff, exif_ifd0_off, exif_little) else {
        return Ok(tiff_bytes);
    };

    // Keep all raster/layout/ICC tags emitted by `TiffEncoder` untouched.
    let is_encoder_owned_tag = |tag: u16| -> bool {
        is_raw_or_raster_ifd0_strip_tag(tag) || matches!(tag, 0x011A | 0x011B | 0x0128 | 0x8773)
    };

    let mut exif_sub: Option<Vec<RawIfdEntry>> = None;
    let mut gps_sub: Option<Vec<RawIfdEntry>> = None;
    let mut new_meta: Vec<RawIfdEntry> = Vec::new();

    for entry in meta_entries_raw {
        if is_encoder_owned_tag(entry.tag) {
            continue;
        }
        if entry.tag == 0x8769 {
            if let Some(off) = entry.value_as_u32(exif_little)
                && let Some(sub) = parse_ifd_entries(exif_tiff, off as usize, exif_little)
            {
                let mut conv: Vec<RawIfdEntry> =
                    sub.iter().map(|e| convert_ifd_entry_to_little_endian(e, exif_little)).collect();
                conv.sort_by_key(|e| e.tag);
                exif_sub = Some(conv);
            }
            continue;
        }
        if entry.tag == 0x8825 {
            if let Some(off) = entry.value_as_u32(exif_little)
                && let Some(sub) = parse_ifd_entries(exif_tiff, off as usize, exif_little)
            {
                let mut conv: Vec<RawIfdEntry> =
                    sub.iter().map(|e| convert_ifd_entry_to_little_endian(e, exif_little)).collect();
                conv.sort_by_key(|e| e.tag);
                gps_sub = Some(conv);
            }
            continue;
        }
        new_meta.push(convert_ifd_entry_to_little_endian(&entry, exif_little));
    }

    let has_exif = exif_sub.as_ref().is_some_and(|s| !s.is_empty());
    let has_gps = gps_sub.as_ref().is_some_and(|s| !s.is_empty());
    if has_exif {
        new_meta.push(RawIfdEntry::long_u32(0x8769, 0, true));
    }
    if has_gps {
        new_meta.push(RawIfdEntry::long_u32(0x8825, 0, true));
    }
    if !new_meta.iter().any(|e| e.tag == 0x0112) {
        new_meta.push(RawIfdEntry::short_u16(0x0112, 1, true));
    }

    enum MergedRecord {
        Existing(u16, [u8; 12]),
        Added(RawIfdEntry),
    }
    impl MergedRecord {
        fn tag(&self) -> u16 {
            match self {
                Self::Existing(t, _) => *t,
                Self::Added(e) => e.tag,
            }
        }
    }

    let replaced_tags: HashSet<u16> = new_meta.iter().map(|e| e.tag).collect();
    let mut merged: Vec<MergedRecord> = Vec::with_capacity(orig_count + new_meta.len());
    for i in 0..orig_count {
        let base = orig_ifd0_off + 2 + i * 12;
        let Some(slice) = tiff_bytes.get(base..base + 12) else {
            return Ok(tiff_bytes);
        };
        let tag = u16::from_le_bytes([slice[0], slice[1]]);
        if replaced_tags.contains(&tag) && !is_encoder_owned_tag(tag) {
            continue;
        }
        let mut raw12 = [0u8; 12];
        raw12.copy_from_slice(slice);
        merged.push(MergedRecord::Existing(tag, raw12));
    }
    let existing_tags: HashSet<u16> = merged.iter().map(MergedRecord::tag).collect();
    for e in new_meta {
        if !existing_tags.contains(&e.tag) {
            merged.push(MergedRecord::Added(e));
        }
    }
    merged.sort_by_key(MergedRecord::tag);

    if tiff_bytes.len() % 2 == 1 {
        tiff_bytes.push(0);
    }
    let new_ifd0_off = tiff_bytes.len();
    let ifd0_size = 2 + merged.len() * 12 + 4;
    let ifd0_data_start = new_ifd0_off + ifd0_size;
    let mut extra_ifd0: Vec<u8> = Vec::new();
    let mut exif_ptr_patch_pos = None;
    let mut gps_ptr_patch_pos = None;

    write_u16(&mut tiff_bytes, merged.len() as u16, true);
    for item in &merged {
        match item {
            MergedRecord::Existing(_, raw12) => tiff_bytes.extend_from_slice(raw12),
            MergedRecord::Added(entry) => {
                write_u16(&mut tiff_bytes, entry.tag, true);
                write_u16(&mut tiff_bytes, entry.typ, true);
                write_u32(&mut tiff_bytes, entry.count, true);
                if entry.tag == 0x8769 && has_exif {
                    exif_ptr_patch_pos = Some(tiff_bytes.len());
                    write_u32(&mut tiff_bytes, 0, true);
                } else if entry.tag == 0x8825 && has_gps {
                    gps_ptr_patch_pos = Some(tiff_bytes.len());
                    write_u32(&mut tiff_bytes, 0, true);
                } else if entry.data.len() <= 4 {
                    let mut inline = [0u8; 4];
                    inline[..entry.data.len()].copy_from_slice(&entry.data);
                    tiff_bytes.extend_from_slice(&inline);
                } else {
                    let off = (ifd0_data_start + extra_ifd0.len()) as u32;
                    write_u32(&mut tiff_bytes, off, true);
                    extra_ifd0.extend_from_slice(&entry.data);
                    if extra_ifd0.len() % 2 == 1 {
                        extra_ifd0.push(0);
                    }
                }
            }
        }
    }
    write_u32(&mut tiff_bytes, 0, true);
    tiff_bytes.extend_from_slice(&extra_ifd0);

    if let (Some(sub), Some(patch_pos)) = (exif_sub.as_deref(), exif_ptr_patch_pos) {
        append_sub_ifd(&mut tiff_bytes, sub, patch_pos, true);
    }
    if let (Some(sub), Some(patch_pos)) = (gps_sub.as_deref(), gps_ptr_patch_pos) {
        append_sub_ifd(&mut tiff_bytes, sub, patch_pos, true);
    }

    let off_le = (new_ifd0_off as u32).to_le_bytes();
    tiff_bytes[4..8].copy_from_slice(&off_le);
    Ok(tiff_bytes)
}

#[cfg(target_os = "macos")]
fn one_by_one_carrier_tiff() -> &'static [u8] {
    static CARRIER: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    CARRIER.get_or_init(|| {
        let mut buf = std::io::Cursor::new(Vec::new());
        let enc = image::codecs::tiff::TiffEncoder::new(&mut buf);
        enc.write_image(&[128u8, 128, 128], 1, 1, image::ExtendedColorType::Rgb8)
            .expect("encode 1x1 carrier tiff");
        buf.into_inner()
    })
}

/// Uses macOS `ImageIO` (`CGImageSourceCopyPropertiesAtIndex`) to extract `{TIFF}`, `{Exif}`,
/// `{IPTC}`, and `{GPS}` dictionaries from `.CR3`, `.RAF`, `.HEIC`, `.RW2`, `.ORF`, or
/// vendor RAW containers and serialize them into a compact standard TIFF metadata buffer.
#[cfg(target_os = "macos")]
fn extract_exif_via_imageio_macos(source_bytes: &[u8]) -> Option<Vec<u8>> {
    use objc2::rc::autoreleasepool;
    use objc2_core_foundation::{CFData, CFDictionary, CFMutableData, CFRetained, CFString, CFType};
    use objc2_core_graphics::{
        CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
        kCGColorSpaceSRGB,
    };
    use objc2_image_io::{
        CGImageDestination, CGImageSource, kCGImagePropertyExifDictionary, kCGImagePropertyGPSDictionary,
        kCGImagePropertyIPTCDictionary, kCGImagePropertyTIFFDictionary,
    };

    if source_bytes.is_empty() {
        return None;
    }
    autoreleasepool(|_| {
        let data = CFData::from_bytes(source_bytes);
        // SAFETY: `data` is a valid CFData slice.
        let source = unsafe { CGImageSource::with_data(&data, None) }?;
        if unsafe { source.count() } == 0 {
            return None;
        }
        let index = unsafe { source.primary_image_index() };
        let raw_props = unsafe { source.properties_at_index(index, None) }?;
        // SAFETY: ImageIO property dictionaries map `CFString` keys to `CFType` property values.
        let props = unsafe { CFRetained::cast_unchecked::<CFDictionary<CFString, CFType>>(raw_props) };

        let candidate_keys: [&CFString; 4] = unsafe {
            [
                kCGImagePropertyTIFFDictionary,
                kCGImagePropertyExifDictionary,
                kCGImagePropertyIPTCDictionary,
                kCGImagePropertyGPSDictionary,
            ]
        };
        let mut keys: Vec<&CFString> = Vec::with_capacity(4);
        let mut vals_owned: Vec<CFRetained<CFType>> = Vec::with_capacity(4);
        for k in candidate_keys {
            if let Some(v) = props.get(k) {
                keys.push(k);
                vals_owned.push(v);
            }
        }
        if keys.is_empty() {
            return None;
        }
        let vals_refs: Vec<&CFType> = vals_owned.iter().map(|v| v.as_ref()).collect();
        let copy_dict = CFDictionary::<CFString, CFType>::from_slices(&keys, &vals_refs);

        // Serialize through a tiny 1x1 `public.tiff` `CGImageDestination` so `{TIFF}`, `{Exif}`,
        // `{IPTC}` (0x83BB), and `{GPS}` (0x8825) are emitted into one standard TIFF IFD0!
        let px = CFData::from_bytes(&[128u8, 128, 128, 255]);
        let provider = CGDataProvider::with_cf_data(Some(&px))?;
        let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
        let cg_img = unsafe {
            CGImage::new(
                1,
                1,
                8,
                32,
                4,
                Some(&space),
                CGBitmapInfo(CGImageAlphaInfo::NoneSkipLast.0),
                Some(&provider),
                std::ptr::null(),
                false,
                CGColorRenderingIntent::RenderingIntentDefault,
            )
        }?;
        let out_data = CFMutableData::new(None, 0)?;
        let tiff_uti = CFString::from_str("public.tiff");
        let dest = unsafe { CGImageDestination::with_data(&out_data, &tiff_uti, 1, None) }?;
        unsafe {
            dest.add_image(&cg_img, Some(copy_dict.as_opaque()));
            if !dest.finalize() {
                return None;
            }
        }
        sanitize_raw_tiff_to_exif(&out_data.to_vec())
    })
}

/// Converts already-filtered TIFF EXIF/IPTC/GPS bytes into `{TIFF}`, `{Exif}`, `{IPTC}`, and
/// `{GPS}` entries for `CGImageDestination` (`Heic8` / `Heic10` / `Heic10Hdr`), honoring `policy`.
#[cfg(target_os = "macos")]
pub(super) fn imageio_metadata_dicts_from_filtered_exif_macos(
    filtered_exif: &[u8],
    policy: ExportMetadataPolicy,
) -> Vec<(&'static objc2_core_foundation::CFString, objc2_core_foundation::CFRetained<objc2_core_foundation::CFType>)>
{
    use objc2_core_foundation::{CFData, CFDictionary, CFRetained, CFString, CFType};
    use objc2_image_io::{
        CGImageSource, kCGImagePropertyExifDictionary, kCGImagePropertyGPSDictionary,
        kCGImagePropertyIPTCDictionary, kCGImagePropertyTIFFDictionary,
    };

    if policy == ExportMetadataPolicy::None || filtered_exif.is_empty() {
        return Vec::new();
    }
    let Ok(carrier) = inject_tiff_metadata(one_by_one_carrier_tiff().to_vec(), filtered_exif) else {
        return Vec::new();
    };
    let cf_data = CFData::from_bytes(&carrier);
    let Some(source) = (unsafe { CGImageSource::with_data(&cf_data, None) }) else {
        return Vec::new();
    };
    let Some(raw_props) = (unsafe { source.properties_at_index(0, None) }) else {
        return Vec::new();
    };
    // SAFETY: ImageIO property dictionary maps `CFString` keys to `CFType` values.
    let props = unsafe { CFRetained::cast_unchecked::<CFDictionary<CFString, CFType>>(raw_props) };

    let mut out = Vec::with_capacity(4);
    let (k_tiff, k_exif, k_iptc, k_gps) = unsafe {
        (
            kCGImagePropertyTIFFDictionary,
            kCGImagePropertyExifDictionary,
            kCGImagePropertyIPTCDictionary,
            kCGImagePropertyGPSDictionary,
        )
    };
    if let Some(v) = props.get(k_tiff) {
        out.push((k_tiff, v));
    }
    if let Some(v) = props.get(k_exif) {
        out.push((k_exif, v));
    }
    if matches!(policy, ExportMetadataPolicy::All | ExportMetadataPolicy::StripGps)
        && let Some(v) = props.get(k_iptc)
    {
        out.push((k_iptc, v));
    }
    if policy == ExportMetadataPolicy::All
        && let Some(v) = props.get(k_gps)
    {
        out.push((k_gps, v));
    }
    out
}

pub(super) fn inject_png_metadata(png_bytes: Vec<u8>, icc: &[u8], exif: Option<Vec<u8>>) -> Result<Vec<u8>, ExportError> {
    let mut png = Png::from_bytes(Bytes::from(png_bytes))
        .map_err(|e| ExportError::Encode(format!("img-parts png parse failed: {e}")))?;
    png.set_icc_profile(Some(Bytes::from(icc.to_vec())));
    if let Some(exif_data) = exif {
        png.set_exif(Some(Bytes::from(exif_data)));
    }
    let mut out = Vec::new();
    png.encoder()
        .write_to(&mut out)
        .map_err(|e| ExportError::Encode(format!("img-parts png write failed: {e}")))?;
    Ok(out)
}
