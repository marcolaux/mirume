//! Synthetic files for tests and benchmarks: a JPEG, a TIFF-based RAW and a
//! QuickTime clip with just enough structure for Pass B. No real picture is
//! ever used (the NAS rule); these are built byte by byte.

/// A TIFF value.
#[derive(Clone, Debug)]
pub enum Val {
    Ascii(String),
    Short(u16),
    Long(u32),
}

fn entry_bytes(v: &Val) -> (u16, u32, Vec<u8>) {
    match v {
        Val::Ascii(s) => {
            let mut b = s.as_bytes().to_vec();
            b.push(0);
            (2, b.len() as u32, b)
        }
        Val::Short(x) => (3, 1, x.to_le_bytes().to_vec()),
        Val::Long(x) => (4, 1, x.to_le_bytes().to_vec()),
    }
}

/// Writes one IFD at `at` (absolute offset in the TIFF) with its out-of-line
/// values after it. `next` is the following IFD's offset or 0.
fn ifd(entries: &[(u16, Val)], at: u32) -> Vec<u8> {
    let mut entries = entries.to_vec();
    entries.sort_by_key(|e| e.0);
    let head = 2 + entries.len() * 12 + 4;
    let mut data_at = at + head as u32;
    let mut out = Vec::new();
    let mut data = Vec::new();
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for (tag, v) in &entries {
        let (ty, count, bytes) = entry_bytes(v);
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&ty.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        if bytes.len() <= 4 {
            let mut b = bytes.clone();
            b.resize(4, 0);
            out.extend_from_slice(&b);
        } else {
            out.extend_from_slice(&data_at.to_le_bytes());
            data.extend_from_slice(&bytes);
            if data.len() % 2 == 1 {
                data.push(0);
            }
            data_at = at + head as u32 + data.len() as u32;
        }
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&data);
    out
}

/// A little-endian TIFF with IFD0 and an EXIF IFD.
pub fn tiff(ifd0: &[(u16, Val)], exif: &[(u16, Val)]) -> Vec<u8> {
    // Lay IFD0 out once with a placeholder pointer to learn its size.
    let mut first = ifd0.to_vec();
    first.push((0x8769, Val::Long(0)));
    let size0 = ifd(&first, 8).len() as u32;
    let exif_at = 8 + size0;
    first.pop();
    first.push((0x8769, Val::Long(exif_at)));
    let mut out = b"II*\0".to_vec();
    out.extend_from_slice(&8u32.to_le_bytes());
    out.extend(ifd(&first, 8));
    out.extend(ifd(exif, exif_at));
    out
}

fn exif_tiff(date: &str, offset: Option<&str>, make: &str, model: &str, w: u32, h: u32, orientation: u16) -> Vec<u8> {
    let mut exif = vec![(0x9003, Val::Ascii(date.into())), (0xA002, Val::Long(w)), (0xA003, Val::Long(h))];
    if let Some(o) = offset {
        exif.push((0x9011, Val::Ascii(o.into())));
    }
    tiff(
        &[(0x010F, Val::Ascii(make.into())), (0x0110, Val::Ascii(model.into())), (0x0112, Val::Short(orientation))],
        &exif,
    )
}

/// A JPEG with an EXIF APP1 and a frame header; no scan data.
pub fn jpeg_with_exif(date: &str, offset: Option<&str>, make: &str, model: &str, w: u32, h: u32, orientation: u16) -> Vec<u8> {
    let t = exif_tiff(date, offset, make, model, w, h, orientation);
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
    out.extend_from_slice(&((2 + 6 + t.len()) as u16).to_be_bytes());
    out.extend_from_slice(b"Exif\0\0");
    out.extend(t);
    // SOF0 with the size halved, so a test can tell it from the EXIF size.
    out.extend_from_slice(&[0xFF, 0xC0, 0, 17, 8]);
    out.extend_from_slice(&((h / 2) as u16).to_be_bytes());
    out.extend_from_slice(&((w / 2) as u16).to_be_bytes());
    out.extend_from_slice(&[3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

/// A TIFF-based RAW header (DNG, ARW, NEF…) with the given magic.
pub fn tiff_with_exif(date: &str, make: &str, model: &str, magic: &[u8; 4]) -> Vec<u8> {
    let mut t = exif_tiff(date, None, make, model, 6000, 4000, 1);
    t[..4].copy_from_slice(magic);
    t
}

fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((8 + body.len()) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

/// A QuickTime file: `ftyp`, a small `mdat` and `moov` (after the media when
/// `moov_last`, as most cameras write it).
pub fn quicktime(created_unix: u32, duration: u32, timescale: u32, w: u32, h: u32, codec: &[u8; 4], moov_last: bool) -> Vec<u8> {
    let mut mvhd = vec![0u8; 100];
    mvhd[4..8].copy_from_slice(&(created_unix + 2_082_844_800).to_be_bytes());
    mvhd[8..12].copy_from_slice(&(created_unix + 2_082_844_800).to_be_bytes());
    mvhd[12..16].copy_from_slice(&timescale.to_be_bytes());
    mvhd[16..20].copy_from_slice(&duration.to_be_bytes());
    let mut tkhd = vec![0u8; 84];
    tkhd[76..80].copy_from_slice(&(w << 16).to_be_bytes());
    tkhd[80..84].copy_from_slice(&(h << 16).to_be_bytes());
    let mut hdlr = vec![0u8; 24];
    hdlr[8..12].copy_from_slice(b"vide");
    let mut stsd = vec![0u8; 16];
    stsd[4..8].copy_from_slice(&1u32.to_be_bytes());
    stsd[8..12].copy_from_slice(&86u32.to_be_bytes());
    stsd[12..16].copy_from_slice(codec);
    let stbl = mp4_box(b"stbl", &mp4_box(b"stsd", &stsd));
    let minf = mp4_box(b"minf", &stbl);
    let mut mdia_body = mp4_box(b"hdlr", &hdlr);
    mdia_body.extend(minf);
    let mut trak_body = mp4_box(b"tkhd", &tkhd);
    trak_body.extend(mp4_box(b"mdia", &mdia_body));
    let mut moov_body = mp4_box(b"mvhd", &mvhd);
    moov_body.extend(mp4_box(b"trak", &trak_body));
    let moov = mp4_box(b"moov", &moov_body);
    let mut out = mp4_box(b"ftyp", b"qt  \0\0\0\0qt  ");
    let mdat = mp4_box(b"mdat", &vec![0u8; 4096]);
    if moov_last {
        out.extend(mdat);
        out.extend(moov);
    } else {
        out.extend(moov);
        out.extend(mdat);
    }
    out
}
