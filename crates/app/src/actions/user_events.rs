use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;
use egui_winit::accesskit_winit;
use mirume_ui::chrome::SidebarScope;
use winit::event_loop::ActiveEventLoop;

use crate::{App, BenchMode, logging};
use crate::events::UserEvent;
use crate::trace;
use crate::workers::OWN_WRITE_RELOAD_DELAY;

impl App {
    /// Clears thumbnail/decode failure caches, refreshes known `thumbs.sqlite` rows,
    /// and schedules a full grid+viewer cache invalidation + forced viewport thumb
    /// sync once the incoming async `SnapshotWorker` result lands.
    fn invalidate_media_caches_for_next_snapshot(&mut self) {
        self.raw_thumb_cache.clear();
        self.viewport_thumbs.clear_failed();
        self.viewport_thumbs.refresh_known();
        self.last_viewport_demand_sig.clear();
        self.pending_force_thumb_sync = true;
        self.pending_refresh_layer_media = true;
    }

    pub(crate) fn handle_user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            #[cfg(target_os = "macos")]
            UserEvent::Menu(menu_id) => {
                if let Some((cmd, args)) = self.menu.as_ref().and_then(|m| m.resolve(&menu_id)) {
                    self.dispatch(event_loop, None, cmd, args);
                }
            }
            UserEvent::AccessKit(e) => {
                if let Some(win) = self.windows.get_mut(&e.window_id) {
                    match e.window_event {
                        accesskit_winit::WindowEvent::InitialTreeRequested => {
                            win.ctx.enable_accesskit();
                            win.dirty = true;
                        }
                        accesskit_winit::WindowEvent::ActionRequested(request) => {
                            win.state.on_accesskit_action_request(request);
                            win.dirty = true;
                        }
                        accesskit_winit::WindowEvent::AccessibilityDeactivated => win.ctx.disable_accesskit(),
                    }
                } else if let Some(sw) = self.settings_window.as_mut()
                    && sw.window.id() == e.window_id
                {
                    match e.window_event {
                        accesskit_winit::WindowEvent::InitialTreeRequested => {
                            sw.ctx.enable_accesskit();
                            sw.dirty = true;
                        }
                        accesskit_winit::WindowEvent::ActionRequested(request) => {
                            sw.state.on_accesskit_action_request(request);
                            sw.dirty = true;
                        }
                        accesskit_winit::WindowEvent::AccessibilityDeactivated => sw.ctx.disable_accesskit(),
                    }
                }
            }
            UserEvent::FirstPresent => {
                let ms = self.started.elapsed().as_secs_f64() * 1000.0;
                trace(self.started, "first present");
                if self.args.bench == Some(BenchMode::Startup) {
                    println!("RESULT {{\"bench\":\"startup\",\"first_present_ms\":{ms:.1}}}");
                    event_loop.exit();
                }
            }
            UserEvent::Presented => {}
            UserEvent::DbChanged => {
                self.db_changed_pending.store(false, Ordering::Release);
                self.refresh_snapshot(None);
            }
            UserEvent::OwnWritesCommitted => {
                self.own_write_reload_due = Some(Instant::now() + OWN_WRITE_RELOAD_DELAY);
            }
            UserEvent::OwnWritesSettled => {
                self.refresh_snapshot(None);
            }
            UserEvent::UpdaterChanged => {
                self.mark_all_dirty();
            }
            UserEvent::ThumbnailsUpdated => {
                self.viewport_thumbs.refresh_known();
                self.snapshot.cache_bytes = self.thumbs.total_bytes().unwrap_or(0);
                self.snapshot.thumb_sizes = self.thumbs.dimensions().unwrap_or_default();
                for win in self.windows.values_mut() {
                    win.last_thumb_refresh_rev = win.last_thumb_refresh_rev.wrapping_add(1);
                    win.pending_grid_hist_sig = None;
                    win.filmstrip_thumbs.reset_missing();
                    win.layer.refresh_thumbnails();
                    win.renderer.request_frame();
                    win.dirty = true;
                }
                self.sync_viewport_thumbnails(false);
            }
            UserEvent::ViewportThumbnails(upd) => {
                self.viewport_thumb_progress = upd.progress;
                if !upd.generated.is_empty() {
                    let mut inv_ids: Vec<i64> = Vec::with_capacity(upd.generated.len());
                    let mut ready_masters: HashSet<i64> = HashSet::with_capacity(upd.generated.len());
                    for g in &upd.generated {
                        ready_masters.insert(g.file_id);
                        inv_ids.push(g.file_id);
                        if g.width > 0 && g.height > 0 {
                            let newly_inserted =
                                self.snapshot.thumb_sizes.insert(g.file_id, (g.width, g.height)).is_none();
                            if newly_inserted {
                                self.snapshot.cache_bytes =
                                    self.snapshot.cache_bytes.saturating_add(g.bytes as u64);
                            }
                        }
                    }
                    if !self.snapshot.virtual_copy_map.is_empty() {
                        for (&vc_key, &(master_key, _, _)) in &self.snapshot.virtual_copy_map {
                            if ready_masters.contains(&master_key) {
                                inv_ids.push(vc_key);
                                if let Some(&sz) = self.snapshot.thumb_sizes.get(&master_key) {
                                    self.snapshot.thumb_sizes.insert(vc_key, sz);
                                }
                            }
                        }
                    }
                    for win in self.windows.values_mut() {
                        win.last_thumb_refresh_rev = win.last_thumb_refresh_rev.wrapping_add(1);
                        win.pending_grid_hist_sig = None;
                        win.filmstrip_thumbs.clear_missing_for(&inv_ids);
                        win.layer.invalidate_thumb_ids(&inv_ids);
                        win.renderer.request_frame();
                        win.dirty = true;
                    }
                    self.sync_viewport_thumbnails(false);
                } else {
                    self.mark_all_dirty();
                }
            }
            UserEvent::Progress(p) => {
                self.progress = p;
                self.mark_all_dirty();
            }
            UserEvent::SessionChanged(last_scan) => {
                self.scanning_roots.clear();
                self.invalidate_media_caches_for_next_snapshot();
                self.refresh_snapshot(last_scan);
                if !self.after_scan_exec.is_empty() {
                    let cmds = std::mem::take(&mut self.after_scan_exec);
                    for (id, args) in cmds {
                        self.dispatch(event_loop, None, id, args);
                    }
                }
                if !self.queued.is_empty() {
                    let jobs = std::mem::take(&mut self.queued);
                    self.spawn_session_job(jobs);
                }
                self.mark_all_dirty();
            }
            UserEvent::ExportFinished { window, result } => {
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.export_sheet.status = Some(match result {
                        Ok(msg) => msg,
                        Err(err) => format!("Export error: {err}"),
                    });
                    win.dirty = true;
                }
            }
            UserEvent::MultiExportFinished { window, activity_id, result } => {
                let detail = match &result {
                    Ok(msg) => msg.clone(),
                    Err(err) => format!("Export error: {err}"),
                };
                self.update_activity(activity_id, None, detail.clone(), Some(1.0), true);
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.multi_export_sheet.running = false;
                    win.ui.multi_export_sheet.status = Some(detail);
                    win.dirty = true;
                }
            }
            UserEvent::ImportProgress { window, activity_id, completed, total } => {
                if let Some(win) = self.windows.get_mut(&window)
                    && win.ui.import_sheet.activity_id == Some(activity_id)
                {
                    win.ui.import_sheet.completed = completed;
                    win.ui.import_sheet.total_files = total;
                    win.ui.import_sheet.status = Some(format!("Verifying SHA-256: {completed} / {total}"));
                    win.ui.import_sheet.status_is_error = false;
                    win.dirty = true;
                }
            }
            UserEvent::ImportFinished { window, activity_id, result, eject_error } => {
                self.active_import_sources.remove(&activity_id);
                let is_error = result.is_err() || eject_error.is_some();
                let detail = match &result {
                    Ok(msg) => msg.clone(),
                    Err(err) => format!("Import error: {err}"),
                };
                self.update_activity(activity_id, None, detail.clone(), Some(1.0), true);
                self.invalidate_media_caches_for_next_snapshot();
                self.refresh_session_views();
                self.refresh_snapshot(None);
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.import_sheet.running = false;
                    win.ui.import_sheet.activity_id = None;
                    win.ui.import_sheet.status = Some(detail);
                    win.ui.import_sheet.status_is_error = is_error;
                    win.dirty = true;
                }
            }
            UserEvent::VolumeChanged(ev) => {
                self.gate.invalidate_card_roots_cache();
                let mut batch = vec![ev];
                for extra in self.volume_watcher.poll_events() {
                    if !batch.contains(&extra) {
                        batch.push(extra);
                    }
                }
                self.handle_volume_events(&batch);
            }
            UserEvent::VolumeEjectFinished { mount_path, activity_id, result } => {
                let label = mount_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| mount_path.display().to_string());
                match &result {
                    Ok(()) => {
                        self.update_activity(activity_id, None, format!("Ejected {label}"), Some(1.0), true);
                    }
                    Err(err) => {
                        let msg = format!("Eject {label} failed: {err}");
                        logging::error("volume", &msg);
                        self.update_activity(activity_id, None, msg.clone(), Some(1.0), true);
                        for win in self.windows.values_mut() {
                            if win.ui.import_sheet.open
                                && win.ui.import_sheet.source.as_ref().is_some_and(|s| s.starts_with(&mount_path))
                            {
                                win.ui.import_sheet.status = Some(msg.clone());
                                win.ui.import_sheet.status_is_error = true;
                                win.dirty = true;
                            }
                        }
                    }
                }
                self.refresh_session_views();
                self.refresh_snapshot(None);
                self.mark_all_dirty();
            }
            UserEvent::DuplicatesFinished { window, activity_id, result } => {
                let (groups_opt, detail) = match result {
                    Ok(groups) => {
                        let n = groups.len();
                        (Some(groups), format!("Found {n} duplicate groups"))
                    }
                    Err(err) => (None, format!("Duplicates error: {err}")),
                };
                self.update_activity(activity_id, None, detail.clone(), Some(1.0), true);
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.duplicates_sheet.scanning = false;
                    if let Some(groups) = groups_opt {
                        win.ui.duplicates_sheet.groups = groups;
                    }
                    win.ui.duplicates_sheet.status = Some(detail);
                    win.dirty = true;
                }
            }
            UserEvent::ActivityUpdate { id, title, detail, fraction, finished } => {
                self.update_activity(id, Some(title), detail, fraction, finished);
                if let Some(frac) = fraction {
                    for win in self.windows.values_mut() {
                        if win.ui.multi_export_sheet.running {
                            let total = win.ui.multi_export_sheet.total_files;
                            win.ui.multi_export_sheet.completed_files =
                                ((frac.clamp(0.0, 1.0) * total as f32).round() as usize).min(total);
                            win.dirty = true;
                        }
                    }
                }
            }
            UserEvent::ImmichStatus { window, connected, status, refresh } => {
                if refresh {
                    self.viewport_thumbs.clear_failed();
                    self.refresh_snapshot(None);
                    self.sync_viewport_thumbnails(true);
                }
                if let Some(sw) = self.settings_window.as_mut() {
                    sw.ui.immich_settings.syncing = false;
                    if let Some(c) = connected {
                        sw.ui.immich_settings.connected = c;
                    }
                    sw.ui.immich_settings.asset_count = self.snapshot.immich_all_count;
                    sw.ui.immich_settings.status = Some(status.clone());
                    sw.dirty = true;
                }
                if let Some(wid) = window
                    && let Some(win) = self.windows.get_mut(&wid)
                {
                    win.ui.immich_settings.syncing = false;
                    if let Some(c) = connected {
                        win.ui.immich_settings.connected = c;
                    }
                    win.ui.immich_settings.asset_count = self.snapshot.immich_all_count;
                    win.ui.immich_settings.status = Some(status);
                    win.dirty = true;
                } else {
                    for win in self.windows.values_mut() {
                        win.ui.immich_settings.syncing = false;
                        if let Some(c) = connected {
                            win.ui.immich_settings.connected = c;
                        }
                        win.ui.immich_settings.asset_count = self.snapshot.immich_all_count;
                        win.ui.immich_settings.status = Some(status.clone());
                        win.dirty = true;
                    }
                }
            }
            UserEvent::TeamSyncFinished { applied } => {
                self.team_sync_in_flight.store(false, Ordering::Release);
                self.refresh_session_views();
                if applied > 0 {
                    self.refresh_snapshot(None);
                } else {
                    self.mark_all_dirty();
                }
            }
            UserEvent::SnapshotReady { generation, snapshot, load_immich_remote, select_path } => {
                let was_loading_initial = self.loading_initial_snapshot;
                let mut snap = *snapshot;
                snap.sidebar_data.os_trash_count = self.trashed_items.len();
                snap.sidebar_data.os_trash_bytes = self.trashed_total_bytes;
                self.apply_ready_snapshot(generation, snap, load_immich_remote, select_path);
                if was_loading_initial && self.args.open.is_empty() && !self.after_scan_exec.is_empty() {
                    let pending = std::mem::take(&mut self.after_scan_exec);
                    for (cmd, args) in pending {
                        self.dispatch(event_loop, None, cmd, args);
                    }
                }
            }
            UserEvent::RootRemoved { root_key, activity_id, removed_files, error } => {
                logging::info(
                    "library",
                    format!("root removed key={root_key} files={removed_files} error={error:?}"),
                );
                let detail = match error {
                    Some(e) => format!("Remove folder error: {e}"),
                    None => format!("Removed {removed_files} catalog entries"),
                };
                self.update_activity(activity_id, None, detail, Some(1.0), true);
                self.invalidate_media_caches_for_next_snapshot();
                self.refresh_session_views();
                self.refresh_snapshot(None);
                self.mark_all_dirty();
            }
            UserEvent::ThumbCacheCleared { ok } => {
                if ok {
                    logging::info("thumb", "cleared thumbnail cache");
                    self.viewport_thumbs.clear_cache();
                    self.last_viewport_demand_sig.clear();
                    self.seeded_edited_thumbs.clear();
                    self.latest_requested_edited_hash.clear();
                    for win in self.windows.values_mut() {
                        win.filmstrip_thumbs.clear();
                        win.layer.refresh_thumbnails();
                        win.renderer.request_frame();
                    }
                    self.refresh_snapshot(None);
                    self.sync_viewport_thumbnails(true);
                }
            }
            UserEvent::SmartAlbumCountReady { window, predicate_json, db_revision, count } => {
                if let Some(win) = self.windows.get_mut(&window)
                    && win.ui.smart_album_sheet.open
                    && win.smart_album_count_sig.as_ref() == Some(&(predicate_json, db_revision))
                {
                    win.ui.smart_album_sheet.live_match_count = count;
                    win.dirty = true;
                }
            }
            UserEvent::SelectionProbeReady { window, item_key, foreign_xmp, log_profile } => {
                if let Some(win) = self.windows.get_mut(&window)
                    && win.selected.and_then(|i| win.items.get(i)).is_some_and(|it| it.key == item_key)
                {
                    if win.foreign_xmp != foreign_xmp {
                        win.foreign_xmp = foreign_xmp;
                        win.dirty = true;
                    }
                    if let Some(lp) = log_profile
                        && win.log_profile != Some(lp)
                    {
                        win.log_profile = Some(lp);
                        win.dirty = true;
                    }
                }
            }
            UserEvent::ImportDiscoveryReady { window, source, summary } => {
                if self.camera_cards_ui.iter().any(|c| c.mount_path == source) {
                    self.card_media_counts.insert(source.clone(), summary.total_files);
                    for card in &mut self.camera_cards_ui {
                        if card.mount_path == source {
                            card.media_count = summary.total_files;
                        }
                    }
                    self.mark_all_dirty();
                }
                if let Some(win) = self.windows.get_mut(&window)
                    && win.ui.import_sheet.source.as_ref() == Some(&source)
                {
                    win.ui.import_sheet.discovered_count = summary.total_files;
                    win.ui.import_sheet.discovered_groups = summary.groups;
                    win.ui.import_sheet.already_imported_count = summary.already_imported_files;
                    win.ui.import_sheet.total_files = if win.ui.import_sheet.skip_duplicates {
                        summary.outstanding_files
                    } else {
                        summary.total_files
                    };
                    win.ui.import_sheet.status = None;
                    win.ui.import_sheet.status_is_error = false;
                    win.dirty = true;
                }
            }
            UserEvent::RelinkFinished { window, activity_id, folder, relinked, missing_left, error } => {
                let status = match error {
                    Some(e) => format!("Relink error: {e}"),
                    None => format!("Relinked {relinked} files ({missing_left} remaining)"),
                };
                self.update_activity(activity_id, None, status.clone(), Some(1.0), true);
                self.invalidate_media_caches_for_next_snapshot();
                self.refresh_snapshot(None);
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.relink_sheet.open = true;
                    win.ui.relink_sheet.search_folder = Some(folder);
                    win.ui.relink_sheet.matched_count = relinked;
                    win.ui.relink_sheet.missing_count = missing_left;
                    win.ui.relink_sheet.status = Some(status);
                    win.dirty = true;
                }
            }
            UserEvent::CaptureOneInspected { window, catalog_path, result } => {
                if let Some(win) = self.windows.get_mut(&window)
                    && win.ui.capture_one_sheet.catalog_path.as_ref() == Some(&catalog_path)
                {
                    match result {
                        Ok(insp) => {
                            win.ui.capture_one_sheet.folder_mappings = insp.mappings;
                            win.ui.capture_one_sheet.status = Some(format!(
                                "Catalog: {} images, {} collections",
                                insp.total_images, insp.collection_count
                            ));
                        }
                        Err(e) => {
                            win.ui.capture_one_sheet.folder_mappings.clear();
                            win.ui.capture_one_sheet.status = Some(format!("Catalog error: {e}"));
                        }
                    }
                    win.dirty = true;
                }
            }
            UserEvent::CaptureOneImported { window, activity_id, result } => {
                let status = match &result {
                    Ok(rep) => format!(
                        "Matched {} images · {} ratings, {} albums, {} keywords",
                        rep.matched_images,
                        rep.ratings_applied,
                        rep.albums_created + rep.albums_updated,
                        rep.keyword_links_added
                    ),
                    Err(e) => format!("Capture One import error: {e}"),
                };
                self.update_activity(activity_id, None, status.clone(), Some(1.0), true);
                self.refresh_snapshot(None);
                if let Some(win) = self.windows.get_mut(&window) {
                    if let Ok(rep) = result {
                        win.ui.capture_one_sheet.imported_items = rep.matched_images;
                        win.ui.capture_one_sheet.imported_recipes = rep.ratings_applied;
                    }
                    win.ui.capture_one_sheet.status = Some(status);
                    win.dirty = true;
                }
            }
            UserEvent::TrashFinished { window, activity_id, trashed, duplicates_sheet, error } => {
                let detail = match error {
                    Some(e) if trashed == 0 => format!("Trash error: {e}"),
                    Some(e) => format!("Moved {trashed} item(s) to Trash ({e})"),
                    None => format!("Moved {trashed} item(s) to Trash"),
                };
                self.update_activity(activity_id, None, detail.clone(), Some(1.0), true);
                self.invalidate_media_caches_for_next_snapshot();
                self.refresh_session_views();
                self.refresh_snapshot(None);
                self.reconcile_trash_entries(self.any_window_in_os_trash());
                if trashed > 0 {
                    let toast = self.tr.count("toast-moved-to-trash", trashed);
                    let target_win = window.or(self.focused).or_else(|| self.windows.keys().next().copied());
                    if let Some(wid) = target_win
                        && let Some(win) = self.windows.get_mut(&wid)
                    {
                        win.ui.push_toast(toast);
                        win.dirty = true;
                    }
                }
                if duplicates_sheet
                    && let Some(wid) = window
                    && let Some(win) = self.windows.get_mut(&wid)
                {
                    win.ui.duplicates_sheet.selected_trash_keys.clear();
                    win.ui.duplicates_sheet.status = Some(detail);
                    win.dirty = true;
                }
            }
            UserEvent::PutBackFinished { window, activity_id, restored, conflicts, error } => {
                let detail = match error {
                    Some(e) => format!("Put Back error: {e}"),
                    None if conflicts > 0 && restored == 0 => {
                        format!("Could not put back {conflicts} file(s) — path conflict")
                    }
                    None => format!("Restored {restored} file(s) from Trash"),
                };
                self.update_activity(activity_id, None, detail, Some(1.0), true);
                self.invalidate_media_caches_for_next_snapshot();
                self.refresh_session_views();
                self.refresh_snapshot(None);
                self.reconcile_trash_entries(self.any_window_in_os_trash());
                let target_win = window.or(self.focused).or_else(|| self.windows.keys().next().copied());
                if let Some(wid) = target_win
                    && let Some(win) = self.windows.get_mut(&wid)
                {
                    if conflicts > 0 {
                        win.ui.push_error_toast(self.tr.count("toast-put-back-conflict", conflicts));
                    } else if restored > 0 {
                        win.ui.push_toast(self.tr.count("toast-put-back", restored));
                    }
                    win.dirty = true;
                }
            }
            UserEvent::TrashReconciled { entries, total_bytes, thumbs_rgba, thumbs_loaded } => {
                self.trash_reconcile_in_flight.store(false, Ordering::Release);
                self.trashed_items = entries;
                self.trashed_total_bytes = total_bytes;
                if thumbs_loaded {
                    self.trashed_thumbs_rgba = thumbs_rgba;
                    self.trashed_thumbs_loaded = true;
                } else if !self.any_window_in_os_trash() {
                    self.trashed_thumbs_rgba.clear();
                    self.trashed_thumbs_loaded = false;
                }
                self.snapshot.sidebar_data.os_trash_count = self.trashed_items.len();
                self.snapshot.sidebar_data.os_trash_bytes = total_bytes;
                self.can_put_back_trash = !self.trashed_items.is_empty();
                self.mark_all_dirty();
            }
            UserEvent::ImmichMappingsDiscovered { window, discovered } => {
                let found = discovered.len();
                if let Some(win) = self.windows.get_mut(&window) {
                    for pair in &discovered {
                        if !win.ui.immich_settings.path_mappings.contains(pair) {
                            win.ui.immich_settings.path_mappings.push(pair.clone());
                        }
                    }
                    win.ui.immich_settings.status = Some(format!("Discovered {found} local mount mappings"));
                    win.dirty = true;
                }
                if let Some(sw) = self.settings_window.as_mut() {
                    for pair in discovered {
                        if !sw.ui.immich_settings.path_mappings.contains(&pair) {
                            sw.ui.immich_settings.path_mappings.push(pair);
                        }
                    }
                    sw.ui.immich_settings.status = Some(format!("Discovered {found} local mount mappings"));
                    sw.dirty = true;
                }
            }
            UserEvent::ImmichPublishFinished { window, activity_id, published, last_err } => {
                let status = match last_err {
                    Some(e) if published == 0 => format!("Publish error: {e}"),
                    _ => format!("Published {published} __edit renders"),
                };
                self.update_activity(activity_id, None, status.clone(), Some(1.0), true);
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.immich_settings.status = Some(status.clone());
                    win.dirty = true;
                }
                if let Some(sw) = self.settings_window.as_mut() {
                    sw.ui.immich_settings.status = Some(status);
                    sw.dirty = true;
                }
            }
            UserEvent::LutExportFinished { window, status } => {
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.export_lut_sheet.status = Some(status);
                    win.dirty = true;
                }
            }
            UserEvent::DevelopComputeFinished {
                window,
                item_key,
                recipe,
                external_masks,
                face_count,
                clear_foreign_xmp,
            } => {
                let lib = Arc::clone(&self.library);
                let mut should_refresh = false;
                if let Some(win) = self.windows.get_mut(&window)
                    && win.selected.and_then(|i| win.items.get(i)).is_some_and(|it| it.key == item_key)
                {
                    if clear_foreign_xmp {
                        win.foreign_xmp = None;
                        should_refresh = true;
                    }
                    if let Some(fc) = face_count {
                        win.has_faces = fc > 0;
                        win.detected_face_count = fc;
                    }
                    if let Some(ext) = external_masks {
                        let mut changed = false;
                        if let Some(m) = ext.subject {
                            win.external_masks.subject = Some(m);
                            changed = true;
                        }
                        if let Some(m) = ext.people {
                            win.external_masks.people = Some(m);
                            changed = true;
                        }
                        for (region, m) in ext.faces {
                            win.external_masks.faces.insert(region, m);
                            changed = true;
                        }
                        for (sel, m) in ext.selections {
                            if let Some(existing) = win.external_masks.selections.iter_mut().find(|(s, _)| *s == sel) {
                                existing.1 = m;
                            } else {
                                win.external_masks.selections.push((sel, m));
                            }
                            changed = true;
                        }
                        if changed {
                            win.viewer.set_external_masks(Some(Arc::new(win.external_masks.clone())));
                        }
                    }
                    if let Some(next) = recipe {
                        win.commit_recipe(&lib, *next);
                    }
                    win.dirty = true;
                }
                if should_refresh {
                    self.refresh_snapshot(None);
                }
            }
            UserEvent::LookReferenceReady { window, name, profile } => {
                if let Some(win) = self.windows.get_mut(&window) {
                    win.active_look_profile = Some((name, profile));
                    win.dirty = true;
                }
            }
            UserEvent::PortraitFacesReady { window, item_key, face_count, faces } => {
                if let Some(win) = self.windows.get_mut(&window)
                    && win.selected.and_then(|i| win.items.get(i)).is_some_and(|it| it.key == item_key)
                {
                    win.has_faces = face_count > 0;
                    win.detected_face_count = face_count;
                    for (region, m) in faces {
                        win.external_masks.faces.insert(region, m);
                    }
                    if !win.external_masks.faces.is_empty() {
                        win.viewer.set_external_masks(Some(Arc::new(win.external_masks.clone())));
                    }
                    win.dirty = true;
                }
            }
            UserEvent::ProjectOpened { path, result } => {
                if let Err(e) = result {
                    logging::error("project", format!("open_project {} failed: {e}", path.display()));
                    let (aid, _) = self.begin_activity("Open Project", format!("{}: {e}", path.display()), false);
                    self.update_activity(aid, None, format!("{}: {e}", path.display()), Some(1.0), true);
                } else {
                    for win in self.windows.values_mut() {
                        let tab = win.tab_mut();
                        tab.scope = SidebarScope::AllMedia;
                        tab.multi_scopes.clear();
                        tab.viewing = false;
                        win.last_scope_anchor = SidebarScope::AllMedia;
                    }
                    self.refresh_session_views();
                    self.refresh_snapshot(None);
                    self.prefs.recent_projects = self.recent_projects.clone();
                    self.save_prefs_from_focused(true);
                    let all_roots = self.library.roots().unwrap_or_default();
                    let mounted_root_keys: Vec<i64> = all_roots
                        .iter()
                        .filter(|r| {
                            let rp = PathBuf::from(&r.path);
                            let in_proj = self.active_project.as_ref().is_none_or(|p| {
                                p.roots.iter().any(|pr| pr == &rp)
                            });
                            in_proj && rp.is_dir()
                        })
                        .map(|r| r.key)
                        .collect();
                    if let Some(proj) = self.active_project.as_ref() {
                        logging::info(
                            "project",
                            format!(
                                "opened project={} roots={} mounted_scan_roots={} member_keys={}",
                                path.display(),
                                proj.roots.len(),
                                mounted_root_keys.len(),
                                proj.member_file_keys.len(),
                            ),
                        );
                    }
                    if !mounted_root_keys.is_empty() {
                        self.spawn_project_roots_scan(mounted_root_keys);
                    }
                    self.mark_all_dirty();
                }
            }
            UserEvent::CatalogFilesRemoved { window, activity_id, keys, error } => {
                let count = keys.len();
                let status = match &error {
                    None => format!("Removed {count} files from the library (files on disk untouched)"),
                    Some(e) => format!("Remove error: {e}"),
                };
                self.update_activity(activity_id, None, status.clone(), Some(1.0), true);
                self.invalidate_media_caches_for_next_snapshot();
                self.refresh_snapshot(None);
                if let Some(win) = self.windows.get_mut(&window) {
                    if error.is_none() {
                        let removed: HashSet<i64> = keys.into_iter().collect();
                        for g in &mut win.ui.duplicates_sheet.groups {
                            g.members.retain(|m| !removed.contains(&m.key));
                        }
                        win.ui.duplicates_sheet.groups.retain(|g| g.members.len() > 1);
                        win.ui.duplicates_sheet.selected_trash_keys.retain(|k| !removed.contains(k));
                    }
                    win.ui.duplicates_sheet.status = Some(status);
                    win.dirty = true;
                }
            }
            UserEvent::TeamActionFinished => {
                self.refresh_session_views();
                self.refresh_snapshot(None);
                self.mark_all_dirty();
            }
            UserEvent::RootScanFinished { root_keys, stats, select_path } => {
                for root_key in &root_keys {
                    self.scanning_roots.remove(root_key);
                }
                self.invalidate_media_caches_for_next_snapshot();
                self.refresh_snapshot_selecting(stats, select_path);
                if !self.queued.is_empty() {
                    let jobs = std::mem::take(&mut self.queued);
                    self.spawn_session_job(jobs);
                }
                self.mark_all_dirty();
            }
            UserEvent::EditedThumbReady { file_key, recipe_hash, jpeg, rgba, histogram, as_shot_wb, from_gpu_viewer } => {
                if self
                    .latest_requested_edited_hash
                    .get(&file_key)
                    .is_some_and(|latest| latest != &recipe_hash)
                {
                    return;
                }
                if !from_gpu_viewer
                    && jpeg.is_some()
                    && self
                        .gpu_captured_edited_hash
                        .get(&file_key)
                        .is_some_and(|captured| captured == &recipe_hash)
                {
                    return;
                }
                if jpeg.is_some() {
                    if from_gpu_viewer {
                        self.gpu_captured_edited_hash.insert(file_key, recipe_hash.clone());
                    }
                    self.seeded_edited_thumbs.insert(file_key, recipe_hash.clone());
                } else {
                    self.gpu_captured_edited_hash.remove(&file_key);
                    self.seeded_edited_thumbs.remove(&file_key);
                }
                for win in self.windows.values_mut() {
                    let store = win.layer.edited_thumbs();
                    match &jpeg {
                        Some(bytes) => store.insert(file_key, bytes.clone()),
                        None => {
                            store.remove(file_key);
                        }
                    }
                    win.layer.invalidate_thumb_ids(&[file_key]);

                    // Keep cached Viewer filmstrip thumbnails synchronized with live edits
                    // directly from worker RGBA (zero main-thread JPEG decode).
                    if win.filmstrip_thumbs.contains(file_key) {
                        match &rgba {
                            Some((w, h, pixels)) => {
                                win.filmstrip_thumbs.update_rgba(&win.ctx, file_key, *w, *h, pixels);
                            }
                            None => {
                                win.filmstrip_thumbs.invalidate(file_key);
                            }
                        }
                    } else if rgba.is_some() {
                        win.filmstrip_thumbs.clear_missing_for(&[file_key]);
                    }

                    if histogram.is_some()
                        && win
                            .pending_grid_hist_sig
                            .as_ref()
                            .is_some_and(|(k, h)| *k == file_key && h == &recipe_hash)
                    {
                        win.pending_grid_hist_sig = None;
                    }

                    // Live Navigator texture for the selected item directly from worker RGBA.
                    let is_selected = win.selected.and_then(|i| win.items.get(i)).is_some_and(|it| it.key == file_key);
                    if is_selected {
                        match &rgba {
                            Some((w, h, pixels)) => {
                                let color = egui::ColorImage::from_rgba_unmultiplied(
                                    [*w as usize, *h as usize],
                                    pixels,
                                );
                                let handle = win.ctx.load_texture(
                                    format!("edited-preview-{file_key}"),
                                    color,
                                    egui::TextureOptions::LINEAR,
                                );
                                win.edited_preview_tex = Some((file_key, handle, [*w, *h]));
                            }
                            None => {
                                if win.edited_preview_tex.as_ref().is_some_and(|(k, _, _)| *k == file_key) {
                                    win.edited_preview_tex = None;
                                }
                            }
                        }
                        // When no GPU Viewer owns the selected item, publish the CPU histogram
                        // and any resolved RAW as-shot WB so Grid Inspector WB sliders show real Kelvin/Tint.
                        if !win.uses_gpu_viewer_for_selected() {
                            if let Some(h) = &histogram {
                                win.layer.histogram_slot().set(Some(Arc::clone(h)));
                                win.last_grid_hist_sig = Some((file_key, recipe_hash.clone()));
                            }
                            if let Some(wb) = as_shot_wb
                                && win.layer.as_shot_wb_slot().get().is_none()
                            {
                                win.layer.as_shot_wb_slot().set(Some(wb));
                            }
                        }
                    }
                    win.renderer.request_frame();
                    win.dirty = true;
                }
            }
            UserEvent::LookPreviewsReady => {
                for win in self.windows.values_mut() {
                    win.dirty = true;
                }
            }
            UserEvent::VideoOpenReady { window, generation, item_key, path, reachable } => {
                if let Some(win) = self.windows.get_mut(&window) {
                    win.finish_video_open(generation, item_key, &path, reachable);
                }
            }
            UserEvent::AlbumCreated { window, album_key } => {
                self.refresh_snapshot(None);
                if let Some(win) = self.windows.get_mut(&window) {
                    win.tab_mut().scope = SidebarScope::Album(album_key);
                    win.tab_mut().multi_scopes.clear();
                    win.sync_items(&self.snapshot);
                }
            }
            UserEvent::SmartAlbumSaved { window, smart_album_key } => {
                self.refresh_snapshot(None);
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.smart_album_sheet.open = false;
                    win.tab_mut().scope = SidebarScope::SmartAlbum(smart_album_key);
                    win.tab_mut().multi_scopes.clear();
                    win.sync_items(&self.snapshot);
                }
            }
            UserEvent::VirtualCopyCreated { window, file_key, copy_id, copy_number, recipe } => {
                let vc_key = crate::workspace::synthetic_virtual_copy_key(file_key, &copy_id, copy_number);
                if !recipe.is_identity() {
                    self.schedule_edited_thumb_for_item(vc_key, *recipe);
                }
                if let Some(win) = self.windows.get_mut(&window) {
                    win.tab_mut().selected_key = Some(vc_key);
                    win.active_copy_id = Some(copy_id);
                    win.selected_meta = None;
                    win.ui.push_toast(self.tr.t("toast-created-virtual-copy"));
                    win.dirty = true;
                }
                self.refresh_snapshot(None);
            }
            UserEvent::ImmichConfigSaved {
                window,
                server_url,
                publish_edits,
                edits_root,
                path_mappings,
                has_saved_key,
                result,
            } => {
                let saved_ok = result.is_ok();
                let status_msg = match result {
                    Ok(()) => "Saved Immich configuration".to_owned(),
                    Err(e) => format!("Immich save error: {e}"),
                };
                if let Some(win) = self.windows.get_mut(&window) {
                    win.ui.immich_settings.server_url = server_url.clone();
                    win.ui.immich_settings.publish_edits = publish_edits;
                    win.ui.immich_settings.edits_root = edits_root.clone();
                    win.ui.immich_settings.path_mappings = path_mappings.clone();
                    win.ui.immich_settings.api_key_draft.clear();
                    win.ui.immich_settings.has_saved_key = has_saved_key;
                    win.ui.immich_settings.status = Some(status_msg.clone());
                    win.dirty = true;
                }
                if let Some(sw) = self.settings_window.as_mut() {
                    sw.ui.immich_settings.server_url = server_url.clone();
                    sw.ui.immich_settings.publish_edits = publish_edits;
                    sw.ui.immich_settings.edits_root = edits_root;
                    sw.ui.immich_settings.path_mappings = path_mappings;
                    sw.ui.immich_settings.api_key_draft.clear();
                    sw.ui.immich_settings.has_saved_key = has_saved_key;
                    sw.ui.immich_settings.status = Some(status_msg);
                    sw.dirty = true;
                }
                self.refresh_snapshot(None);
                if saved_ok && !server_url.trim().is_empty() && has_saved_key {
                    self.spawn_immich_sync(Some(window), "save");
                }
            }
            UserEvent::ReferenceLooksUpdated => {
                self.refresh_session_views();
                self.mark_all_dirty();
            }
            UserEvent::StyleImported => {
                self.refresh_snapshot(None);
                self.mark_all_dirty();
            }
            UserEvent::WholeFolderIncluded { root_key } => {
                self.spawn_root_rescan(root_key, None);
            }
            UserEvent::OpenFiles(paths) => {
                let focused = self.focused;
                self.handle_opened_paths(focused, paths);
            }
            UserEvent::PowerStateChanged => {
                self.refresh_power_state();
            }
        }
    }

}
