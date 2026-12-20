//! Volumes, roots, partial-root selections, file scanning/listing, missing
//! tracking, path/key resolution, and export folders.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use mirume_core::{FileMetadata, ObservedFile};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{DbError, ExportFolderRecord, Known, Library, Result, Root, kind_text, new_id, now, same_date};

impl Library {
    // ---- Roots and volumes ----

    /// Adds a root (or returns the existing one with the same path).
    pub fn add_root(&self, path: &str, volume: &mirume_fsio::Volume) -> Result<Root> {
        self.write(|tx| insert_root(tx, path, volume).map(|(root, _)| root))
    }

    /// Adds a partial root that reads only `relative_paths` (PLAN.md, "Adding
    /// single files in place"), in one transaction, so no scan can ever see
    /// the root without its list and walk the whole folder.
    ///
    /// When a root with this path already exists, the names are added only if
    /// it is itself partial: a whole-folder root already reads them.
    pub fn add_partial_root(
        &self,
        path: &str,
        volume: &mirume_fsio::Volume,
        relative_paths: &[String],
    ) -> Result<Root> {
        self.write(|tx| {
            let (root, created) = insert_root(tx, path, volume)?;
            let partial: bool = tx
                .prepare_cached("SELECT EXISTS (SELECT 1 FROM root_selection WHERE root_key = ?1)")?
                .query_row([root.key], |r| r.get(0))?;
            if created || partial {
                let mut st = tx.prepare_cached(
                    "INSERT OR IGNORE INTO root_selection (root_key, relative_path) VALUES (?1, ?2)",
                )?;
                for rel in relative_paths {
                    st.execute(params![root.key, rel])?;
                }
            }
            Ok(root)
        })
    }

    pub fn roots(&self) -> Result<Vec<Root>> {
        self.read(|c| {
            let mut st = c.prepare_cached("SELECT key, id, volume_id, path, last_scanned_at FROM root ORDER BY key")?;
            let rows = st.query_map([], root_from_row)?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    /// Resolves persistent `file.id` UUIDs (from a `.mirume` / `.imagelancer`
    /// project document's materialized `membership` table) to local `file.key`s.
    pub fn file_keys_for_ids(&self, file_ids: &[String]) -> Result<HashSet<i64>> {
        if file_ids.is_empty() {
            return Ok(HashSet::new());
        }
        self.read(|c| {
            let mut out = HashSet::with_capacity(file_ids.len());
            for chunk in file_ids.chunks(500) {
                let placeholders = std::iter::repeat_n("?", chunk.len()).collect::<Vec<_>>().join(",");
                let sql = format!("SELECT key FROM file WHERE id IN ({placeholders})");
                let mut st = c.prepare(&sql)?;
                let mut rows = st.query(rusqlite::params_from_iter(chunk.iter()))?;
                while let Some(r) = rows.next()? {
                    out.insert(r.get::<_, i64>(0)?);
                }
            }
            Ok(out)
        })
    }

    /// Resolves `file.key` for an absolute media path (matching literal or canonical root path).
    pub fn file_key_for_path(&self, path: &Path) -> Result<Option<i64>> {
        let roots = self.roots()?;
        if roots.is_empty() {
            return Ok(None);
        }
        let canon = path.canonicalize().ok();
        for r in &roots {
            let root_p = Path::new(&r.path);
            let rel_opt = path
                .strip_prefix(root_p)
                .ok()
                .map(Path::to_path_buf)
                .or_else(|| {
                    let rc = root_p.canonicalize().ok()?;
                    canon.as_ref()?.strip_prefix(&rc).ok().map(Path::to_path_buf)
                });
            if let Some(rel_buf) = rel_opt {
                let rel_str = rel_buf.to_string_lossy().replace('\\', "/");
                if let Some(fk) = self.read(|c| {
                    Ok(c.prepare_cached("SELECT key FROM file WHERE root_key = ?1 AND relative_path = ?2")?
                        .query_row(params![r.key, rel_str], |row| row.get::<_, i64>(0))
                        .optional()?)
                })? {
                    return Ok(Some(fk));
                }
            }
        }
        Ok(None)
    }

    /// Removes a root and every file under it in bounded transactions of `batch_size`
    /// files so huge removals never starve interactive writes on `Library.writer`.
    /// Returns `(root_removed, deleted_file_keys)` so callers can also prune orphaned
    /// thumbnails from `thumbs.sqlite`.
    pub fn remove_root_chunked(
        &self,
        key: i64,
        batch_size: usize,
        mut on_progress: impl FnMut(usize, usize),
    ) -> Result<(bool, Vec<i64>)> {
        let batch_size = batch_size.max(1);
        let total: usize = self.read(|c| {
            let n: i64 = c.query_row("SELECT COUNT(*) FROM file WHERE root_key = ?1", [key], |r| r.get(0))?;
            Ok(n.max(0) as usize)
        })?;
        let mut deleted_keys = Vec::with_capacity(total);
        let removed = loop {
            let (batch, done_root) = self.write(|tx| {
                let mut sel = tx.prepare_cached("SELECT key FROM file WHERE root_key = ?1 LIMIT ?2")?;
                let keys: Vec<i64> = sel
                    .query_map(params![key, batch_size as i64], |r| r.get(0))?
                    .collect::<std::result::Result<_, _>>()?;
                for chunk in keys.chunks(500) {
                    let placeholders = std::iter::repeat_n("?", chunk.len()).collect::<Vec<_>>().join(",");
                    let sql = format!("DELETE FROM file WHERE key IN ({placeholders})");
                    tx.execute(&sql, rusqlite::params_from_iter(chunk.iter()))?;
                }
                if keys.len() < batch_size {
                    tx.execute("DELETE FROM root_selection WHERE root_key = ?1", [key])?;
                    let root_deleted = tx.execute("DELETE FROM root WHERE key = ?1", [key])? > 0;
                    Ok((keys, Some(root_deleted)))
                } else {
                    Ok((keys, None))
                }
            })?;
            if !batch.is_empty() {
                deleted_keys.extend_from_slice(&batch);
                on_progress(deleted_keys.len(), total.max(deleted_keys.len()));
            }
            if let Some(root_deleted) = done_root {
                break root_deleted;
            }
            std::thread::yield_now();
        };
        Ok((removed, deleted_keys))
    }

    /// Removes a root and every file under it (metadata goes by cascade).
    pub fn remove_root(&self, key: i64) -> Result<bool> {
        self.remove_root_chunked(key, 2_000, |_, _| {}).map(|(removed, _)| removed)
    }

    /// Deletes arbitrary `file.key` rows in bounded transactions so bulk catalog removals
    /// never starve interactive writes.
    pub fn delete_files_chunked(&self, keys: &[i64], batch_size: usize) -> Result<usize> {
        if keys.is_empty() {
            return Ok(0);
        }
        let batch_size = batch_size.max(1);
        let mut deleted = 0usize;
        for batch in keys.chunks(batch_size) {
            deleted += self.write(|tx| {
                let mut n = 0usize;
                for chunk in batch.chunks(500) {
                    let placeholders = std::iter::repeat_n("?", chunk.len()).collect::<Vec<_>>().join(",");
                    let sql = format!("DELETE FROM file WHERE key IN ({placeholders})");
                    n += tx.execute(&sql, rusqlite::params_from_iter(chunk.iter()))?;
                }
                Ok(n)
            })?;
            if keys.len() > batch_size {
                std::thread::yield_now();
            }
        }
        Ok(deleted)
    }

    /// Permanently removes trashed `file.key` rows from the catalog (including any
    /// `root_selection` entries on partial roots) so emptied-bin items do not linger
    /// as ghost `Missing Files` entries pointing at their old location. If a partial
    /// root has no remaining `root_selection` entries and no remaining `file` rows,
    /// the empty partial root itself is pruned cleanly.
    pub fn purge_trashed_files(&self, keys: &[i64]) -> Result<usize> {
        if keys.is_empty() {
            return Ok(0);
        }
        let mut deleted = 0usize;
        for batch in keys.chunks(2_000) {
            deleted += self.write(|tx| {
                let mut touched_partial_roots: HashSet<i64> = HashSet::new();
                let mut rows_meta: Vec<(i64, String)> = Vec::new();
                for chunk in batch.chunks(500) {
                    let placeholders = std::iter::repeat_n("?", chunk.len()).collect::<Vec<_>>().join(",");
                    let sel_sql = format!("SELECT root_key, relative_path FROM file WHERE key IN ({placeholders})");
                    let mut st = tx.prepare(&sel_sql)?;
                    let mut rows = st.query(rusqlite::params_from_iter(chunk.iter()))?;
                    while let Some(r) = rows.next()? {
                        rows_meta.push((r.get::<_, i64>(0)?, r.get::<_, String>(1)?));
                    }
                }

                let mut n = 0usize;
                for chunk in batch.chunks(500) {
                    let placeholders = std::iter::repeat_n("?", chunk.len()).collect::<Vec<_>>().join(",");
                    let del_sql = format!("DELETE FROM file WHERE key IN ({placeholders})");
                    n += tx.execute(&del_sql, rusqlite::params_from_iter(chunk.iter()))?;
                }

                {
                    let mut del_sel = tx.prepare_cached(
                        "DELETE FROM root_selection WHERE root_key = ?1 AND relative_path = ?2",
                    )?;
                    for (rk, rel) in &rows_meta {
                        if del_sel.execute(params![rk, rel])? > 0 {
                            touched_partial_roots.insert(*rk);
                        }
                    }
                }

                // Prune partial roots that now have neither selected paths nor files.
                for rk in touched_partial_roots {
                    let sel_left: i64 = tx
                        .prepare_cached("SELECT COUNT(*) FROM root_selection WHERE root_key = ?1")?
                        .query_row([rk], |r| r.get(0))?;
                    let files_left: i64 = tx
                        .prepare_cached("SELECT COUNT(*) FROM file WHERE root_key = ?1")?
                        .query_row([rk], |r| r.get(0))?;
                    if sel_left == 0 && files_left == 0 {
                        tx.execute("DELETE FROM root WHERE key = ?1", [rk])?;
                    }
                }

                Ok(n)
            })?;
        }
        Ok(deleted)
    }

    /// The paths, relative to the root, that a partial root reads; `None` for a
    /// whole-folder root (PLAN.md, "Adding single files in place").
    pub fn root_selection(&self, root_key: i64) -> Result<Option<Vec<String>>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT relative_path FROM root_selection WHERE root_key = ?1 ORDER BY relative_path",
            )?;
            let rows: Vec<String> = st.query_map([root_key], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            Ok((!rows.is_empty()).then_some(rows))
        })
    }

    /// Every partial root's key and the number of paths it names.
    pub fn partial_roots(&self) -> Result<HashMap<i64, usize>> {
        self.read(|c| {
            let mut st =
                c.prepare_cached("SELECT root_key, COUNT(*) FROM root_selection GROUP BY root_key")?;
            let rows = st
                .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)? as usize)))?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    /// Adds `relative_paths` to a root's selection. Only meaningful for a root
    /// that is already partial or was created for this drop: adding a name to
    /// a whole-folder root would narrow it, so callers check first.
    pub fn add_root_selection(&self, root_key: i64, relative_paths: &[String]) -> Result<usize> {
        if relative_paths.is_empty() {
            return Ok(0);
        }
        self.write(|tx| {
            let mut st = tx.prepare_cached(
                "INSERT OR IGNORE INTO root_selection (root_key, relative_path) VALUES (?1, ?2)",
            )?;
            let mut n = 0usize;
            for rel in relative_paths {
                n += st.execute(params![root_key, rel])?;
            }
            Ok(n)
        })
    }

    /// Makes a partial root whole: its next scan reads the entire folder.
    pub fn clear_root_selection(&self, root_key: i64) -> Result<bool> {
        self.write(|tx| Ok(tx.execute("DELETE FROM root_selection WHERE root_key = ?1", [root_key])? > 0))
    }

    pub fn mark_scanned(&self, root_key: i64, at: f64) -> Result<()> {
        self.write(|tx| {
            tx.execute("UPDATE root SET last_scanned_at = ?2 WHERE key = ?1", params![root_key, at])?;
            Ok(())
        })
    }

    /// Records a newly probed volume ID for a root whose `volume_id` was previously empty.
    pub fn record_root_volume(&self, root_key: i64, volume: &mirume_fsio::Volume) -> Result<()> {
        self.write(|tx| {
            let t = now();
            tx.execute(
                "INSERT INTO volume (id, mount_point, name, is_local, supports_persistent_ids, first_seen_at, last_seen_at)
                 VALUES (?1, ?2, NULL, ?3, 0, ?4, ?4)
                 ON CONFLICT(id) DO UPDATE SET mount_point = excluded.mount_point, is_local = excluded.is_local,
                   last_seen_at = excluded.last_seen_at",
                params![volume.id, volume.mount_point.to_string_lossy(), volume.is_local, t],
            )?;
            tx.execute("UPDATE root SET volume_id = ?2 WHERE key = ?1", params![root_key, volume.id])?;
            tx.execute("UPDATE file SET volume_id = ?2 WHERE root_key = ?1", params![root_key, volume.id])?;
            Ok(())
        })
    }

    // ---- Scanning ----

    /// What the library already knows about a root, keyed by relative path:
    /// the base a scan compares its listing against.
    pub fn known_files(&self, root_key: i64) -> Result<HashMap<String, Known>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT f.relative_path, f.key, f.size, f.modification_date, f.missing_since IS NOT NULL,
                        m.source_size, m.source_modification_date
                 FROM file f LEFT JOIN file_metadata m ON m.file_key = f.key
                 WHERE f.root_key = ?1",
            )?;
            let mut out = HashMap::new();
            let mut rows = st.query([root_key])?;
            while let Some(r) = rows.next()? {
                let size: i64 = r.get(2)?;
                let modified: Option<f64> = r.get(3)?;
                let msize: Option<i64> = r.get(5)?;
                let mmod: Option<f64> = r.get(6)?;
                let metadata_current = msize == Some(size) && same_date(mmod, modified);
                out.insert(
                    r.get::<_, String>(0)?,
                    Known { key: r.get(1)?, size: size as u64, modified, missing: r.get(4)?, metadata_current },
                );
            }
            Ok(out)
        })
    }

    /// Writes one batch of a listing: new files are inserted, changed ones
    /// updated (size, date; a missing file is present again). Returns the
    /// keys of the inserted files, in the batch's order.
    pub fn apply_listing(
        &self,
        root_key: i64,
        volume_id: &str,
        inserts: &[ObservedFile],
        updates: &[(i64, ObservedFile)],
    ) -> Result<Vec<i64>> {
        if inserts.is_empty() && updates.is_empty() {
            return Ok(Vec::new());
        }
        self.write(|tx| {
            let t = now();
            let mut keys = Vec::with_capacity(inserts.len());
            {
                let mut ins = tx.prepare_cached(
                    "INSERT INTO file (id, root_key, relative_path, filename, filename_lower, file_extension, kind,
                        volume_id, size, modification_date, first_seen_at, last_seen_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
                )?;
                for f in inserts {
                    let name = f.name();
                    ins.execute(params![
                        new_id(),
                        root_key,
                        f.rel,
                        name,
                        name.to_lowercase(),
                        f.extension(),
                        kind_text(f.kind),
                        volume_id,
                        f.size as i64,
                        f.modified,
                        t
                    ])?;
                    keys.push(tx.last_insert_rowid());
                }
            }
            let mut upd = tx.prepare_cached(
                "UPDATE file SET size = ?2, modification_date = ?3, kind = ?4, last_seen_at = ?5, missing_since = NULL
                 WHERE key = ?1",
            )?;
            for (key, f) in updates {
                upd.execute(params![key, f.size as i64, f.modified, kind_text(f.kind), t])?;
            }
            Ok(keys)
        })
    }

    /// Marks files the listing no longer found. They stay in the library
    /// (ratings, albums) until the user removes them; an unmounted volume
    /// never gets here, because its root cannot be listed.
    pub fn mark_missing(&self, keys: &[i64]) -> Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let t = now();
            let mut st = tx.prepare_cached("UPDATE file SET missing_since = ?2 WHERE key = ?1 AND missing_since IS NULL")?;
            for k in keys {
                st.execute(params![k, t])?;
            }
            Ok(())
        })
    }

    /// Stores Pass B's results. `source` is the size and modification date
    /// the file had when read: the row's validity key.
    pub fn write_metadata(&self, rows: &[(i64, FileMetadata)]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let t = now();
            let mut st = tx.prepare_cached(
                "INSERT INTO file_metadata (file_key, capture_date, capture_date_source, utc_offset_seconds, camera_make,
                    camera_model, lens_model, pixel_width, pixel_height, orientation, iso, exposure_time_seconds,
                    f_number, focal_length_mm, duration_seconds, codec_four_cc, source_size, source_modification_date,
                    extracted_at, origin)
                 SELECT key, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, size, modification_date, ?17, 0
                 FROM file WHERE key = ?1
                 ON CONFLICT(file_key) DO UPDATE SET
                    capture_date = excluded.capture_date, capture_date_source = excluded.capture_date_source,
                    utc_offset_seconds = excluded.utc_offset_seconds, camera_make = excluded.camera_make,
                    camera_model = excluded.camera_model, lens_model = excluded.lens_model,
                    pixel_width = excluded.pixel_width, pixel_height = excluded.pixel_height,
                    orientation = excluded.orientation, iso = excluded.iso,
                    exposure_time_seconds = excluded.exposure_time_seconds, f_number = excluded.f_number,
                    focal_length_mm = excluded.focal_length_mm, duration_seconds = excluded.duration_seconds,
                    codec_four_cc = excluded.codec_four_cc, source_size = excluded.source_size,
                    source_modification_date = excluded.source_modification_date, extracted_at = excluded.extracted_at",
            )?;
            for (key, m) in rows {
                st.execute(params![
                    key,
                    m.capture_date,
                    m.capture_date_source,
                    m.utc_offset_seconds,
                    m.camera_make,
                    m.camera_model,
                    m.lens_model,
                    m.pixel_width,
                    m.pixel_height,
                    m.orientation,
                    m.iso,
                    m.exposure_time_seconds,
                    m.f_number,
                    m.focal_length_mm,
                    m.duration_seconds,
                    m.codec_four_cc,
                    t
                ])?;
            }
            Ok(())
        })
    }

    pub fn set_content_hash(&self, file_key: i64, algo_version: i32, digest: &[u8]) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "UPDATE file SET content_hash = ?2, hash_algo_version = ?3 WHERE key = ?1",
                params![file_key, digest, algo_version],
            )?;
            Ok(())
        })
    }

    // ---- Export folders ----

    /// Registers an export subfolder under `root_key` so scans skip it and
    /// exports never re-enter the library as source media.
    pub fn register_export_folder(&self, root_key: i64, relative_path: &str) -> Result<ExportFolderRecord> {
        let rel = relative_path.replace('\\', "/").trim_matches('/').to_owned();
        if rel.is_empty() {
            return Err(DbError::Refused("export folder relative path cannot be empty".into()));
        }
        let created_at = now();
        self.write(|tx| {
            tx.execute(
                "INSERT INTO export_folder (root_key, relative_path, created_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(root_key, relative_path) DO NOTHING",
                params![root_key, rel, created_at],
            )?;
            let stored_at: f64 = tx.query_row(
                "SELECT created_at FROM export_folder WHERE root_key = ?1 AND relative_path = ?2",
                params![root_key, rel],
                |r| r.get(0),
            )?;
            Ok(ExportFolderRecord { root_key, relative_path: rel, created_at: stored_at })
        })
    }

    pub fn unregister_export_folder(&self, root_key: i64, relative_path: &str) -> Result<bool> {
        let rel = relative_path.replace('\\', "/").trim_matches('/').to_owned();
        self.write(|tx| {
            Ok(tx.execute(
                "DELETE FROM export_folder WHERE root_key = ?1 AND relative_path = ?2",
                params![root_key, rel],
            )? > 0)
        })
    }

    pub fn export_folders(&self) -> Result<Vec<ExportFolderRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT root_key, relative_path, created_at FROM export_folder ORDER BY root_key, relative_path",
            )?;
            let rows = st
                .query_map([], |r| {
                    Ok(ExportFolderRecord {
                        root_key: r.get(0)?,
                        relative_path: r.get(1)?,
                        created_at: r.get(2)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn export_folder_paths(&self) -> Result<Vec<String>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT r.path, e.relative_path FROM export_folder e JOIN root r ON r.key = e.root_key
                 ORDER BY r.path, e.relative_path",
            )?;
            let rows = st
                .query_map([], |r| {
                    let base: String = r.get(0)?;
                    let rel: String = r.get(1)?;
                    Ok(format!("{}/{}", base.trim_end_matches('/'), rel.trim_start_matches('/')))
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }
}

fn root_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Root> {
    Ok(Root { key: r.get(0)?, id: r.get(1)?, volume_id: r.get(2)?, path: r.get(3)?, last_scanned_at: r.get(4)? })
}

/// Inserts a root (and its volume) unless one with `path` exists; returns it
/// and whether it was created.
fn insert_root(tx: &Connection, path: &str, volume: &mirume_fsio::Volume) -> Result<(Root, bool)> {
    if let Some(r) = root_by_path(tx, path)? {
        return Ok((r, false));
    }
    let t = now();
    tx.execute(
        "INSERT INTO volume (id, mount_point, name, is_local, supports_persistent_ids, first_seen_at, last_seen_at)
         VALUES (?1, ?2, NULL, ?3, 0, ?4, ?4)
         ON CONFLICT(id) DO UPDATE SET mount_point = excluded.mount_point, is_local = excluded.is_local,
           last_seen_at = excluded.last_seen_at",
        params![volume.id, volume.mount_point.to_string_lossy(), volume.is_local, t],
    )?;
    tx.execute(
        "INSERT INTO root (id, volume_id, path, added_at) VALUES (?1, ?2, ?3, ?4)",
        params![new_id(), volume.id, path, t],
    )?;
    let root = root_by_path(tx, path)?.ok_or(DbError::Sqlite(rusqlite::Error::QueryReturnedNoRows))?;
    Ok((root, true))
}

fn root_by_path(c: &Connection, path: &str) -> rusqlite::Result<Option<Root>> {
    c.prepare_cached("SELECT key, id, volume_id, path, last_scanned_at FROM root WHERE path = ?1")?
        .query_row([path], root_from_row)
        .optional()
}
