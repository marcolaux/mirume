//! 15-minute Immich mirror sync engine (`ImmichMirror`) and role-enforcing
//! album writer (`ImmichAlbumWriter`).
//!
//! Coordinates syncing server assets, libraries, and albums into `mirume-db`'s
//! Immich tables (`immich_account`, `immich_path_mapping`, `immich_library`,
//! `immich_asset`, `immich_album`, `immich_album_asset`, `immich_source`,
//! `published_render`), links local `file` rows via [`Library::link_immich_assets`],
//! and enforces `owner`/`editor`/`viewer` shared-album permissions.

use std::collections::{HashMap, HashSet};

use mirume_db::{
    ImmichAccountRecord, ImmichAlbumRecord, ImmichAssetRecord, ImmichLibraryRecord, Library, now as db_now,
};

use crate::client::ImmichClient;
use crate::dto::{
    DeltaSyncRequest, ImmichAlbumDto, ImmichAlbumRole, ImmichAssetDto, ImmichAssetQuery, ImmichBulkAssetResultDto,
    format_iso8601_utc,
};
use crate::error::{ImmichError, Result};
use crate::mapper::{ImmichPathMapper, normalize_local_path};

/// Default periodic background sync interval: 15 minutes (900 seconds).
pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 900;

/// Overlap window (seconds) subtracted from `last_asset_updated_at` on delta
/// syncs so assets written in the same second as the previous cursor are never missed.
pub const DELTA_SYNC_OVERLAP_SECS: f64 = 60.0;

/// Maximum asset IDs sent per bulk album add/remove call.
pub const ALBUM_BULK_CHUNK_LIMIT: usize = 500;

/// Progress phases reported during [`ImmichMirror::sync`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncPhase {
    Libraries,
    Assets { seen: usize },
    Albums,
    Linking,
}

/// Summary returned by [`ImmichMirror::sync`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub assets_seen: usize,
    pub assets_deleted: usize,
    pub libraries_seen: usize,
    pub albums: usize,
    pub albums_refreshed: usize,
    pub files_linked: usize,
    pub used_delta_sync: bool,
    pub used_legacy_search: bool,
    pub was_initial_sync: bool,
}

/// Coordinates periodic & on-demand mirroring of one Immich account into `library.sqlite`.
pub struct ImmichMirror<'a> {
    library: &'a Library,
    client: &'a ImmichClient,
    account_id: String,
    sync_interval_secs: u64,
}

impl<'a> ImmichMirror<'a> {
    pub fn new(library: &'a Library, client: &'a ImmichClient, account_id: impl Into<String>) -> Self {
        Self {
            library,
            client,
            account_id: account_id.into(),
            sync_interval_secs: DEFAULT_SYNC_INTERVAL_SECS,
        }
    }

    pub fn with_sync_interval_secs(mut self, secs: u64) -> Self {
        self.sync_interval_secs = secs;
        self
    }

    pub fn sync_interval_secs(&self) -> u64 {
        self.sync_interval_secs
    }

    /// Returns `true` when the account has never synced or `now_unix - last_sync_at >= sync_interval_secs`.
    pub fn is_sync_due(&self, now_unix: f64) -> Result<bool> {
        let account = self.load_account()?;
        Ok(match account.last_sync_at {
            None => true,
            Some(last) => (now_unix - last) >= self.sync_interval_secs as f64,
        })
    }

    /// Runs a full or delta sync pass (libraries, assets, albums, local file linking).
    pub fn sync(&self) -> Result<SyncReport> {
        self.sync_with_progress(|_| {})
    }

    /// Runs a sync pass while invoking `on_progress` at each phase.
    pub fn sync_with_progress<F>(&self, mut on_progress: F) -> Result<SyncReport>
    where
        F: FnMut(SyncPhase),
    {
        let mut account = self.load_account()?;
        let started = db_now();

        let mappings = self.library.immich_path_mappings(&self.account_id)?;
        let pairs: Vec<(&str, &str)> = mappings
            .iter()
            .map(|m| (m.server_prefix.as_str(), m.local_prefix.as_str()))
            .collect();
        let mapper = ImmichPathMapper::from_pairs(&pairs);

        let mut report = SyncReport {
            was_initial_sync: account.last_asset_updated_at.is_none(),
            ..Default::default()
        };

        // 1. External libraries (best-effort when admin key).
        on_progress(SyncPhase::Libraries);
        if account.is_admin {
            match self.client.libraries() {
                Ok(libs) => {
                    for lib in libs {
                        let import_paths_json = serde_json::to_string(&lib.import_paths)
                            .unwrap_or_else(|_| "[]".to_owned());
                        self.library.upsert_immich_library(&ImmichLibraryRecord {
                            id: lib.id,
                            account_id: self.account_id.clone(),
                            owner_id: lib.owner_id,
                            name: lib.name,
                            import_paths_json,
                            refreshed_at: started,
                        })?;
                        report.libraries_seen += 1;
                    }
                }
                Err(ImmichError::Forbidden | ImmichError::NotFound) => {}
                Err(e) => return Err(e),
            }
        }

        // 2. Assets: try delta-sync endpoint when we have a previous cursor,
        //    falling back automatically to paginated `POST /search/metadata`
        //    on older Immich servers (404) or when the server asks for full sync.
        let mut newest_update = account.last_asset_updated_at;
        let mut did_delta = false;

        if let Some(last_updated) = account.last_asset_updated_at {
            let since = (last_updated - DELTA_SYNC_OVERLAP_SECS).max(0.0);
            let req = DeltaSyncRequest {
                updated_after: format_iso8601_utc(since),
                user_ids: vec![account.user_id.clone()],
            };
            match self.client.sync_delta(&req) {
                Ok(delta) if !delta.needs_full_sync => {
                    did_delta = true;
                    report.used_delta_sync = true;
                    let records: Vec<ImmichAssetRecord> = delta
                        .upserted
                        .iter()
                        .map(|dto| asset_record_from_dto(dto, &self.account_id, &mapper))
                        .collect();
                    self.library.upsert_immich_assets(&records)?;
                    for item in &delta.upserted {
                        let ts = item.updated_at_unix();
                        if newest_update.is_none_or(|prev| ts > prev) {
                            newest_update = Some(ts);
                        }
                    }
                    report.assets_seen += delta.upserted.len();
                    report.assets_deleted += delta.deleted.len();
                    on_progress(SyncPhase::Assets { seen: report.assets_seen });
                    if !delta.ack_ids.is_empty() {
                        let _ = self.client.sync_ack(&delta.ack_ids);
                    }
                }
                Ok(_) | Err(ImmichError::NotFound) => {
                    // Server requested full sync or does not implement `/sync/delta-sync`.
                }
                Err(ImmichError::Server { status, .. }) if status == 405 || status == 501 => {}
                Err(e) => return Err(e),
            }
        }

        if !did_delta {
            let mut query = ImmichAssetQuery {
                updated_at_gte: account
                    .last_asset_updated_at
                    .map(|ts| (ts - DELTA_SYNC_OVERLAP_SECS).max(0.0)),
                include_trashed: true,
                with_exif: true,
                size: 1000,
                ..Default::default()
            };
            loop {
                let page = self.client.search_metadata(&query)?;
                let records: Vec<ImmichAssetRecord> = page
                    .items
                    .iter()
                    .map(|dto| asset_record_from_dto(dto, &self.account_id, &mapper))
                    .collect();
                self.library.upsert_immich_assets(&records)?;
                for item in &page.items {
                    let ts = item.updated_at_unix();
                    if newest_update.is_none_or(|prev| ts > prev) {
                        newest_update = Some(ts);
                    }
                }
                report.assets_seen += page.items.len();
                on_progress(SyncPhase::Assets { seen: report.assets_seen });
                let empty = page.items.is_empty();
                match page.next_cursor {
                    Some(next) if !empty && Some(next.as_str()) != query.cursor.as_deref() => {
                        query.cursor = Some(next);
                    }
                    _ => break,
                }
            }
        }
        report.used_legacy_search = self.client.uses_legacy_search();

        // 3. Albums & shared album membership.
        on_progress(SyncPhase::Albums);
        let (album_count, albums_refreshed) =
            self.refresh_albums(&account.user_id, report.was_initial_sync, &mapper)?;
        report.albums = album_count;
        report.albums_refreshed = albums_refreshed;

        // 4. Join local `file` rows to mirrored `immich_asset` rows by `local_path`.
        on_progress(SyncPhase::Linking);
        report.files_linked = self.library.link_immich_assets()?;

        account.last_sync_at = Some(started);
        account.last_asset_updated_at = Some(newest_update.unwrap_or(started));
        self.library.upsert_immich_account(&account)?;

        Ok(report)
    }

    /// Refreshes albums and their asset membership without advancing the asset sync cursor.
    pub fn sync_albums(&self) -> Result<(usize, usize)> {
        let account = self.load_account()?;
        let mappings = self.library.immich_path_mappings(&self.account_id)?;
        let pairs: Vec<(&str, &str)> = mappings
            .iter()
            .map(|m| (m.server_prefix.as_str(), m.local_prefix.as_str()))
            .collect();
        let mapper = ImmichPathMapper::from_pairs(&pairs);
        self.refresh_albums(&account.user_id, false, &mapper)
    }

    fn refresh_albums(
        &self,
        user_id: &str,
        was_initial_sync: bool,
        mapper: &ImmichPathMapper,
    ) -> Result<(usize, usize)> {
        let known: HashMap<String, ImmichAlbumRecord> = self
            .library
            .immich_albums(&self.account_id)?
            .into_iter()
            .map(|a| (a.id.clone(), a))
            .collect();
        let member_counts = self.library.immich_album_member_counts(&self.account_id)?;
        let listed = self.client.list_albums(None, None)?;
        let mut refreshed = 0usize;
        for dto in &listed {
            let record = album_record_from_dto(dto, &self.account_id, user_id);
            let unchanged = !was_initial_sync
                && known.get(&record.id).is_some_and(|prev| {
                    prev.updated_at == record.updated_at
                        && prev.asset_count == record.asset_count
                        && prev.last_modified_asset_at == record.last_modified_asset_at
                        && member_counts.get(&record.id).copied() == Some(record.asset_count)
                });
            self.library.upsert_immich_album(&record)?;
            if unchanged {
                continue;
            }
            let members = self.client.album_assets(&dto.id, true)?;
            let foreign: Vec<ImmichAssetRecord> = members
                .iter()
                .filter(|a| a.owner_id != user_id)
                .map(|a| asset_record_from_dto(a, &self.account_id, mapper))
                .collect();
            self.library.upsert_immich_assets(&foreign)?;
            let member_ids: Vec<String> = members.into_iter().map(|a| a.id).collect();
            self.library.set_immich_album_assets(&dto.id, &member_ids)?;
            refreshed += 1;
        }
        Ok((listed.len(), refreshed))
    }

    fn load_account(&self) -> Result<ImmichAccountRecord> {
        self.library
            .immich_accounts()?
            .into_iter()
            .find(|a| a.id == self.account_id)
            .ok_or_else(|| ImmichError::InvalidArgument(format!("unknown Immich account '{}'", self.account_id)))
    }
}

/// Converts a server [`ImmichAssetDto`] into a DB [`ImmichAssetRecord`].
pub fn asset_record_from_dto(
    dto: &ImmichAssetDto,
    account_id: &str,
    mapper: &ImmichPathMapper,
) -> ImmichAssetRecord {
    let exif = dto.exif_info.as_ref();
    let local_path = mapper
        .local_path_for_server_path(&dto.original_path)
        .map(|p| normalize_local_path(&p));
    ImmichAssetRecord {
        asset_id: dto.id.clone(),
        account_id: account_id.to_owned(),
        owner_id: dto.owner_id.clone(),
        library_id: dto.library_id.clone(),
        original_path: dto.original_path.clone(),
        local_path,
        checksum: dto.checksum_bytes(),
        asset_type: dto.asset_type.clone(),
        is_trashed: dto.is_trashed,
        is_favorite: dto.is_favorite,
        rating: exif.and_then(|e| e.rating),
        description: exif.and_then(|e| e.description.clone()),
        width: exif.and_then(|e| e.exif_image_width).or(dto.width),
        height: exif.and_then(|e| e.exif_image_height).or(dto.height),
        make: exif.and_then(|e| e.make.clone()),
        model: exif.and_then(|e| e.model.clone()),
        lens_model: exif.and_then(|e| e.lens_model.clone()),
        date_time_original: exif.and_then(|e| e.date_time_original_unix()),
        time_zone: exif.and_then(|e| e.time_zone.clone()),
        iso: exif.and_then(|e| e.iso),
        f_number: exif.and_then(|e| e.f_number),
        exposure_time_s: exif.and_then(|e| e.exposure_time_seconds()),
        focal_length_mm: exif.and_then(|e| e.focal_length),
        duration_ms: dto.duration_ms(),
        file_created_at: dto.file_created_at_unix(),
        file_modified_at: dto.file_modified_at_unix(),
        updated_at: dto.updated_at_unix(),
        file_key: None,
        visibility: Some(dto.visibility().to_owned()),
    }
}

/// Converts a server [`ImmichAlbumDto`] into a DB [`ImmichAlbumRecord`].
pub fn album_record_from_dto(dto: &ImmichAlbumDto, account_id: &str, user_id: &str) -> ImmichAlbumRecord {
    let owner_id = dto.resolved_owner_id().to_owned();
    let owner_name = dto.resolved_owner_name().to_owned();
    let role = dto.role_for_user(user_id);
    ImmichAlbumRecord {
        id: dto.id.clone(),
        account_id: account_id.to_owned(),
        name: dto.album_name.clone(),
        owner_user_id: owner_id.clone(),
        owner_name,
        role: role.as_str().to_owned(),
        is_shared: dto.shared || owner_id != user_id,
        asset_count: dto.asset_count,
        updated_at: dto.updated_at_unix(),
        last_modified_asset_at: dto.last_modified_asset_unix(),
    }
}

/// Tally returned by [`ImmichAlbumWriter`] mutations.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AlbumWriteOutcome {
    pub album_id: Option<String>,
    pub album_name: Option<String>,
    pub succeeded: usize,
    pub already: usize,
    pub no_permission: usize,
    pub skipped: usize,
    pub failed: usize,
}

/// Executes album CRUD & membership mutations against [`ImmichClient`] while
/// enforcing `owner` / `editor` / `viewer` role rules and converging the mirror.
pub struct ImmichAlbumWriter<'a> {
    library: &'a Library,
    client: &'a ImmichClient,
    account_id: String,
    user_id: String,
}

impl<'a> ImmichAlbumWriter<'a> {
    pub fn new(
        library: &'a Library,
        client: &'a ImmichClient,
        account_id: impl Into<String>,
        user_id: impl Into<String>,
    ) -> Self {
        Self {
            library,
            client,
            account_id: account_id.into(),
            user_id: user_id.into(),
        }
    }

    pub fn create_album(&self, name: &str, asset_ids: &[String]) -> Result<AlbumWriteOutcome> {
        let created = self.client.create_album(name, None)?;
        let record = album_record_from_dto(&created, &self.account_id, &self.user_id);
        self.library.upsert_immich_album(&record)?;

        let mut outcome = AlbumWriteOutcome {
            album_id: Some(created.id.clone()),
            album_name: Some(created.album_name.clone()),
            succeeded: 1,
            ..Default::default()
        };
        if !asset_ids.is_empty() {
            let unique = dedup_ids(asset_ids);
            for chunk in unique.chunks(ALBUM_BULK_CHUNK_LIMIT) {
                let rows = self.client.add_assets_to_album(&created.id, chunk)?;
                fold_bulk_rows(&rows, &mut outcome);
            }
            let current = self.client.album_asset_ids(&created.id)?;
            self.library.set_immich_album_assets(&created.id, &current)?;
        }
        Ok(outcome)
    }

    /// Renames an album; refuses if the current user's role is `viewer`.
    pub fn rename_album(&self, album: &ImmichAlbumRecord, new_name: &str) -> Result<AlbumWriteOutcome> {
        let role = ImmichAlbumRole::parse(&album.role);
        if !role.can_mutate_contents() {
            return Err(ImmichError::ViewerRoleMutationRefused {
                album_id: album.id.clone(),
                role: album.role.clone(),
            });
        }
        let updated = self.client.rename_album(&album.id, new_name)?;
        let record = album_record_from_dto(&updated, &self.account_id, &self.user_id);
        self.library.upsert_immich_album(&record)?;
        Ok(AlbumWriteOutcome {
            album_id: Some(updated.id),
            album_name: Some(updated.album_name),
            succeeded: 1,
            ..Default::default()
        })
    }

    /// Deletes an album; refuses unless the current user's role is `owner`.
    pub fn delete_album(&self, album: &ImmichAlbumRecord) -> Result<AlbumWriteOutcome> {
        let role = ImmichAlbumRole::parse(&album.role);
        if !role.can_delete_album() {
            return Err(ImmichError::ViewerRoleMutationRefused {
                album_id: album.id.clone(),
                role: album.role.clone(),
            });
        }
        self.client.delete_album(&album.id)?;
        self.library.set_immich_album_assets(&album.id, &[])?;
        Ok(AlbumWriteOutcome {
            album_id: Some(album.id.clone()),
            album_name: Some(album.name.clone()),
            succeeded: 1,
            ..Default::default()
        })
    }

    /// Adds assets to an album; refuses if the current user's role is `viewer`.
    pub fn add_assets(&self, album: &ImmichAlbumRecord, asset_ids: &[String]) -> Result<AlbumWriteOutcome> {
        let role = ImmichAlbumRole::parse(&album.role);
        if !role.can_mutate_contents() {
            return Err(ImmichError::ViewerRoleMutationRefused {
                album_id: album.id.clone(),
                role: album.role.clone(),
            });
        }
        let mut outcome = AlbumWriteOutcome {
            album_id: Some(album.id.clone()),
            album_name: Some(album.name.clone()),
            ..Default::default()
        };
        let unique = dedup_ids(asset_ids);
        if unique.is_empty() {
            return Ok(outcome);
        }
        for chunk in unique.chunks(ALBUM_BULK_CHUNK_LIMIT) {
            let rows = self.client.add_assets_to_album(&album.id, chunk)?;
            fold_bulk_rows(&rows, &mut outcome);
        }
        let members = self.client.album_asset_ids(&album.id)?;
        self.library.set_immich_album_assets(&album.id, &members)?;
        Ok(outcome)
    }

    /// Removes assets from an album; refuses if the current user's role is `viewer`.
    pub fn remove_assets(&self, album: &ImmichAlbumRecord, asset_ids: &[String]) -> Result<AlbumWriteOutcome> {
        let role = ImmichAlbumRole::parse(&album.role);
        if !role.can_mutate_contents() {
            return Err(ImmichError::ViewerRoleMutationRefused {
                album_id: album.id.clone(),
                role: album.role.clone(),
            });
        }
        let mut outcome = AlbumWriteOutcome {
            album_id: Some(album.id.clone()),
            album_name: Some(album.name.clone()),
            ..Default::default()
        };
        let unique = dedup_ids(asset_ids);
        if unique.is_empty() {
            return Ok(outcome);
        }
        for chunk in unique.chunks(ALBUM_BULK_CHUNK_LIMIT) {
            let rows = self.client.remove_assets_from_album(&album.id, chunk)?;
            fold_bulk_rows(&rows, &mut outcome);
        }
        let members = self.client.album_asset_ids(&album.id)?;
        self.library.set_immich_album_assets(&album.id, &members)?;
        Ok(outcome)
    }
}

/// Looks up mirrored EXIF/asset records by local path without hitting the server.
pub fn lookup_mirrored_metadata(
    library: &Library,
    asset_ids: &[String],
) -> Result<HashMap<String, ImmichAssetRecord>> {
    let mut out = HashMap::with_capacity(asset_ids.len());
    for id in asset_ids {
        if let Some(rec) = library.immich_asset(id)? {
            out.insert(id.clone(), rec);
        }
    }
    Ok(out)
}

fn dedup_ids(ids: &[String]) -> Vec<String> {
    let mut seen = HashSet::with_capacity(ids.len());
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if seen.insert(id.as_str()) {
            out.push(id.clone());
        }
    }
    out
}

fn fold_bulk_rows(rows: &[ImmichBulkAssetResultDto], outcome: &mut AlbumWriteOutcome) {
    for row in rows {
        if row.success {
            outcome.succeeded += 1;
        } else {
            match row.error.as_deref() {
                Some("duplicate" | "not_found") => outcome.already += 1,
                Some("no_permission") => outcome.no_permission += 1,
                _ => outcome.failed += 1,
            }
        }
    }
}
