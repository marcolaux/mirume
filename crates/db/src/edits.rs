//! Edit recipes, virtual copies, edit snapshots, styles/presets, XMP sidecar
//! sync/dismissal, and video log detection / per-camera log overrides.

use rusqlite::{OptionalExtension, params};

use crate::{
    CameraLogOverrideRecord, CopyEditBatchEntry, EditSnapshotRecord, EditStyleKind, EditStyleRecord, FileEditRecord,
    Library, LogDetectionRecord, MasterEditBatchEntry, Result, VirtualCopyRecord, XmpIngestEntry, new_id, now,
};

impl Library {
    // ---- File edits & virtual copies ----

    pub fn file_edit(&self, file_key: i64) -> Result<Option<FileEditRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached("SELECT file_key, recipe, recipe_hash, updated_at FROM file_edit WHERE file_key = ?1")?;
            Ok(st
                .query_row([file_key], |r| {
                    Ok(FileEditRecord {
                        file_key: r.get(0)?,
                        recipe: r.get(1)?,
                        recipe_hash: r.get(2)?,
                        updated_at: r.get(3)?,
                    })
                })
                .optional()?)
        })
    }

    pub fn set_file_edit(&self, file_key: i64, recipe: &[u8], recipe_hash: &str) -> Result<()> {
        self.write(|tx| {
            let t = now();
            tx.execute(
                "INSERT INTO file_edit (file_key, recipe, recipe_hash, updated_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(file_key) DO UPDATE SET recipe = excluded.recipe, recipe_hash = excluded.recipe_hash,
                   updated_at = excluded.updated_at",
                params![file_key, recipe, recipe_hash, t],
            )?;
            Ok(())
        })
    }

    pub fn delete_file_edit(&self, file_key: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM file_edit WHERE file_key = ?1", [file_key])?;
            Ok(())
        })
    }

    pub fn virtual_copies(&self, file_key: i64) -> Result<Vec<VirtualCopyRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT id, file_key, number, created_at, stars, is_rejected, label, note,
                        log_override, log_profile, edit_recipe, edit_recipe_hash, edit_updated_at, binned_at
                 FROM virtual_copy WHERE file_key = ?1 ORDER BY number",
            )?;
            let rows = st.query_map([file_key], virtual_copy_from_row)?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn all_virtual_copies(&self) -> Result<Vec<VirtualCopyRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT id, file_key, number, created_at, stars, is_rejected, label, note,
                        log_override, log_profile, edit_recipe, edit_recipe_hash, edit_updated_at, binned_at
                 FROM virtual_copy ORDER BY file_key, number",
            )?;
            let rows = st.query_map([], virtual_copy_from_row)?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn create_virtual_copy(
        &self,
        file_key: i64,
        recipe: Option<&[u8]>,
        recipe_hash: Option<&str>,
    ) -> Result<VirtualCopyRecord> {
        let id = new_id();
        let created_at = now();
        let edit_updated_at = recipe.map(|_| created_at);
        self.write(|tx| {
            let number: i64 = tx.query_row(
                "SELECT COALESCE(MAX(number), 0) + 1 FROM virtual_copy WHERE file_key = ?1",
                [file_key],
                |r| r.get(0),
            )?;
            tx.execute(
                "INSERT INTO virtual_copy (id, file_key, number, created_at, edit_recipe, edit_recipe_hash, edit_updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![id, file_key, number, created_at, recipe, recipe_hash, edit_updated_at],
            )?;
            Ok(VirtualCopyRecord {
                id,
                file_key,
                number,
                created_at,
                stars: None,
                is_rejected: false,
                label: None,
                note: None,
                log_override: false,
                log_profile: None,
                edit_recipe: recipe.map(<[u8]>::to_vec),
                edit_recipe_hash: recipe_hash.map(str::to_owned),
                edit_updated_at,
                binned_at: None,
            })
        })
    }

    pub fn delete_virtual_copy(&self, id: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM virtual_copy WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    pub fn delete_virtual_copies_batch(&self, ids: &[String]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let mut st = tx.prepare_cached("DELETE FROM virtual_copy WHERE id = ?1")?;
            for id in ids {
                st.execute([id])?;
            }
            Ok(())
        })
    }

    /// Persists master and/or virtual-copy edit recipes in a single transaction.
    pub fn set_file_edits_batch(
        &self,
        master_edits: &[MasterEditBatchEntry<'_>],
        copy_edits: &[CopyEditBatchEntry<'_>],
    ) -> Result<()> {
        if master_edits.is_empty() && copy_edits.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let t = now();
            let mut ins_master = tx.prepare_cached(
                "INSERT INTO file_edit (file_key, recipe, recipe_hash, updated_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(file_key) DO UPDATE SET recipe = excluded.recipe, recipe_hash = excluded.recipe_hash,
                   updated_at = excluded.updated_at",
            )?;
            let mut del_master = tx.prepare_cached("DELETE FROM file_edit WHERE file_key = ?1")?;
            for &(file_key, edit_opt) in master_edits {
                match edit_opt {
                    Some((bytes, hash)) => {
                        ins_master.execute(params![file_key, bytes, hash, t])?;
                    }
                    None => {
                        del_master.execute([file_key])?;
                    }
                }
            }
            let mut upd_vc = tx.prepare_cached(
                "UPDATE virtual_copy
                 SET edit_recipe = ?2, edit_recipe_hash = ?3, edit_updated_at = ?4
                 WHERE id = ?1",
            )?;
            for &(copy_id, edit_opt) in copy_edits {
                match edit_opt {
                    Some((bytes, hash)) => {
                        upd_vc.execute(params![copy_id, Some(bytes), Some(hash), Some(t)])?;
                    }
                    None => {
                        upd_vc.execute(params![copy_id, Option::<&[u8]>::None, Option::<&str>::None, Option::<f64>::None])?;
                    }
                }
            }
            Ok(())
        })
    }

    pub fn set_virtual_copy_edit(&self, id: &str, recipe: Option<&[u8]>, recipe_hash: Option<&str>) -> Result<()> {
        self.write(|tx| {
            let edit_updated_at = recipe.map(|_| now());
            tx.execute(
                "UPDATE virtual_copy
                 SET edit_recipe = ?2, edit_recipe_hash = ?3, edit_updated_at = ?4
                 WHERE id = ?1",
                params![id, recipe, recipe_hash, edit_updated_at],
            )?;
            Ok(())
        })
    }

    pub fn set_virtual_copy_rating(&self, id: &str, rating: Option<u8>) -> Result<()> {
        let stars = rating.filter(|&v| v > 0).map(|v| i64::from(v.min(5)));
        self.write(|tx| {
            tx.execute(
                "UPDATE virtual_copy SET stars = ?2, rating_updated_at = ?3 WHERE id = ?1",
                params![id, stars, now()],
            )?;
            Ok(())
        })
    }

    pub fn set_virtual_copy_rejected(&self, id: &str, rejected: bool) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "UPDATE virtual_copy SET is_rejected = ?2, rating_updated_at = ?3 WHERE id = ?1",
                params![id, rejected, now()],
            )?;
            Ok(())
        })
    }

    pub fn set_virtual_copy_label(&self, id: &str, label: Option<&str>) -> Result<()> {
        let cleaned = label.map(str::trim).filter(|s| !s.is_empty());
        self.write(|tx| {
            tx.execute(
                "UPDATE virtual_copy SET label = ?2, rating_updated_at = ?3 WHERE id = ?1",
                params![id, cleaned, now()],
            )?;
            Ok(())
        })
    }

    pub fn set_virtual_copy_binned(&self, id: &str, binned: bool) -> Result<()> {
        let binned_at = binned.then(now);
        self.write(|tx| {
            tx.execute("UPDATE virtual_copy SET binned_at = ?2 WHERE id = ?1", params![id, binned_at])?;
            Ok(())
        })
    }

    pub fn set_virtual_copy_note(&self, id: &str, body: Option<&str>) -> Result<()> {
        let trimmed = body.map(str::trim).filter(|s| !s.is_empty());
        let note_updated_at = trimmed.map(|_| now());
        self.write(|tx| {
            tx.execute(
                "UPDATE virtual_copy SET note = ?2, note_updated_at = ?3 WHERE id = ?1",
                params![id, trimmed, note_updated_at],
            )?;
            Ok(())
        })
    }

    // ---- Edit snapshots & styles ----

    pub fn edit_snapshots(&self, file_key: i64) -> Result<Vec<EditSnapshotRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT id, file_key, copy_id, name, recipe, created_at
                 FROM edit_snapshot WHERE file_key = ?1 ORDER BY created_at",
            )?;
            let rows = st
                .query_map([file_key], |r| {
                    Ok(EditSnapshotRecord {
                        id: r.get(0)?,
                        file_key: r.get(1)?,
                        copy_id: r.get(2)?,
                        name: r.get(3)?,
                        recipe: r.get(4)?,
                        created_at: r.get(5)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn create_edit_snapshot(
        &self,
        file_key: i64,
        copy_id: Option<&str>,
        name: &str,
        recipe: Option<&[u8]>,
    ) -> Result<EditSnapshotRecord> {
        let id = new_id();
        let created_at = now();
        self.write(|tx| {
            tx.execute(
                "INSERT INTO edit_snapshot (id, file_key, copy_id, name, recipe, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, file_key, copy_id, name, recipe, created_at],
            )?;
            Ok(EditSnapshotRecord {
                id,
                file_key,
                copy_id: copy_id.map(str::to_owned),
                name: name.to_owned(),
                recipe: recipe.map(<[u8]>::to_vec),
                created_at,
            })
        })
    }

    pub fn delete_edit_snapshot(&self, id: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM edit_snapshot WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    pub fn edit_styles(&self) -> Result<Vec<EditStyleRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT id, name, kind, recipe, sort_index, created_at FROM edit_style ORDER BY sort_index, created_at",
            )?;
            let rows = st
                .query_map([], |r| {
                    Ok(EditStyleRecord {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        kind: r.get(2)?,
                        recipe: r.get(3)?,
                        sort_index: r.get(4)?,
                        created_at: r.get(5)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn create_edit_style(&self, name: &str, kind: &str, recipe: &[u8]) -> Result<EditStyleRecord> {
        self.create_edit_style_typed(name, EditStyleKind::normalize(kind), recipe)
    }

    pub fn create_edit_style_typed(&self, name: &str, kind: EditStyleKind, recipe: &[u8]) -> Result<EditStyleRecord> {
        let id = new_id();
        let created_at = now();
        let kind_str = kind.as_str();
        self.write(|tx| {
            let sort_index: i64 =
                tx.query_row("SELECT COALESCE(MAX(sort_index) + 1, 0) FROM edit_style", [], |r| r.get(0))?;
            tx.execute(
                "INSERT INTO edit_style (id, name, kind, recipe, sort_index, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, name, kind_str, recipe, sort_index, created_at],
            )?;
            Ok(EditStyleRecord {
                id,
                name: name.to_owned(),
                kind: kind_str.to_owned(),
                recipe: recipe.to_vec(),
                sort_index,
                created_at,
            })
        })
    }

    pub fn delete_edit_style(&self, id: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM edit_style WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    // ---- XMP sidecar ingest & non-mutating foreign XMP acknowledgement ----

    /// Populates initial rating, rejection, color label, and `dc:subject` tags (`source = 0`)
    /// extracted read-only from sibling `.xmp` sidecars during scan without overwriting any
    /// existing user ratings or tags in SQLite.
    pub fn import_xmp_sidecar_metadata(&self, entries: &[XmpIngestEntry]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let t = now();
            let mut upd_meta = tx.prepare_cached(
                "UPDATE file_metadata SET external_rating = ?2, external_label = ?3 WHERE file_key = ?1",
            )?;
            let mut has_rating = tx.prepare_cached("SELECT 1 FROM rating WHERE file_key = ?1")?;
            let mut ins_rating = tx.prepare_cached(
                "INSERT OR IGNORE INTO rating (file_key, stars, is_rejected, label, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            let mut has_tags = tx.prepare_cached("SELECT 1 FROM file_tag WHERE file_key = ?1 LIMIT 1")?;
            let mut ins_tag = tx.prepare_cached(
                "INSERT OR IGNORE INTO tag (id, name, name_key, created_at) VALUES (?1, ?2, ?3, ?4)",
            )?;
            let mut sel_tag = tx.prepare_cached("SELECT key FROM tag WHERE name_key = ?1")?;
            let mut ins_file_tag = tx.prepare_cached(
                "INSERT OR IGNORE INTO file_tag (file_key, tag_key, source, updated_at) VALUES (?1, ?2, 0, ?3)",
            )?;

            for entry in entries {
                let ext_rating: Option<i64> = if entry.is_rejected {
                    Some(-1)
                } else {
                    entry.stars.map(i64::from)
                };
                // Store scanned sidecar rating/label in `file_metadata.external_*` only —
                // never insert into `rating`, which would fire `team_rating_insert` and
                // falsely broadcast scanned sidecars as new user edits.
                upd_meta.execute(params![entry.file_key, ext_rating, entry.label])?;
                let _ = (&mut has_rating, &mut ins_rating);

                if !entry.keywords.is_empty()
                    && has_tags.query_row([entry.file_key], |_| Ok(true)).optional()?.is_none()
                {
                    for kw in &entry.keywords {
                        let trimmed = kw.trim();
                        let name_key = trimmed.to_lowercase();
                        if name_key.is_empty() {
                            continue;
                        }
                        ins_tag.execute(params![new_id(), trimmed, name_key, t])?;
                        let tag_key: i64 = sel_tag.query_row([&name_key], |r| r.get(0))?;
                        ins_file_tag.execute(params![entry.file_key, tag_key, t])?;
                    }
                }
            }
            Ok(())
        })
    }

    pub fn dismissed_foreign_xmp_hash(&self, file_key: i64) -> Result<Option<String>> {
        self.read(|c| {
            Ok(c.prepare_cached("SELECT crs_hash FROM dismissed_foreign_xmp WHERE file_key = ?1")?
                .query_row([file_key], |r| r.get(0))
                .optional()?)
        })
    }

    pub fn set_dismissed_foreign_xmp_hash(&self, file_key: i64, crs_hash: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO dismissed_foreign_xmp (file_key, crs_hash, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(file_key) DO UPDATE SET crs_hash = excluded.crs_hash, updated_at = excluded.updated_at",
                params![file_key, crs_hash, now()],
            )?;
            Ok(())
        })
    }

    pub fn clear_dismissed_foreign_xmp_hash(&self, file_key: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM dismissed_foreign_xmp WHERE file_key = ?1", [file_key])?;
            Ok(())
        })
    }

    // ---- Log detection & per-camera log overrides ----

    /// Stores a clip's log detection (user choice or automatic). Always overwrites.
    pub fn set_log_detection(
        &self,
        file_key: i64,
        profile: Option<&str>,
        confidence: i64,
        origin: &str,
    ) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO log_detection (file_key, profile, confidence, origin, detected_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(file_key) DO UPDATE SET
                     profile = excluded.profile,
                     confidence = excluded.confidence,
                     origin = excluded.origin,
                     detected_at = excluded.detected_at",
                params![file_key, profile, confidence, origin, now()],
            )?;
            Ok(())
        })
    }

    /// Stores an automatic log detection result without overwriting any user
    /// choice (`origin IN ('userPerClip', 'userPerCameraModel')`).
    pub fn record_auto_log_detection(
        &self,
        file_key: i64,
        profile: Option<&str>,
        confidence: i64,
        origin: &str,
    ) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO log_detection (file_key, profile, confidence, origin, detected_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(file_key) DO UPDATE SET
                     profile = excluded.profile,
                     confidence = excluded.confidence,
                     origin = excluded.origin,
                     detected_at = excluded.detected_at
                 WHERE log_detection.origin NOT IN ('userPerClip', 'userPerCameraModel')",
                params![file_key, profile, confidence, origin, now()],
            )?;
            Ok(())
        })
    }

    pub fn log_detection(&self, file_key: i64) -> Result<Option<LogDetectionRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT file_key, profile, confidence, origin, detected_at FROM log_detection WHERE file_key = ?1",
            )?;
            Ok(st
                .query_row([file_key], |r| {
                    Ok(LogDetectionRecord {
                        file_key: r.get(0)?,
                        profile: r.get(1)?,
                        confidence: r.get(2)?,
                        origin: r.get(3)?,
                        detected_at: r.get(4)?,
                    })
                })
                .optional()?)
        })
    }

    pub fn clear_log_detection(&self, file_key: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM log_detection WHERE file_key = ?1", [file_key])?;
            Ok(())
        })
    }

    /// Sets a per-camera-model log override (`profile = None` explicitly records
    /// "this camera body is not log", distinct from removing the override).
    pub fn set_camera_log_override(
        &self,
        camera_model: &str,
        camera_make: Option<&str>,
        profile: Option<&str>,
    ) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO camera_log_override (camera_model, camera_make, profile, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(camera_model) DO UPDATE SET
                     camera_make = COALESCE(excluded.camera_make, camera_log_override.camera_make),
                     profile = excluded.profile,
                     updated_at = excluded.updated_at",
                params![camera_model, camera_make, profile, now()],
            )?;
            Ok(())
        })
    }

    pub fn camera_log_overrides(&self) -> Result<Vec<CameraLogOverrideRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT camera_model, camera_make, profile, updated_at
                 FROM camera_log_override ORDER BY camera_model COLLATE NOCASE",
            )?;
            let rows = st
                .query_map([], |r| {
                    Ok(CameraLogOverrideRecord {
                        camera_model: r.get(0)?,
                        camera_make: r.get(1)?,
                        profile: r.get(2)?,
                        updated_at: r.get(3)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn clear_camera_log_override(&self, camera_model: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM camera_log_override WHERE camera_model = ?1", [camera_model])?;
            Ok(())
        })
    }
}

fn virtual_copy_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<VirtualCopyRecord> {
    let stars: Option<i64> = r.get(4)?;
    Ok(VirtualCopyRecord {
        id: r.get(0)?,
        file_key: r.get(1)?,
        number: r.get(2)?,
        created_at: r.get(3)?,
        stars: stars.and_then(|v| (0..=5).contains(&v).then_some(v as u8)),
        is_rejected: r.get(5)?,
        label: r.get(6)?,
        note: r.get(7)?,
        log_override: r.get(8)?,
        log_profile: r.get(9)?,
        edit_recipe: r.get(10)?,
        edit_recipe_hash: r.get(11)?,
        edit_updated_at: r.get(12)?,
        binned_at: r.get(13)?,
    })
}
