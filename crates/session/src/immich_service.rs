//! Headless Immich integration service for `mirume-session`:
//! - Keychain / pluggable [`SecretStore`] (`KeyringSecretStore` in prod, `MemorySecretStore` in tests)
//! - Connection testing (`ImmichClient::validate_connection`)
//! - Library / album / bin mirror sync (`ImmichMirror`)
//! - External Libraries path mapping & `"Find Mine"` (`ImmichPathMapper`, `discover_local_mounts`)
//! - Non-destructive `__edit` render publishing (`ImmichEditPublisher` through `WriteGate`)
//! - Soft-trash-only Immich Bin (`trash_assets_checked` -> `force: false`, NEVER permanent delete!)

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mirume_core::CommandError;
use mirume_db::immich::{ImmichAccountRecord, ImmichAlbumRecord, ImmichPathMappingRecord};
use mirume_develop::TileImage;
use mirume_fsio::write::WriteGate;
use mirume_immich::{
    AlbumWriteOutcome, DEFAULT_SYNC_INTERVAL_SECS, DiscoveredMapping, ExternalPathMapping, ImmichAbout,
    ImmichAlbumWriter, ImmichClient, ImmichEditPublisher, ImmichError, ImmichMirror, ImmichPathMapper,
    ImmichPreviewResolver, ImmichUserDto, PublishCandidate, PublishConfig, PublishOutcome, ResolvedPreview,
    SecretStore, SyncReport, discover_local_mounts,
};

use crate::{Session, SessionHandles, db_error};

/// Parameters saved from Settings -> Immich.
#[derive(Clone, Debug)]
pub struct ImmichConfigInput {
    pub account_id: String,
    pub server_url: String,
    pub api_key: Option<String>,
    pub path_mappings: Vec<(String, PathBuf)>,
}

impl Session {
    pub fn set_immich_secret_store(&mut self, store: Arc<dyn SecretStore>) {
        self.immich_secrets = store;
    }

    pub fn immich_secret_store(&self) -> &Arc<dyn SecretStore> {
        &self.immich_secrets
    }

    pub fn immich_has_saved_key(&self, account_id: &str) -> bool {
        self.immich_secrets.get_api_key(account_id).ok().flatten().is_some()
    }

    /// Saves Immich server URL, path mappings (in SQLite), and API key (strictly in [`SecretStore`],
    /// never in SQLite).
    pub fn immich_save_config(&mut self, cfg: &ImmichConfigInput) -> Result<ImmichAccountRecord, CommandError> {
        self.handles().immich_save_config(cfg)
    }

    pub fn immich_client_for(&self, account_id: &str) -> Result<ImmichClient, CommandError> {
        self.handles().immich_client_for(account_id)
    }

    /// Tests connectivity against an Immich server (using explicit `api_key` or the saved secret).
    pub fn immich_test_connection(
        &mut self,
        account_id: &str,
        server_url: &str,
        api_key: Option<&str>,
    ) -> Result<(ImmichAbout, ImmichUserDto), CommandError> {
        let key = match api_key.map(str::trim).filter(|k| !k.is_empty()) {
            Some(k) => k.to_owned(),
            None => self
                .immich_secrets
                .get_api_key(account_id)
                .map_err(|e| CommandError::Failed(e.to_string()))?
                .ok_or_else(|| CommandError::Failed("Immich API key is required".into()))?,
        };
        let client = ImmichClient::new(server_url, key).map_err(|e| CommandError::Failed(e.to_string()))?;
        let (about, user) = client.validate_connection().map_err(|e| CommandError::Failed(e.to_string()))?;
        let normalized_url = server_url.trim().trim_end_matches('/').to_owned();
        let existing = self
            .library
            .immich_accounts()
            .map_err(db_error)?
            .into_iter()
            .find(|a| a.id == account_id);
        let preserve_watermarks = existing.as_ref().is_some_and(|ex| {
            ex.server_url == normalized_url && (ex.user_id.is_empty() || ex.user_id == user.id)
        });
        let account = ImmichAccountRecord {
            id: account_id.to_owned(),
            server_url: normalized_url,
            user_id: user.id.clone(),
            display_name: if user.name.trim().is_empty() {
                user.email.clone().unwrap_or_else(|| "Immich".to_owned())
            } else {
                user.name.clone()
            },
            is_admin: about.is_admin,
            last_sync_at: if preserve_watermarks {
                existing.as_ref().and_then(|a| a.last_sync_at)
            } else {
                None
            },
            last_asset_updated_at: if preserve_watermarks {
                existing.as_ref().and_then(|a| a.last_asset_updated_at)
            } else {
                None
            },
        };
        self.library.upsert_immich_account(&account).map_err(db_error)?;
        self.bump_revision();
        Ok((about, user))
    }

    /// Runs a full/delta [`ImmichMirror`] sync into SQLite.
    pub fn immich_sync_now(&mut self, account_id: &str) -> Result<SyncReport, CommandError> {
        let client = self.immich_client_for(account_id)?;
        let mirror = ImmichMirror::new(&self.library, &client, account_id);
        let report = mirror.sync().map_err(|e| CommandError::Failed(e.to_string()))?;
        self.bump_revision();
        Ok(report)
    }

    /// Builds an [`ImmichPathMapper`] from saved path mappings for `account_id`.
    pub fn immich_path_mapper(&self, account_id: &str) -> Result<ImmichPathMapper, CommandError> {
        let rows = self.library.immich_path_mappings(account_id).map_err(db_error)?;
        let mappings: Vec<ExternalPathMapping> = rows
            .into_iter()
            .map(|r| {
                if r.kind == "mediaRoot" {
                    ExternalPathMapping::media_root(r.server_prefix, r.local_prefix)
                } else {
                    ExternalPathMapping::external(r.server_prefix, r.local_prefix, r.library_id)
                }
            })
            .collect();
        Ok(ImmichPathMapper::new(&mappings))
    }

    /// Runs `"Find Mine"` auto-discovery (`discover_local_mounts`) against `candidate_roots`
    /// (falling back to the session's library roots if empty).
    pub fn immich_find_my_mappings(
        &self,
        account_id: &str,
        candidate_roots: &[PathBuf],
    ) -> Result<Vec<DiscoveredMapping>, CommandError> {
        self.handles().immich_find_my_mappings(account_id, candidate_roots)
    }

    /// Soft-trashes Immich assets strictly via `trash_assets_checked` (`force: false` —
    /// NEVER permanently deletes originals on the Immich server!).
    pub fn immich_soft_trash_assets(&self, account_id: &str, asset_ids: &[String]) -> Result<(), CommandError> {
        let client = self.immich_client_for(account_id)?;
        client.trash_assets_checked(asset_ids).map_err(|e| CommandError::Failed(e.to_string()))
    }

    /// Publishes a non-destructive `__edit` render into `config.edits_root` strictly via [`WriteGate`].
    pub fn immich_publish_edit(
        &self,
        account_id: &str,
        candidate: &PublishCandidate,
        tiles: &TileImage,
        config: &PublishConfig,
    ) -> Result<PublishOutcome, CommandError> {
        self.handles().immich_publish_edit(account_id, candidate, tiles, config)
    }

    // ---- Fast Immich Scope Queries, Sync Due Check, 1440px Previews & Two-Way Albums ----

    pub fn immich_all_file_keys(&self) -> HashSet<i64> {
        self.library.immich_all_file_keys()
    }

    pub fn immich_album_file_keys(&self, album_id: &str) -> HashSet<i64> {
        self.library.immich_album_file_keys(album_id)
    }

    pub fn immich_trashed_file_keys(&self) -> HashSet<i64> {
        self.library.immich_trashed_file_keys()
    }

    /// Returns `true` when at least one configured Immich account has a saved API key
    /// and its last sync was more than 15 minutes ago (`DEFAULT_SYNC_INTERVAL_SECS`) or never ran.
    pub fn is_immich_sync_due(&self) -> bool {
        let Ok(accounts) = self.library.immich_accounts() else {
            return false;
        };
        let now_secs = mirume_db::now();
        accounts.iter().any(|acc| {
            !acc.server_url.trim().is_empty()
                && self.immich_has_saved_key(&acc.id)
                && acc
                    .last_sync_at
                    .is_none_or(|last| (now_secs - last) >= DEFAULT_SYNC_INTERVAL_SECS as f64)
        })
    }

    /// Resolves a fast 1440px Immich preview for `file_key` (tier 1: local `thumbs.sqlite`,
    /// tier 2: mounted NAS `thumbs_root` via `SourceFs`, tier 3: server HTTP preview fallback).
    pub fn immich_resolve_preview(&self, file_key: i64) -> Result<Option<ResolvedPreview>, CommandError> {
        let Some(asset) = self.library.immich_asset_for_file_key(file_key).map_err(db_error)? else {
            return Ok(None);
        };
        let client = self.immich_client_for(&asset.account_id).ok();
        let resolver = ImmichPreviewResolver::new(&self.library, &*self.fs);
        match resolver.resolve_preview(&asset.asset_id, client.as_ref(), Some(&self.thumbs), Some(file_key)) {
            Ok(preview) => Ok(Some(preview)),
            Err(ImmichError::NotFound) => Ok(None),
            Err(e) => Err(CommandError::Failed(e.to_string())),
        }
    }

    fn immich_account_and_client(&self, account_id: &str) -> Result<(ImmichAccountRecord, ImmichClient), CommandError> {
        let account = self
            .library
            .immich_accounts()
            .map_err(db_error)?
            .into_iter()
            .find(|a| a.id == account_id)
            .ok_or_else(|| CommandError::Failed(format!("Immich account '{account_id}' not configured")))?;
        let client = self.immich_client_for(account_id)?;
        Ok((account, client))
    }

    fn immich_album_checked(&self, account_id: &str, album_id: &str) -> Result<ImmichAlbumRecord, CommandError> {
        let album = self
            .library
            .immich_album(album_id)
            .map_err(db_error)?
            .ok_or_else(|| CommandError::Failed(format!("Immich album '{album_id}' not found")))?;
        if album.account_id != account_id {
            return Err(CommandError::Failed(format!(
                "Immich album '{album_id}' does not belong to account '{account_id}'"
            )));
        }
        Ok(album)
    }

    /// Creates a server-side Immich album and mirrors it locally via [`ImmichAlbumWriter`].
    pub fn immich_create_album(
        &mut self,
        account_id: &str,
        name: &str,
        asset_ids: &[String],
    ) -> Result<AlbumWriteOutcome, CommandError> {
        let (account, client) = self.immich_account_and_client(account_id)?;
        let writer = ImmichAlbumWriter::new(&self.library, &client, account_id, &account.user_id);
        let out = writer
            .create_album(name, asset_ids)
            .map_err(|e| CommandError::Failed(e.to_string()))?;
        self.bump_revision();
        Ok(out)
    }

    /// Creates a server-side Immich album populated from local `file_keys` linked to Immich assets.
    pub fn immich_create_album_from_files(
        &mut self,
        account_id: &str,
        name: &str,
        file_keys: &[i64],
    ) -> Result<AlbumWriteOutcome, CommandError> {
        let asset_ids = self
            .library
            .immich_asset_ids_for_file_keys(account_id, file_keys)
            .map_err(db_error)?;
        self.immich_create_album(account_id, name, &asset_ids)
    }

    /// Adds Immich `asset_ids` to `album_id` (refusing `viewer`-role shared albums).
    pub fn immich_add_to_album(
        &mut self,
        account_id: &str,
        album_id: &str,
        asset_ids: &[String],
    ) -> Result<AlbumWriteOutcome, CommandError> {
        let (account, client) = self.immich_account_and_client(account_id)?;
        let album = self.immich_album_checked(account_id, album_id)?;
        let writer = ImmichAlbumWriter::new(&self.library, &client, account_id, &account.user_id);
        let out = writer
            .add_assets(&album, asset_ids)
            .map_err(|e| CommandError::Failed(e.to_string()))?;
        self.bump_revision();
        Ok(out)
    }

    /// Adds local `file_keys` (resolved to their linked Immich `asset_id`s) to `album_id`.
    pub fn immich_add_files_to_album(
        &mut self,
        account_id: &str,
        album_id: &str,
        file_keys: &[i64],
    ) -> Result<AlbumWriteOutcome, CommandError> {
        let asset_ids = self
            .library
            .immich_asset_ids_for_file_keys(account_id, file_keys)
            .map_err(db_error)?;
        self.immich_add_to_album(account_id, album_id, &asset_ids)
    }

    /// Removes Immich `asset_ids` from `album_id` (refusing `viewer`-role shared albums).
    pub fn immich_remove_from_album(
        &mut self,
        account_id: &str,
        album_id: &str,
        asset_ids: &[String],
    ) -> Result<AlbumWriteOutcome, CommandError> {
        let (account, client) = self.immich_account_and_client(account_id)?;
        let album = self.immich_album_checked(account_id, album_id)?;
        let writer = ImmichAlbumWriter::new(&self.library, &client, account_id, &account.user_id);
        let out = writer
            .remove_assets(&album, asset_ids)
            .map_err(|e| CommandError::Failed(e.to_string()))?;
        self.bump_revision();
        Ok(out)
    }

    /// Removes local `file_keys` (resolved to their linked Immich `asset_id`s) from `album_id`.
    pub fn immich_remove_files_from_album(
        &mut self,
        account_id: &str,
        album_id: &str,
        file_keys: &[i64],
    ) -> Result<AlbumWriteOutcome, CommandError> {
        let asset_ids = self
            .library
            .immich_asset_ids_for_file_keys(account_id, file_keys)
            .map_err(db_error)?;
        self.immich_remove_from_album(account_id, album_id, &asset_ids)
    }

    /// Renames a server-side Immich album via [`ImmichAlbumWriter`].
    pub fn immich_rename_album(
        &mut self,
        account_id: &str,
        album_id: &str,
        new_name: &str,
    ) -> Result<AlbumWriteOutcome, CommandError> {
        let (account, client) = self.immich_account_and_client(account_id)?;
        let album = self.immich_album_checked(account_id, album_id)?;
        let writer = ImmichAlbumWriter::new(&self.library, &client, account_id, &account.user_id);
        let out = writer
            .rename_album(&album, new_name)
            .map_err(|e| CommandError::Failed(e.to_string()))?;
        self.bump_revision();
        Ok(out)
    }

    /// Deletes a server-side Immich album (owner-only) via [`ImmichAlbumWriter`].
    pub fn immich_delete_album(&mut self, account_id: &str, album_id: &str) -> Result<AlbumWriteOutcome, CommandError> {
        let (account, client) = self.immich_account_and_client(account_id)?;
        let album = self.immich_album_checked(account_id, album_id)?;
        let writer = ImmichAlbumWriter::new(&self.library, &client, account_id, &account.user_id);
        let out = writer
            .delete_album(&album)
            .map_err(|e| CommandError::Failed(e.to_string()))?;
        let _ = self.library.delete_immich_album_record(album_id);
        self.bump_revision();
        Ok(out)
    }
}

impl SessionHandles {
    pub fn immich_save_config(&self, cfg: &ImmichConfigInput) -> Result<ImmichAccountRecord, CommandError> {
        if let Some(key) = cfg.api_key.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
            self.immich_secrets
                .set_api_key(&cfg.account_id, key)
                .map_err(|e| CommandError::Failed(format!("save Immich key: {e}")))?;
        }
        let existing = self
            .library
            .immich_accounts()
            .map_err(db_error)?
            .into_iter()
            .find(|a| a.id == cfg.account_id);
        let account = ImmichAccountRecord {
            id: cfg.account_id.clone(),
            server_url: cfg.server_url.trim().trim_end_matches('/').to_owned(),
            user_id: existing.as_ref().map_or_else(String::new, |a| a.user_id.clone()),
            display_name: existing
                .as_ref()
                .map_or_else(|| "Immich".to_owned(), |a| a.display_name.clone()),
            is_admin: existing.as_ref().is_some_and(|a| a.is_admin),
            last_sync_at: existing.as_ref().and_then(|a| a.last_sync_at),
            last_asset_updated_at: existing.as_ref().and_then(|a| a.last_asset_updated_at),
        };
        self.library.upsert_immich_account(&account).map_err(db_error)?;
        let existing_mappings: HashMap<String, ImmichPathMappingRecord> = self
            .library
            .immich_path_mappings(&cfg.account_id)
            .map_err(db_error)?
            .into_iter()
            .map(|m| (m.server_prefix.clone(), m))
            .collect();
        let mut kept_prefixes: HashSet<String> = HashSet::new();
        for (server_prefix, local_prefix) in &cfg.path_mappings {
            let trimmed_prefix = server_prefix.trim();
            if !trimmed_prefix.is_empty() {
                kept_prefixes.insert(trimmed_prefix.to_owned());
                let prev = existing_mappings.get(trimmed_prefix);
                let kind = prev.map_or_else(|| "external".to_owned(), |m| m.kind.clone());
                let library_id = prev.and_then(|m| m.library_id.clone());
                self.library
                    .upsert_immich_path_mapping(&ImmichPathMappingRecord {
                        account_id: cfg.account_id.clone(),
                        server_prefix: trimmed_prefix.to_owned(),
                        local_prefix: local_prefix.to_string_lossy().into_owned(),
                        library_id,
                        kind,
                    })
                    .map_err(db_error)?;
            }
        }
        for old_prefix in existing_mappings.keys() {
            if !kept_prefixes.contains(old_prefix) {
                self.library
                    .delete_immich_path_mapping(&cfg.account_id, old_prefix)
                    .map_err(db_error)?;
            }
        }
        self.bump_revision();
        Ok(account)
    }

    pub fn immich_client_for(&self, account_id: &str) -> Result<ImmichClient, CommandError> {
        let account = self
            .library
            .immich_accounts()
            .map_err(db_error)?
            .into_iter()
            .find(|a| a.id == account_id)
            .ok_or_else(|| CommandError::Failed(format!("Immich account '{account_id}' not configured")))?;
        let key = self
            .immich_secrets
            .get_api_key(account_id)
            .map_err(|e| CommandError::Failed(format!("read Immich key: {e}")))?
            .ok_or_else(|| CommandError::Failed("Immich API key is not saved".into()))?;
        ImmichClient::new(&account.server_url, key).map_err(|e| CommandError::Failed(e.to_string()))
    }

    pub fn immich_find_my_mappings(
        &self,
        account_id: &str,
        candidate_roots: &[PathBuf],
    ) -> Result<Vec<DiscoveredMapping>, CommandError> {
        let sample_paths: Vec<String> = self
            .library
            .read(|c| {
                let mut st = c.prepare_cached(
                    "SELECT original_path FROM immich_asset WHERE account_id = ?1 LIMIT 64",
                )?;
                let rows = st.query_map([account_id], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
                Ok(rows)
            })
            .unwrap_or_default();
        let roots_to_scan: Vec<PathBuf> = if candidate_roots.is_empty() {
            self.library
                .roots()
                .unwrap_or_default()
                .into_iter()
                .map(|r| PathBuf::from(r.path))
                .collect()
        } else {
            candidate_roots.to_vec()
        };
        Ok(discover_local_mounts(&roots_to_scan, &sample_paths, &*self.fs))
    }

    pub fn immich_publish_edit(
        &self,
        account_id: &str,
        candidate: &PublishCandidate,
        tiles: &TileImage,
        config: &PublishConfig,
    ) -> Result<PublishOutcome, CommandError> {
        let roots: Vec<PathBuf> = self
            .library
            .roots()
            .unwrap_or_default()
            .into_iter()
            .map(|r| PathBuf::from(r.path))
            .collect();
        let gate = WriteGate::new();
        for root in &roots {
            let _ = gate.protect(root);
        }
        if !config.edits_root.exists() {
            gate.allow(&config.edits_root)
                .map_err(|e| CommandError::Failed(format!("edits_root refused: {e}")))?;
            gate.create_allowed_root(&config.edits_root)
                .map_err(|e| CommandError::Failed(e.to_string()))?;
        }
        gate.allow_immich_edits_root(&config.edits_root)
            .map_err(|e| CommandError::Failed(format!("edits_root refused: {e}")))?;
        let client = self.immich_client_for(account_id).ok();
        let data_folders: Vec<PathBuf> = self
            .library
            .path()
            .and_then(|p| p.parent())
            .map(|p| vec![p.to_path_buf()])
            .unwrap_or_default();
        let publisher = ImmichEditPublisher::new(
            &self.library,
            client.as_ref(),
            account_id,
            config.clone(),
            roots,
            data_folders,
        );
        publisher
            .publish_tile_image(candidate, tiles, &gate, None)
            .map_err(|e| CommandError::Failed(e.to_string()))
    }
}

/// Checks if a path lies inside an Immich-managed root marker (`.immich`).
pub fn is_under_immich_marker(path: &Path) -> bool {
    let mut cur = Some(path);
    for _ in 0..32 {
        let Some(d) = cur else { break };
        if d.join(".immich").is_file() {
            return true;
        }
        cur = d.parent();
    }
    false
}
