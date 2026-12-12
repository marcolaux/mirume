//! Facts about files, as ingest finds them and the library stores them.
//! Ingest and the database meet in these types and never depend on each
//! other (the Swift rule: `MirumeIngest` and `MirumeDB` meet in Core).

use crate::MediaKind;

/// One file found by Pass A, relative to its root.
#[derive(Clone, Debug, PartialEq)]
pub struct ObservedFile {
    /// `/`-separated, NFC: the key the library stores.
    pub rel: String,
    pub kind: MediaKind,
    pub size: u64,
    /// Modification date in seconds since 1970 (the Swift library's encoding).
    pub modified: Option<f64>,
}

impl ObservedFile {
    pub fn name(&self) -> &str {
        self.rel.rsplit('/').next().unwrap_or(&self.rel)
    }

    /// The lowercased extension, without the dot.
    pub fn extension(&self) -> String {
        self.name().rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default()
    }
}

/// What Pass B read from a file. Mirrors the Swift library's
/// `file_metadata` columns: dates in seconds since 1970, a capture date
/// without an EXIF offset taken as UTC; `capture_date_source` is 2 for EXIF
/// `DateTimeOriginal` and 1 for a container date.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileMetadata {
    pub capture_date: Option<f64>,
    pub capture_date_source: Option<i32>,
    pub utc_offset_seconds: Option<i32>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub lens_model: Option<String>,
    pub pixel_width: Option<u32>,
    pub pixel_height: Option<u32>,
    pub orientation: Option<u16>,
    pub iso: Option<u32>,
    pub exposure_time_seconds: Option<f64>,
    pub f_number: Option<f64>,
    pub focal_length_mm: Option<f64>,
    pub duration_seconds: Option<f64>,
    pub codec_four_cc: Option<String>,
}

