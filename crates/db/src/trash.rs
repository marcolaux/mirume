//! Persisted OS Trash history ledger (`trash_history` table, `rust.v8.trash_history`).
//!
//! Records every media file Mirume moves to the system Trash (along with any
//! grouped companion JPEG / `.xmp` sidecars and a cached thumbnail JPEG blob)
//! so the user can visually inspect trashed files, restore individual items or
//! all items back to their original paths, and automatically prune entries when
//! the OS Trash is emptied in Finder.

use std::collections::HashMap;
use std::path::PathBuf;

use mirume_core::MediaKind;
use rusqlite::{OptionalExtension, params};

use crate::{Library, Result, kind_from_text, kind_text};

/// Companion file (paired JPEG or `.xmp` sidecar) moved to OS Trash alongside a primary media file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashedCompanion {
    pub original: String,
    pub trashed: String,
    /// `"jpeg"` for a collapsed RAW+JPEG companion, `"xmp"` for a sidecar.
    pub kind: String,
}

fn encode_companions(companions: &[TrashedCompanion]) -> String {
    let arr: Vec<serde_json::Value> = companions
        .iter()
        .map(|c| {
            serde_json::json!({
                "original": c.original,
                "trashed": c.trashed,
                "kind": c.kind,
            })
        })
        .collect();
    serde_json::Value::Array(arr).to_string()
}

fn decode_companions(raw: &str) -> Vec<TrashedCompanion> {
    let Ok(serde_json::Value::Array(arr)) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    arr.into_iter()
        .filter_map(|v| {
            let obj = v.as_object()?;
            Some(TrashedCompanion {
                original: obj.get("original")?.as_str()?.to_string(),
                trashed: obj.get("trashed")?.as_str()?.to_string(),
                kind: obj.get("kind")?.as_str()?.to_string(),
            })
        })
        .collect()
}

/// Input row inserted into `trash_history` when Mirume moves a file to the OS Trash.
#[derive(Clone, Debug)]
pub struct NewTrashEntry {
    pub batch_id: String,
    pub original_path: PathBuf,
    pub trashed_path: PathBuf,
    pub root_key: Option<i64>,
    pub volume_mount_point: PathBuf,
    pub filename: String,
    pub kind: MediaKind,
    pub size_bytes: u64,
    pub pixel_width: Option<u32>,
    pub pixel_height: Option<u32>,
    pub orientation: Option<u16>,
    pub trashed_at: f64,
    pub companions: Vec<TrashedCompanion>,
    pub thumb_jpeg: Option<Vec<u8>>,
}

/// Metadata row read from `trash_history` (omits the `thumb_jpeg` blob for fast listing).
#[derive(Clone, Debug, PartialEq)]
pub struct TrashHistoryRecord {
    pub id: i64,
    pub batch_id: String,
    pub original_path: PathBuf,
    pub trashed_path: PathBuf,
    pub root_key: Option<i64>,
    pub volume_mount_point: PathBuf,
    pub filename: String,
    pub kind: MediaKind,
    pub size_bytes: u64,
    pub pixel_width: Option<u32>,
    pub pixel_height: Option<u32>,
    pub orientation: Option<u16>,
    pub trashed_at: f64,
    pub companions: Vec<TrashedCompanion>,
    pub has_thumb: bool,
}

impl Library {
    /// Inserts one or more OS Trash records in a single transaction.
    pub fn insert_trash_entries(&self, entries: &[NewTrashEntry]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let mut st = tx.prepare_cached(
                "INSERT OR REPLACE INTO trash_history (
                    batch_id, original_path, trashed_path, root_key, volume_mount_point,
                    filename, kind, size_bytes, pixel_width, pixel_height, orientation,
                    trashed_at, companions_json, thumb_jpeg
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            )?;
            for e in entries {
                let comp_json = encode_companions(&e.companions);
                st.execute(params![
                    e.batch_id,
                    e.original_path.to_string_lossy().as_ref(),
                    e.trashed_path.to_string_lossy().as_ref(),
                    e.root_key,
                    e.volume_mount_point.to_string_lossy().as_ref(),
                    e.filename,
                    kind_text(e.kind),
                    e.size_bytes as i64,
                    e.pixel_width.map(i64::from),
                    e.pixel_height.map(i64::from),
                    e.orientation.map(i64::from),
                    e.trashed_at,
                    comp_json,
                    e.thumb_jpeg.as_deref(),
                ])?;
            }
            Ok(())
        })
    }

    /// Lists all OS Trash ledger entries, newest first (without loading thumbnail BLOBs).
    pub fn list_trash_entries(&self) -> Result<Vec<TrashHistoryRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT id, batch_id, original_path, trashed_path, root_key, volume_mount_point,
                        filename, kind, size_bytes, pixel_width, pixel_height, orientation,
                        trashed_at, companions_json, (thumb_jpeg IS NOT NULL)
                 FROM trash_history
                 ORDER BY trashed_at DESC, id DESC",
            )?;
            let rows = st.query_map([], |r| {
                let orig: String = r.get(2)?;
                let trashed: String = r.get(3)?;
                let mount: String = r.get(5)?;
                let kind_str: String = r.get(7)?;
                let size: i64 = r.get(8)?;
                let pw: Option<i64> = r.get(9)?;
                let ph: Option<i64> = r.get(10)?;
                let orient: Option<i64> = r.get(11)?;
                let comp_json: String = r.get(13)?;
                let companions = decode_companions(&comp_json);
                Ok(TrashHistoryRecord {
                    id: r.get(0)?,
                    batch_id: r.get(1)?,
                    original_path: PathBuf::from(orig),
                    trashed_path: PathBuf::from(trashed),
                    root_key: r.get(4)?,
                    volume_mount_point: PathBuf::from(mount),
                    filename: r.get(6)?,
                    kind: kind_from_text(&kind_str).unwrap_or(MediaKind::Image),
                    size_bytes: size.max(0) as u64,
                    pixel_width: pw.and_then(|v| u32::try_from(v).ok()),
                    pixel_height: ph.and_then(|v| u32::try_from(v).ok()),
                    orientation: orient.and_then(|v| u16::try_from(v).ok()),
                    trashed_at: r.get(12)?,
                    companions,
                    has_thumb: r.get::<_, i64>(14)? != 0,
                })
            })?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    /// Reads the cached thumbnail JPEG for a single `trash_history.id`.
    pub fn get_trash_thumb(&self, id: i64) -> Result<Option<Vec<u8>>> {
        self.read(|c| {
            Ok(c.prepare_cached("SELECT thumb_jpeg FROM trash_history WHERE id = ?1")?
                .query_row([id], |r| r.get::<_, Option<Vec<u8>>>(0))
                .optional()
                .map(Option::flatten)?)
        })
    }

    /// Batch-reads cached thumbnail JPEGs for `ids`.
    pub fn get_trash_thumbs(&self, ids: &[i64]) -> Result<HashMap<i64, Vec<u8>>> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        self.read(|c| {
            let mut out = HashMap::with_capacity(ids.len());
            for chunk in ids.chunks(500) {
                let placeholders = std::iter::repeat_n("?", chunk.len()).collect::<Vec<_>>().join(",");
                let sql = format!(
                    "SELECT id, thumb_jpeg FROM trash_history WHERE id IN ({placeholders}) AND thumb_jpeg IS NOT NULL"
                );
                let mut st = c.prepare(&sql)?;
                let mut rows = st.query(rusqlite::params_from_iter(chunk.iter()))?;
                while let Some(r) = rows.next()? {
                    let id: i64 = r.get(0)?;
                    let bytes: Vec<u8> = r.get(1)?;
                    out.insert(id, bytes);
                }
            }
            Ok(out)
        })
    }

    /// Removes entries from `trash_history` (after Put Back or Finder Trash reconciliation).
    pub fn delete_trash_entries(&self, ids: &[i64]) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        self.write(|tx| {
            let mut deleted = 0usize;
            for chunk in ids.chunks(500) {
                let placeholders = std::iter::repeat_n("?", chunk.len()).collect::<Vec<_>>().join(",");
                let sql = format!("DELETE FROM trash_history WHERE id IN ({placeholders})");
                deleted += tx.execute(&sql, rusqlite::params_from_iter(chunk.iter()))?;
            }
            Ok(deleted)
        })
    }

    /// Total number of persisted OS Trash ledger entries.
    pub fn trash_entry_count(&self) -> Result<usize> {
        self.read(|c| {
            let n: i64 = c.query_row("SELECT COUNT(*) FROM trash_history", [], |r| r.get(0))?;
            Ok(n.max(0) as usize)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trash_history_roundtrip_and_batch_delete() {
        let dir = tempfile::tempdir().unwrap();
        let gate = mirume_fsio::write::WriteGate::new();
        let _ = gate.allow(dir.path());
        let lib = Library::open(&dir.path().join("lib.sqlite"), &gate).unwrap();
        assert_eq!(lib.trash_entry_count().unwrap(), 0);
        assert!(lib.list_trash_entries().unwrap().is_empty());

        let entries = vec![
            NewTrashEntry {
                batch_id: "b1".into(),
                original_path: PathBuf::from("/Photos/Trip/IMG_0001.CR2"),
                trashed_path: PathBuf::from("/Users/test/.Trash/IMG_0001.CR2"),
                root_key: Some(7),
                volume_mount_point: PathBuf::from("/"),
                filename: "IMG_0001.CR2".into(),
                kind: MediaKind::Raw,
                size_bytes: 25_000_000,
                pixel_width: Some(6000),
                pixel_height: Some(4000),
                orientation: Some(1),
                trashed_at: 1_700_000_100.0,
                companions: vec![
                    TrashedCompanion {
                        original: "/Photos/Trip/IMG_0001.JPG".into(),
                        trashed: "/Users/test/.Trash/IMG_0001.JPG".into(),
                        kind: "jpeg".into(),
                    },
                    TrashedCompanion {
                        original: "/Photos/Trip/IMG_0001.CR2.xmp".into(),
                        trashed: "/Users/test/.Trash/IMG_0001.CR2.xmp".into(),
                        kind: "xmp".into(),
                    },
                ],
                thumb_jpeg: Some(vec![0xFF, 0xD8, 0xFF, 0xD9]),
            },
            NewTrashEntry {
                batch_id: "b2".into(),
                original_path: PathBuf::from("/Photos/Trip/CLIP_0002.MOV"),
                trashed_path: PathBuf::from("/Users/test/.Trash/CLIP_0002.MOV"),
                root_key: Some(7),
                volume_mount_point: PathBuf::from("/"),
                filename: "CLIP_0002.MOV".into(),
                kind: MediaKind::Video,
                size_bytes: 90_000_000,
                pixel_width: Some(3840),
                pixel_height: Some(2160),
                orientation: None,
                trashed_at: 1_700_000_200.0,
                companions: Vec::new(),
                thumb_jpeg: None,
            },
        ];
        lib.insert_trash_entries(&entries).unwrap();
        assert_eq!(lib.trash_entry_count().unwrap(), 2);

        let listed = lib.list_trash_entries().unwrap();
        assert_eq!(listed.len(), 2);
        // Ordered newest-first.
        assert_eq!(listed[0].filename, "CLIP_0002.MOV");
        assert_eq!(listed[0].kind, MediaKind::Video);
        assert!(!listed[0].has_thumb);
        assert_eq!(listed[1].filename, "IMG_0001.CR2");
        assert_eq!(listed[1].kind, MediaKind::Raw);
        assert!(listed[1].has_thumb);
        assert_eq!(listed[1].companions.len(), 2);
        assert_eq!(listed[1].companions[0].kind, "jpeg");
        assert_eq!(listed[1].companions[1].kind, "xmp");

        assert_eq!(lib.get_trash_thumb(listed[1].id).unwrap(), Some(vec![0xFF, 0xD8, 0xFF, 0xD9]));
        assert_eq!(lib.get_trash_thumb(listed[0].id).unwrap(), None);

        let batch = lib.get_trash_thumbs(&[listed[0].id, listed[1].id]).unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch.get(&listed[1].id).unwrap(), &vec![0xFF, 0xD8, 0xFF, 0xD9]);

        let removed = lib.delete_trash_entries(&[listed[0].id]).unwrap();
        assert_eq!(removed, 1);
        assert_eq!(lib.trash_entry_count().unwrap(), 1);
    }
}
