//! Immich mirror & published-render ledger CRUD (`rust.v3.immich`).
//!
//! Mirrors the post-`v13.integer-keys` Immich tables in Swift `LibrarySchema.swift`
//! and `LibraryDatabase+Immich.swift`. All API keys live outside SQLite (never
//! stored here).

use std::collections::HashSet;

use rusqlite::{OptionalExtension, params, params_from_iter};

use crate::{Library, Result, now};

#[derive(Clone, Debug, PartialEq)]
pub struct ImmichAccountRecord {
    pub id: String,
    pub server_url: String,
    pub user_id: String,
    pub display_name: String,
    pub is_admin: bool,
    pub last_sync_at: Option<f64>,
    pub last_asset_updated_at: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImmichPathMappingRecord {
    pub account_id: String,
    pub server_prefix: String,
    pub local_prefix: String,
    pub library_id: Option<String>,
    /// `'external'` or `'mediaRoot'`.
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImmichLibraryRecord {
    pub id: String,
    pub account_id: String,
    pub owner_id: String,
    pub name: String,
    pub import_paths_json: String,
    pub refreshed_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImmichAssetRecord {
    pub asset_id: String,
    pub account_id: String,
    pub owner_id: String,
    pub library_id: Option<String>,
    pub original_path: String,
    pub local_path: Option<String>,
    pub checksum: Option<Vec<u8>>,
    pub asset_type: String,
    pub is_trashed: bool,
    pub is_favorite: bool,
    pub rating: Option<i64>,
    pub description: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens_model: Option<String>,
    pub date_time_original: Option<f64>,
    pub time_zone: Option<String>,
    pub iso: Option<i64>,
    pub f_number: Option<f64>,
    pub exposure_time_s: Option<f64>,
    pub focal_length_mm: Option<f64>,
    pub duration_ms: Option<i64>,
    pub file_created_at: f64,
    pub file_modified_at: f64,
    pub updated_at: f64,
    pub file_key: Option<i64>,
    pub visibility: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImmichAlbumRecord {
    pub id: String,
    pub account_id: String,
    pub name: String,
    pub owner_user_id: String,
    pub owner_name: String,
    pub role: String,
    pub is_shared: bool,
    pub asset_count: i64,
    pub updated_at: f64,
    pub last_modified_asset_at: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImmichSourceRecord {
    pub root_key: i64,
    pub account_id: String,
    pub owner_id: String,
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PublishedRenderRecord {
    pub path: String,
    pub account_id: String,
    pub file_id: String,
    pub copy_id: String,
    pub asset_id: Option<String>,
    pub stack_id: Option<String>,
    /// `'pending'`, `'stacked'`, or `'notStacked'`.
    pub stack_state: String,
    pub recipe_hash: String,
    pub format: String,
    pub written_at: f64,
    pub last_error: Option<String>,
}

impl Library {
    // ---- Accounts ----

    pub fn upsert_immich_account(&self, account: &ImmichAccountRecord) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO immich_account (id, server_url, user_id, display_name, is_admin, last_sync_at, last_asset_updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(id) DO UPDATE SET
                     server_url = excluded.server_url,
                     user_id = excluded.user_id,
                     display_name = excluded.display_name,
                     is_admin = excluded.is_admin,
                     last_sync_at = excluded.last_sync_at,
                     last_asset_updated_at = excluded.last_asset_updated_at",
                params![
                    account.id,
                    account.server_url,
                    account.user_id,
                    account.display_name,
                    account.is_admin,
                    account.last_sync_at,
                    account.last_asset_updated_at,
                ],
            )?;
            Ok(())
        })
    }

    pub fn immich_accounts(&self) -> Result<Vec<ImmichAccountRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT id, server_url, user_id, display_name, is_admin, last_sync_at, last_asset_updated_at
                 FROM immich_account ORDER BY display_name COLLATE NOCASE, id",
            )?;
            let rows = st
                .query_map([], |r| {
                    Ok(ImmichAccountRecord {
                        id: r.get(0)?,
                        server_url: r.get(1)?,
                        user_id: r.get(2)?,
                        display_name: r.get(3)?,
                        is_admin: r.get(4)?,
                        last_sync_at: r.get(5)?,
                        last_asset_updated_at: r.get(6)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn delete_immich_account(&self, account_id: &str) -> Result<bool> {
        self.write(|tx| Ok(tx.execute("DELETE FROM immich_account WHERE id = ?1", [account_id])? > 0))
    }

    // ---- Path Mappings ----

    pub fn upsert_immich_path_mapping(&self, mapping: &ImmichPathMappingRecord) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO immich_path_mapping (account_id, server_prefix, local_prefix, library_id, kind)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(account_id, server_prefix) DO UPDATE SET
                     local_prefix = excluded.local_prefix,
                     library_id = excluded.library_id,
                     kind = excluded.kind",
                params![mapping.account_id, mapping.server_prefix, mapping.local_prefix, mapping.library_id, mapping.kind],
            )?;
            Ok(())
        })
    }

    pub fn immich_path_mappings(&self, account_id: &str) -> Result<Vec<ImmichPathMappingRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT account_id, server_prefix, local_prefix, library_id, kind
                 FROM immich_path_mapping WHERE account_id = ?1 ORDER BY server_prefix",
            )?;
            let rows = st
                .query_map([account_id], |r| {
                    Ok(ImmichPathMappingRecord {
                        account_id: r.get(0)?,
                        server_prefix: r.get(1)?,
                        local_prefix: r.get(2)?,
                        library_id: r.get(3)?,
                        kind: r.get(4)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    /// Returns every local prefix across all configured Immich accounts so
    /// [`WriteGate`] / [`TrashGate`] never write or trash inside Immich media roots.
    pub fn all_immich_local_prefixes(&self) -> Result<Vec<String>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT DISTINCT local_prefix FROM immich_path_mapping WHERE local_prefix <> ''",
            )?;
            let rows = st.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn delete_immich_path_mapping(&self, account_id: &str, server_prefix: &str) -> Result<bool> {
        self.write(|tx| {
            Ok(tx.execute(
                "DELETE FROM immich_path_mapping WHERE account_id = ?1 AND server_prefix = ?2",
                params![account_id, server_prefix],
            )? > 0)
        })
    }

    // ---- Libraries ----

    pub fn upsert_immich_library(&self, lib: &ImmichLibraryRecord) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO immich_library (id, account_id, owner_id, name, import_paths_json, refreshed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET
                     account_id = excluded.account_id,
                     owner_id = excluded.owner_id,
                     name = excluded.name,
                     import_paths_json = excluded.import_paths_json,
                     refreshed_at = excluded.refreshed_at",
                params![lib.id, lib.account_id, lib.owner_id, lib.name, lib.import_paths_json, lib.refreshed_at],
            )?;
            Ok(())
        })
    }

    pub fn immich_libraries(&self, account_id: &str) -> Result<Vec<ImmichLibraryRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT id, account_id, owner_id, name, import_paths_json, refreshed_at
                 FROM immich_library WHERE account_id = ?1 ORDER BY name COLLATE NOCASE",
            )?;
            let rows = st
                .query_map([account_id], |r| {
                    Ok(ImmichLibraryRecord {
                        id: r.get(0)?,
                        account_id: r.get(1)?,
                        owner_id: r.get(2)?,
                        name: r.get(3)?,
                        import_paths_json: r.get(4)?,
                        refreshed_at: r.get(5)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    // ---- Assets & Linking ----

    pub fn upsert_immich_assets(&self, assets: &[ImmichAssetRecord]) -> Result<()> {
        if assets.is_empty() {
            return Ok(());
        }
        self.write(|tx| {
            let mut st = tx.prepare_cached(
                "INSERT INTO immich_asset (
                    asset_id, account_id, owner_id, library_id, original_path, local_path, checksum, type,
                    is_trashed, is_favorite, rating, description, width, height, make, model, lens_model,
                    date_time_original, time_zone, iso, f_number, exposure_time_s, focal_length_mm, duration_ms,
                    file_created_at, file_modified_at, updated_at, file_key, visibility
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                    ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                    ?18, ?19, ?20, ?21, ?22, ?23, ?24,
                    ?25, ?26, ?27, ?28, ?29
                 )
                 ON CONFLICT(asset_id) DO UPDATE SET
                    owner_id = excluded.owner_id,
                    library_id = excluded.library_id,
                    original_path = excluded.original_path,
                    local_path = excluded.local_path,
                    checksum = excluded.checksum,
                    type = excluded.type,
                    is_trashed = excluded.is_trashed,
                    is_favorite = excluded.is_favorite,
                    rating = excluded.rating,
                    description = excluded.description,
                    width = excluded.width,
                    height = excluded.height,
                    make = excluded.make,
                    model = excluded.model,
                    lens_model = excluded.lens_model,
                    date_time_original = excluded.date_time_original,
                    time_zone = excluded.time_zone,
                    iso = excluded.iso,
                    f_number = excluded.f_number,
                    exposure_time_s = excluded.exposure_time_s,
                    focal_length_mm = excluded.focal_length_mm,
                    duration_ms = excluded.duration_ms,
                    file_created_at = excluded.file_created_at,
                    file_modified_at = excluded.file_modified_at,
                    updated_at = excluded.updated_at,
                    file_key = CASE WHEN immich_asset.local_path IS excluded.local_path
                                    THEN COALESCE(excluded.file_key, immich_asset.file_key)
                                    ELSE excluded.file_key END,
                    visibility = excluded.visibility",
            )?;
            for a in assets {
                st.execute(params![
                    a.asset_id,
                    a.account_id,
                    a.owner_id,
                    a.library_id,
                    a.original_path,
                    a.local_path,
                    a.checksum,
                    a.asset_type,
                    a.is_trashed,
                    a.is_favorite,
                    a.rating,
                    a.description,
                    a.width,
                    a.height,
                    a.make,
                    a.model,
                    a.lens_model,
                    a.date_time_original,
                    a.time_zone,
                    a.iso,
                    a.f_number,
                    a.exposure_time_s,
                    a.focal_length_mm,
                    a.duration_ms,
                    a.file_created_at,
                    a.file_modified_at,
                    a.updated_at,
                    a.file_key,
                    a.visibility,
                ])?;
            }
            Ok(())
        })
    }

    /// Links unlinked `immich_asset` rows whose `local_path` matches a scanned
    /// `(root_key, relative_path)` via the indexed unique key (stripping root prefixes
    /// in Rust instead of an unindexed `r.path || '/' || f.relative_path` table scan).
    pub fn link_immich_assets(&self) -> Result<usize> {
        self.write(|tx| {
            // Load roots once (longest prefix first so nested roots match the most specific root).
            let mut roots: Vec<(i64, String)> = {
                let mut st = tx.prepare("SELECT key, path FROM root")?;
                let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
                rows.collect::<std::result::Result<Vec<_>, _>>()?
            };
            if roots.is_empty() {
                return Ok(0);
            }
            for (_, p) in &mut roots {
                while p.len() > 1 && p.ends_with('/') {
                    p.pop();
                }
            }
            roots.sort_by_key(|a| std::cmp::Reverse(a.1.len()));

            // Fetch unlinked Immich assets that have a mapped `local_path`.
            let unlinked: Vec<(String, String)> = {
                let mut st = tx.prepare(
                    "SELECT asset_id, local_path FROM immich_asset
                     WHERE file_key IS NULL AND local_path IS NOT NULL",
                )?;
                let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
                rows.collect::<std::result::Result<Vec<_>, _>>()?
            };
            if unlinked.is_empty() {
                return Ok(0);
            }

            let mut lookup = tx.prepare_cached(
                "SELECT key FROM file WHERE root_key = ?1 AND relative_path = ?2 LIMIT 1",
            )?;
            let mut update = tx.prepare_cached(
                "UPDATE immich_asset SET file_key = ?1 WHERE asset_id = ?2",
            )?;

            let mut linked = 0usize;
            for (asset_id, local_path) in unlinked {
                for (root_key, root_path) in &roots {
                    let Some(rest) = local_path.strip_prefix(root_path.as_str()) else {
                        continue;
                    };
                    let Some(rel) = rest.strip_prefix('/') else {
                        continue;
                    };
                    if let Some(fk) = lookup.query_row(params![root_key, rel], |r| r.get::<_, i64>(0)).optional()? {
                        linked += update.execute(params![fk, asset_id])?;
                        break;
                    }
                }
            }
            Ok(linked)
        })
    }

    pub fn immich_asset(&self, asset_id: &str) -> Result<Option<ImmichAssetRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT asset_id, account_id, owner_id, library_id, original_path, local_path, checksum, type,
                        is_trashed, is_favorite, rating, description, width, height, make, model, lens_model,
                        date_time_original, time_zone, iso, f_number, exposure_time_s, focal_length_mm, duration_ms,
                        file_created_at, file_modified_at, updated_at, file_key, visibility
                 FROM immich_asset WHERE asset_id = ?1",
            )?;
            Ok(st
                .query_row([asset_id], |r| {
                    Ok(ImmichAssetRecord {
                        asset_id: r.get(0)?,
                        account_id: r.get(1)?,
                        owner_id: r.get(2)?,
                        library_id: r.get(3)?,
                        original_path: r.get(4)?,
                        local_path: r.get(5)?,
                        checksum: r.get(6)?,
                        asset_type: r.get(7)?,
                        is_trashed: r.get(8)?,
                        is_favorite: r.get(9)?,
                        rating: r.get(10)?,
                        description: r.get(11)?,
                        width: r.get(12)?,
                        height: r.get(13)?,
                        make: r.get(14)?,
                        model: r.get(15)?,
                        lens_model: r.get(16)?,
                        date_time_original: r.get(17)?,
                        time_zone: r.get(18)?,
                        iso: r.get(19)?,
                        f_number: r.get(20)?,
                        exposure_time_s: r.get(21)?,
                        focal_length_mm: r.get(22)?,
                        duration_ms: r.get(23)?,
                        file_created_at: r.get(24)?,
                        file_modified_at: r.get(25)?,
                        updated_at: r.get(26)?,
                        file_key: r.get(27)?,
                        visibility: r.get(28)?,
                    })
                })
                .optional()?)
        })
    }

    // ---- Albums & Membership ----

    pub fn upsert_immich_album(&self, album: &ImmichAlbumRecord) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO immich_album (
                    id, account_id, name, owner_user_id, owner_name, role, is_shared, asset_count, updated_at, last_modified_asset_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(id) DO UPDATE SET
                    name = excluded.name,
                    owner_user_id = excluded.owner_user_id,
                    owner_name = excluded.owner_name,
                    role = excluded.role,
                    is_shared = excluded.is_shared,
                    asset_count = excluded.asset_count,
                    updated_at = excluded.updated_at,
                    last_modified_asset_at = excluded.last_modified_asset_at",
                params![
                    album.id,
                    album.account_id,
                    album.name,
                    album.owner_user_id,
                    album.owner_name,
                    album.role,
                    album.is_shared,
                    album.asset_count,
                    album.updated_at,
                    album.last_modified_asset_at,
                ],
            )?;
            Ok(())
        })
    }

    pub fn set_immich_album_assets(&self, album_id: &str, asset_ids: &[String]) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM immich_album_asset WHERE album_id = ?1", [album_id])?;
            let mut ins = tx.prepare_cached("INSERT OR IGNORE INTO immich_album_asset (album_id, asset_id) VALUES (?1, ?2)")?;
            for aid in asset_ids {
                ins.execute(params![album_id, aid])?;
            }
            Ok(())
        })
    }

    pub fn immich_album_assets(&self, album_id: &str) -> Result<Vec<String>> {
        self.read(|c| {
            let mut st = c.prepare_cached("SELECT asset_id FROM immich_album_asset WHERE album_id = ?1 ORDER BY asset_id")?;
            let rows = st.query_map([album_id], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn immich_albums(&self, account_id: &str) -> Result<Vec<ImmichAlbumRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT id, account_id, name, owner_user_id, owner_name, role, is_shared, asset_count, updated_at, last_modified_asset_at
                 FROM immich_album WHERE account_id = ?1 ORDER BY name COLLATE NOCASE, id",
            )?;
            let rows = st
                .query_map([account_id], |r| {
                    Ok(ImmichAlbumRecord {
                        id: r.get(0)?,
                        account_id: r.get(1)?,
                        name: r.get(2)?,
                        owner_user_id: r.get(3)?,
                        owner_name: r.get(4)?,
                        role: r.get(5)?,
                        is_shared: r.get(6)?,
                        asset_count: r.get(7)?,
                        updated_at: r.get(8)?,
                        last_modified_asset_at: r.get(9)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn immich_album(&self, album_id: &str) -> Result<Option<ImmichAlbumRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT id, account_id, name, owner_user_id, owner_name, role, is_shared, asset_count, updated_at, last_modified_asset_at
                 FROM immich_album WHERE id = ?1",
            )?;
            Ok(st
                .query_row([album_id], |r| {
                    Ok(ImmichAlbumRecord {
                        id: r.get(0)?,
                        account_id: r.get(1)?,
                        name: r.get(2)?,
                        owner_user_id: r.get(3)?,
                        owner_name: r.get(4)?,
                        role: r.get(5)?,
                        is_shared: r.get(6)?,
                        asset_count: r.get(7)?,
                        updated_at: r.get(8)?,
                        last_modified_asset_at: r.get(9)?,
                    })
                })
                .optional()?)
        })
    }

    pub fn delete_immich_album_record(&self, album_id: &str) -> Result<bool> {
        self.write(|tx| Ok(tx.execute("DELETE FROM immich_album WHERE id = ?1", [album_id])? > 0))
    }

    pub fn immich_asset_for_file_key(&self, file_key: i64) -> Result<Option<ImmichAssetRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT asset_id, account_id, owner_id, library_id, original_path, local_path, checksum, type,
                        is_trashed, is_favorite, rating, description, width, height, make, model, lens_model,
                        date_time_original, time_zone, iso, f_number, exposure_time_s, focal_length_mm, duration_ms,
                        file_created_at, file_modified_at, updated_at, file_key, visibility
                 FROM immich_asset WHERE file_key = ?1 ORDER BY is_trashed ASC, updated_at DESC LIMIT 1",
            )?;
            Ok(st
                .query_row([file_key], |r| {
                    Ok(ImmichAssetRecord {
                        asset_id: r.get(0)?,
                        account_id: r.get(1)?,
                        owner_id: r.get(2)?,
                        library_id: r.get(3)?,
                        original_path: r.get(4)?,
                        local_path: r.get(5)?,
                        checksum: r.get(6)?,
                        asset_type: r.get(7)?,
                        is_trashed: r.get(8)?,
                        is_favorite: r.get(9)?,
                        rating: r.get(10)?,
                        description: r.get(11)?,
                        width: r.get(12)?,
                        height: r.get(13)?,
                        make: r.get(14)?,
                        model: r.get(15)?,
                        lens_model: r.get(16)?,
                        date_time_original: r.get(17)?,
                        time_zone: r.get(18)?,
                        iso: r.get(19)?,
                        f_number: r.get(20)?,
                        exposure_time_s: r.get(21)?,
                        focal_length_mm: r.get(22)?,
                        duration_ms: r.get(23)?,
                        file_created_at: r.get(24)?,
                        file_modified_at: r.get(25)?,
                        updated_at: r.get(26)?,
                        file_key: r.get(27)?,
                        visibility: r.get(28)?,
                    })
                })
                .optional()?)
        })
    }

    pub fn immich_asset_ids_for_file_keys(&self, account_id: &str, file_keys: &[i64]) -> Result<Vec<String>> {
        if file_keys.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; file_keys.len()].join(", ");
        let sql = format!(
            "SELECT asset_id FROM immich_asset
             WHERE account_id = ? AND file_key IN ({placeholders})
             ORDER BY asset_id"
        );
        self.read(|c| {
            let mut params_vec: Vec<rusqlite::types::Value> = Vec::with_capacity(file_keys.len() + 1);
            params_vec.push(rusqlite::types::Value::Text(account_id.to_owned()));
            for &fk in file_keys {
                params_vec.push(rusqlite::types::Value::Integer(fk));
            }
            let mut st = c.prepare(&sql)?;
            let rows = st
                .query_map(params_from_iter(params_vec.iter()), |r| r.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }

    /// Fast indexed query returning all local `file.key`s linked to non-trashed Immich assets.
    pub fn immich_all_file_keys(&self) -> HashSet<i64> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT DISTINCT file_key FROM immich_asset WHERE file_key IS NOT NULL AND is_trashed = 0",
            )?;
            let rows = st.query_map([], |r| r.get::<_, i64>(0))?.collect::<std::result::Result<HashSet<_>, _>>()?;
            Ok(rows)
        })
        .unwrap_or_default()
    }

    /// Fast indexed query returning all local `file.key`s linked to non-trashed assets in `album_id`.
    pub fn immich_album_file_keys(&self, album_id: &str) -> HashSet<i64> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT DISTINCT a.file_key
                 FROM immich_album_asset aa
                 JOIN immich_asset a ON a.asset_id = aa.asset_id
                 WHERE aa.album_id = ?1 AND a.file_key IS NOT NULL AND a.is_trashed = 0",
            )?;
            let rows = st
                .query_map([album_id], |r| r.get::<_, i64>(0))?
                .collect::<std::result::Result<HashSet<_>, _>>()?;
            Ok(rows)
        })
        .unwrap_or_default()
    }

    /// Fast indexed query returning all local `file.key`s linked to soft-trashed Immich assets (`Immich Bin`).
    pub fn immich_trashed_file_keys(&self) -> HashSet<i64> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT DISTINCT file_key FROM immich_asset WHERE file_key IS NOT NULL AND is_trashed = 1",
            )?;
            let rows = st.query_map([], |r| r.get::<_, i64>(0))?.collect::<std::result::Result<HashSet<_>, _>>()?;
            Ok(rows)
        })
        .unwrap_or_default()
    }

    /// Stored member count per album for `account_id`, used by `ImmichMirror` to skip unchanged albums.
    pub fn immich_album_member_counts(&self, account_id: &str) -> Result<std::collections::HashMap<String, i64>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT a.id, COUNT(aa.asset_id)
                 FROM immich_album a
                 LEFT JOIN immich_album_asset aa ON aa.album_id = a.id
                 WHERE a.account_id = ?1
                 GROUP BY a.id",
            )?;
            let mut map = std::collections::HashMap::new();
            let mut rows = st.query([account_id])?;
            while let Some(r) = rows.next()? {
                map.insert(r.get::<_, String>(0)?, r.get::<_, i64>(1)?);
            }
            Ok(map)
        })
    }

    /// Returns mirrored Immich assets for `account_id` that are not yet linked to a local `file` row
    /// (`file_key IS NULL`), ordered newest first so Immich scopes can display them with remote previews.
    pub fn immich_unlinked_assets(&self, account_id: &str) -> Result<Vec<ImmichAssetRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT asset_id, account_id, owner_id, library_id, original_path, local_path, checksum, type,
                        is_trashed, is_favorite, rating, description, width, height, make, model, lens_model,
                        date_time_original, time_zone, iso, f_number, exposure_time_s, focal_length_mm, duration_ms,
                        file_created_at, file_modified_at, updated_at, file_key, visibility
                 FROM immich_asset
                 WHERE account_id = ?1 AND file_key IS NULL
                 ORDER BY COALESCE(date_time_original, file_created_at, file_modified_at, updated_at) DESC, asset_id",
            )?;
            let rows = st
                .query_map([account_id], |r| {
                    Ok(ImmichAssetRecord {
                        asset_id: r.get(0)?,
                        account_id: r.get(1)?,
                        owner_id: r.get(2)?,
                        library_id: r.get(3)?,
                        original_path: r.get(4)?,
                        local_path: r.get(5)?,
                        checksum: r.get(6)?,
                        asset_type: r.get(7)?,
                        is_trashed: r.get(8)?,
                        is_favorite: r.get(9)?,
                        rating: r.get(10)?,
                        description: r.get(11)?,
                        width: r.get(12)?,
                        height: r.get(13)?,
                        make: r.get(14)?,
                        model: r.get(15)?,
                        lens_model: r.get(16)?,
                        date_time_original: r.get(17)?,
                        time_zone: r.get(18)?,
                        iso: r.get(19)?,
                        f_number: r.get(20)?,
                        exposure_time_s: r.get(21)?,
                        focal_length_mm: r.get(22)?,
                        duration_ms: r.get(23)?,
                        file_created_at: r.get(24)?,
                        file_modified_at: r.get(25)?,
                        updated_at: r.get(26)?,
                        file_key: r.get(27)?,
                        visibility: r.get(28)?,
                    })
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }

    /// Returns `asset_id`s of non-trashed unlinked assets in `album_id` (`file_key IS NULL`).
    pub fn immich_album_unlinked_asset_ids(&self, album_id: &str) -> Vec<String> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT aa.asset_id
                 FROM immich_album_asset aa
                 JOIN immich_asset a ON a.asset_id = aa.asset_id
                 WHERE aa.album_id = ?1 AND a.file_key IS NULL AND a.is_trashed = 0",
            )?;
            let rows = st
                .query_map([album_id], |r| r.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .unwrap_or_default()
    }

    // ---- Immich Sources ----

    pub fn upsert_immich_source(&self, source: &ImmichSourceRecord) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO immich_source (root_key, account_id, owner_id, kind) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(root_key) DO UPDATE SET
                     account_id = excluded.account_id,
                     owner_id = excluded.owner_id,
                     kind = excluded.kind",
                params![source.root_key, source.account_id, source.owner_id, source.kind],
            )?;
            Ok(())
        })
    }

    pub fn immich_sources(&self) -> Result<Vec<ImmichSourceRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached("SELECT root_key, account_id, owner_id, kind FROM immich_source ORDER BY root_key")?;
            let rows = st
                .query_map([], |r| {
                    Ok(ImmichSourceRecord {
                        root_key: r.get(0)?,
                        account_id: r.get(1)?,
                        owner_id: r.get(2)?,
                        kind: r.get(3)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    // ---- Published Renders Ledger ----

    pub fn upsert_published_render(&self, render: &PublishedRenderRecord) -> Result<()> {
        self.write(|tx| {
            let written_at = if render.written_at > 0.0 { render.written_at } else { now() };
            tx.execute(
                "INSERT INTO published_render (
                    path, account_id, file_id, copy_id, asset_id, stack_id, stack_state, recipe_hash, format, written_at, last_error
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(path) DO UPDATE SET
                    asset_id = excluded.asset_id,
                    stack_id = excluded.stack_id,
                    stack_state = excluded.stack_state,
                    recipe_hash = excluded.recipe_hash,
                    format = excluded.format,
                    written_at = excluded.written_at,
                    last_error = excluded.last_error",
                params![
                    render.path,
                    render.account_id,
                    render.file_id,
                    render.copy_id,
                    render.asset_id,
                    render.stack_id,
                    render.stack_state,
                    render.recipe_hash,
                    render.format,
                    written_at,
                    render.last_error,
                ],
            )?;
            Ok(())
        })
    }

    pub fn published_renders_for_file(&self, file_id: &str) -> Result<Vec<PublishedRenderRecord>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT path, account_id, file_id, copy_id, asset_id, stack_id, stack_state, recipe_hash, format, written_at, last_error
                 FROM published_render WHERE file_id = ?1 ORDER BY path",
            )?;
            let rows = st
                .query_map([file_id], |r| {
                    Ok(PublishedRenderRecord {
                        path: r.get(0)?,
                        account_id: r.get(1)?,
                        file_id: r.get(2)?,
                        copy_id: r.get(3)?,
                        asset_id: r.get(4)?,
                        stack_id: r.get(5)?,
                        stack_state: r.get(6)?,
                        recipe_hash: r.get(7)?,
                        format: r.get(8)?,
                        written_at: r.get(9)?,
                        last_error: r.get(10)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn delete_published_render(&self, path: &str) -> Result<bool> {
        self.write(|tx| Ok(tx.execute("DELETE FROM published_render WHERE path = ?1", [path])? > 0))
    }
}
