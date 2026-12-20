use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;
use mirume_core::team::{TeamPath, TeamPresenceItem, TeamRootId};
use mirume_core::catalog;
use mirume_immich::{ImmichClient, ImmichMirror, PublishCandidate, PublishConfig, PublishFormat, SyncPhase};
use mirume_session::ImmichConfigInput;
use mirume_ui::chrome::{Action, SidebarScope, WindowUi};
use winit::window::WindowId;

use crate::App;
use crate::events::UserEvent;
use crate::lookup_immich_api_key;
use crate::logging;
use crate::wave3_actions::decode_item_pixels;
use crate::workspace::primary_immich_account;

impl App {
    pub(crate) fn handle_immich_team_action(&mut self, id: WindowId, action: Action) {
        match action {
            Action::ImmichSaveConfig { server_url, api_key, publish_edits, edits_root, path_mappings } => {
                let account_id = self.active_immich_account_id();
                let provided_key = api_key.as_deref().is_some_and(|k| !k.trim().is_empty());
                let cfg = ImmichConfigInput {
                    account_id: account_id.clone(),
                    server_url: server_url.clone(),
                    api_key,
                    path_mappings: path_mappings.clone(),
                };
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.immich_settings.status = Some("Saving Immich configuration…".to_owned());
                    win.dirty = true;
                }
                if let Some(sw) = self.settings_window.as_mut() {
                    sw.ui.immich_settings.status = Some("Saving Immich configuration…".to_owned());
                    sw.dirty = true;
                }
                let handles = self.session_handles.clone();
                let secrets = Arc::clone(&self.immich_secrets);
                let library = Arc::clone(&self.library);
                let client_cache = Arc::clone(&self.immich_client_cache);
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new().name("mirume-immich-save".into()).spawn(move || {
                    let res = handles.immich_save_config(&cfg);
                    *client_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    let has_saved_key =
                        lookup_immich_api_key(&*secrets, &library, &account_id, &server_url)
                            .ok()
                            .flatten()
                            .is_some();
                    let result = match res {
                        Ok(_) => {
                            logging::info(
                                "immich",
                                format!(
                                    "saved config account={} url={} provided_key={} has_saved_key={} mappings={}",
                                    account_id,
                                    server_url,
                                    provided_key,
                                    has_saved_key,
                                    path_mappings.len()
                                ),
                            );
                            Ok(())
                        }
                        Err(e) => {
                            logging::error(
                                "immich",
                                format!("save config failed account={} url={}: {e}", account_id, server_url),
                            );
                            Err(e.to_string())
                        }
                    };
                    let _ = proxy.send_event(UserEvent::ImmichConfigSaved {
                        window: id,
                        server_url,
                        publish_edits,
                        edits_root,
                        path_mappings,
                        has_saved_key,
                        result,
                    });
                });
            }

            Action::ImmichTestConnection => {
                let account_id = self.active_immich_account_id();
                let (server_url, key_opt) = self
                    .settings_window
                    .as_ref()
                    .map(|sw| {
                        let draft = sw.ui.immich_settings.api_key_draft.trim().to_owned();
                        (sw.ui.immich_settings.server_url.clone(), (!draft.is_empty()).then_some(draft))
                    })
                    .or_else(|| {
                        self.windows.get(&id).map(|w| {
                            let draft = w.ui.immich_settings.api_key_draft.trim().to_owned();
                            (w.ui.immich_settings.server_url.clone(), (!draft.is_empty()).then_some(draft))
                        })
                    })
                    .unwrap_or_default();
                let library = Arc::clone(&self.library);
                let secrets = Arc::clone(&self.immich_secrets);
                let client_cache = Arc::clone(&self.immich_client_cache);
                let proxy = self.proxy.clone();
                logging::info(
                    "immich",
                    format!(
                        "testing connection account={} url={} using_draft_key={}",
                        account_id,
                        server_url,
                        key_opt.is_some()
                    ),
                );
                let _ = std::thread::Builder::new().name("mirume-immich-test".into()).spawn(move || {
                    let t0 = Instant::now();
                    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<(String, String), String> {
                        let key = match key_opt.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
                            Some(k) => k.to_owned(),
                            None => lookup_immich_api_key(&*secrets, &library, &account_id, &server_url)
                                .map_err(|e| format!("read Keychain API key: {e}"))?
                                .ok_or_else(|| "Immich API key is required".to_owned())?,
                        };
                        let client = ImmichClient::new(&server_url, key).map_err(|e| e.to_string())?;
                        let (about, user) = client.validate_connection().map_err(|e| e.to_string())?;
                        let normalized_url = server_url.trim().trim_end_matches('/').to_owned();
                        let existing = library
                            .immich_accounts()
                            .map_err(|e| e.to_string())?
                            .into_iter()
                            .find(|a| a.id == account_id);
                        let preserve_watermarks = existing.as_ref().is_some_and(|ex| {
                            ex.server_url == normalized_url && (ex.user_id.is_empty() || ex.user_id == user.id)
                        });
                        let display_name = if user.name.trim().is_empty() {
                            user.email.clone().unwrap_or_else(|| "Immich".to_owned())
                        } else {
                            user.name.clone()
                        };
                        let account = mirume_db::ImmichAccountRecord {
                            id: account_id.clone(),
                            server_url: normalized_url,
                            user_id: user.id.clone(),
                            display_name: display_name.clone(),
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
                        library.upsert_immich_account(&account).map_err(|e| e.to_string())?;
                        *client_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        Ok((
                            format!(
                                "Connected as {} (Immich {}.{}.{})",
                                display_name, about.version.major, about.version.minor, about.version.patch
                            ),
                            format!(
                                "user_id={} admin={} version={}.{}.{}",
                                user.id, about.is_admin, about.version.major, about.version.minor, about.version.patch
                            ),
                        ))
                    }));
                    let (connected, status) = match outcome {
                        Ok(Ok((msg, detail))) => {
                            logging::info(
                                "immich",
                                format!("connection test ok in {:.2}s ({detail})", t0.elapsed().as_secs_f64()),
                            );
                            (Some(true), msg)
                        }
                        Ok(Err(e)) => {
                            logging::error(
                                "immich",
                                format!("connection test failed in {:.2}s: {e}", t0.elapsed().as_secs_f64()),
                            );
                            (Some(false), format!("Connection failed: {e}"))
                        }
                        Err(_) => {
                            logging::error("immich", "connection test panicked (see PANIC entry above)");
                            (Some(false), "Connection failed: internal panic (see log)".to_owned())
                        }
                    };
                    let _ = proxy.send_event(UserEvent::ImmichStatus {
                        window: Some(id),
                        connected,
                        status,
                        refresh: true,
                    });
                });
            }

            Action::ImmichSyncNow => {
                self.spawn_immich_sync(Some(id), "manual");
            }

            Action::ImmichFindMyMappings => {
                let account_id = self.active_immich_account_id();
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.immich_settings.status = Some("Scanning local mounts…".to_owned());
                    win.dirty = true;
                }
                if let Some(sw) = self.settings_window.as_mut() {
                    sw.ui.immich_settings.status = Some("Scanning local mounts…".to_owned());
                    sw.dirty = true;
                }
                let handles = self.session_handles.clone();
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new().name("mirume-immich-map".into()).spawn(move || {
                    let discovered: Vec<(String, PathBuf)> = handles
                        .immich_find_my_mappings(&account_id, &[])
                        .unwrap_or_default()
                        .into_iter()
                        .map(|d| (d.mapping.server_prefix, PathBuf::from(d.mapping.local_prefix)))
                        .collect();
                    logging::info(
                        "immich",
                        format!("find-mine account={} discovered={} mappings", account_id, discovered.len()),
                    );
                    let _ = proxy.send_event(UserEvent::ImmichMappingsDiscovered {
                        window: id,
                        discovered,
                    });
                });
            }

            Action::ImmichPublishSelectedEdits => {
                let sw_edits_root = self
                    .settings_window
                    .as_ref()
                    .and_then(|sw| sw.ui.immich_settings.edits_root.clone());
                let info = self.windows.get(&id).and_then(|w| {
                    let items = w.selected_items_cloned();
                    (!items.is_empty()).then_some((sw_edits_root.or_else(|| w.ui.immich_settings.edits_root.clone()), items))
                });
                if let Some((configured_edits_root, items)) = info {
                    let root_map: HashMap<i64, PathBuf> = self
                        .snapshot
                        .sidebar_data
                        .roots
                        .iter()
                        .map(|r| (r.key, r.path.clone()))
                        .collect();
                    let edits_root = configured_edits_root.or_else(|| {
                        items
                            .first()
                            .and_then(|it| {
                                root_map
                                    .get(&it.root_key)
                                    .map(|rp| rp.parent().unwrap_or(rp.as_path()).join("__edit"))
                            })
                            .or_else(|| {
                                self.snapshot
                                    .sidebar_data
                                    .roots
                                    .first()
                                    .map(|r| r.path.parent().unwrap_or(r.path.as_path()).join("__edit"))
                            })
                    });
                    if let Some(edits_root) = edits_root {
                        let mut jobs = Vec::new();
                        for item in items {
                            let Some(root_path) = root_map.get(&item.root_key).cloned() else {
                                continue;
                            };
                            let (master_key, copy_id, copy_num) = self.snapshot.resolve_item_target(item.key);
                            let recipe = self.item_recipe(item.key);
                            if recipe.is_identity() {
                                continue;
                            }
                            jobs.push((
                                item,
                                root_path,
                                master_key,
                                copy_id.unwrap_or_default().to_owned(),
                                copy_num.max(0) as u32,
                                recipe,
                            ));
                        }
                        let (activity_id, _) = self.begin_activity(
                            "Publish Immich Edits",
                            format!("Publishing {} edited file(s)…", jobs.len()),
                            false,
                        );
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.ui.immich_settings.status = Some(format!("Publishing {} __edit renders…", jobs.len()));
                            win.dirty = true;
                        }
                        let publish_account_id = self.active_immich_account_id();
                        let fs = Arc::clone(&self.fs);
                        let handles = self.session_handles.clone();
                        let proxy = self.proxy.clone();
                        let _ = std::thread::Builder::new().name("mirume-immich-pub".into()).spawn(move || {
                            let cfg = PublishConfig {
                                edits_root,
                                enabled: true,
                                paused: false,
                                format: PublishFormat::Jpeg,
                                rest_seconds: 0.0,
                                library_id: None,
                            };
                            let total = jobs.len();
                            let mut published = 0usize;
                            let mut last_err = None;
                            for (idx, (item, root_path, master_key, copy_id, copy_number, recipe)) in jobs.into_iter().enumerate() {
                                let Ok((w, h, _, rgba)) = decode_item_pixels(&*fs, &item, u32::MAX) else {
                                    continue;
                                };
                                let tiles = mirume_develop::TileImage::from_rgba8_srgb(w, h, &rgba);
                                let cand = PublishCandidate {
                                    file_id: master_key.to_string(),
                                    copy_id,
                                    copy_number,
                                    root_path,
                                    relative_path: item.rel_path.clone(),
                                    original_immich_asset_id: None,
                                    recipe_hash: recipe.content_hash(),
                                    recipe,
                                };
                                let res = handles.immich_publish_edit(&publish_account_id, &cand, &tiles, &cfg);
                                match res {
                                    Ok(_) => published += 1,
                                    Err(e) => {
                                        logging::error("immich", format!("publish edit failed: {e}"));
                                        last_err = Some(e.to_string());
                                    }
                                }
                                let _ = proxy.send_event(UserEvent::ActivityUpdate {
                                    id: activity_id,
                                    title: "Publish Immich Edits".to_owned(),
                                    detail: format!("{} / {} published", idx + 1, total),
                                    fraction: (total > 0).then_some((idx + 1) as f32 / total as f32),
                                    finished: false,
                                });
                            }
                            let _ = proxy.send_event(UserEvent::ImmichPublishFinished {
                                window: id,
                                activity_id,
                                published,
                                last_err,
                            });
                        });
                    } else {
                        let msg = "No edits folder configured or source root available".to_owned();
                        if let Some(win) = self.windows.get_mut(&id) {
                            win.ui.immich_settings.status = Some(msg.clone());
                            win.dirty = true;
                        }
                        if let Some(sw) = self.settings_window.as_mut() {
                            sw.ui.immich_settings.status = Some(msg);
                            sw.dirty = true;
                        }
                    }
                }
            }

            Action::TeamCreate { name, author } => {
                if let Some(folder) = rfd::FileDialog::new().set_title(self.tr.t("team-create")).pick_folder() {
                    let team_name = if name.trim().is_empty() { "Team".to_owned() } else { name.trim().to_owned() };
                    let who = if author.trim().is_empty() { "Member".to_owned() } else { author.trim().to_owned() };
                    self.spawn_session_job(vec![(
                        catalog::TEAM_CREATE,
                        vec![folder.to_string_lossy().into_owned(), team_name, who],
                    )]);
                }
            }

            Action::TeamJoin { author } => {
                if let Some(folder) = rfd::FileDialog::new().set_title(self.tr.t("team-join")).pick_folder() {
                    let who = if author.trim().is_empty() { "Member".to_owned() } else { author.trim().to_owned() };
                    self.spawn_session_job(vec![(
                        catalog::TEAM_JOIN,
                        vec![folder.to_string_lossy().into_owned(), who],
                    )]);
                }
            }

            Action::TeamAddRoot => {
                if let Some(folder) = rfd::FileDialog::new().set_title(self.tr.t("team-add-root")).pick_folder() {
                    let label = folder
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "Root".to_owned());
                    self.spawn_session_job(vec![(
                        catalog::TEAM_ADD_ROOT,
                        vec![folder.to_string_lossy().into_owned(), label],
                    )]);
                }
            }

            Action::TeamSync => {
                self.spawn_session_job(vec![(catalog::TEAM_SYNC, vec![])]);
            }

            Action::TeamToggleClaim => {
                let scope_key = self
                    .windows
                    .get(&id)
                    .and_then(|w| match &w.tab().scope {
                        SidebarScope::Root(rk) => Some(format!("root:{rk}")),
                        SidebarScope::Folder { root_key, rel_prefix } => {
                            Some(format!("folder:{root_key}:{rel_prefix}"))
                        }
                        SidebarScope::Album(ak) => Some(format!("album:{ak}")),
                        _ => None,
                    })
                    .or_else(|| self.team_reviews.first().map(|r| r.scope_key.clone()))
                    .or_else(|| {
                        self.team_shared_roots
                            .first()
                            .map(|tr| format!("teamroot:{}", tr.id))
                    });
                let currently_claimed = self.team_claim.as_ref().is_some_and(|c| c.claimed_by_self);
                if let Some(key) = scope_key {
                    self.team_review(&key, !currently_claimed);
                }
                if let Some(claim) = &mut self.team_claim {
                    if currently_claimed {
                        claim.claimed_by_self = false;
                        claim.claimed_by = None;
                    } else {
                        claim.claimed_by_self = true;
                        claim.claimed_by = Some(self.snapshot.team_status.author.clone());
                    }
                }
                self.spawn_session_job(vec![(catalog::TEAM_SYNC, vec![])]);
                self.mark_all_dirty();
            }

            Action::TeamForceReadAgain => {
                let team_sync = Arc::clone(&self.team_sync);
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new().name("mirume-team-reread".into()).spawn(move || {
                    let mut ts = team_sync.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = ts.force_read_again();
                    let _ = proxy.send_event(UserEvent::TeamActionFinished);
                });
            }

            Action::TeamLeave => {
                self.spawn_session_job(vec![(catalog::TEAM_LEAVE, vec![])]);
            }

            Action::PickImmichEditsRoot => {
                if let Some(folder) = rfd::FileDialog::new().set_title("Choose Immich Edits Folder").pick_folder() {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.immich_settings.edits_root = Some(folder.clone());
                        win.dirty = true;
                    }
                    if let Some(sw) = self.settings_window.as_mut() {
                        sw.ui.immich_settings.edits_root = Some(folder);
                        sw.dirty = true;
                    }
                }
            }

            Action::TeamLocateSharedRoot(root_id) => {
                if let Some(folder) = rfd::FileDialog::new().set_title(self.tr.t("team-add-root")).pick_folder() {
                    let team_sync = Arc::clone(&self.team_sync);
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-team-root".into()).spawn(move || {
                        let mut ts = team_sync.lock().unwrap_or_else(|e| e.into_inner());
                        if let Err(e) = ts.map_root(&TeamRootId::new(root_id), Some(&folder)) {
                            eprintln!("mirume: team map_root: {e}");
                        }
                        let _ = proxy.send_event(UserEvent::TeamActionFinished);
                    });
                }
            }

            Action::TeamSetAuthor(author) => {
                let trimmed = author.trim().to_owned();
                if !trimmed.is_empty() {
                    self.snapshot.team_status.author = trimmed.clone();
                    self.db_writer.submit(&self.library, move |lib| {
                        let _ = lib.set_team_author(&trimmed);
                    });
                    self.mark_all_dirty();
                    self.refresh_snapshot(None);
                }
            }

            Action::TeamStartReview(key) => self.team_review(&key, true),

            Action::TeamEndReview(key) => self.team_review(&key, false),

            _ => unreachable!("non-immich/team action routed to handle_immich_team_action"),
        }
    }

    pub(crate) fn sync_immich_settings_into_ui(&self, ui: &mut WindowUi) {
        if let Some(acc) = primary_immich_account(&self.library) {
            ui.immich_settings.server_url = acc.server_url;
            ui.immich_settings.connected = self.snapshot.immich_connected;
            ui.immich_settings.asset_count = self.snapshot.immich_all_count;
            if let Ok(mappings) = self.library.immich_path_mappings(&acc.id) {
                ui.immich_settings.path_mappings = mappings
                    .into_iter()
                    .map(|m| (m.server_prefix, PathBuf::from(m.local_prefix)))
                    .collect();
            }
            ui.immich_settings.has_saved_key = lookup_immich_api_key(
                &*self.immich_secrets,
                &self.library,
                &acc.id,
                &ui.immich_settings.server_url,
            )
            .ok()
            .flatten()
            .is_some();
        }
    }


    pub(crate) fn any_window_uses_immich_scope(&self) -> bool {
        let is_immich = |s: &SidebarScope| {
            matches!(s, SidebarScope::ImmichAll | SidebarScope::ImmichAlbum(_) | SidebarScope::ImmichBin)
        };
        self.windows.values().any(|win| {
            let tab = win.tab();
            is_immich(&tab.scope) || tab.multi_scopes.iter().any(is_immich)
        })
    }


    /// Returns the primary Immich account ID (preferring the account with the most
    /// synced assets so an upgraded Swift UUID account is never shadowed by an empty
    /// `"default"` row), falling back to `"default"` when none exists yet.
    pub(crate) fn active_immich_account_id(&self) -> String {
        primary_immich_account(&self.library)
            .map(|a| a.id)
            .unwrap_or_else(|| "default".to_owned())
    }


    /// Runs an Immich mirror sync completely off `self.session`'s mutex using
    /// `Arc<Library>` + `Arc<dyn SecretStore>`, guarded against overlapping runs
    /// and panics, with full diagnostic logging at every phase.
    pub(crate) fn spawn_immich_sync(&mut self, window: Option<WindowId>, trigger: &'static str) {
        if self.immich_sync_in_flight.swap(true, Ordering::AcqRel) {
            logging::info("immich", format!("sync skipped ({trigger}): already in flight"));
            return;
        }
        let account_id = self.active_immich_account_id();
        if let Some(wid) = window
            && let Some(win) = self.windows.get_mut(&wid)
        {
            win.ui.immich_settings.syncing = true;
            win.ui.immich_settings.status = Some("Syncing Immich mirror…".to_owned());
            win.dirty = true;
        }
        if let Some(sw) = self.settings_window.as_mut() {
            sw.ui.immich_settings.syncing = true;
            sw.ui.immich_settings.status = Some("Syncing Immich mirror…".to_owned());
            sw.dirty = true;
        }
        let library = Arc::clone(&self.library);
        let secrets = Arc::clone(&self.immich_secrets);
        let proxy = self.proxy.clone();
        let flag = Arc::clone(&self.immich_sync_in_flight);
        let spawned = std::thread::Builder::new().name("mirume-immich-sync".into()).spawn(move || {
            let t0 = Instant::now();
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<(String, mirume_immich::SyncReport), String> {
                let account = library
                    .immich_accounts()
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|a| a.id == account_id)
                    .ok_or_else(|| format!("Immich account '{account_id}' not configured"))?;
                let mappings_count = library.immich_path_mappings(&account.id).map_or(0, |m| m.len());
                logging::info(
                    "immich",
                    format!(
                        "sync start trigger={trigger} account={} url={} mappings={} prev_sync={:?} prev_updated={:?}",
                        account.id, account.server_url, mappings_count, account.last_sync_at, account.last_asset_updated_at
                    ),
                );
                let key = lookup_immich_api_key(&*secrets, &library, &account.id, &account.server_url)
                    .map_err(|e| format!("read Keychain API key: {e}"))?
                    .ok_or_else(|| "Immich API key is not saved".to_owned())?;
                let client = ImmichClient::new(&account.server_url, key).map_err(|e| e.to_string())?;
                let mirror = ImmichMirror::new(&library, &client, &account.id);
                let mut last_logged_assets = 0usize;
                let rep = mirror
                    .sync_with_progress(|phase| match phase {
                        SyncPhase::Libraries => logging::info("immich", "sync phase: libraries"),
                        SyncPhase::Assets { seen } => {
                            if seen == 0 || seen.saturating_sub(last_logged_assets) >= 1000 {
                                last_logged_assets = seen;
                                logging::info("immich", format!("sync phase: assets seen={seen}"));
                            }
                        }
                        SyncPhase::Albums => logging::info("immich", "sync phase: albums"),
                        SyncPhase::Linking => logging::info("immich", "sync phase: linking local files"),
                    })
                    .map_err(|e| e.to_string())?;
                Ok((account.id, rep))
            }));
            flag.store(false, Ordering::Release);
            let (connected, status) = match outcome {
                Ok(Ok((acc_id, rep))) => {
                    logging::info(
                        "immich",
                        format!(
                            "sync done trigger={trigger} account={acc_id} in {:.2}s: assets={} deleted={} albums={} albums_refreshed={} linked={} delta={} legacy={} initial={}",
                            t0.elapsed().as_secs_f64(),
                            rep.assets_seen,
                            rep.assets_deleted,
                            rep.albums,
                            rep.albums_refreshed,
                            rep.files_linked,
                            rep.used_delta_sync,
                            rep.used_legacy_search,
                            rep.was_initial_sync
                        ),
                    );
                    (
                        Some(true),
                        format!(
                            "Synced {} assets, {} albums ({} linked)",
                            rep.assets_seen, rep.albums, rep.files_linked
                        ),
                    )
                }
                Ok(Err(e)) => {
                    logging::error(
                        "immich",
                        format!("sync failed trigger={trigger} in {:.2}s: {e}", t0.elapsed().as_secs_f64()),
                    );
                    (None, format!("Immich sync failed: {e}"))
                }
                Err(_) => {
                    logging::error("immich", format!("sync panicked trigger={trigger} (see PANIC entry above)"));
                    (None, "Immich sync failed: internal panic (see log)".to_owned())
                }
            };
            let _ = proxy.send_event(UserEvent::ImmichStatus { window, connected, status, refresh: true });
        });
        if let Err(e) = spawned {
            self.immich_sync_in_flight.store(false, Ordering::Release);
            logging::error("immich", format!("failed to spawn sync thread: {e}"));
        }
    }


    /// Resolves a sidebar review scope key (`root:<rk>`, `folder:<rk>:<rel>`, `teamroot:<id>[:<rel>]`)
    /// to a shared Team root + folder; album scopes stay local-only claims.
    pub(crate) fn team_review(&mut self, key: &str, start: bool) {
        let author = self.snapshot.team_status.author.clone();
        let resolved: Option<(TeamRootId, String)> = (|| {
            let mut parts = key.splitn(3, ':');
            let kind = parts.next()?;
            let a = parts.next()?;
            let rel = parts.next().unwrap_or("").trim_matches('/').to_owned();
            match kind {
                "teamroot" => Some((TeamRootId::new(a), rel)),
                "root" | "folder" => {
                    let rk: i64 = a.parse().ok()?;
                    let root_path = self.snapshot.sidebar_data.roots.iter().find(|r| r.key == rk)?.path.clone();
                    let root_c = root_path.canonicalize().unwrap_or(root_path);
                    let tr = self.team_shared_roots.iter().find(|tr| {
                        tr.local_path.as_ref().is_some_and(|p| p.canonicalize().unwrap_or_else(|_| p.clone()) == root_c)
                    })?;
                    Some((TeamRootId::new(tr.id.clone()), rel))
                }
                _ => None,
            }
        })();
        match resolved {
            Some((root, rel)) => {
                let team_sync = Arc::clone(&self.team_sync);
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new().name("mirume-team-review".into()).spawn(move || {
                    let mut ts = team_sync.lock().unwrap_or_else(|e| e.into_inner());
                    let res = if start {
                        ts.start_review(&root, &rel, false).map(|_| ())
                    } else {
                        ts.end_review(&root, &rel)
                    };
                    if let Err(e) = res {
                        eprintln!("mirume: team review: {e}");
                    }
                    let _ = proxy.send_event(UserEvent::TeamActionFinished);
                });
            }
            None => {
                if start {
                    self.local_scope_claims.insert(key.to_owned(), author);
                } else {
                    self.local_scope_claims.remove(key);
                }
                self.refresh_session_views();
                self.mark_all_dirty();
            }
        }
    }


    pub(crate) fn build_team_presence_item(&self, item_key: i64) -> Option<TeamPresenceItem> {
        let (master_key, copy_id, _) = self.snapshot.resolve_item_target(item_key);
        let item = self
            .snapshot
            .item_by_key(item_key)
            .or_else(|| self.snapshot.item_by_key(master_key))?;
        for tr in &self.team_shared_roots {
            if let Some(local_root) = &tr.local_path
                && let Ok(rel) = item.path.strip_prefix(local_root)
            {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if let Some(canonical) = TeamPath::canonical_posix_relative(&rel_str) {
                    return Some(TeamPresenceItem {
                        root: TeamRootId::new(tr.id.clone()),
                        path: canonical,
                        copy: copy_id.map(str::to_owned),
                    });
                }
            }
        }
        None
    }

}
