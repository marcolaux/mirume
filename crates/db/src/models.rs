//! Row/record structs, enums, and batch entry type aliases for [`crate::Library`].

use mirume_core::MediaKind;

/// Batch edit entry for a master file: `(file_key, Some((recipe_bytes, recipe_hash)) | None)`.
pub type MasterEditBatchEntry<'a> = (i64, Option<(&'a [u8], &'a str)>);

/// Batch edit entry for a virtual copy: `(copy_id, Some((recipe_bytes, recipe_hash)) | None)`.
pub type CopyEditBatchEntry<'a> = (&'a str, Option<(&'a [u8], &'a str)>);

/// Batch triage entry for a master file: `(file_key, rating, is_rejected, label, is_binned)`.
pub type MasterTriageBatchEntry<'a> = (i64, Option<u8>, bool, Option<&'a str>, bool);

/// Batch triage entry for a virtual copy: `(copy_id, rating, is_rejected, label, is_binned)`.
pub type CopyTriageBatchEntry<'a> = (&'a str, Option<u8>, bool, Option<&'a str>, bool);

#[derive(Clone, Debug, PartialEq)]
pub struct Root {
    pub key: i64,
    pub id: String,
    pub volume_id: String,
    pub path: String,
    pub last_scanned_at: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Known {
    pub key: i64,
    pub size: u64,
    pub modified: Option<f64>,
    pub missing: bool,
    /// A metadata row exists and was read from this size and date.
    pub metadata_current: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GridRow {
    pub key: i64,
    pub root_key: i64,
    pub rel: String,
    pub kind: MediaKind,
    pub size: u64,
    pub modified: Option<f64>,
    pub capture_date: Option<f64>,
    pub pixel_width: Option<u32>,
    pub pixel_height: Option<u32>,
    pub orientation: Option<u16>,
    pub rating: Option<u8>,
    pub is_rejected: bool,
    pub label: Option<String>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub has_edit: bool,
    pub has_note: bool,
    pub is_binned: bool,
    pub duration_seconds: Option<f64>,
}

/// Capture-date-ordered grid row covering both original files (`copy_id == None`)
/// and virtual copies (`copy_id == Some(id)`, `copy_number >= 1`).
#[derive(Clone, Debug, PartialEq)]
pub struct RichGridRow {
    pub key: i64,
    pub copy_id: Option<String>,
    pub copy_number: i64,
    pub root_key: i64,
    pub rel: String,
    pub kind: MediaKind,
    pub size: u64,
    pub modified: Option<f64>,
    pub capture_date: Option<f64>,
    pub pixel_width: Option<u32>,
    pub pixel_height: Option<u32>,
    pub orientation: Option<u16>,
    pub rating: Option<u8>,
    pub is_rejected: bool,
    pub label: Option<String>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub has_edit: bool,
    pub has_note: bool,
    pub is_binned: bool,
    pub duration_seconds: Option<f64>,
}

/// Enriched grid projection for a [`virtual_copy`] row joined with its parent `file` and `file_metadata`.
#[derive(Clone, Debug, PartialEq)]
pub struct VirtualCopyGridRow {
    pub id: String,
    pub file_key: i64,
    pub number: i64,
    pub root_key: i64,
    pub rel: String,
    pub kind: MediaKind,
    pub size: u64,
    pub modified: Option<f64>,
    pub capture_date: Option<f64>,
    pub pixel_width: Option<u32>,
    pub pixel_height: Option<u32>,
    pub orientation: Option<u16>,
    pub stars: Option<u8>,
    pub is_rejected: bool,
    pub label: Option<String>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub has_edit: bool,
    pub has_note: bool,
    pub is_binned: bool,
    pub duration_seconds: Option<f64>,
}

/// Metadata extracted read-only from a sibling `.xmp` sidecar during scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XmpIngestEntry {
    pub file_key: i64,
    pub stars: Option<u8>,
    pub is_rejected: bool,
    pub label: Option<String>,
    pub keywords: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub roots: i64,
    pub present: i64,
    pub missing: i64,
    pub with_metadata: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompatCounts {
    pub ratings: i64,
    pub albums: i64,
    pub album_members: i64,
    pub file_edits: i64,
    pub virtual_copies: i64,
    pub edit_snapshots: i64,
    pub edit_styles: i64,
    pub notes: i64,
    pub user_tags: i64,
    pub binned: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RatingRecord {
    pub file_key: i64,
    pub stars: Option<u8>,
    pub is_rejected: bool,
    pub label: Option<String>,
    pub updated_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AlbumGroupRecord {
    pub key: i64,
    pub id: String,
    pub name: String,
    pub parent_key: Option<i64>,
    pub created_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AlbumRecord {
    pub key: i64,
    pub id: String,
    pub name: String,
    pub parent_key: Option<i64>,
    pub created_at: f64,
    pub member_count: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SmartAlbumRecord {
    pub key: i64,
    pub id: String,
    pub name: String,
    pub parent_key: Option<i64>,
    pub predicate_json: String,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileEditRecord {
    pub file_key: i64,
    pub recipe: Vec<u8>,
    pub recipe_hash: String,
    pub updated_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VirtualCopyRecord {
    pub id: String,
    pub file_key: i64,
    pub number: i64,
    pub created_at: f64,
    pub stars: Option<u8>,
    pub is_rejected: bool,
    pub label: Option<String>,
    pub note: Option<String>,
    pub log_override: bool,
    pub log_profile: Option<String>,
    pub edit_recipe: Option<Vec<u8>>,
    pub edit_recipe_hash: Option<String>,
    pub edit_updated_at: Option<f64>,
    pub binned_at: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditSnapshotRecord {
    pub id: String,
    pub file_key: i64,
    pub copy_id: Option<String>,
    pub name: String,
    pub recipe: Option<Vec<u8>>,
    pub created_at: f64,
}

/// Typed `edit_style.kind` matching SQLite `CHECK (kind IN ('style', 'preset'))`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EditStyleKind {
    Style,
    Preset,
}

impl EditStyleKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Style => "style",
            Self::Preset => "preset",
        }
    }

    /// Normalizes legacy/UI labels (`"user"`, `"style"`) safely to [`Self::Style`]
    /// so the SQLite `CHECK (kind IN ('style', 'preset'))` constraint never fails.
    pub fn normalize(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("preset") { Self::Preset } else { Self::Style }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditStyleRecord {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub recipe: Vec<u8>,
    pub sort_index: i64,
    pub created_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LogDetectionRecord {
    pub file_key: i64,
    pub profile: Option<String>,
    pub confidence: i64,
    pub origin: String,
    pub detected_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CameraLogOverrideRecord {
    pub camera_model: String,
    pub camera_make: Option<String>,
    pub profile: Option<String>,
    pub updated_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportFolderRecord {
    pub root_key: i64,
    pub relative_path: String,
    pub created_at: f64,
}
