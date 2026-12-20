use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use mirume_core::MediaKind;
use mirume_db::{NewTrashEntry, TrashedCompanion};
use mirume_fsio::TrashedMove;
use mirume_ui::chrome::{Action, SidebarScope};
use mirume_ui::state::{ConfirmTrashState, ConfirmTrashTarget, TrashedItemUi};
use winit::window::WindowId;

use crate::App;
use crate::events::UserEvent;
#[cfg(target_os = "macos")]
use crate::mac;
use crate::window::{MAX_TRIAGE_UNDO, TriageBatchOp, TriageItemState, Win};
use crate::workers::{OWN_WRITE_RELOAD_DELAY, mark_own_write};
use crate::workspace::TriagePatch;

impl App {
    pub(crate) fn handle_triage_action(&mut self, id: WindowId, action: Action) {
        match action {
            Action::CopyText(text) => {
                self.copy_text_for_window(id, &text);
                let msg = if text.contains('/') || text.contains('\\') {
                    self.tr.t("toast-copied-path")
                } else {
                    self.tr.t("toast-copied-filename")
                };
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.push_toast(msg);
                    win.dirty = true;
                }
            }

            Action::CopyMediaToClipboard => self.copy_selected_media_to_clipboard(id),

            Action::CopyFilenameToClipboard => self.copy_selected_filenames_to_clipboard(id),

            Action::CopyPathToClipboard => self.copy_selected_paths_to_clipboard(id),

            Action::CreateAlbum(name) => {
                let trimmed = name.trim().to_owned();
                if !trimmed.is_empty() {
                    let proxy = self.proxy.clone();
                    self.db_writer.submit(&self.library, move |lib| {
                        match lib.create_album(&trimmed, None) {
                            Ok(rec) => {
                                let _ = proxy.send_event(UserEvent::AlbumCreated {
                                    window: id,
                                    album_key: rec.key,
                                });
                            }
                            Err(e) => eprintln!("mirume: create_album: {e}"),
                        }
                    });
                }
            }

            Action::CreateAlbumGroup { name, parent_key } => {
                let trimmed = name.trim().to_owned();
                if !trimmed.is_empty() {
                    self.db_writer.submit(&self.library, move |lib| {
                        if let Err(e) = lib.create_album_group(&trimmed, parent_key) {
                            eprintln!("mirume: create_album_group: {e}");
                        }
                    });
                    self.refresh_snapshot(None);
                }
            }

            Action::MoveAlbumToGroup { album_key, group_key } => {
                self.db_writer.submit(&self.library, move |lib| {
                    if let Err(e) = lib.move_album(album_key, group_key) {
                        eprintln!("mirume: move_album: {e}");
                    }
                });
                self.refresh_snapshot(None);
            }

            Action::NewAlbumWithSelected(name) => {
                let trimmed = name.trim().to_owned();
                let keys = self.windows.get(&id).map(Win::selected_file_keys).unwrap_or_default();
                if !trimmed.is_empty() {
                    let mut seen = HashSet::with_capacity(keys.len());
                    let masters: Vec<i64> = keys
                        .into_iter()
                        .map(|k| self.snapshot.master_file_key(k))
                        .filter(|k| seen.insert(*k))
                        .collect();
                    let proxy = self.proxy.clone();
                    self.db_writer.submit(&self.library, move |lib| {
                        if let Ok(rec) = lib.create_album(&trimmed, None) {
                            let _ = lib.add_to_album_batch(rec.key, &masters);
                            let _ = proxy.send_event(UserEvent::AlbumCreated {
                                window: id,
                                album_key: rec.key,
                            });
                        }
                    });
                }
            }

            Action::RenameAlbum { key, name } => {
                let trimmed = name.trim().to_owned();
                if !trimmed.is_empty() {
                    if let Some(alb) = self.snapshot.sidebar_data.albums.iter_mut().find(|a| a.key == key) {
                        alb.name = trimmed.clone();
                    }
                    self.db_writer.submit(&self.library, move |lib| {
                        let _ = lib.rename_album(key, &trimmed);
                    });
                    self.mark_all_dirty();
                    self.refresh_snapshot(None);
                }
            }

            Action::DeleteAlbum(album_key) => {
                self.snapshot.sidebar_data.albums.retain(|a| a.key != album_key);
                self.snapshot.album_memberships.remove(&album_key);
                for win in self.windows.values_mut() {
                    win.workspace.for_each_tab_mut(|tab| {
                        if tab.scope == SidebarScope::Album(album_key) {
                            tab.scope = SidebarScope::AllMedia;
                        }
                        tab.multi_scopes.retain(|s| *s != SidebarScope::Album(album_key));
                    });
                }
                self.db_writer.submit(&self.library, move |lib| {
                    if let Err(e) = lib.delete_album(album_key) {
                        eprintln!("mirume: delete_album: {e}");
                    }
                });
                self.sync_windows_from_current_snapshot();
                self.refresh_snapshot(None);
            }

            Action::DeleteAlbumGroup(group_key) => {
                self.snapshot.sidebar_data.album_groups.retain(|g| g.key != group_key);
                self.db_writer.submit(&self.library, move |lib| {
                    if let Err(e) = lib.delete_album_group(group_key) {
                        eprintln!("mirume: delete_album_group: {e}");
                    }
                });
                self.mark_all_dirty();
                self.refresh_snapshot(None);
            }

            Action::AddSelectedToAlbum(album_key) => {
                let keys = self.windows.get(&id).map(Win::selected_file_keys).unwrap_or_default();
                let mut seen = HashSet::with_capacity(keys.len());
                let masters: Vec<i64> = keys
                    .into_iter()
                    .map(|k| self.snapshot.master_file_key(k))
                    .filter(|k| seen.insert(*k))
                    .collect();
                let added_count = masters.len();
                let album_name = self
                    .snapshot
                    .sidebar_data
                    .albums
                    .iter()
                    .find(|a| a.key == album_key)
                    .map(|a| a.name.clone());
                self.snapshot.patch_album_members_in_memory(album_key, &masters, true);
                self.db_writer.submit(&self.library, move |lib| {
                    let _ = lib.add_to_album_batch(album_key, &masters);
                });
                if added_count > 0 {
                    let msg = match album_name {
                        Some(name) => self.tr.t_args("toast-added-to-album-named", &[("name", name.into())]),
                        None => self.tr.t("toast-added-to-album"),
                    };
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.push_toast(msg);
                        win.dirty = true;
                    }
                }
                self.sync_windows_from_current_snapshot();
                self.refresh_snapshot(None);
            }

            Action::RemoveSelectedFromAlbum(album_key) => {
                let keys = self.windows.get(&id).map(Win::selected_file_keys).unwrap_or_default();
                let mut seen = HashSet::with_capacity(keys.len());
                let masters: Vec<i64> = keys
                    .into_iter()
                    .map(|k| self.snapshot.master_file_key(k))
                    .filter(|k| seen.insert(*k))
                    .collect();
                self.snapshot.patch_album_members_in_memory(album_key, &masters, false);
                self.db_writer.submit(&self.library, move |lib| {
                    let _ = lib.remove_from_album_batch(album_key, &masters);
                });
                self.sync_windows_from_current_snapshot();
                self.refresh_snapshot(None);
            }

            Action::OpenSmartAlbumEditor(key_opt) => {
                let existing = key_opt.and_then(|k| {
                    self.library
                        .smart_albums()
                        .ok()?
                        .into_iter()
                        .find(|sa| sa.key == k)
                });
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.smart_album_sheet.open = true;
                    win.ui.smart_album_sheet.editing_key = key_opt;
                    if let Some(rec) = existing {
                        win.ui.smart_album_sheet.name = rec.name;
                        if let Ok(pred) = serde_json::from_str(&rec.predicate_json) {
                            win.ui.smart_album_sheet.predicate = pred;
                        }
                    } else {
                        win.ui.smart_album_sheet.name.clear();
                        win.ui.smart_album_sheet.predicate =
                            mirume_core::smart_album::SmartAlbumPredicate::all(std::iter::empty());
                    }
                    win.dirty = true;
                }
            }

            Action::SaveSmartAlbum { key, name, predicate } => {
                let trimmed = name.trim().to_owned();
                if !trimmed.is_empty() {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.smart_album_sheet.open = false;
                        win.dirty = true;
                    }
                    let proxy = self.proxy.clone();
                    self.db_writer.submit(&self.library, move |lib| {
                        let res = match key {
                            Some(k) => lib
                                .update_smart_album_preserving_parent(k, &trimmed, &predicate)
                                .map(|()| k),
                            None => lib.create_smart_album(&trimmed, &predicate, None).map(|r| r.key),
                        };
                        if let Ok(sa_key) = res {
                            let _ = proxy.send_event(UserEvent::SmartAlbumSaved {
                                window: id,
                                smart_album_key: sa_key,
                            });
                        }
                    });
                }
            }

            Action::DeleteSmartAlbum(sa_key) => {
                self.snapshot.sidebar_data.smart_albums.retain(|s| s.key != sa_key);
                self.snapshot.smart_album_memberships.remove(&sa_key);
                self.snapshot.smart_album_counts.remove(&sa_key);
                for win in self.windows.values_mut() {
                    win.workspace.for_each_tab_mut(|tab| {
                        if tab.scope == SidebarScope::SmartAlbum(sa_key) {
                            tab.scope = SidebarScope::AllMedia;
                        }
                        tab.multi_scopes.retain(|s| *s != SidebarScope::SmartAlbum(sa_key));
                    });
                }
                self.db_writer.submit(&self.library, move |lib| {
                    if let Err(e) = lib.delete_smart_album(sa_key) {
                        eprintln!("mirume: delete_smart_album: {e}");
                    }
                });
                self.sync_windows_from_current_snapshot();
                self.refresh_snapshot(None);
            }

            Action::PutBackFromTrash(ids) => {
                let (activity_id, _) = self.begin_activity("Put Back from Trash", "Restoring files…", false);
                let library = Arc::clone(&self.library);
                let handles = self.session_handles.clone();
                let session = Arc::clone(&self.session);
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new().name("mirume-putback".into()).spawn(move || {
                    let id_filter: Option<HashSet<i64>> = if ids.is_empty() {
                        None
                    } else {
                        Some(ids.into_iter().collect())
                    };
                    let mut restored_ids: Vec<i64> = Vec::new();
                    let mut restored_media: Vec<PathBuf> = Vec::new();
                    let mut conflicts = 0usize;
                    let mut error: Option<String> = None;

                    match library.list_trash_entries() {
                        Ok(records) => {
                            let targets: Vec<_> = records
                                .into_iter()
                                .filter(|r| id_filter.as_ref().is_none_or(|set| set.contains(&r.id)))
                                .filter(|r| {
                                    r.volume_mount_point.as_os_str().is_empty()
                                        || r.volume_mount_point.exists()
                                })
                                .collect();
                            for rec in targets {
                                let mut moves = Vec::with_capacity(1 + rec.companions.len());
                                moves.push(TrashedMove {
                                    original: rec.original_path.clone(),
                                    trashed: rec.trashed_path.clone(),
                                });
                                for c in &rec.companions {
                                    moves.push(TrashedMove {
                                        original: PathBuf::from(&c.original),
                                        trashed: PathBuf::from(&c.trashed),
                                    });
                                }
                                let failed = mirume_fsio::TrashGate::put_back(&moves);
                                let primary_failed = failed.iter().any(|f| f.original == rec.original_path);
                                if primary_failed {
                                    conflicts += 1;
                                } else {
                                    restored_ids.push(rec.id);
                                    if rec.original_path.is_file() {
                                        restored_media.push(rec.original_path.clone());
                                    }
                                    for c in &rec.companions {
                                        if c.kind == "jpeg" {
                                            let p = PathBuf::from(&c.original);
                                            if p.is_file() {
                                                restored_media.push(p);
                                            }
                                        }
                                    }
                                }
                            }
                            if !restored_ids.is_empty() {
                                if let Err(e) = library.delete_trash_entries(&restored_ids) {
                                    error = Some(e.to_string());
                                }
                                if !restored_media.is_empty() {
                                    let _ = session
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .add_files(&restored_media);
                                }
                                if let Ok(stats) = handles.scan_roots(None) {
                                    session
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .record_scan_result(stats);
                                }
                            }
                        }
                        Err(e) => error = Some(e.to_string()),
                    }

                    let _ = proxy.send_event(UserEvent::PutBackFinished {
                        window: Some(id),
                        activity_id,
                        restored: restored_ids.len(),
                        conflicts,
                        error,
                    });
                });
            }

            Action::OpenOsTrashInFinder => {
                #[cfg(target_os = "macos")]
                mac::open_trash_in_finder();
            }

            Action::RestoreAllCulled => {
                self.restore_all_culled(id);
            }

            Action::CullKeys(keys) => {
                self.cull_explicit_keys(id, &keys);
            }

            Action::RequestConfirmTrashSelected => {
                let keys = self.windows.get(&id).map(Win::selected_file_keys).unwrap_or_default();
                if let Some(state) = self.build_confirm_trash_state(ConfirmTrashTarget::Selected, &keys, false)
                    && let Some(win) = self.windows.get_mut(&id)
                {
                    win.ui.confirm_trash = Some(state);
                    win.dirty = true;
                }
            }

            Action::RequestConfirmTrashAllCulled => {
                let keys: Vec<i64> = self
                    .snapshot
                    .items
                    .iter()
                    .filter(|it| it.is_binned)
                    .map(|it| it.key)
                    .collect();
                if let Some(state) = self.build_confirm_trash_state(ConfirmTrashTarget::AllCulled, &keys, true)
                    && let Some(win) = self.windows.get_mut(&id)
                {
                    win.ui.confirm_trash = Some(state);
                    win.dirty = true;
                }
            }

            Action::RequestConfirmTrashKeys(keys) => {
                if let Some(state) =
                    self.build_confirm_trash_state(ConfirmTrashTarget::ExplicitKeys(keys.clone()), &keys, false)
                    && let Some(win) = self.windows.get_mut(&id)
                {
                    win.ui.confirm_trash = Some(state);
                    win.dirty = true;
                }
            }

            Action::MoveSelectedToOsTrash => {
                let keys = self.windows.get(&id).map(Win::selected_file_keys).unwrap_or_default();
                let (master_keys, copy_ids) = self.resolve_keys_for_trash(&keys);
                if !master_keys.is_empty() || !copy_ids.is_empty() {
                    self.spawn_trash_items(Some(id), master_keys, copy_ids, false);
                }
            }

            Action::MoveKeysToOsTrash(keys) => {
                let (master_keys, copy_ids) = self.resolve_keys_for_trash(&keys);
                if !master_keys.is_empty() || !copy_ids.is_empty() {
                    self.spawn_trash_items(Some(id), master_keys, copy_ids, false);
                }
            }

            // ---- Item triage & metadata ----
            Action::SetRating(rating) => self.apply_rating_to_selected(id, rating),

            Action::RaiseRating => {
                let base = self
                    .windows
                    .get(&id)
                    .and_then(|w| w.selected.and_then(|i| w.items.get(i)))
                    .map_or(0, |it| if it.is_rejected { 0 } else { it.rating.unwrap_or(0) });
                let next = if base >= 5 { 0 } else { base + 1 };
                self.apply_rating_to_selected(id, next);
            }

            Action::ToggleReject => self.toggle_reject_selected(id),

            Action::SetColorLabel(label) => self.set_label_selected(id, label.as_deref()),

            Action::ToggleBin => self.toggle_bin_selected(id),

            Action::SaveNote(text) => {
                let target = self.windows.get(&id).and_then(|w| {
                    let item_key = w.selected.and_then(|i| w.items.get(i)).map(|it| it.key)?;
                    Some((item_key, w.active_copy_id.clone()))
                });
                if let Some((item_key, copy_override)) = target {
                    self.save_note_for_item(item_key, copy_override.as_deref(), &text);
                }
            }

            Action::AddTag(tag) => {
                self.set_tag_on_selected(id, &tag, true);
            }

            Action::RemoveTag(tag) => {
                self.set_tag_on_selected(id, &tag, false);
            }

            Action::RenameAlbumGroup { key, name } => {
                let trimmed = name.trim().to_owned();
                if !trimmed.is_empty() {
                    if let Some(g) = self.snapshot.sidebar_data.album_groups.iter_mut().find(|g| g.key == key) {
                        g.name = trimmed.clone();
                    }
                    self.db_writer.submit(&self.library, move |lib| {
                        let _ = lib.rename_album_group(key, &trimmed);
                    });
                    self.mark_all_dirty();
                    self.refresh_snapshot(None);
                }
            }

            Action::EmptyBin => self.empty_bin(),

            Action::AddItemsToAlbum { album_key, item_keys } => {
                let mut seen = HashSet::with_capacity(item_keys.len());
                let masters: Vec<i64> = item_keys
                    .iter()
                    .map(|k| self.snapshot.master_file_key(*k))
                    .filter(|k| seen.insert(*k))
                    .collect();
                let added_count = masters.len();
                let album_name = self
                    .snapshot
                    .sidebar_data
                    .albums
                    .iter()
                    .find(|a| a.key == album_key)
                    .map(|a| a.name.clone());
                self.snapshot.patch_album_members_in_memory(album_key, &masters, true);
                self.db_writer.submit(&self.library, move |lib| {
                    let _ = lib.add_to_album_batch(album_key, &masters);
                });
                if added_count > 0 {
                    let msg = match album_name {
                        Some(name) => self.tr.t_args("toast-added-to-album-named", &[("name", name.into())]),
                        None => self.tr.t("toast-added-to-album"),
                    };
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.push_toast(msg);
                        win.dirty = true;
                    }
                }
                self.sync_windows_from_current_snapshot();
                self.refresh_snapshot(None);
            }

            Action::SaveNoteForItem { item_key, text } => {
                let copy_override = self
                    .windows
                    .get(&id)
                    .filter(|w| w.selected.and_then(|i| w.items.get(i)).is_some_and(|it| it.key == item_key))
                    .and_then(|w| w.active_copy_id.clone());
                self.save_note_for_item(item_key, copy_override.as_deref(), &text);
            }

            Action::OpenNewAlbumPrompt => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.sidebar = true;
                    win.ui.focus_mode = false;
                    win.ui.new_album_open = true;
                    win.dirty = true;
                }
            }

            _ => unreachable!("non-triage action routed to handle_triage_action"),
        }
    }

    /// `Empty Bin…`: moves binned masters (including hidden collapsed RAW+JPEG companion JPEGs)
    /// to the macOS Trash (recoverable via Finder / Put Back) and deletes binned virtual copies
    /// (database rows only), off the main thread.
    pub(crate) fn empty_bin(&mut self) {
        let mut master_keys = Vec::new();
        let mut seen_masters = HashSet::new();
        let mut copy_ids = Vec::new();
        for it in self.snapshot.items.iter().filter(|it| it.is_binned) {
            match self.snapshot.resolve_item_target(it.key) {
                (_, Some(cid), _) => copy_ids.push(cid.to_owned()),
                (mk, None, _) => {
                    if seen_masters.insert(mk) {
                        master_keys.push(mk);
                    }
                    if let Some(comp) = self.snapshot.collapsed_raw_to_jpeg.get(&mk)
                        && seen_masters.insert(comp.key)
                    {
                        master_keys.push(comp.key);
                    }
                }
            }
        }
        for comp in self.snapshot.collapsed_raw_to_jpeg.values().filter(|c| c.is_binned) {
            if seen_masters.insert(comp.key) {
                master_keys.push(comp.key);
            }
        }
        if master_keys.is_empty() && copy_ids.is_empty() {
            return;
        }
        self.spawn_trash_items(None, master_keys, copy_ids, false);
    }


    pub(crate) fn any_window_in_os_trash(&self) -> bool {
        self.windows.values().any(|win| {
            win.tab().scope == SidebarScope::OsTrash
                || win.workspace.leaf_ids().into_iter().any(|pid| {
                    win.workspace
                        .pane_active_tab(pid)
                        .is_some_and(|(t, _)| t.scope == SidebarScope::OsTrash)
                })
        })
    }

    /// Reconciles persisted `trash_history` rows against the real OS Trash on a
    /// background thread (pruning rows emptied in Finder while keeping rows on
    /// temporarily unmounted external volumes marked `is_offline`). When
    /// `load_thumbs` is true, also decodes cached thumbnail JPEGs off-thread.
    pub(crate) fn reconcile_trash_entries(&mut self, load_thumbs: bool) {
        if !load_thumbs
            && self
                .trash_reconcile_in_flight
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return;
        }
        self.trash_reconcile_in_flight.store(true, Ordering::Release);
        let library = Arc::clone(&self.library);
        let proxy = self.proxy.clone();
        let in_flight = Arc::clone(&self.trash_reconcile_in_flight);
        let _ = std::thread::Builder::new().name("mirume-trash-sync".into()).spawn(move || {
            let records = match library.list_trash_entries() {
                Ok(r) => r,
                Err(_) => {
                    in_flight.store(false, Ordering::Release);
                    return;
                }
            };
            let mut stale_ids = Vec::new();
            let mut live_ids = Vec::new();
            let mut entries = Vec::with_capacity(records.len());
            let mut total_bytes = 0u64;

            for rec in records {
                let vol_mounted = rec.volume_mount_point.as_os_str().is_empty() || rec.volume_mount_point.exists();
                if vol_mounted && !rec.trashed_path.exists() {
                    stale_ids.push(rec.id);
                    continue;
                }
                total_bytes = total_bytes.saturating_add(rec.size_bytes);
                live_ids.push(rec.id);
                entries.push(trash_record_to_ui(&rec, !vol_mounted));
            }
            if !stale_ids.is_empty() {
                let _ = library.delete_trash_entries(&stale_ids);
            }

            let mut thumbs_rgba: HashMap<i64, (u32, u32, Vec<u8>)> = HashMap::new();
            if load_thumbs && !live_ids.is_empty()
                && let Ok(blobs) = library.get_trash_thumbs(&live_ids)
            {
                for (tid, bytes) in blobs {
                    if let Ok(img) = image::load_from_memory(&bytes) {
                        let rgba = img.to_rgba8();
                        thumbs_rgba.insert(tid, (rgba.width(), rgba.height(), rgba.into_raw()));
                    }
                }
            }

            let _ = proxy.send_event(UserEvent::TrashReconciled {
                entries,
                total_bytes,
                thumbs_rgba,
                thumbs_loaded: load_thumbs,
            });
        });
    }

    fn resolve_keys_for_trash(&self, keys: &[i64]) -> (Vec<i64>, Vec<String>) {
        let mut master_keys = Vec::new();
        let mut seen_masters = HashSet::new();
        let mut copy_ids = Vec::new();
        for &k in keys {
            match self.snapshot.resolve_item_target(k) {
                (_, Some(cid), _) => copy_ids.push(cid.to_owned()),
                (mk, None, _) => {
                    if seen_masters.insert(mk) {
                        master_keys.push(mk);
                    }
                    if let Some(comp) = self.snapshot.collapsed_raw_to_jpeg.get(&mk)
                        && seen_masters.insert(comp.key)
                    {
                        master_keys.push(comp.key);
                    }
                }
            }
        }
        (master_keys, copy_ids)
    }

    fn build_confirm_trash_state(
        &self,
        target: ConfirmTrashTarget,
        keys: &[i64],
        include_orphan_binned_companions: bool,
    ) -> Option<ConfirmTrashState> {
        let mut seen_masters = HashSet::new();
        let mut file_count = 0usize;
        let mut virtual_copy_count = 0usize;
        let mut total_bytes = 0u64;
        let mut single_name: Option<String> = None;

        for &k in keys {
            match self.snapshot.resolve_item_target(k) {
                (_, Some(_cid), _) => {
                    virtual_copy_count += 1;
                    if single_name.is_none() {
                        single_name = self
                            .snapshot
                            .item_by_key(k)
                            .and_then(|it| it.path.file_name())
                            .map(|n| n.to_string_lossy().into_owned());
                    }
                }
                (mk, None, _) => {
                    if seen_masters.insert(mk)
                        && let Some(it) = self.snapshot.item_by_key(mk)
                    {
                        file_count += 1;
                        total_bytes = total_bytes.saturating_add(it.size);
                        if single_name.is_none() {
                            single_name = it.path.file_name().map(|n| n.to_string_lossy().into_owned());
                        }
                    }
                    if let Some(comp) = self.snapshot.collapsed_raw_to_jpeg.get(&mk)
                        && seen_masters.insert(comp.key)
                    {
                        file_count += 1;
                        total_bytes = total_bytes.saturating_add(comp.size);
                    }
                }
            }
        }
        if include_orphan_binned_companions {
            for comp in self.snapshot.collapsed_raw_to_jpeg.values().filter(|c| c.is_binned) {
                if seen_masters.insert(comp.key) {
                    file_count += 1;
                    total_bytes = total_bytes.saturating_add(comp.size);
                }
            }
        }
        if file_count == 0 && virtual_copy_count == 0 {
            return None;
        }
        Some(ConfirmTrashState {
            target,
            file_count,
            virtual_copy_count,
            total_bytes,
            single_name: if file_count + virtual_copy_count == 1 { single_name } else { None },
        })
    }

    pub(crate) fn restore_all_culled(&mut self, id: WindowId) {
        let mut seen = HashSet::new();
        let mut before = Vec::new();
        let mut visible_count = 0usize;
        for it in self.snapshot.items.iter().filter(|it| it.is_binned) {
            if seen.insert(it.key) {
                visible_count += 1;
                before.push(TriageItemState {
                    item_key: it.key,
                    rating: it.rating,
                    is_rejected: it.is_rejected,
                    label: it.label.clone(),
                    is_binned: it.is_binned,
                });
            }
            if let Some(comp) = self.snapshot.collapsed_raw_to_jpeg.get(&it.key)
                && seen.insert(comp.key)
            {
                before.push(TriageItemState {
                    item_key: comp.key,
                    rating: comp.rating,
                    is_rejected: comp.is_rejected,
                    label: comp.label.clone(),
                    is_binned: comp.is_binned,
                });
            }
        }
        for comp in self.snapshot.collapsed_raw_to_jpeg.values().filter(|c| c.is_binned) {
            if seen.insert(comp.key) {
                before.push(TriageItemState {
                    item_key: comp.key,
                    rating: comp.rating,
                    is_rejected: comp.is_rejected,
                    label: comp.label.clone(),
                    is_binned: comp.is_binned,
                });
            }
        }
        if before.is_empty() {
            return;
        }
        let after = before.iter().map(|s| TriageItemState { is_binned: false, ..s.clone() }).collect();
        self.commit_triage(before, after);
        if visible_count > 0 {
            let msg = self.tr.count("toast-restored-culled", visible_count);
            if let Some(win) = self.windows.get_mut(&id) {
                win.ui.push_toast(msg);
                win.dirty = true;
            }
        }
    }

    pub(crate) fn cull_explicit_keys(&mut self, id: WindowId, keys: &[i64]) {
        let mut seen = HashSet::new();
        let mut before = Vec::new();
        let mut visible_count = 0usize;
        for &k in keys {
            if let Some(it) = self.snapshot.item_by_key(k) {
                if !it.is_binned && seen.insert(it.key) {
                    visible_count += 1;
                    before.push(TriageItemState {
                        item_key: it.key,
                        rating: it.rating,
                        is_rejected: it.is_rejected,
                        label: it.label.clone(),
                        is_binned: it.is_binned,
                    });
                }
                if let Some(comp) = self.snapshot.collapsed_raw_to_jpeg.get(&it.key)
                    && seen.insert(comp.key)
                {
                    before.push(TriageItemState {
                        item_key: comp.key,
                        rating: comp.rating,
                        is_rejected: comp.is_rejected,
                        label: comp.label.clone(),
                        is_binned: comp.is_binned,
                    });
                }
            }
        }
        if before.is_empty() {
            return;
        }
        let after = before.iter().map(|s| TriageItemState { is_binned: true, ..s.clone() }).collect();
        self.commit_triage(before, after);
        if visible_count > 0 {
            let msg = self.tr.count("toast-culled", visible_count);
            if let Some(win) = self.windows.get_mut(&id) {
                win.ui.push_toast(msg);
                win.dirty = true;
            }
        }
    }

    pub(crate) fn spawn_trash_items(
        &mut self,
        window: Option<WindowId>,
        master_keys: Vec<i64>,
        copy_ids: Vec<String>,
        duplicates_sheet: bool,
    ) {
        #[derive(Clone)]
        struct TrashItemMeta {
            root_key: i64,
            filename: String,
            kind: MediaKind,
            size_bytes: u64,
            pixel_width: Option<u32>,
            pixel_height: Option<u32>,
            orientation: Option<u16>,
            parent_raw_key: Option<i64>,
        }

        let master_set: HashSet<i64> = master_keys.iter().copied().collect();
        // Map collapsed companion JPEG key -> parent RAW key when both are in this batch.
        let mut comp_to_parent: HashMap<i64, i64> = HashMap::new();
        for (&raw_key, comp) in &self.snapshot.collapsed_raw_to_jpeg {
            if master_set.contains(&raw_key) && master_set.contains(&comp.key) {
                comp_to_parent.insert(comp.key, raw_key);
            }
        }

        let total = master_keys.len() + copy_ids.len();
        let (activity_id, _) = self.begin_activity(
            "Move to Trash",
            format!("Moving {total} item(s) to Trash…"),
            false,
        );
        let mut meta_by_key: HashMap<i64, TrashItemMeta> = HashMap::with_capacity(master_keys.len());
        let trash_targets: Vec<(i64, i64, PathBuf)> = master_keys
            .iter()
            .filter_map(|&k| {
                if let Some(it) = self.snapshot.item_by_key(k) {
                    let filename = it
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| it.rel_path.clone());
                    meta_by_key.insert(
                        it.key,
                        TrashItemMeta {
                            root_key: it.root_key,
                            filename,
                            kind: it.kind,
                            size_bytes: it.size,
                            pixel_width: it.pixel_size.map(|s| s.0),
                            pixel_height: it.pixel_size.map(|s| s.1),
                            orientation: it.orientation,
                            parent_raw_key: comp_to_parent.get(&it.key).copied(),
                        },
                    );
                    Some((it.key, it.root_key, it.path.clone()))
                } else {
                    let comp = self.snapshot.collapsed_jpeg_by_key(k)?;
                    let filename = comp
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| comp.path.display().to_string());
                    meta_by_key.insert(
                        comp.key,
                        TrashItemMeta {
                            root_key: comp.root_key,
                            filename,
                            kind: MediaKind::Image,
                            size_bytes: comp.size,
                            pixel_width: None,
                            pixel_height: None,
                            orientation: None,
                            parent_raw_key: comp_to_parent.get(&comp.key).copied(),
                        },
                    );
                    Some((comp.key, comp.root_key, comp.path.clone()))
                }
            })
            .collect();
        let library = Arc::clone(&self.library);
        let thumbs = Arc::clone(&self.thumbs);
        let handles = self.session_handles.clone();
        let session = Arc::clone(&self.session);
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-trash".into()).spawn(move || {
            let mut trashed = 0usize;
            let mut error = None;
            if !copy_ids.is_empty() {
                match library.delete_virtual_copies_batch(&copy_ids) {
                    Ok(()) => trashed += copy_ids.len(),
                    Err(e) => error = Some(e.to_string()),
                }
            }
            if !trash_targets.is_empty() {
                match handles.move_files_to_trash(&trash_targets, None) {
                    Ok(rep) => {
                        trashed += rep.groups.len().max(rep.moves.len());
                        // Persist visual OS Trash ledger entries BEFORE purging cached thumbnails!
                        let batch_id = uuid::Uuid::new_v4().to_string();
                        let trashed_at = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map(|d| d.as_secs_f64())
                            .unwrap_or(0.0);

                        let mut comp_groups_by_parent: HashMap<i64, Vec<&mirume_fsio::TrashedGroup>> = HashMap::new();
                        let mut primary_groups: Vec<&mirume_fsio::TrashedGroup> = Vec::new();
                        let primary_key_set: HashSet<i64> = rep
                            .groups
                            .iter()
                            .filter(|g| meta_by_key.get(&g.file_key).and_then(|m| m.parent_raw_key).is_none())
                            .map(|g| g.file_key)
                            .collect();
                        for g in &rep.groups {
                            if let Some(parent_key) = meta_by_key.get(&g.file_key).and_then(|m| m.parent_raw_key)
                                && primary_key_set.contains(&parent_key)
                            {
                                comp_groups_by_parent.entry(parent_key).or_default().push(g);
                            } else {
                                primary_groups.push(g);
                            }
                        }

                        let mut new_entries: Vec<NewTrashEntry> = Vec::with_capacity(primary_groups.len());
                        for g in primary_groups {
                            let meta = meta_by_key.get(&g.file_key);
                            let mut companions: Vec<TrashedCompanion> = g
                                .sidecars
                                .iter()
                                .map(|s| TrashedCompanion {
                                    original: s.original.to_string_lossy().into_owned(),
                                    trashed: s.trashed.to_string_lossy().into_owned(),
                                    kind: "xmp".into(),
                                })
                                .collect();
                            let mut size_bytes = meta.map_or(0, |m| m.size_bytes);
                            if let Some(cgs) = comp_groups_by_parent.get(&g.file_key) {
                                for cg in cgs {
                                    if let Some(cm) = meta_by_key.get(&cg.file_key) {
                                        size_bytes = size_bytes.saturating_add(cm.size_bytes);
                                    }
                                    companions.push(TrashedCompanion {
                                        original: cg.primary.original.to_string_lossy().into_owned(),
                                        trashed: cg.primary.trashed.to_string_lossy().into_owned(),
                                        kind: "jpeg".into(),
                                    });
                                    for cs in &cg.sidecars {
                                        companions.push(TrashedCompanion {
                                            original: cs.original.to_string_lossy().into_owned(),
                                            trashed: cs.trashed.to_string_lossy().into_owned(),
                                            kind: "xmp".into(),
                                        });
                                    }
                                }
                            }
                            let thumb_jpeg = thumbs.get(g.file_key).ok().flatten();
                            let probe_target = g.primary.original.parent().unwrap_or_else(|| Path::new("/"));
                            let volume_mount_point = mirume_fsio::volume::probe(probe_target)
                                .or_else(|_| mirume_fsio::volume::probe(&g.primary.trashed))
                                .map(|v| v.mount_point)
                                .unwrap_or_else(|_| PathBuf::from("/"));
                            let filename = meta
                                .map(|m| m.filename.clone())
                                .or_else(|| {
                                    g.primary
                                        .original
                                        .file_name()
                                        .map(|n| n.to_string_lossy().into_owned())
                                })
                                .unwrap_or_default();
                            new_entries.push(NewTrashEntry {
                                batch_id: batch_id.clone(),
                                original_path: g.primary.original.clone(),
                                trashed_path: g.primary.trashed.clone(),
                                root_key: meta.map(|m| m.root_key),
                                volume_mount_point,
                                filename,
                                kind: meta.map_or(MediaKind::Image, |m| m.kind),
                                size_bytes,
                                pixel_width: meta.and_then(|m| m.pixel_width),
                                pixel_height: meta.and_then(|m| m.pixel_height),
                                orientation: meta.and_then(|m| m.orientation),
                                trashed_at,
                                companions,
                                thumb_jpeg,
                            });
                        }
                        if let Err(e) = library.insert_trash_entries(&new_entries) {
                            eprintln!("mirume: insert_trash_entries: {e}");
                        }

                        // Purge emptied-bin catalog rows, partial-root selections, and cached
                        // thumbnails so removed items never linger as ghost Missing Files rows
                        // pointing at their old paths or poison future re-adds.
                        if !rep.forgotten.is_empty() {
                            if let Err(e) = library.purge_trashed_files(&rep.forgotten) {
                                error = Some(e.to_string());
                            }
                            let _ = thumbs.remove_chunked(&rep.forgotten, 2_000);
                        }
                        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                        s.record_trash_moves(rep.moves);
                        s.sync_roots_and_reload();
                    }
                    Err(e) => error = Some(e.to_string()),
                }
            }
            let _ = proxy.send_event(UserEvent::TrashFinished {
                window,
                activity_id,
                trashed,
                duplicates_sheet,
                error,
            });
        });
    }


    /// Duplicates sheet `Remove from Library`: deletes catalog rows only (files stay on disk),
    /// chunked off the main thread so removing thousands of duplicate entries stays responsive.
    pub(crate) fn remove_files_from_library(&mut self, id: WindowId, keys: &[i64]) {
        if keys.is_empty() {
            return;
        }
        let keys_vec = keys.to_vec();
        let (activity_id, _) = self.begin_activity(
            "Remove from Library",
            format!("Removing {} catalog entries…", keys_vec.len()),
            false,
        );
        if let Some(win) = self.windows.get_mut(&id) {
            win.ui.duplicates_sheet.status = Some(format!("Removing {} entries…", keys_vec.len()));
            win.dirty = true;
        }
        let library = Arc::clone(&self.library);
        let thumbs = Arc::clone(&self.thumbs);
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-remove-files".into()).spawn(move || {
            let error = match library.purge_trashed_files(&keys_vec) {
                Ok(_) => {
                    let _ = thumbs.remove_chunked(&keys_vec, 2_000);
                    None
                }
                Err(e) => Some(e.to_string()),
            };
            let _ = proxy.send_event(UserEvent::CatalogFilesRemoved {
                window: id,
                activity_id,
                keys: keys_vec,
                error,
            });
        });
    }


    pub(crate) fn copy_text_for_window(&mut self, id: WindowId, text: &str) {
        #[cfg(target_os = "macos")]
        mac::copy_text_to_pasteboard(text);
        if let Some(win) = self.windows.get_mut(&id) {
            win.ctx.copy_text(text.to_owned());
        }
    }


    pub(crate) fn copy_selected_media_to_clipboard(&mut self, id: WindowId) {
        let paths: Vec<PathBuf> = self
            .windows
            .get(&id)
            .map(|w| w.selected_items_cloned().into_iter().map(|it| it.path).collect())
            .unwrap_or_default();
        if paths.is_empty() {
            return;
        }
        #[cfg(target_os = "macos")]
        mac::copy_media_files_to_pasteboard(&paths);
        #[cfg(not(target_os = "macos"))]
        {
            let joined = paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n");
            self.copy_text_for_window(id, &joined);
        }
    }


    pub(crate) fn copy_selected_filenames_to_clipboard(&mut self, id: WindowId) {
        let names: Vec<String> = self
            .windows
            .get(&id)
            .map(|w| {
                w.selected_items_cloned()
                    .into_iter()
                    .filter_map(|it| it.path.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .collect()
            })
            .unwrap_or_default();
        if !names.is_empty() {
            self.copy_text_for_window(id, &names.join("\n"));
        }
    }


    pub(crate) fn copy_selected_paths_to_clipboard(&mut self, id: WindowId) {
        let paths: Vec<String> = self
            .windows
            .get(&id)
            .map(|w| {
                w.selected_items_cloned()
                    .into_iter()
                    .map(|it| it.path.to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        if !paths.is_empty() {
            let count = paths.len();
            self.copy_text_for_window(id, &paths.join("\n"));
            let msg = if count > 1 {
                self.tr.count("toast-copied-paths", count)
            } else {
                self.tr.t("toast-copied-path")
            };
            if let Some(win) = self.windows.get_mut(&id) {
                win.ui.push_toast(msg);
                win.dirty = true;
            }
        }
    }


    pub(crate) fn save_note_for_item(&mut self, item_key: i64, copy_override: Option<&str>, text: &str) {
        let (master_key, resolved_cid, _) = self.snapshot.resolve_item_target(item_key);
        let cid_opt = resolved_cid.map(str::to_owned).or_else(|| copy_override.map(str::to_owned));
        let clean = (!text.trim().is_empty()).then(|| text.to_owned());
        let has_note = clean.is_some();
        for win in self.windows.values_mut() {
            if let Some(meta) = win.selected_meta.as_mut()
                && meta.item_key == item_key
            {
                meta.note = clean.clone();
            }
        }
        self.db_writer.submit(&self.library, move |lib| {
            if let Some(cid) = cid_opt.as_deref() {
                let _ = lib.set_virtual_copy_note(cid, clean.as_deref());
            } else {
                let _ = lib.set_note(master_key, clean.as_deref());
            }
        });
        self.snapshot.patch_has_note_in_memory(item_key, has_note);
        self.sync_windows_from_current_snapshot();
        self.refresh_snapshot(None);
    }


    pub(crate) fn set_tag_on_selected(&mut self, id: WindowId, raw_tag: &str, add: bool) {
        let tag = raw_tag.trim();
        if tag.is_empty() {
            return;
        }
        let Some(selected_keys) = self.windows.get(&id).map(|w| w.selected_file_keys()) else {
            return;
        };
        if selected_keys.is_empty() {
            return;
        }
        let mut seen_masters = HashSet::with_capacity(selected_keys.len());
        let mut master_keys: Vec<i64> = Vec::with_capacity(selected_keys.len());
        let mut master_paths: Vec<(i64, PathBuf)> = Vec::new();
        for item_key in selected_keys {
            let master_key = self.snapshot.master_file_key(item_key);
            if seen_masters.insert(master_key) {
                master_keys.push(master_key);
                if self.settings.write_xmp_tags
                    && let Some(it) = self.snapshot.item_by_key(master_key)
                {
                    master_paths.push((master_key, it.path.clone()));
                }
            }
        }
        self.snapshot.patch_tag_in_memory(&master_keys, tag, add);
        let tag_owned = tag.to_owned();
        let xmp_writer = (self.settings.write_xmp_tags && !master_paths.is_empty()).then(|| self.xmp_writer.clone());
        self.db_writer.submit(&self.library, move |lib| {
            let _ = lib.set_user_tag_batch(&master_keys, &tag_owned, add);
            if let Some(xmp) = xmp_writer {
                for (master_key, path) in master_paths {
                    xmp.sync_triage(master_key, path);
                }
            }
        });
        self.sync_windows_from_current_snapshot();
        self.refresh_snapshot(None);
    }


    /// Current triage state of every selected item in `id` (virtual copies included).
    pub(crate) fn selected_triage_states(&self, id: WindowId) -> Vec<(TriageItemState, PathBuf)> {
        self.windows
            .get(&id)
            .map(|win| {
                let keys: HashSet<i64> = win.selected_file_keys().into_iter().collect();
                win.items
                    .iter()
                    .filter(|it| keys.contains(&it.key))
                    .map(|it| {
                        (
                            TriageItemState {
                                item_key: it.key,
                                rating: it.rating,
                                is_rejected: it.is_rejected,
                                label: it.label.clone(),
                                is_binned: it.is_binned,
                            },
                            it.path.clone(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }


    /// Writes triage `states` to SQLite in a single transaction (routing synthetic virtual-copy
    /// keys to `virtual_copy`), updates the in-memory snapshot immediately for instant UI response,
    /// and offloads any opt-in `.xmp` sidecar writes to a background thread.
    pub(crate) fn write_triage_states(&mut self, states: &[TriageItemState]) {
        if states.is_empty() {
            return;
        }
        type OwnedTriage<K> = (K, Option<u8>, bool, Option<String>, bool);
        let mut masters: Vec<OwnedTriage<i64>> = Vec::new();
        let mut copies: Vec<OwnedTriage<String>> = Vec::new();
        let mut xmp_targets: Vec<(i64, PathBuf)> = Vec::new();
        let mut patches: Vec<TriagePatch> = Vec::with_capacity(states.len());

        for st in states {
            let (master_key, copy_id, _) = self.snapshot.resolve_item_target(st.item_key);
            patches.push(TriagePatch {
                item_key: st.item_key,
                rating: st.rating,
                is_rejected: st.is_rejected,
                label: st.label.clone(),
                is_binned: st.is_binned,
            });
            if let Some(cid) = copy_id {
                copies.push((cid.to_owned(), st.rating, st.is_rejected, st.label.clone(), st.is_binned));
                continue;
            }
            masters.push((master_key, st.rating, st.is_rejected, st.label.clone(), st.is_binned));
            if self.settings.write_xmp_ratings
                && let Some(path) = self
                    .snapshot
                    .item_by_key(master_key)
                    .map(|it| it.path.clone())
                    .or_else(|| self.snapshot.collapsed_jpeg_by_key(master_key).map(|c| c.path.clone()))
            {
                xmp_targets.push((master_key, path));
            }
        }

        // SQLite off the UI thread, in order; `.xmp` sidecars read the committed rating, so they
        // enqueue onto the single serialized `XmpWriterWorker` right after the SQLite write.
        let xmp_writer = (self.settings.write_xmp_ratings && !xmp_targets.is_empty()).then(|| self.xmp_writer.clone());
        mark_own_write();
        self.db_writer.submit(&self.library, move |library| {
            let master_refs: Vec<mirume_db::MasterTriageBatchEntry<'_>> =
                masters.iter().map(|(k, r, rej, lbl, bin)| (*k, *r, *rej, lbl.as_deref(), *bin)).collect();
            let copy_refs: Vec<mirume_db::CopyTriageBatchEntry<'_>> =
                copies.iter().map(|(c, r, rej, lbl, bin)| (c.as_str(), *r, *rej, lbl.as_deref(), *bin)).collect();
            mark_own_write();
            if let Err(e) = library.set_triage_batch(&master_refs, &copy_refs) {
                eprintln!("mirume: triage batch: {e}");
            }
            mark_own_write();
            if let Some(xmp) = xmp_writer {
                for (master_key, path) in xmp_targets {
                    xmp.sync_triage(master_key, path);
                }
            }
        });

        self.snapshot.patch_triage_in_memory(&patches);
        self.sync_windows_after_triage(&patches);
        self.own_write_reload_due = Some(Instant::now() + OWN_WRITE_RELOAD_DELAY);
    }


    /// Culling fast path: patches each window's items in place when the change cannot alter what
    /// it shows (no 300k-item refilter per keypress); otherwise falls back to a full sync.
    pub(crate) fn sync_windows_after_triage(&mut self, patches: &[TriagePatch]) {
        let snapshot = &self.snapshot;
        let all_in_place = self
            .windows
            .values_mut()
            .all(|win| win.try_patch_triage_in_place(snapshot, patches));
        if !all_in_place {
            self.sync_windows_from_current_snapshot();
        }
    }


    /// Applies a triage change and pushes it onto the bounded `⌘Z` triage undo stack.
    pub(crate) fn commit_triage(&mut self, before: Vec<TriageItemState>, after: Vec<TriageItemState>) {
        if before.is_empty() {
            return;
        }
        self.write_triage_states(&after);
        self.triage_undo.push_back(TriageBatchOp { before, after });
        while self.triage_undo.len() > MAX_TRIAGE_UNDO {
            self.triage_undo.pop_front();
        }
        self.triage_redo.clear();
    }


    pub(crate) fn undo_triage(&mut self) -> bool {
        let Some(op) = self.triage_undo.pop_back() else { return false };
        self.write_triage_states(&op.before);
        self.triage_redo.push_back(op);
        true
    }


    pub(crate) fn redo_triage(&mut self) -> bool {
        let Some(op) = self.triage_redo.pop_back() else { return false };
        self.write_triage_states(&op.after);
        self.triage_undo.push_back(op);
        true
    }


    pub(crate) fn triage_states_for_rating_or_reject(&self, id: WindowId) -> Vec<TriageItemState> {
        let Some(win) = self.windows.get(&id) else {
            return Vec::new();
        };
        if win.is_viewing() {
            return win
                .selected
                .and_then(|i| win.items.get(i))
                .map(|it| {
                    vec![TriageItemState {
                        item_key: it.key,
                        rating: it.rating,
                        is_rejected: it.is_rejected,
                        label: it.label.clone(),
                        is_binned: it.is_binned,
                    }]
                })
                .unwrap_or_default();
        }
        self.selected_triage_states(id).into_iter().map(|(s, _)| s).collect()
    }


    pub(crate) fn apply_rating_to_selected(&mut self, id: WindowId, rating: u8) {
        let before = self.triage_states_for_rating_or_reject(id);
        if before.is_empty() {
            return;
        }
        let clamped = rating.min(5);
        let after: Vec<TriageItemState> = before
            .iter()
            .map(|s| TriageItemState {
                rating: (clamped > 0).then_some(clamped),
                is_rejected: false,
                ..s.clone()
            })
            .collect();
        self.commit_triage(before, after);
        #[cfg(target_os = "macos")]
        if clamped > 0 && self.settings.rating_chime {
            mac::play_rating_chime(clamped);
        }
    }


    pub(crate) fn toggle_reject_selected(&mut self, id: WindowId) {
        let before = self.triage_states_for_rating_or_reject(id);
        if before.is_empty() {
            return;
        }
        let any_unrejected = before.iter().any(|s| !s.is_rejected);
        let after = before
            .iter()
            .map(|s| TriageItemState {
                is_rejected: any_unrejected,
                rating: if any_unrejected { None } else { s.rating },
                ..s.clone()
            })
            .collect();
        self.commit_triage(before, after);
    }


    pub(crate) fn set_label_selected(&mut self, id: WindowId, label: Option<&str>) {
        let before: Vec<TriageItemState> = self.selected_triage_states(id).into_iter().map(|(s, _)| s).collect();
        let after = before
            .iter()
            .map(|s| TriageItemState { label: label.map(str::to_owned), ..s.clone() })
            .collect();
        self.commit_triage(before, after);
    }


    pub(crate) fn toggle_bin_selected(&mut self, id: WindowId) {
        let visible_before: Vec<TriageItemState> =
            self.selected_triage_states(id).into_iter().map(|(s, _)| s).collect();
        if visible_before.is_empty() {
            return;
        }
        let visible_count = visible_before.len();
        let any_unbinned = visible_before.iter().any(|s| !s.is_binned);
        // Include hidden collapsed RAW+JPEG companion JPEGs for any selected master RAW
        // (never for virtual copies) so Move to Culled, Restore, and Undo/Redo keep
        // both halves in sync and never leave orphaned JPEGs behind in All Media or Culled.
        let mut seen: HashSet<i64> = visible_before.iter().map(|s| s.item_key).collect();
        let mut before = visible_before;
        let companion_states: Vec<TriageItemState> = before
            .iter()
            .filter_map(|s| {
                let comp = self.snapshot.collapsed_raw_to_jpeg.get(&s.item_key)?;
                seen.insert(comp.key).then(|| TriageItemState {
                    item_key: comp.key,
                    rating: comp.rating,
                    is_rejected: comp.is_rejected,
                    label: comp.label.clone(),
                    is_binned: comp.is_binned,
                })
            })
            .collect();
        before.extend(companion_states);
        let after = before.iter().map(|s| TriageItemState { is_binned: any_unbinned, ..s.clone() }).collect();
        self.commit_triage(before, after);
        if visible_count > 0 {
            let msg = if any_unbinned {
                self.tr.count("toast-culled", visible_count)
            } else {
                self.tr.count("toast-restored-culled", visible_count)
            };
            if let Some(win) = self.windows.get_mut(&id) {
                win.ui.push_toast(msg);
                win.dirty = true;
            }
        }
    }
}

fn trash_record_to_ui(rec: &mirume_db::TrashHistoryRecord, is_offline: bool) -> TrashedItemUi {
    let parent_folder = rec
        .original_path
        .parent()
        .map(|p| {
            let comps: Vec<String> = p
                .components()
                .rev()
                .take(2)
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .filter(|s| s != "/")
                .collect();
            if comps.is_empty() {
                p.display().to_string()
            } else {
                comps.into_iter().rev().collect::<Vec<_>>().join("/")
            }
        })
        .unwrap_or_default();
    let kind_badge = Path::new(&rec.filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_uppercase())
        .filter(|s| !s.is_empty() && s.len() <= 5)
        .unwrap_or_else(|| match rec.kind {
            MediaKind::Raw => "RAW".to_owned(),
            MediaKind::Video => "VID".to_owned(),
            MediaKind::Image => "IMG".to_owned(),
            MediaKind::Sidecar => "XMP".to_owned(),
        });
    let aspect = match (rec.pixel_width, rec.pixel_height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => {
            if matches!(rec.orientation, Some(5..=8)) {
                h as f32 / w as f32
            } else {
                w as f32 / h as f32
            }
        }
        _ => 1.5,
    };
    let volume_label = rec
        .volume_mount_point
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| rec.volume_mount_point.display().to_string());

    TrashedItemUi {
        id: rec.id,
        original_path: rec.original_path.clone(),
        trashed_path: rec.trashed_path.clone(),
        filename: rec.filename.clone(),
        parent_folder,
        kind_badge,
        size_bytes: rec.size_bytes,
        aspect,
        trashed_at: rec.trashed_at,
        has_jpeg_companion: rec.companions.iter().any(|c| c.kind == "jpeg"),
        has_xmp_sidecar: rec.companions.iter().any(|c| c.kind == "xmp"),
        is_offline,
        volume_label,
    }
}
