//! Where thumbnails come from: encoded bytes (JPEG) by item id.
//!
//! The grid does not know the database. The app hands it a
//! [`ThumbnailSource`]; each loader thread opens its own
//! [`ThumbnailReader`] from it, so readers need no locking between threads.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceError(pub String);

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SourceError {}

/// Opens one reader per loader thread. Shared between threads.
pub trait ThumbnailSource: Send + Sync {
    fn open_reader(&self) -> Result<Box<dyn ThumbnailReader>, SourceError>;
}

/// Reads one item's encoded thumbnail. Used by one thread at a time.
pub trait ThumbnailReader: Send {
    /// Puts the encoded thumbnail of `id` into `out` (cleared first).
    /// `Ok(false)` when there is none (not generated yet).
    fn read(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError>;

    /// Reads the untouched original embedded thumbnail when the grid's `\`
    /// (`show_original`) toggle is held. Defaults to [`Self::read`] for sources
    /// that do not separate edited thumbnails from originals.
    fn read_original(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError> {
        self.read(id, out)
    }
}

/// A thumbnail cache in SQLite, opened read-only: one table keyed by the item
/// id with the encoded thumbnail as a blob. The default query matches the
/// spike's and the Swift grid tier's `thumbs.sqlite`:
/// `SELECT data FROM thumbnail WHERE file_id = ?1`.
#[derive(Clone, Debug)]
pub struct SqliteThumbnails {
    path: PathBuf,
    query: String,
}

impl SqliteThumbnails {
    pub const DEFAULT_QUERY: &'static str = "SELECT data FROM thumbnail WHERE file_id = ?1";

    /// Checks that the file opens and the query prepares.
    pub fn open(path: impl AsRef<Path>) -> Result<SqliteThumbnails, SourceError> {
        Self::with_query(path, Self::DEFAULT_QUERY)
    }

    /// A cache with another schema: `query` takes the id as `?1` and returns
    /// the blob as its first column.
    pub fn with_query(path: impl AsRef<Path>, query: &str) -> Result<SqliteThumbnails, SourceError> {
        let source = SqliteThumbnails { path: path.as_ref().to_path_buf(), query: query.to_owned() };
        source.connect()?.prepare(&source.query).map_err(|e| SourceError(format!("prepare: {e}")))?;
        Ok(source)
    }

    fn connect(&self) -> Result<rusqlite::Connection, SourceError> {
        use rusqlite::OpenFlags;
        // Read-only by construction: this connection can never write the cache.
        let conn = rusqlite::Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_URI,
        )
        .map_err(|e| SourceError(format!("open {}: {e}", self.path.display())))?;
        let _ = conn.busy_timeout(std::time::Duration::from_secs(2));
        Ok(conn)
    }
}

impl ThumbnailSource for SqliteThumbnails {
    fn open_reader(&self) -> Result<Box<dyn ThumbnailReader>, SourceError> {
        let connection = self.connect()?;
        // Checked in `with_query`; prepared again per connection.
        connection.prepare_cached(&self.query).map_err(|e| SourceError(format!("prepare: {e}")))?;
        Ok(Box::new(SqliteReader { connection, query: self.query.clone() }))
    }
}

struct SqliteReader {
    connection: rusqlite::Connection,
    query: String,
}

impl ThumbnailReader for SqliteReader {
    fn read(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError> {
        use rusqlite::OptionalExtension;
        out.clear();
        let mut statement = self.connection.prepare_cached(&self.query).map_err(|e| SourceError(e.to_string()))?;
        let found = statement
            .query_row([id], |row| {
                let blob = row.get_ref(0)?.as_blob()?;
                out.extend_from_slice(blob);
                Ok(())
            })
            .optional()
            .map_err(|e| SourceError(e.to_string()))?;
        Ok(found.is_some())
    }
}

/// Thumbnails held in memory, for tests and demos.
#[derive(Clone, Debug, Default)]
pub struct MemoryThumbnails(pub std::sync::Arc<std::collections::HashMap<i64, Vec<u8>>>);

impl ThumbnailSource for MemoryThumbnails {
    fn open_reader(&self) -> Result<Box<dyn ThumbnailReader>, SourceError> {
        Ok(Box::new(self.clone()))
    }
}

impl ThumbnailReader for MemoryThumbnails {
    fn read(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError> {
        out.clear();
        match self.0.get(&id) {
            Some(bytes) => {
                out.extend_from_slice(bytes);
                Ok(true)
            }
            None => Ok(false),
        }
    }
}

type EditedThumbEntry = (std::sync::Arc<[u8]>, Option<(u32, u32)>);

/// Scans JPEG marker headers (`SOF0..=SOF15` excluding `DHT`/`JPG`/`DAC`) to
/// extract `(width, height)` without decoding entropy data.
fn parse_jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i < bytes.len() {
        if bytes[i] != 0xFF {
            return None;
        }
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        let &marker = bytes.get(i)?;
        i += 1;
        match marker {
            0x00 | 0xD9 | 0xDA => return None,
            0x01 | 0xD0..=0xD8 => continue,
            _ => {}
        }
        let seg_len = u16::from_be_bytes([*bytes.get(i)?, *bytes.get(i + 1)?]) as usize;
        if seg_len < 2 || i + seg_len > bytes.len() {
            return None;
        }
        if matches!(marker, 0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC)) {
            if seg_len < 7 {
                return None;
            }
            let h = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
            let w = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
            return (w > 0 && h > 0).then_some((w, h));
        }
        i += seg_len;
    }
    None
}

const MAX_EDITED_THUMB_ENTRIES: usize = 512;
const MAX_EDITED_THUMB_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Default)]
struct EditedThumbMap {
    map: std::collections::HashMap<i64, (EditedThumbEntry, u64)>,
    total_bytes: usize,
    tick: u64,
}

impl EditedThumbMap {
    fn evict_if_needed(&mut self) {
        while self.map.len() > MAX_EDITED_THUMB_ENTRIES || self.total_bytes > MAX_EDITED_THUMB_BYTES {
            let Some((&oldest_id, _)) = self.map.iter().min_by_key(|(_, (_, ts))| *ts) else {
                break;
            };
            if let Some(((bytes, _), _)) = self.map.remove(&oldest_id) {
                self.total_bytes = self.total_bytes.saturating_sub(bytes.len());
            }
        }
    }
}

/// Thread-safe LRU-bounded overlay map holding rendered edited JPEG thumbnails
/// keyed by item id (or synthetic virtual-copy id). Capped at 512 entries / 32 MiB.
#[derive(Clone, Debug, Default)]
pub struct EditedThumbStore(std::sync::Arc<std::sync::RwLock<EditedThumbMap>>);

impl EditedThumbStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, id: i64, jpeg: Vec<u8>) {
        let dims = parse_jpeg_dimensions(&jpeg);
        let len = jpeg.len();
        let bytes: std::sync::Arc<[u8]> = jpeg.into();
        let mut guard = self.0.write().unwrap_or_else(|e| e.into_inner());
        guard.tick = guard.tick.wrapping_add(1);
        let ts = guard.tick;
        if let Some(((old, _), _)) = guard.map.insert(id, ((bytes, dims), ts)) {
            guard.total_bytes = guard.total_bytes.saturating_sub(old.len());
        }
        guard.total_bytes = guard.total_bytes.saturating_add(len);
        guard.evict_if_needed();
    }

    pub fn remove(&self, id: i64) -> Option<Vec<u8>> {
        let mut guard = self.0.write().unwrap_or_else(|e| e.into_inner());
        guard.map.remove(&id).map(|((bytes, _), _)| {
            guard.total_bytes = guard.total_bytes.saturating_sub(bytes.len());
            bytes.to_vec()
        })
    }

    pub fn get(&self, id: i64) -> Option<Vec<u8>> {
        self.0
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .map
            .get(&id)
            .map(|((bytes, _), _)| bytes.to_vec())
    }

    fn get_arc(&self, id: i64) -> Option<std::sync::Arc<[u8]>> {
        self.0
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .map
            .get(&id)
            .map(|((bytes, _), _)| std::sync::Arc::clone(bytes))
    }

    pub fn contains(&self, id: i64) -> bool {
        self.0.read().unwrap_or_else(|e| e.into_inner()).map.contains_key(&id)
    }

    pub fn dimensions(&self, id: i64) -> Option<(u32, u32)> {
        self.0
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .map
            .get(&id)
            .and_then(|&((_, dims), _)| dims)
    }

    pub fn aspect(&self, id: i64) -> Option<f32> {
        self.dimensions(id)
            .and_then(|(w, h)| (w > 0 && h > 0).then(|| w as f32 / h as f32))
    }
}

/// Combines a base original [`ThumbnailSource`] with an [`EditedThumbStore`]
/// so `read` returns edited thumbnails when present while `read_original` always
/// returns the untouched embedded thumbnail for `\` (`show_original`).
#[derive(Clone)]
pub struct DualThumbnailSource {
    originals: std::sync::Arc<dyn ThumbnailSource>,
    edited: EditedThumbStore,
}

impl DualThumbnailSource {
    pub fn new(originals: std::sync::Arc<dyn ThumbnailSource>, edited: EditedThumbStore) -> Self {
        Self { originals, edited }
    }

    pub fn edited(&self) -> &EditedThumbStore {
        &self.edited
    }
}

impl ThumbnailSource for DualThumbnailSource {
    fn open_reader(&self) -> Result<Box<dyn ThumbnailReader>, SourceError> {
        Ok(Box::new(DualReader {
            base: self.originals.open_reader()?,
            edited: self.edited.clone(),
        }))
    }
}

struct DualReader {
    base: Box<dyn ThumbnailReader>,
    edited: EditedThumbStore,
}

impl ThumbnailReader for DualReader {
    fn read(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError> {
        out.clear();
        if let Some(bytes) = self.edited.get_arc(id) {
            out.extend_from_slice(&bytes);
            return Ok(true);
        }
        self.base.read(id, out)
    }

    fn read_original(&mut self, id: i64, out: &mut Vec<u8>) -> Result<bool, SourceError> {
        self.base.read_original(id, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_reads_blobs_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("thumbs.sqlite");
        {
            let db = rusqlite::Connection::open(&path).unwrap();
            db.execute_batch("CREATE TABLE thumbnail(file_id INTEGER PRIMARY KEY, data BLOB NOT NULL);").unwrap();
            db.execute("INSERT INTO thumbnail VALUES (7, x'FFD8FF00')", []).unwrap();
        }
        let source = SqliteThumbnails::open(&path).unwrap();
        let mut reader = source.open_reader().unwrap();
        let mut out = vec![1, 2, 3];
        assert!(reader.read(7, &mut out).unwrap());
        assert_eq!(out, [0xFF, 0xD8, 0xFF, 0x00]);
        assert!(!reader.read(8, &mut out).unwrap());
        assert!(out.is_empty());
        // Another thread, another reader.
        let s2 = source.clone();
        std::thread::spawn(move || {
            let mut r = s2.open_reader().unwrap();
            let mut out = Vec::new();
            assert!(r.read(7, &mut out).unwrap());
        })
        .join()
        .unwrap();
        // The connection is read-only.
        let ro = source.connect().unwrap();
        assert!(ro.execute("DELETE FROM thumbnail", []).is_err());
        // A wrong schema fails at open, not on the loader threads.
        assert!(SqliteThumbnails::with_query(&path, "SELECT data FROM nope WHERE id = ?1").is_err());
        assert!(SqliteThumbnails::open(dir.path().join("missing.sqlite")).is_err());
    }

    #[test]
    fn edited_thumb_store_tracks_jpeg_dimensions_and_aspect() {
        let store = EditedThumbStore::new();

        // 1. Real encoded JPEG from `render_edited_thumbnail_jpeg` with 90° rotation + crop.
        let src = mirume_media::DecodedImage {
            width: 80,
            height: 40,
            rgba: vec![128u8; 80 * 40 * 4],
        };
        let recipe = mirume_develop::EditRecipe {
            geometry: Some(mirume_develop::Geometry {
                quarter_turns: 1,
                crop: Some(mirume_develop::NormalizedRect::new(0.0, 0.0, 1.0, 0.5)),
                ..Default::default()
            }),
            ..Default::default()
        };
        let jpeg = crate::edited_thumb::render_edited_thumbnail_jpeg(&src, 1, &recipe, 512).expect("encode jpeg");
        store.insert(10, jpeg.clone());
        assert_eq!(store.get(10).as_deref(), Some(jpeg.as_slice()));
        let (w, h) = store.dimensions(10).expect("parsed real JPEG dimensions");
        assert_eq!((w, h), (40, 40));
        assert!((store.aspect(10).expect("aspect") - 1.0).abs() < 1e-6);

        // 2. Synthetic progressive SOF2 header with APP0, DHT (0xC4, ignored), and 0xFF padding bytes.
        let synth_sof2 = vec![
            0xFF, 0xD8, // SOI
            0xFF, 0xE0, 0x00, 0x04, 0x4A, 0x46, // APP0 (len = 4)
            0xFF, 0xC4, 0x00, 0x05, 0x00, 0x01, 0x02, // DHT (not an SOF, len = 5)
            0xFF, 0xFF, 0xC2, // 0xFF padding + SOF2
            0x00, 0x0B, // Lf = 11
            0x08, // 8-bit precision
            0x01, 0x20, // height = 288
            0x02, 0x00, // width = 512
            0x01, 0x01, 0x11, 0x00, // 1 component
            0xFF, 0xD9, // EOI
        ];
        store.insert(20, synth_sof2);
        assert_eq!(store.dimensions(20), Some((512, 288)));
        assert!((store.aspect(20).unwrap() - (512.0 / 288.0)).abs() < 1e-6);

        // 3. Non-JPEG bytes remain retrievable via `get`, while `dimensions`/`aspect` return `None`.
        store.insert(30, vec![1, 2, 3]);
        assert_eq!(store.get(30), Some(vec![1, 2, 3]));
        assert_eq!(store.dimensions(30), None);
        assert_eq!(store.aspect(30), None);
    }
}
