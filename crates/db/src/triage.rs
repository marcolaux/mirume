//! Ratings, rejection flags, color labels, bin state, notes, user tags,
//! albums, album groups, and smart albums.

use std::collections::HashMap;

use rusqlite::{OptionalExtension, params};

use crate::{
    AlbumGroupRecord, AlbumRecord, CopyTriageBatchEntry, Library, MasterTriageBatchEntry, RatingRecord, Result,
    SmartAlbumRecord, new_id, now,
};

impl Library {
    // ---- Ratings, flags, color labels, bin ----

    /// Stores an item's star rating (`None` clears to unrated, `Some(1..=5)`
    /// sets stars) in the `rating` table (matching Swift's `rating` table and
    /// firing team triggers when in a team).
    pub fn set_rating(&self, file_key: i64, rating: Option<u8>) -> Result<()> {
        let r = rating.map(|v| i64::from(v.min(5)));
        self.write(|tx| {
            let t = now();
            tx.execute(
                "INSERT INTO rating (file_key, stars, is_rejected, label, updated_at)
                 VALUES (?1, ?2, 0, NULL, ?3)
                 ON CONFLICT(file_key) DO UPDATE SET stars = excluded.stars, updated_at = excluded.updated_at",
                params![file_key, r, t],
            )?;
            Ok(())
        })
    }

    pub fn set_rejected(&self, file_key: i64, rejected: bool) -> Result<()> {
        self.write(|tx| {
            let t = now();
            tx.execute(
                "INSERT INTO rating (file_key, stars, is_rejected, label, updated_at)
                 VALUES (?1, NULL, ?2, NULL, ?3)
                 ON CONFLICT(file_key) DO UPDATE SET is_rejected = excluded.is_rejected, updated_at = excluded.updated_at",
                params![file_key, rejected, t],
            )?;
            Ok(())
        })
    }

    pub fn set_label(&self, file_key: i64, label: Option<&str>) -> Result<()> {
        self.write(|tx| {
            let t = now();
            tx.execute(
                "INSERT INTO rating (file_key, stars, is_rejected, label, updated_at)
                 VALUES (?1, NULL, 0, ?2, ?3)
                 ON CONFLICT(file_key) DO UPDATE SET label = excluded.label, updated_at = excluded.updated_at",
                params![file_key, label, t],
            )?;
            Ok(())
        })
    }

    pub fn rating(&self, file_key: i64) -> Result<Option<RatingRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT file_key, stars, is_rejected, label, updated_at FROM rating WHERE file_key = ?1",
            )?;
            Ok(st
                .query_row([file_key], |r| {
                    let stars: Option<i64> = r.get(1)?;
                    Ok(RatingRecord {
                        file_key: r.get(0)?,
                        stars: stars.and_then(|v| (0..=5).contains(&v).then_some(v as u8)),
                        is_rejected: r.get::<_, bool>(2)?,
                        label: r.get(3)?,
                        updated_at: r.get(4)?,
                    })
                })
                .optional()?)
        })
    }

    /// Persists rating, rejected flag, color label, and bin state for masters and virtual copies
    /// in a single transaction instead of 4 separate transactions per item.
    pub fn set_triage_batch(
        &self,
        masters: &[MasterTriageBatchEntry<'_>],
        copies: &[CopyTriageBatchEntry<'_>],
    ) -> Result<()> {
        if masters.is_empty() && copies.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let t = now();
            if !masters.is_empty() {
                let mut ups_rating = tx.prepare_cached(
                    "INSERT INTO rating (file_key, stars, is_rejected, label, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(file_key) DO UPDATE SET
                        stars = excluded.stars,
                        is_rejected = excluded.is_rejected,
                        label = excluded.label,
                        updated_at = excluded.updated_at",
                )?;
                let mut ins_bin = tx.prepare_cached(
                    "INSERT INTO file_bin (file_key, binned_at) VALUES (?1, ?2)
                     ON CONFLICT(file_key) DO UPDATE SET binned_at = excluded.binned_at",
                )?;
                let mut del_bin = tx.prepare_cached("DELETE FROM file_bin WHERE file_key = ?1")?;
                for &(file_key, rating, is_rejected, label, is_binned) in masters {
                    let stars = rating.filter(|&v| v > 0).map(|v| i64::from(v.min(5)));
                    let clean_label = label.map(str::trim).filter(|s| !s.is_empty());
                    ups_rating.execute(params![file_key, stars, is_rejected, clean_label, t])?;
                    if is_binned {
                        ins_bin.execute(params![file_key, t])?;
                    } else {
                        del_bin.execute([file_key])?;
                    }
                }
            }
            if !copies.is_empty() {
                let mut upd_vc = tx.prepare_cached(
                    "UPDATE virtual_copy
                     SET stars = ?2, is_rejected = ?3, label = ?4, rating_updated_at = ?5, binned_at = ?6
                     WHERE id = ?1",
                )?;
                for &(cid, rating, is_rejected, label, is_binned) in copies {
                    let stars = rating.filter(|&v| v > 0).map(|v| i64::from(v.min(5)));
                    let clean_label = label.map(str::trim).filter(|s| !s.is_empty());
                    let binned_at = is_binned.then_some(t);
                    upd_vc.execute(params![cid, stars, is_rejected, clean_label, t, binned_at])?;
                }
            }
            Ok(())
        })
    }

    pub fn is_binned(&self, file_key: i64) -> Result<bool> {
        self.read(|c| {
            let mut st = c.prepare_cached("SELECT 1 FROM file_bin WHERE file_key = ?1")?;
            Ok(st.query_row([file_key], |_| Ok(true)).optional()?.unwrap_or(false))
        })
    }

    pub fn set_binned(&self, file_key: i64, binned: bool) -> Result<()> {
        self.set_binned_batch(&[file_key], binned)
    }

    pub fn set_binned_batch(&self, file_keys: &[i64], binned: bool) -> Result<()> {
        if file_keys.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            if binned {
                let t = now();
                let mut st = tx.prepare_cached(
                    "INSERT INTO file_bin (file_key, binned_at) VALUES (?1, ?2)
                     ON CONFLICT(file_key) DO UPDATE SET binned_at = excluded.binned_at",
                )?;
                for &fk in file_keys {
                    st.execute(params![fk, t])?;
                }
            } else {
                let mut st = tx.prepare_cached("DELETE FROM file_bin WHERE file_key = ?1")?;
                for &fk in file_keys {
                    st.execute([fk])?;
                }
            }
            Ok(())
        })
    }

    // ---- Notes & user tags ----

    pub fn note(&self, file_key: i64) -> Result<Option<String>> {
        self.read(|c| {
            let mut st = c.prepare_cached("SELECT body FROM file_note WHERE file_key = ?1")?;
            Ok(st.query_row([file_key], |r| r.get(0)).optional()?)
        })
    }

    pub fn set_note(&self, file_key: i64, body: Option<&str>) -> Result<()> {
        let trimmed = body.map(str::trim).filter(|s| !s.is_empty());
        self.write(|tx| {
            match trimmed {
                Some(text) => {
                    tx.execute(
                        "INSERT INTO file_note (file_key, body, updated_at) VALUES (?1, ?2, ?3)
                         ON CONFLICT(file_key) DO UPDATE SET body = excluded.body, updated_at = excluded.updated_at",
                        params![file_key, text, now()],
                    )?;
                }
                None => {
                    tx.execute("DELETE FROM file_note WHERE file_key = ?1", [file_key])?;
                }
            }
            Ok(())
        })
    }

    pub fn user_tags(&self, file_key: i64) -> Result<Vec<String>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT t.name FROM file_tag ft JOIN tag t ON t.key = ft.tag_key
                 WHERE ft.file_key = ?1 AND ft.source IN (0, 1) ORDER BY t.name COLLATE NOCASE",
            )?;
            let rows = st.query_map([file_key], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn all_user_tags(&self) -> Result<Vec<(String, i64)>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT t.name, COUNT(ft.file_key)
                 FROM tag t
                 JOIN file_tag ft ON ft.tag_key = t.key AND ft.source IN (0, 1)
                 JOIN file f ON f.key = ft.file_key
                 LEFT JOIN file_bin b ON b.file_key = f.key
                 WHERE f.missing_since IS NULL
                   AND b.file_key IS NULL
                 GROUP BY t.key, t.name
                 HAVING COUNT(ft.file_key) > 0
                 ORDER BY t.name COLLATE NOCASE",
            )?;
            let rows = st
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn file_keys_with_tag(&self, tag_name: &str) -> Result<Vec<i64>> {
        let key = tag_name.trim().to_lowercase();
        if key.is_empty() {
            return Ok(Vec::new());
        }
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT ft.file_key
                 FROM file_tag ft
                 JOIN tag t ON t.key = ft.tag_key
                 WHERE t.name_key = ?1 AND ft.source IN (0, 1)
                 ORDER BY ft.file_key",
            )?;
            let rows = st.query_map([&key], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn all_file_tags(&self) -> Result<HashMap<i64, Vec<String>>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT ft.file_key, t.name
                 FROM file_tag ft
                 JOIN tag t ON t.key = ft.tag_key
                 WHERE ft.source IN (0, 1)
                 ORDER BY ft.file_key, t.name COLLATE NOCASE",
            )?;
            let mut out: HashMap<i64, Vec<String>> = HashMap::new();
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let file_key: i64 = r.get(0)?;
                let name: String = r.get(1)?;
                out.entry(file_key).or_default().push(name);
            }
            Ok(out)
        })
    }

    pub fn set_user_tag(&self, file_key: i64, name: &str, present: bool) -> Result<()> {
        self.set_user_tag_batch(&[file_key], name, present)
    }

    pub fn set_user_tag_batch(&self, file_keys: &[i64], name: &str, present: bool) -> Result<()> {
        if file_keys.is_empty() {
            return Ok(());
        }
        let trimmed = name.trim();
        let key = trimmed.to_lowercase();
        if key.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let t = now();
            if present {
                tx.execute(
                    "INSERT OR IGNORE INTO tag (id, name, name_key, created_at) VALUES (?1, ?2, ?3, ?4)",
                    params![new_id(), trimmed, key, t],
                )?;
                let tag_key: i64 = tx.query_row("SELECT key FROM tag WHERE name_key = ?1", [&key], |r| r.get(0))?;
                let mut st = tx.prepare_cached(
                    "INSERT INTO file_tag (file_key, tag_key, source, updated_at) VALUES (?1, ?2, 1, ?3)
                     ON CONFLICT(file_key, tag_key) DO UPDATE SET source = 1, updated_at = excluded.updated_at",
                )?;
                for &file_key in file_keys {
                    st.execute(params![file_key, tag_key, t])?;
                }
            } else {
                let tag_key_opt: Option<i64> = tx
                    .prepare_cached("SELECT key FROM tag WHERE name_key = ?1")?
                    .query_row([&key], |r| r.get(0))
                    .optional()?;
                if let Some(tag_key) = tag_key_opt {
                    let mut del = tx.prepare_cached(
                        "DELETE FROM file_tag WHERE file_key = ?1 AND tag_key = ?2",
                    )?;
                    for &file_key in file_keys {
                        del.execute(params![file_key, tag_key])?;
                    }
                    let remaining: i64 = tx.query_row(
                        "SELECT EXISTS (SELECT 1 FROM file_tag WHERE tag_key = ?1)",
                        [tag_key],
                        |r| r.get(0),
                    )?;
                    if remaining == 0 {
                        tx.execute("DELETE FROM tag WHERE key = ?1", [tag_key])?;
                    }
                }
            }
            Ok(())
        })
    }

    // ---- Albums, groups & smart albums ----

    pub fn album_groups(&self) -> Result<Vec<AlbumGroupRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT key, id, name, parent_key, created_at FROM album_group ORDER BY name COLLATE NOCASE, key",
            )?;
            let rows = st
                .query_map([], |r| {
                    Ok(AlbumGroupRecord {
                        key: r.get(0)?,
                        id: r.get(1)?,
                        name: r.get(2)?,
                        parent_key: r.get(3)?,
                        created_at: r.get(4)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn albums(&self) -> Result<Vec<AlbumRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT a.key, a.id, a.name, a.parent_key, a.created_at,
                        COUNT(CASE WHEN f.key IS NOT NULL AND b.file_key IS NULL THEN 1 END)
                 FROM album a
                 LEFT JOIN album_member m ON m.album_key = a.key
                 LEFT JOIN file f ON f.key = m.file_key AND f.missing_since IS NULL
                 LEFT JOIN file_bin b ON b.file_key = f.key
                 GROUP BY a.key, a.id, a.name, a.parent_key, a.created_at
                 ORDER BY a.name COLLATE NOCASE, a.key",
            )?;
            let rows = st
                .query_map([], |r| {
                    Ok(AlbumRecord {
                        key: r.get(0)?,
                        id: r.get(1)?,
                        name: r.get(2)?,
                        parent_key: r.get(3)?,
                        created_at: r.get(4)?,
                        member_count: r.get(5)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn album_members(&self, album_key: i64) -> Result<Vec<i64>> {
        self.read(|c| {
            let mut st = c.prepare_cached("SELECT file_key FROM album_member WHERE album_key = ?1 ORDER BY file_key")?;
            let rows = st.query_map([album_key], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn create_album(&self, name: &str, parent_key: Option<i64>) -> Result<AlbumRecord> {
        let id = new_id();
        let created_at = now();
        self.write(|tx| {
            tx.execute(
                "INSERT INTO album (id, name, created_at, parent_key) VALUES (?1, ?2, ?3, ?4)",
                params![id, name, created_at, parent_key],
            )?;
            let key = tx.last_insert_rowid();
            Ok(AlbumRecord { key, id, name: name.to_owned(), parent_key, created_at, member_count: 0 })
        })
    }

    pub fn add_to_album(&self, album_key: i64, file_key: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT OR IGNORE INTO album_member (album_key, file_key) VALUES (?1, ?2)",
                params![album_key, file_key],
            )?;
            Ok(())
        })
    }

    pub fn add_to_album_batch(&self, album_key: i64, file_keys: &[i64]) -> Result<()> {
        if file_keys.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let mut st = tx.prepare_cached(
                "INSERT OR IGNORE INTO album_member (album_key, file_key) VALUES (?1, ?2)",
            )?;
            for &fk in file_keys {
                st.execute(params![album_key, fk])?;
            }
            Ok(())
        })
    }

    pub fn remove_from_album(&self, album_key: i64, file_key: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "DELETE FROM album_member WHERE album_key = ?1 AND file_key = ?2",
                params![album_key, file_key],
            )?;
            Ok(())
        })
    }

    pub fn remove_from_album_batch(&self, album_key: i64, file_keys: &[i64]) -> Result<()> {
        if file_keys.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let mut st = tx.prepare_cached(
                "DELETE FROM album_member WHERE album_key = ?1 AND file_key = ?2",
            )?;
            for &fk in file_keys {
                st.execute(params![album_key, fk])?;
            }
            Ok(())
        })
    }

    pub fn delete_album(&self, album_key: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM album_member WHERE album_key = ?1", [album_key])?;
            tx.execute("DELETE FROM album WHERE key = ?1", [album_key])?;
            Ok(())
        })
    }

    pub fn rename_album(&self, album_key: i64, name: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute("UPDATE album SET name = ?2 WHERE key = ?1", params![album_key, name])?;
            Ok(())
        })
    }

    pub fn all_album_memberships(&self) -> Result<HashMap<i64, Vec<i64>>> {
        self.read(|c| {
            let mut st = c.prepare_cached("SELECT album_key, file_key FROM album_member ORDER BY album_key, file_key")?;
            let mut out: HashMap<i64, Vec<i64>> = HashMap::new();
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let album_key: i64 = r.get(0)?;
                let file_key: i64 = r.get(1)?;
                out.entry(album_key).or_default().push(file_key);
            }
            Ok(out)
        })
    }

    pub fn smart_albums(&self) -> Result<Vec<SmartAlbumRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT key, id, name, parent_key, predicate_json, created_at, updated_at
                 FROM smart_album ORDER BY name COLLATE NOCASE, key",
            )?;
            let rows = st
                .query_map([], |r| {
                    Ok(SmartAlbumRecord {
                        key: r.get(0)?,
                        id: r.get(1)?,
                        name: r.get(2)?,
                        parent_key: r.get(3)?,
                        predicate_json: r.get(4)?,
                        created_at: r.get(5)?,
                        updated_at: r.get(6)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }
}
