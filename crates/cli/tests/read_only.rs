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

/// Real headers where Pass B looks (EXIF in the JPEG and the RAWs, `moov`
/// at the end of the clip), so the session reads deep into the files; random
/// bytes elsewhere.
fn content(name: &str, seed: u32, len: usize) -> Vec<u8> {
    use mirume_ingest::fixtures;
    let mut head = if name.ends_with(".JPG") {
        fixtures::jpeg_with_exif("2026:01:10 09:00:00", Some("+01:00"), "Sony", "ILCE-7M3", 6000, 4000, 6)
    } else if name.ends_with(".ARW") || name.ends_with(".dng") {
        fixtures::tiff_with_exif("2026:01:10 09:00:01", "Sony", "ILCE-7M3", b"II*\0")
    } else if name.ends_with(".RW2") {
        fixtures::tiff_with_exif("2026:02:01 12:00:00", "Panasonic", "DC-S9", b"IIU\0")
    } else if name.ends_with(".MP4") || name.ends_with(".mov") {
        fixtures::quicktime(1_768_000_000, 6000, 600, 3840, 2160, b"hvc1", true)
    } else {
        Vec::new()
    };
    if len == 0 {
        return Vec::new();
    }
    head.truncate(len);
    let rest = bytes(seed, len - head.len());
    head.extend(rest);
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
