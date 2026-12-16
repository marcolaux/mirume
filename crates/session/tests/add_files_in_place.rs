//! Adding single files in place (PLAN.md, "Adding single files in place"):
//! nothing is copied, each file's own folder becomes a partial root that reads
//! only what was dropped from it, and later drops extend or widen it.

// The fixture helpers below are test code too; clippy's test allowance only covers `#[test]` fns.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use mirume_db::Library;
use mirume_fsio::LocalFs;
use mirume_fsio::write::WriteGate;
use mirume_session::{Session, registry};

fn jpeg(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let bytes = mirume_ingest::fixtures::jpeg_with_exif("2026:05:10 09:00:00", None, "Sony", "ILCE-7M4", 64, 48, 1);
    std::fs::write(path, bytes).unwrap();
}

fn rels(sess: &Session) -> Vec<String> {
    let mut v: Vec<String> = sess.items().iter().map(|i| i.path.to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

fn session(own: &Path) -> Session {
    let gate = Arc::new(WriteGate::new());
    gate.allow(own).unwrap();
    let lib = Library::open(&own.join("library.sqlite"), &gate).unwrap();
    Session::with_library(Arc::new(LocalFs), gate, lib)
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[test]
fn sibling_files_make_sibling_partial_roots_that_read_only_what_was_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let own = base.join("own");
    std::fs::create_dir_all(&own).unwrap();
    let bla = base.join("bla");
    let image1 = bla.join("blu/image1.jpg");
    let image2 = bla.join("blublu/image2.jpg");
    let image3 = bla.join("blu/image3.jpg");
    for p in [&image1, &image3, &bla.join("blu/other.jpg"), &image2, &bla.join("blublu/other.jpg"), &bla.join("top.jpg")] {
        jpeg(p);
    }
    let hashes_before = tree_bytes(&bla);

    let mut sess = session(&own);
    let reg = registry();
    reg.run(&mut sess, "library.add-files", &[s(&image1), s(&image2)]).unwrap();
    let roots = sess.library().roots().unwrap();
    let mut paths: Vec<&str> = roots.iter().map(|r| r.path.as_str()).collect();
    paths.sort_unstable();
    assert_eq!(paths, [s(&bla.join("blu")), s(&bla.join("blublu"))], "each file's own folder, never `/bla`");
    sess.scan();
    assert_eq!(rels(&sess), [s(&image1), s(&image2)], "siblings stay out");

    // A rescan of a partial root still reads only its names.
    let blu = roots.iter().find(|r| r.path == s(&bla.join("blu"))).unwrap().key;
    sess.scan_root(blu).unwrap();
    assert_eq!(rels(&sess).len(), 2);

    // A later drop from the same folder joins that root; no new root.
    let touched = sess.add_files(std::slice::from_ref(&image3)).unwrap();
    assert_eq!(touched, [blu]);
    assert_eq!(sess.library().roots().unwrap().len(), 2);
    sess.scan_root(blu).unwrap();
    assert!(rels(&sess).contains(&s(&image3)));
    assert!(!rels(&sess).contains(&s(&bla.join("blu/other.jpg"))));

    // Dropping the folder itself makes it whole.
    reg.run(&mut sess, "library.add-folder", &[s(&bla.join("blu"))]).unwrap();
    assert_eq!(sess.library().root_selection(blu).unwrap(), None);
    sess.scan();
    assert!(rels(&sess).contains(&s(&bla.join("blu/other.jpg"))));
    assert!(!rels(&sess).contains(&s(&bla.join("blublu/other.jpg"))));

    // Dropping the parent makes the partial roots inside it whole; they stay roots of their own.
    reg.run(&mut sess, "library.add-folder", &[s(&bla)]).unwrap();
    assert!(sess.library().partial_roots().unwrap().is_empty());
    assert_eq!(sess.library().roots().unwrap().len(), 3);
    sess.scan();
    let all = rels(&sess);
    assert_eq!(all.len(), 6, "every picture once: {all:?}");
    assert!(all.contains(&s(&bla.join("top.jpg"))));

    assert!(tree_bytes(&bla) == hashes_before, "adding in place never writes beside the pictures");
}

#[test]
fn a_file_inside_a_whole_root_only_points_at_that_root() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let own = base.join("own");
    std::fs::create_dir_all(&own).unwrap();
    let shoot = base.join("shoot");
    let a = shoot.join("day1/a.jpg");
    jpeg(&a);
    jpeg(&shoot.join("b.jpg"));

    let mut sess = session(&own);
    let reg = registry();
    reg.run(&mut sess, "library.add-folder", &[s(&shoot)]).unwrap();
    let root = sess.library().roots().unwrap()[0].key;
    assert_eq!(sess.add_files(&[a]).unwrap(), [root]);
    assert_eq!(sess.library().roots().unwrap().len(), 1);
    assert_eq!(sess.library().root_selection(root).unwrap(), None, "a whole root is never narrowed");
}

#[test]
fn a_folder_dropped_inside_a_partial_root_joins_its_list_and_is_walked_whole() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let own = base.join("own");
    std::fs::create_dir_all(&own).unwrap();
    let card = base.join("card");
    let one = card.join("one.jpg");
    jpeg(&one);
    jpeg(&card.join("skip.jpg"));
    jpeg(&card.join("sub/deep/x.jpg"));

    let mut sess = session(&own);
    let reg = registry();
    reg.run(&mut sess, "library.add-files", &[s(&one)]).unwrap();
    reg.run(&mut sess, "library.add-folder", &[s(&card.join("sub"))]).unwrap();
    assert_eq!(sess.library().roots().unwrap().len(), 1, "no root inside a partial root");
    sess.scan();
    assert_eq!(rels(&sess), [s(&one), s(&card.join("sub/deep/x.jpg"))]);
}

fn tree_bytes(root: &Path) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let e = e.unwrap();
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let mtime = e.metadata().unwrap().modified().unwrap();
                out.push((p.clone(), std::fs::read(&p).unwrap(), mtime));
            }
        }
    }
    out.sort();
    out
}
