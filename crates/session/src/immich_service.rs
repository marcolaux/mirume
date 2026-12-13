//! Headless Immich integration service for `mirume-session`:
//! - Keychain / pluggable [`SecretStore`] (`KeyringSecretStore` in prod, `MemorySecretStore` in tests)
//! - Connection testing (`ImmichClient::validate_connection`)
//! - Library / album / bin mirror sync (`ImmichMirror`)
//! - External Libraries path mapping & `"Find Mine"` (`ImmichPathMapper`, `discover_local_mounts`)
//! - Non-destructive `__edit` render publishing (`ImmichEditPublisher` through `WriteGate`)
//! - Soft-trash-only Immich Bin (`trash_assets_checked` -> `force: false`, NEVER permanent delete!)

use std::path::{Path, PathBuf};
use std::sync::Arc;

use mirume_core::CommandError;
use mirume_db::immich::{ImmichAccountRecord, ImmichPathMappingRecord};
use mirume_develop::TileImage;
use mirume_fsio::write::WriteGate;
use mirume_immich::{
    DiscoveredMapping, ExternalPathMapping, ImmichAbout, ImmichClient, ImmichEditPublisher, ImmichMirror,
    ImmichPathMapper, ImmichUserDto, PublishCandidate, PublishConfig, PublishOutcome, SecretStore, SyncReport,
    discover_local_mounts,
};

use crate::{Session, db_error};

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
        for (server_prefix, local_prefix) in &cfg.path_mappings {
            if !server_prefix.trim().is_empty() {
                self.library
                    .upsert_immich_path_mapping(&ImmichPathMappingRecord {
                        account_id: cfg.account_id.clone(),
                        server_prefix: server_prefix.trim().to_owned(),
                        local_prefix: local_prefix.to_string_lossy().into_owned(),
                        library_id: None,
                        kind: "external".to_owned(),
                    })
                    .map_err(db_error)?;
            }
        }
        self.revision += 1;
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
        let account = ImmichAccountRecord {
            id: account_id.to_owned(),
            server_url: server_url.trim().trim_end_matches('/').to_owned(),
            user_id: user.id.clone(),
            display_name: if user.name.trim().is_empty() {
                user.email.clone().unwrap_or_else(|| "Immich".to_owned())
            } else {
                user.name.clone()
            },
            is_admin: false,
            last_sync_at: None,
            last_asset_updated_at: None,
        };
        self.library.upsert_immich_account(&account).map_err(db_error)?;
        self.revision += 1;
        Ok((about, user))
    }

    /// Runs a full/delta [`ImmichMirror`] sync into SQLite.
    pub fn immich_sync_now(&mut self, account_id: &str) -> Result<SyncReport, CommandError> {
        let client = self.immich_client_for(account_id)?;
        let mirror = ImmichMirror::new(&self.library, &client, account_id);
        let report = mirror.sync().map_err(|e| CommandError::Failed(e.to_string()))?;
        self.revision += 1;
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
            self.roots.clone()
        } else {
            candidate_roots.to_vec()
        };
        Ok(discover_local_mounts(&roots_to_scan, &sample_paths, &*self.fs))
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
        let gate = WriteGate::new();
        for root in &self.roots {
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
            self.roots.clone(),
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
