//! Media kinds, classified by file extension only.
//!
//! Never by content-type lookups: on a network volume a per-file lookup costs
//! a round trip (CLAUDE.md, "Classify media by extension").

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Image,
    Raw,
    Video,
    /// An `.xmp` sidecar. Read for ratings; never a library item of its own.
    Sidecar,
}

const IMAGE: &[&str] = &["jpg", "jpeg", "heic", "heif", "hif", "png", "tif", "tiff", "webp", "avif", "jxl", "gif", "bmp"];
const RAW: &[&str] = &[
    "arw", "cr2", "cr3", "crw", "nef", "nrw", "orf", "raf", "rw2", "dng", "pef", "srw", "3fr", "iiq", "fff", "x3f", "erf",
    "mos", "mrw", "rwl", "sr2", "srf", "kdc", "dcr",
];
const VIDEO: &[&str] = &["mov", "mp4", "m4v", "mts", "m2ts", "avi", "mkv", "mxf", "insv", "lrv", "3gp", "webm", "braw", "r3d"];

impl MediaKind {
    /// The kind for a file name, or `None` for anything we do not show.
    pub fn from_name(name: &str) -> Option<Self> {
        let (_, ext) = name.rsplit_once('.')?;
        if ext.is_empty() || ext.len() > 5 {
            return None;
        }
        let ext = ext.to_ascii_lowercase();
        let ext = ext.as_str();
        if IMAGE.contains(&ext) {
            Some(Self::Image)
        } else if RAW.contains(&ext) {
            Some(Self::Raw)
        } else if VIDEO.contains(&ext) {
            Some(Self::Video)
        } else if ext == "xmp" {
            Some(Self::Sidecar)
        } else {
            None
        }
    }

    /// Whether the kind is shown in the grid.
    pub fn is_item(self) -> bool {
        !matches!(self, Self::Sidecar)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_by_extension() {
        assert_eq!(MediaKind::from_name("A.JPG"), Some(MediaKind::Image));
        assert_eq!(MediaKind::from_name("P1000001.RW2"), Some(MediaKind::Raw));
        assert_eq!(MediaKind::from_name("clip.MOV"), Some(MediaKind::Video));
        assert_eq!(MediaKind::from_name("a.arw.xmp"), Some(MediaKind::Sidecar));
        assert_eq!(MediaKind::from_name("notes.txt"), None);
        assert_eq!(MediaKind::from_name("noext"), None);
        assert_eq!(MediaKind::from_name(".jpg"), Some(MediaKind::Image));
        assert_eq!(MediaKind::from_name("trailing."), None);
    }
}
