#![allow(clippy::unwrap_used)] // a test: a failed unwrap is a failed assertion
//! The read-only fixture test (CLAUDE.md invariant 1; plan, design rule 9).
//!
//! Builds a fixture tree, snapshots it (every entry, hidden ones included:
//! kind, size, SHA-256 of the bytes, permissions, modification time and, on
//! Unix, the status-change time, which moves on any metadata or xattr
//! change), runs a full session through the real headless runner, and
//! asserts the snapshot is identical afterwards.
//!
//! **Do not weaken this test.** As commands are added (thumbnails, ratings,
//! export, Move), add them to `SESSION` so the session keeps exercising
//! everything the app can do to a library folder.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

/// Everything a session can do to a library folder, in the order a user
/// might. `{root}` is the fixture, `{sub}` a folder inside it.
const SESSION: &str = r#"
library.status
library.add-folder "{root}"
library.add-folder "{sub}"
library.scan
library.thumbnails
select.first
select.next
select.next
select.index 3
view.open-selected
select.last
select.previous
view.open-selected
library.status
library.scan
library.thumbnails
library.remove-folder "{root}"
library.add-folder "{sub}"
library.scan
library.status
"#;

#[derive(Debug, PartialEq, Eq)]
struct Snap {
    kind: &'static str,
    size: u64,
    sha256: Option<String>,
    link_target: Option<PathBuf>,
    mode: u32,
    mtime_ns: i128,
    ctime_ns: i128,
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Snap> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
            let path = entry.unwrap().path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            let ft = meta.file_type();
            let kind = if ft.is_symlink() {
                "link"
            } else if ft.is_dir() {
                stack.push(path.clone());
                "dir"
            } else {
                "file"
            };
            let sha256 = (kind == "file").then(|| {
                let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                format!("{:x}", Sha256::digest(&bytes))
            });
            let link_target = ft.is_symlink().then(|| std::fs::read_link(&path).unwrap());
            out.insert(
                path.strip_prefix(root).unwrap().to_path_buf(),
                Snap {
                    kind,
                    size: meta.len(),
                    sha256,
                    link_target,
                    mode: mode(&meta),
                    mtime_ns: ns(meta.modified().unwrap()),
                    ctime_ns: ctime_ns(&meta),
                },
            );
        }
    }
    out
}

fn ns(t: std::time::SystemTime) -> i128 {
    match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    }
}

#[cfg(unix)]
fn mode(meta: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::MetadataExt;
    meta.mode()
}
#[cfg(not(unix))]
fn mode(meta: &std::fs::Metadata) -> u32 {
    meta.permissions().readonly() as u32
}

#[cfg(unix)]
fn ctime_ns(meta: &std::fs::Metadata) -> i128 {
    use std::os::unix::fs::MetadataExt;
    meta.ctime() as i128 * 1_000_000_000 + meta.ctime_nsec() as i128
}
#[cfg(not(unix))]
fn ctime_ns(_: &std::fs::Metadata) -> i128 {
    0
}

/// Deterministic bytes, so file contents differ without a random source.
fn bytes(seed: u32, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761).max(1);
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

/// Encodes a real synthetic JPEG image (128×96) and optionally injects an EXIF
/// APP1 segment after SOI so both Pass B metadata and thumbnail decoding work.
fn real_jpeg(seed: u8, exif_tiff: Option<&[u8]>) -> Vec<u8> {
    let (w, h) = (128u32, 96u32);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            rgba.extend_from_slice(&[
                seed.wrapping_add((x * 2) as u8),
                seed.wrapping_add((y * 2) as u8),
                120,
                255,
            ]);
        }
    }
    let jpg = mirume_media::DecoderScratch::new()
        .encode_jpeg(&mirume_media::DecodedImage { width: w, height: h, rgba }, 80)
        .unwrap();
    let Some(tiff) = exif_tiff else { return jpg };
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
    out.extend_from_slice(&((2 + 6 + tiff.len()) as u16).to_be_bytes());
    out.extend_from_slice(b"Exif\0\0");
    out.extend_from_slice(tiff);
    out.extend_from_slice(&jpg[2..]);
    out
}

/// Builds a TIFF-based RAW with EXIF (for Pass B) AND an embedded JPEG preview
/// in IFD1 (for `mirume-media` bounded preview extraction).
fn raw_with_preview(date: &str, make: &str, model: &str, magic: &[u8; 4], seed: u8) -> Vec<u8> {
    use mirume_ingest::fixtures::{self, Val};
    let preview = real_jpeg(seed, None);
    // Start with standard EXIF TIFF (IFD0 + ExifIFD), then patch IFD0's next_ifd
    // to point at an appended IFD1 holding JPEGInterchangeFormat/Length.
    let mut t = fixtures::tiff(
        &[(0x010F, Val::Ascii(make.into())), (0x0110, Val::Ascii(model.into())), (0x0112, Val::Short(6))],
        &[(0x9003, Val::Ascii(date.into())), (0xA002, Val::Long(6000)), (0xA003, Val::Long(4000))],
    );
    t[..4].copy_from_slice(magic);
    // IFD0 starts at offset 8; count is u16 at 8..10; next_ifd is at 8 + 2 + count*12.
    let count0 = u16::from_le_bytes([t[8], t[9]]) as usize;
    let next_ifd_pos = 8 + 2 + count0 * 12;
    let ifd1_at = t.len() as u32;
    t[next_ifd_pos..next_ifd_pos + 4].copy_from_slice(&ifd1_at.to_le_bytes());

    let ifd1_len = 2 + 4 * 12 + 4;
    let preview_at = ifd1_at + ifd1_len;
    t.extend_from_slice(&4u16.to_le_bytes());
    for (tag, val) in [
        (0x0100u16, 128u32),
        (0x0101u16, 96u32),
        (0x0201u16, preview_at),
        (0x0202u16, preview.len() as u32),
    ] {
        t.extend_from_slice(&tag.to_le_bytes());
        t.extend_from_slice(&4u16.to_le_bytes());
        t.extend_from_slice(&1u32.to_le_bytes());
        t.extend_from_slice(&val.to_le_bytes());
    }
    t.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(t.len() as u32, preview_at);
    t.extend_from_slice(&preview);
    t
}

/// Real headers where Pass B and thumbnail extraction look (EXIF + decodable
/// JPEG/embedded preview in the JPEG and RAWs, `moov` at the end of the clip),
/// so the session reads deep into the files; random bytes elsewhere.
fn content(name: &str, seed: u32, len: usize) -> Vec<u8> {
    use mirume_ingest::fixtures;
    let mut head = if name.ends_with(".JPG") {
        let exif = fixtures::tiff_with_exif("2026:01:10 09:00:00", "Sony", "ILCE-7M3", b"II*\0");
        real_jpeg(seed as u8, Some(&exif))
    } else if name.ends_with(".ARW") || name.ends_with(".dng") {
        raw_with_preview("2026:01:10 09:00:01", "Sony", "ILCE-7M3", b"II*\0", seed as u8)
    } else if name.ends_with(".RW2") {
        raw_with_preview("2026:02:01 12:00:00", "Panasonic", "DC-S9", b"IIU\0", seed as u8)
    } else if name.ends_with(".MP4") || name.ends_with(".mov") {
        fixtures::quicktime(1_768_000_000, 6000, 600, 3840, 2160, b"hvc1", true)
    } else {
        Vec::new()
    };
    if len == 0 {
        return Vec::new();
    }
    if head.len() > len {
        head.truncate(len);
    } else {
        let rest = bytes(seed, len - head.len());
        head.extend(rest);
    }
    head
}

fn build_fixture(root: &Path) -> PathBuf {
    let files: &[(&str, usize)] = &[
        ("2026/01 Winter/IMG_0001.JPG", 40_000),
        ("2026/01 Winter/IMG_0001.ARW", 300_000),
        ("2026/01 Winter/IMG_0001.ARW.xmp", 900),
        ("2026/01 Winter/C0001.MP4", 2_000_000),
        ("2026/02 Hafen/P1000001.RW2", 250_000),
        ("2026/02 Hafen/P1000001.xmp", 800),
        ("2026/02 Hafen/clip with spaces.mov", 120_000),
        // Decomposed umlaut, as copies from other systems may carry.
        ("2026/02 Hafen/A\u{0308}pfel.heic", 60_000),
        ("2026/02 Hafen/empty.jpg", 0),
        ("2026/02 Hafen/notes.txt", 100),
        ("2026/.hidden/secret.jpg", 1_000),
        (".DS_Store", 6_148),
        ("big/large.dng", 12 * 1024 * 1024),
    ];
    for (i, (name, len)) in files.iter().enumerate() {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content(name, i as u32 + 1, *len)).unwrap();
        let mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_760_000_000 + 3_600 * i as u64);
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(mtime).unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        symlink("01 Winter/IMG_0001.JPG", root.join("2026/link-to-file.jpg")).unwrap();
        symlink("../2026", root.join("big/link-to-dir")).unwrap();
        symlink("does-not-exist.jpg", root.join("big/dangling.jpg")).unwrap();
        let ro = root.join("2026/01 Winter/IMG_0001.JPG");
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o444)).unwrap();
    }
    root.join("2026/02 Hafen")
}

#[test]
fn a_full_session_leaves_every_source_file_untouched() {
    // Once with the library in memory, once with it on disk next to the
    // fixture (the case where a stray write would land closest).
    for on_disk in [false, true] {
        full_session(on_disk);
    }
}

fn full_session(on_disk: bool) {
    let dir = tempfile::tempdir().unwrap();
    // Canonical, so /var and /private/var do not differ in what the runner sees.
    let root = dir.path().canonicalize().unwrap().join("Library");
    std::fs::create_dir(&root).unwrap();
    let sub = build_fixture(&root);

    // Let the clock move on, so a write during the session cannot land on the
    // same timestamp as the fixture's creation.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let before = snapshot(&root);
    assert!(before.len() >= 18, "fixture too small: {}", before.len());

    let script = SESSION.replace("{root}", root.to_str().unwrap()).replace("{sub}", sub.to_str().unwrap());
    let script_path = dir.path().join("session.txt");
    std::fs::write(&script_path, script).unwrap();
    let library = dir.path().canonicalize().unwrap().join("own/library.sqlite");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mirume-cli"));
    cmd.arg("run");
    if on_disk {
        cmd.arg("--library").arg(&library);
    }
    let out = cmd.arg(&script_path).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "session failed:\n{stdout}\n{}", String::from_utf8_lossy(&out.stderr));

    // The session really read the library: the first scan found every media
    // item and read the metadata of each, the rescan read none again.
    let scans: Vec<serde_like::Scan> = stdout.lines().filter_map(serde_like::scan).collect();
    assert_eq!(scans.len(), 3, "{stdout}");
    assert_eq!(scans[0].items, 8, "{stdout}");
    assert_eq!(scans[0].sidecars, 2, "{stdout}");
    assert_eq!(scans[0].metadata_read, 8, "{stdout}");
    assert!(scans[0].bytes_read > 100_000, "{stdout}");
    assert_eq!(scans[1].metadata_read, 0, "{stdout}");
    assert_eq!(scans[2].items, 4, "{stdout}");
    assert_eq!(library.exists(), on_disk);

    // Thumbnail generation really decoded the JPEG and embedded RAW previews
    // (bounded reads: never read the 12 MB DNG payload) and skipped unchanged
    // files on the second run.
    let thumbs: Vec<serde_like::Thumbs> = stdout.lines().filter_map(serde_like::thumbs).collect();
    assert_eq!(thumbs.len(), 2, "{stdout}");
    assert_eq!(thumbs[0].generated, 4, "JPG + ARW + RW2 + DNG should all produce thumbnails: {stdout}");
    assert!(thumbs[0].bytes_read < 2 * 1024 * 1024, "12 MB DNG must use bounded reads: {}", thumbs[0].bytes_read);
    assert_eq!(thumbs[1].generated, 0, "second pass should skip already-cached thumbnails: {stdout}");
    assert_eq!(thumbs[1].skipped, 4, "{stdout}");

    let thumbs_db = library.parent().unwrap().join("thumbs.sqlite");
    assert_eq!(thumbs_db.exists(), on_disk);
    if on_disk {
        use mirume_grid::{SqliteThumbnails, ThumbnailSource};
        let src = SqliteThumbnails::open(&thumbs_db).unwrap();
        let mut reader = src.open_reader().unwrap();
        let mut blob = Vec::new();
        let mut readable = 0;
        for id in 1..=16 {
            if reader.read(id, &mut blob).unwrap() {
                assert!(blob.starts_with(&[0xFF, 0xD8]), "stored thumbnail must be a valid JPEG");
                readable += 1;
            }
        }
        assert_eq!(readable, 4, "mirume-grid should read all 4 thumbnails from thumbs.sqlite");
    }

    let after = snapshot(&root);
    let changed: Vec<_> = before
        .iter()
        .filter(|(p, s)| after.get(*p) != Some(s))
        .map(|(p, s)| format!("{}: {s:?} -> {:?}", p.display(), after.get(p)))
        .chain(after.keys().filter(|p| !before.contains_key(*p)).map(|p| format!("new: {}", p.display())))
        .collect();
    assert!(changed.is_empty(), "the session changed the library (on disk: {on_disk}):\n{}", changed.join("\n"));
}

/// Minimal parsing of the runner's scan lines, without a JSON dependency in
/// the test's assertions on the snapshot itself.
mod serde_like {
    pub struct Scan {
        pub items: u64,
        pub sidecars: u64,
        pub metadata_read: u64,
        pub bytes_read: u64,
    }

    pub fn scan(line: &str) -> Option<Scan> {
        if !line.contains(r#""command":"library.scan""#) {
            return None;
        }
        Some(Scan {
            items: field(line, "items")?,
            sidecars: field(line, "sidecars")?,
            metadata_read: field(line, "metadata_read")?,
            bytes_read: field(line, "bytes_read")?,
        })
    }

    pub struct Thumbs {
        pub generated: u64,
        pub skipped: u64,
        pub bytes_read: u64,
    }

    pub fn thumbs(line: &str) -> Option<Thumbs> {
        if !line.contains(r#""command":"library.thumbnails""#) {
            return None;
        }
        Some(Thumbs {
            generated: field(line, "generated")?,
            skipped: field(line, "skipped")?,
            bytes_read: field(line, "bytes_read")?,
        })
    }

    fn field(line: &str, name: &str) -> Option<u64> {
        let key = format!("\"{name}\":");
        let start = line.find(&key)? + key.len();
        line[start..].chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok()
    }
}

/// The snapshot must catch writes that keep the bytes and restore the
/// modification time, and metadata-only changes such as an extended
/// attribute (Finder tags, quarantine) — the ways a careless "read" writes.
#[cfg(unix)]
#[test]
fn the_snapshot_catches_disguised_writes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    build_fixture(&root);
    let file = root.join("2026/02 Hafen/P1000001.RW2");

    std::thread::sleep(std::time::Duration::from_millis(20));
    let before = snapshot(&root);
    let meta = std::fs::metadata(&file).unwrap();
    let same = std::fs::read(&file).unwrap();
    std::fs::write(&file, &same).unwrap();
    std::fs::File::options().write(true).open(&file).unwrap().set_modified(meta.modified().unwrap()).unwrap();
    assert_ne!(before, snapshot(&root), "rewrite with restored mtime went unnoticed");

    #[cfg(target_os = "macos")]
    {
        let other = root.join("2026/02 Hafen/clip with spaces.mov");
        std::thread::sleep(std::time::Duration::from_millis(20));
        let before = snapshot(&root);
        let status = Command::new("/usr/bin/xattr").args(["-w", "com.example.tag", "x"]).arg(&other).status().unwrap();
        assert!(status.success());
        assert_ne!(before, snapshot(&root), "an xattr write went unnoticed");
    }
}

/// Invariant 3: `item.rate` writes ONLY to the adjacent `.xmp` sidecar and
/// leaves every original media file (bytes, mtime, ctime, permissions, links)
/// 100% untouched.
#[test]
fn rating_writes_only_xmp_sidecar_leaving_all_originals_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("Library");
    std::fs::create_dir(&root).unwrap();
    build_fixture(&root);

    std::thread::sleep(std::time::Duration::from_millis(20));
    let before = snapshot(&root);

    let script = format!(
        "library.add-folder \"{}\"\nlibrary.scan\nselect.first\nitem.rate 4\n",
        root.to_str().unwrap()
    );
    let script_path = dir.path().join("rate.txt");
    std::fs::write(&script_path, script).unwrap();
    let library = dir.path().canonicalize().unwrap().join("own/library.sqlite");

    let out = Command::new(env!("CARGO_BIN_EXE_mirume-cli"))
        .arg("run")
        .arg("--library")
        .arg(&library)
        .arg(&script_path)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "rate session failed:\n{stdout}\n{}", String::from_utf8_lossy(&out.stderr));

    let after = snapshot(&root);
    // Every original file that existed before must be byte/mtime/ctime identical
    // (unless it was an existing .xmp sidecar whose rating was updated).
    for (rel, snap_before) in &before {
        let is_xmp = rel.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("xmp"));
        let is_dir = snap_before.kind == "dir";
        if !is_xmp && !is_dir {
            assert_eq!(after.get(rel), Some(snap_before), "original modified: {}", rel.display());
        }
    }
    // Every newly created file must be an `.xmp` sidecar containing `xmp:Rating="4"`.
    let new_xmp: Vec<_> = after
        .keys()
        .filter(|p| !before.contains_key(*p))
        .collect();
    assert!(!new_xmp.is_empty(), "expected a new .xmp sidecar to be created");
    for rel in new_xmp {
        assert_eq!(rel.extension().and_then(|e| e.to_str()), Some("xmp"), "unexpected non-xmp file: {}", rel.display());
        let text = std::fs::read_to_string(root.join(rel)).unwrap();
        assert!(text.contains(r#"xmp:Rating="4""#), "sidecar missing rating: {text}");
    }
}

/// M3: Creating/syncing a `.mirume-team` folder inside a shared media folder
/// writes ONLY inside `.mirume-team/`, leaves every source media file byte-,
/// mtime-, and ctime-identical, and stays hidden from `library.scan`.
#[test]
fn team_sync_writes_only_inside_dot_mirume_team_leaving_sources_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("Library");
    std::fs::create_dir(&root).unwrap();
    build_fixture(&root);

    std::thread::sleep(std::time::Duration::from_millis(20));
    let before = snapshot(&root);

    let r = root.to_str().unwrap();
    let script = format!(
        "library.add-folder \"{r}\"\nlibrary.scan\nteam.create \"{r}\" \"Studio\" \"Anna\"\nteam.add-root \"{r}\" \"Library\"\nteam.sync\nlibrary.scan\nteam.leave\n"
    );
    let script_path = dir.path().join("team.txt");
    std::fs::write(&script_path, script).unwrap();
    let library = dir.path().canonicalize().unwrap().join("own/library.sqlite");

    let out = Command::new(env!("CARGO_BIN_EXE_mirume-cli"))
        .arg("run")
        .arg("--library")
        .arg(&library)
        .arg(&script_path)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "team session failed:\n{stdout}\n{}", String::from_utf8_lossy(&out.stderr));

    // Second scan must still see the exact same 8 media items (`.mirume-team` hidden from scan).
    let scans: Vec<serde_like::Scan> = stdout.lines().filter_map(serde_like::scan).collect();
    assert_eq!(scans.len(), 2, "{stdout}");
    assert_eq!(scans[0].items, 8);
    assert_eq!(scans[1].items, 8);

    let after = snapshot(&root);
    // Every pre-existing non-directory entry (every media file, sidecar, link) is untouched.
    for (rel, snap_before) in &before {
        if snap_before.kind != "dir" {
            assert_eq!(after.get(rel), Some(snap_before), "source modified: {}", rel.display());
        }
    }
    // Every newly created entry must live inside `.mirume-team`.
    let new_entries: Vec<_> = after.keys().filter(|p| !before.contains_key(*p)).collect();
    assert!(!new_entries.is_empty(), "expected .mirume-team files to be created");
    for rel in new_entries {
        assert!(
            rel.starts_with(".mirume-team"),
            "unexpected write outside .mirume-team: {}",
            rel.display()
        );
    }
}

/// M3: `mirume-cli upgrade <swift.sqlite>` backs up and upgrades a Swift-era
/// GRDB library in place, reporting counts and timings only (never leaking file
/// or folder names).
#[test]
fn cli_upgrade_upgrades_swift_library_and_prints_numbers_only() {
    let dir = tempfile::tempdir().unwrap();
    let own = dir.path().canonicalize().unwrap().join("own");
    std::fs::create_dir_all(&own).unwrap();
    let swift_path = own.join("library.sqlite");

    // Minimal Swift v21 library with confidential-looking names that must NEVER appear on stdout.
    {
        let conn = rusqlite::Connection::open(&swift_path).unwrap();
        conn.execute_batch(
            "
            CREATE TABLE grdb_migrations (identifier TEXT NOT NULL PRIMARY KEY);
            INSERT INTO grdb_migrations VALUES ('v1.initial'), ('v13.integer-keys'), ('v21.smart-albums-and-groups');
            CREATE TABLE volume (id TEXT PRIMARY KEY NOT NULL, mount_point TEXT NOT NULL, name TEXT,
                is_local BOOLEAN NOT NULL, supports_persistent_ids BOOLEAN NOT NULL DEFAULT 0,
                first_seen_at DOUBLE NOT NULL, last_seen_at DOUBLE NOT NULL, is_card BOOLEAN NOT NULL DEFAULT 0);
            CREATE TABLE root (key INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE,
                volume_id TEXT NOT NULL REFERENCES volume(id), path TEXT NOT NULL,
                display_name TEXT, bookmark BLOB, added_at DOUBLE NOT NULL, last_scanned_at DOUBLE);
            CREATE TABLE file (key INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE,
                root_key INTEGER NOT NULL REFERENCES root(key), relative_path TEXT NOT NULL,
                filename TEXT NOT NULL, filename_lower TEXT NOT NULL, file_extension TEXT NOT NULL,
                kind TEXT NOT NULL, volume_id TEXT NOT NULL REFERENCES volume(id), size INTEGER NOT NULL,
                modification_date DOUBLE, creation_date DOUBLE, inode INTEGER, document_id INTEGER,
                generation_id BLOB, content_hash BLOB, hash_algo_version INTEGER,
                first_seen_at DOUBLE NOT NULL, last_seen_at DOUBLE NOT NULL, missing_since DOUBLE);
            CREATE TABLE file_metadata (file_key INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
                capture_date DOUBLE, capture_date_source INTEGER, utc_offset_seconds INTEGER,
                camera_make TEXT, camera_model TEXT, lens_model TEXT, pixel_width INTEGER,
                pixel_height INTEGER, orientation INTEGER, iso INTEGER, exposure_time_seconds DOUBLE,
                f_number DOUBLE, focal_length_mm DOUBLE, duration_seconds DOUBLE, frame_rate DOUBLE,
                codec_four_cc TEXT, bits_per_component INTEGER, is_playable BOOLEAN,
                external_rating INTEGER, external_label TEXT, source_size INTEGER NOT NULL,
                source_modification_date DOUBLE, source_generation_id BLOB,
                extracted_at DOUBLE NOT NULL, origin INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE rating (file_key INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
                stars INTEGER, is_rejected BOOLEAN NOT NULL DEFAULT 0, label TEXT,
                updated_at DOUBLE NOT NULL, sidecar_modification_date DOUBLE, sidecar_written_at DOUBLE);
            CREATE TABLE album (key INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE,
                name TEXT NOT NULL, created_at DOUBLE NOT NULL, parent_key INTEGER, external_id TEXT);
            CREATE TABLE album_member (album_key INTEGER NOT NULL, file_key INTEGER NOT NULL,
                PRIMARY KEY (album_key, file_key)) WITHOUT ROWID;
            CREATE TABLE file_edit (file_key INTEGER PRIMARY KEY REFERENCES file(key) ON DELETE CASCADE,
                recipe BLOB NOT NULL, recipe_hash TEXT NOT NULL, updated_at DOUBLE NOT NULL);

            INSERT INTO volume VALUES ('V1', '/', 'HD', 1, 1, 1.0, 1.0, 0);
            INSERT INTO root (key, id, volume_id, path, added_at) VALUES (1, 'R1', 'V1', '/Volumes/SECRET_CLIENT_NAS', 1.0);
            INSERT INTO file (key, id, root_key, relative_path, filename, filename_lower, file_extension, kind, volume_id, size, modification_date, first_seen_at, last_seen_at)
                VALUES (1, 'F1', 1, 'TOP_SECRET_SHOOT.ARW', 'TOP_SECRET_SHOOT.ARW', 'top_secret_shoot.arw', 'arw', 'raw', 'V1', 100, 10.0, 1.0, 1.0);
            INSERT INTO rating (file_key, stars, is_rejected, updated_at) VALUES (1, 5, 0, 2.0);
            INSERT INTO album (key, id, name, created_at) VALUES (1, 'A1', 'CONFIDENTIAL_ALBUM', 2.0);
            INSERT INTO album_member VALUES (1, 1);
            INSERT INTO file_edit VALUES (1, CAST('{\"exposure\":{\"exposure\":0.4},\"schema\":1}' AS BLOB), 'h1', 2.0);
            ",
        )
        .unwrap();
    }

    let out = Command::new(env!("CARGO_BIN_EXE_mirume-cli"))
        .args(["upgrade", swift_path.to_str().unwrap()])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "upgrade failed:\n{stdout}\n{}", String::from_utf8_lossy(&out.stderr));
    assert!(stdout.contains(r#""upgraded":true"#), "{stdout}");
    assert!(stdout.contains(r#""backup_created":true"#), "{stdout}");
    assert!(stdout.contains(r#""ratings":1"#), "{stdout}");
    assert!(stdout.contains(r#""albums":1"#), "{stdout}");
    assert!(stdout.contains(r#""file_edits":1"#), "{stdout}");
    assert!(!stdout.contains("SECRET"), "upgrade output must never print library names: {stdout}");
    assert!(!stdout.contains("CONFIDENTIAL"), "upgrade output must never print album names: {stdout}");
}

/// M4: Non-destructive develop edits, masks, undo/redo, and gated tiled export
/// write ONLY to `library.sqlite` and the explicit `--export-dir`, refuse
/// exporting inside the source root, and leave every source file byte/mtime/ctime
/// identical.
#[test]
fn develop_edits_and_export_leave_all_sources_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("Library");
    let export_dir = dir.path().canonicalize().unwrap().join("Exports");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&export_dir).unwrap();
    build_fixture(&root);

    std::thread::sleep(std::time::Duration::from_millis(20));
    let before = snapshot(&root);

    let out_jpg = export_dir.join("developed.jpg");
    let out_png16 = export_dir.join("developed16.png");
    let bad_src_out = root.join("forbidden.jpg");

    let script = format!(
        "library.add-folder \"{}\"\n\
         library.scan\n\
         select.first\n\
         develop.set exposure 0.5\n\
         develop.set clarity 60\n\
         develop.set temperature 7200\n\
         develop.mask-add linear -0.5\n\
         develop.undo\n\
         develop.redo\n\
         develop.status\n\
         develop.export \"{}\" jpeg\n\
         develop.export \"{}\" png16\n",
        root.to_str().unwrap(),
        out_jpg.to_str().unwrap(),
        out_png16.to_str().unwrap(),
    );
    let script_path = dir.path().join("develop.txt");
    std::fs::write(&script_path, script).unwrap();
    let library = dir.path().canonicalize().unwrap().join("own/library.sqlite");

    let out = Command::new(env!("CARGO_BIN_EXE_mirume-cli"))
        .arg("run")
        .arg("--library")
        .arg(&library)
        .arg("--export-dir")
        .arg(&export_dir)
        .arg(&script_path)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "develop session failed:\n{stdout}\n{}", String::from_utf8_lossy(&out.stderr));
    assert!(out_jpg.is_file() && std::fs::metadata(&out_jpg).unwrap().len() > 100);
    assert!(out_png16.is_file() && std::fs::metadata(&out_png16).unwrap().len() > 100);
    assert!(stdout.contains(r#""layers":1"#), "{stdout}");

    // Exporting into the protected source folder must be refused!
    let refused = Command::new(env!("CARGO_BIN_EXE_mirume-cli"))
        .arg("run")
        .arg("--library")
        .arg(&library)
        .arg("--export-dir")
        .arg(&export_dir)
        .args([
            "-e",
            &format!("library.add-folder \"{}\"", root.to_str().unwrap()),
            "-e",
            "library.scan",
            "-e",
            "select.first",
            "-e",
            &format!("develop.export \"{}\" jpeg", bad_src_out.to_str().unwrap()),
        ])
        .output()
        .unwrap();
    assert!(!refused.status.success(), "export inside source folder must fail");
    assert!(!bad_src_out.exists(), "must never create a file inside source folder");

    let after = snapshot(&root);
    assert_eq!(before, after, "develop edits/export modified source tree");
}
