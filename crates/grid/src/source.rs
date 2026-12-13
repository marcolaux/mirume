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
        rusqlite::Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_URI,
        )
        .map_err(|e| SourceError(format!("open {}: {e}", self.path.display())))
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

/// Thread-safe overlay map holding rendered edited JPEG thumbnails keyed by
/// item id (or synthetic virtual-copy id).
#[derive(Clone, Debug, Default)]
pub struct EditedThumbStore(std::sync::Arc<std::sync::RwLock<std::collections::HashMap<i64, Vec<u8>>>>);

impl EditedThumbStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, id: i64, jpeg: Vec<u8>) {
        self.0.write().unwrap_or_else(|e| e.into_inner()).insert(id, jpeg);
    }

    pub fn remove(&self, id: i64) -> Option<Vec<u8>> {
        self.0.write().unwrap_or_else(|e| e.into_inner()).remove(&id)
    }

    pub fn get(&self, id: i64) -> Option<Vec<u8>> {
        self.0.read().unwrap_or_else(|e| e.into_inner()).get(&id).cloned()
    }

    pub fn contains(&self, id: i64) -> bool {
        self.0.read().unwrap_or_else(|e| e.into_inner()).contains_key(&id)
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
        if let Some(bytes) = self.edited.get(id) {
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
}
