use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use mirume_core::{MediaKind, catalog};
use mirume_db::capture_one::CaptureOneImportOptions;
use mirume_fsio::copier::ImportNameScheme;
use mirume_fsio::volume::VolumeEvent;
use mirume_session::CardImportRequest;
use mirume_ui::chrome::{Action, SidebarScope};
use winit::window::WindowId;

use crate::App;
use crate::events::{CaptureOneInspectionUi, ProgressState, UserEvent};
use crate::logging;
use crate::reveal_path;
use crate::wave3_actions::{OpenedFileKind, apply_lut_to_recipe, build_duplicate_groups_ui, classify_opened_path};

impl App {
    pub(crate) fn handle_library_action(&mut self, id: WindowId, action: Action) {
        match action {
            // ---- Projects (.mirume) ----
            Action::NewProject => {
                if let Some(dest) = rfd::FileDialog::new()
                    .set_title(self.tr.t("cmd-project-new"))
                    .set_file_name("Untitled.mirume")
                    .add_filter("Mirume Project", &["mirume"])
                    .save_file()
                {
                    if let Ok(mut s) = self.session.lock()
                        && let Err(e) = s.create_project(&dest)
                    {
                        eprintln!("mirume: create_project: {e}");
                    }
                    self.refresh_snapshot(None);
                    self.prefs.recent_projects = self.recent_projects.clone();
                    self.save_prefs_from_focused(true);
                    self.mark_all_dirty();
                }
            }

            Action::OpenProject(path_opt) => {
                let picked = path_opt.or_else(|| {
                    rfd::FileDialog::new()
                        .set_title(self.tr.t("cmd-project-open"))
                        .add_filter("Mirume Project", &["mirume", "imagelancer"])
                        .pick_file()
                });
                if let Some(path) = picked {
                    self.open_project_path(path);
                }
            }

            Action::SaveProjectAs => {
                if let Some(dest) = rfd::FileDialog::new()
                    .set_title(self.tr.t("cmd-project-save-as"))
                    .set_file_name("Project.mirume")
                    .add_filter("Mirume Project", &["mirume"])
                    .save_file()
                {
                    if let Ok(mut s) = self.session.lock()
                        && let Err(e) = s.save_project_as(&dest)
                    {
                        eprintln!("mirume: save_project_as: {e}");
                    }
                    self.refresh_snapshot(None);
                    self.prefs.recent_projects = self.recent_projects.clone();
                    self.save_prefs_from_focused(true);
                    self.mark_all_dirty();
                }
            }

            // ---- Camera Cards & Import / Relink / Duplicates / Capture One / Trash ----
            Action::OpenImportSheet(src_opt) => {
                self.open_import_sheet_for(id, src_opt);
            }

            Action::PickImportSource => {
                if let Some(folder) =
                    rfd::FileDialog::new().set_title(self.tr.t("cmd-library-import-media")).pick_folder()
                {
                    self.open_import_sheet_for(id, Some(folder));
                }
            }

            Action::PickImportDestination => {
                if let Some(folder) =
                    rfd::FileDialog::new().set_title(self.tr.t("export-choose-folder")).pick_folder()
                    && let Some(win) = self.windows.get_mut(&id)
                {
                    win.ui.import_sheet.destination = Some(folder);
                    win.ui.import_sheet.status = None;
                    win.dirty = true;
                }
            }

            Action::RunImport {
                source,
                destination,
                subfolder_template,
                copy_companions,
                date_prefix_names,
                skip_duplicates,
                eject_after,
            } => {
                let (act_id, cancel) = self.begin_activity(
                    self.tr.t("cmd-library-import-media"),
                    format!("{} -> {}", source.display(), destination.display()),
                    true,
                );
                self.active_import_sources.insert(act_id, source.clone());
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.import_sheet.running = true;
                    win.ui.import_sheet.activity_id = Some(act_id);
                    win.ui.import_sheet.completed = 0;
                    win.ui.import_sheet.total_files = 0;
                    win.ui.import_sheet.status = Some("Importing…".to_owned());
                    win.ui.import_sheet.status_is_error = false;
                    win.dirty = true;
                }
                let req = CardImportRequest {
                    source,
                    destination,
                    subfolder_template,
                    name_scheme: if date_prefix_names {
                        ImportNameScheme::DatePrefix
                    } else {
                        ImportNameScheme::Original
                    },
                    copy_companions,
                    eject_after,
                    auto_add_and_scan: true,
                };
                let handles = self.session_handles.clone();
                let session = Arc::clone(&self.session);
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new().name("mirume-import".into()).spawn(move || {
                    let p2 = proxy.clone();
                    let res = handles.run_verified_import_cancellable(&req, skip_duplicates, &cancel, move |done, total| {
                        let frac = (total > 0).then_some(done as f32 / total as f32);
                        let _ = p2.send_event(UserEvent::ActivityUpdate {
                            id: act_id,
                            title: "Import".to_owned(),
                            detail: format!("{done} / {total} files verified"),
                            fraction: frac,
                            finished: false,
                        });
                        let _ = p2.send_event(UserEvent::ImportProgress {
                            window: id,
                            activity_id: act_id,
                            completed: done,
                            total,
                        });
                    });
                    if res.as_ref().is_ok_and(|rep| req.auto_add_and_scan && rep.files_copied > 0) {
                        let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                        s.record_roots_in_project(std::slice::from_ref(&req.destination));
                        s.sync_roots_and_reload();
                    }
                    let (msg, eject_error) = match res {
                        Ok(rep) => {
                            let mb = rep.bytes_copied as f64 / (1024.0 * 1024.0);
                            let mut line = if rep.cancelled {
                                format!(
                                    "Stopped after importing {} files ({} skipped, {mb:.1} MB)",
                                    rep.files_copied, rep.files_skipped
                                )
                            } else {
                                format!(
                                    "Imported {} files ({} skipped, {mb:.1} MB)",
                                    rep.files_copied, rep.files_skipped
                                )
                            };
                            if rep.ejected {
                                line.push_str(" · Ejected");
                            } else if let Some(ref err) = rep.eject_error {
                                line.push_str(&format!(" · Eject failed: {err}"));
                            }
                            (Ok(line), rep.eject_error)
                        }
                        Err(e) => (Err(e.to_string()), None),
                    };
                    let _ = proxy.send_event(UserEvent::ImportFinished {
                        window: id,
                        activity_id: act_id,
                        result: msg,
                        eject_error,
                    });
                });
            }

            Action::EjectVolume(mount_path) => {
                let label = mount_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| mount_path.display().to_string());
                let (act_id, _) = self.begin_activity(
                    self.tr.t("sidebar-eject-card"),
                    format!("Ejecting {label}…"),
                    false,
                );
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new().name("mirume-eject".into()).spawn(move || {
                    let result = mirume_fsio::volume::eject_volume(&mount_path).map_err(|e| e.to_string());
                    if let Err(ref e) = result {
                        eprintln!("mirume: eject {}: {e}", mount_path.display());
                    }
                    let _ = proxy.send_event(UserEvent::VolumeEjectFinished {
                        mount_path,
                        activity_id: act_id,
                        result,
                    });
                });
            }

            Action::OpenRelinkSheet => {
                let missing = self.snapshot.missing_items.len();
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.relink_sheet.open = true;
                    win.ui.relink_sheet.missing_count = missing;
                    win.ui.relink_sheet.status = None;
                    win.dirty = true;
                }
            }

            Action::PickRelinkFolder => {
                if let Some(folder) =
                    rfd::FileDialog::new().set_title(self.tr.t("cmd-library-relink")).pick_folder()
                    && let Some(win) = self.windows.get_mut(&id)
                {
                    win.ui.relink_sheet.search_folder = Some(folder);
                    win.ui.relink_sheet.status = None;
                    win.dirty = true;
                }
            }

            Action::RunRelink(folder) => {
                self.spawn_relink_folder(id, folder);
            }

            Action::OpenDuplicatesSheet => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.duplicates_sheet.open = true;
                    win.ui.duplicates_sheet.status = None;
                    win.dirty = true;
                }
            }

            Action::ScanDuplicates => {
                let (act_id, _) = self.begin_activity(self.tr.t("cmd-library-duplicates"), "Scanning…", false);
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.duplicates_sheet.scanning = true;
                    win.ui.duplicates_sheet.status = Some("Hashing size-matched candidates…".to_owned());
                    win.dirty = true;
                }
                let handles = self.session_handles.clone();
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new().name("mirume-dupes".into()).spawn(move || {
                    let result = handles
                        .scan_duplicates()
                        .map(build_duplicate_groups_ui)
                        .map_err(|e| e.to_string());
                    let _ = proxy.send_event(UserEvent::DuplicatesFinished {
                        window: id,
                        activity_id: act_id,
                        result,
                    });
                });
            }

            Action::TrashDuplicates(keys) => {
                if !keys.is_empty() {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.duplicates_sheet.status = Some(format!("Moving {} duplicates to Trash…", keys.len()));
                        win.dirty = true;
                    }
                    self.spawn_trash_items(Some(id), keys, Vec::new(), true);
                }
            }

            Action::OpenCaptureOneSheet => {
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.capture_one_sheet.open = true;
                    win.ui.capture_one_sheet.status = None;
                    win.dirty = true;
                }
            }

            Action::PickCaptureOneCatalog => {
                if let Some(file) = rfd::FileDialog::new()
                    .set_title(self.tr.t("cmd-library-import-capture-one"))
                    .add_filter("Capture One Catalog", &["cocatalogdb", "cocatalog"])
                    .pick_file()
                {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.ui.capture_one_sheet.catalog_path = Some(file.clone());
                        win.ui.capture_one_sheet.folder_mappings.clear();
                        win.ui.capture_one_sheet.status = Some("Inspecting Capture One catalog…".to_owned());
                        win.dirty = true;
                    }
                    let handles = self.session_handles.clone();
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-c1-inspect".into()).spawn(move || {
                        let result = handles
                            .inspect_capture_one(&file)
                            .map(|insp| {
                                    let collection_count =
                                        insp.albums.len() + insp.smart_albums.len() + insp.groups.len();
                                    let mappings = insp
                                        .roots
                                        .into_iter()
                                        .map(|r| (r.prefix, r.suggested_local_path.map(PathBuf::from)))
                                        .collect();
                                    CaptureOneInspectionUi {
                                        total_images: insp.total_images,
                                        collection_count,
                                        mappings,
                                    }
                                })
                            .map_err(|e| e.to_string());
                        let _ = proxy.send_event(UserEvent::CaptureOneInspected {
                            window: id,
                            catalog_path: file,
                            result,
                        });
                    });
                }
            }

            Action::RunCaptureOneImport(catalog_path) => {
                let (activity_id, _) = self.begin_activity(
                    self.tr.t("cmd-library-import-capture-one"),
                    catalog_path.display().to_string(),
                    false,
                );
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.capture_one_sheet.status = Some("Importing Capture One catalog…".to_owned());
                    win.dirty = true;
                }
                let handles = self.session_handles.clone();
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new().name("mirume-c1-import".into()).spawn(move || {
                    let result = handles
                        .import_capture_one(&catalog_path, None, &CaptureOneImportOptions::default())
                        .map_err(|e| e.to_string());
                    let _ = proxy.send_event(UserEvent::CaptureOneImported {
                        window: id,
                        activity_id,
                        result,
                    });
                });
            }

            // ---- Foreign XMP (Lightroom crs:) ----
            Action::ResolveForeignXmp { item_key, import_theirs } => {
                let master_key = self.snapshot.master_file_key(item_key);
                let meta_opt = self
                    .snapshot
                    .item_by_key(item_key)
                    .or_else(|| self.snapshot.item_by_key(master_key))
                    .map(|it| (it.path.clone(), it.kind == MediaKind::Raw, it.orientation));
                if let Some((path, is_raw, orientation)) = meta_opt {
                    if let Some(win) = self.windows.get_mut(&id) {
                        win.foreign_xmp = None;
                        win.dirty = true;
                    }
                    let handles = self.session_handles.clone();
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-foreign-xmp".into()).spawn(move || {
                        let imported = handles
                            .resolve_foreign_xmp_with_meta(
                                master_key,
                                &path,
                                is_raw,
                                orientation,
                                import_theirs,
                            )
                            .ok()
                            .flatten();
                        let _ = proxy.send_event(UserEvent::DevelopComputeFinished {
                            window: id,
                            item_key,
                            recipe: imported.map(Box::new),
                            external_masks: None,
                            face_count: None,
                            clear_foreign_xmp: true,
                        });
                    });
                }
            }

            // ---- Settings: Cache, Immich & Team ----
            Action::ClearThumbnailCache => {
                let thumbs = Arc::clone(&self.thumbs);
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new().name("mirume-clear-thumbs".into()).spawn(move || {
                    let ok = thumbs.clear().is_ok();
                    let _ = proxy.send_event(UserEvent::ThumbCacheCleared { ok });
                });
            }

            Action::RevealDebugLog => {
                let path = logging::log_path();
                logging::info("app", format!("revealing diagnostic log: {}", path.display()));
                reveal_path(&path);
            }

            // ---- Extended Swift-parity actions ----
            Action::AddFolderToImport(src) => self.open_import_sheet_for(id, src),

            Action::AddSingleFilesInPlace(paths) => self.route_single_media_files(Some(id), paths),

            Action::RescanRoot(root_key) => self.spawn_root_rescan(root_key, None),

            Action::IncludeWholeFolder(root_key) => {
                let handles = self.session_handles.clone();
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new().name("mirume-include-folder".into()).spawn(move || {
                    match handles.include_whole_folder(root_key) {
                        Ok(true) => {
                            let _ = proxy.send_event(UserEvent::WholeFolderIncluded { root_key });
                        }
                        Ok(false) => {}
                        Err(e) => eprintln!("mirume: include whole folder: {e}"),
                    }
                });
            }

            Action::RelinkRoot(root_key) => self.relink_root_from_picker(id, root_key),

            Action::RemoveRoot(root_key) => self.remove_root(root_key),

            Action::CancelScan => {
                self.session_cancel.cancel();
                for token in self.activity_cancellers.values() {
                    token.store(true, Ordering::Release);
                }
                self.queued.clear();
                self.after_scan_exec.clear();
                self.progress = None;
                self.scanning_roots.clear();
                self.mark_all_dirty();
            }

            Action::CloseProject => {
                if let Ok(mut s) = self.session.lock()
                    && let Err(e) = s.close_project()
                {
                    eprintln!("mirume: close_project: {e}");
                }
                self.refresh_session_views();
                self.refresh_snapshot(None);
            }

            Action::PickCaptureOneFolderMapping { index } => {
                if let Some(folder) = rfd::FileDialog::new().set_title("Locate Capture One Folder").pick_folder()
                    && let Some(win) = self.windows.get_mut(&id)
                    && let Some(entry) = win.ui.capture_one_sheet.folder_mappings.get_mut(index)
                {
                    entry.1 = Some(folder);
                    win.dirty = true;
                }
            }

            Action::RunCaptureOneImportWithOptions {
                catalog_path,
                import_ratings,
                import_labels,
                import_albums,
                import_keywords,
                folder_mappings,
            } => {
                let opts = CaptureOneImportOptions {
                    import_albums,
                    import_smart_albums: import_albums,
                    import_ratings,
                    import_color_labels: import_labels,
                    import_keywords,
                    ..CaptureOneImportOptions::default()
                };
                let map: HashMap<String, String> = folder_mappings
                    .into_iter()
                    .map(|(prefix, local)| (prefix, local.to_string_lossy().into_owned()))
                    .collect();
                let (activity_id, _) = self.begin_activity(
                    self.tr.t("cmd-library-import-capture-one"),
                    catalog_path.display().to_string(),
                    false,
                );
                if let Some(win) = self.windows.get_mut(&id) {
                    win.ui.capture_one_sheet.status = Some("Importing Capture One catalog…".to_owned());
                    win.dirty = true;
                }
                let handles = self.session_handles.clone();
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new().name("mirume-c1-import".into()).spawn(move || {
                    let result = handles
                        .import_capture_one(&catalog_path, (!map.is_empty()).then_some(&map), &opts)
                        .map_err(|e| e.to_string());
                    let _ = proxy.send_event(UserEvent::CaptureOneImported {
                        window: id,
                        activity_id,
                        result,
                    });
                });
            }

            Action::SetDuplicateKeeper { group_idx, key } => {
                if let Some(win) = self.windows.get_mut(&id)
                    && let Some(group) = win.ui.duplicates_sheet.groups.get_mut(group_idx)
                {
                    for m in &mut group.members {
                        m.keeper = m.key == key;
                        if m.keeper {
                            win.ui.duplicates_sheet.selected_trash_keys.remove(&m.key);
                        } else {
                            win.ui.duplicates_sheet.selected_trash_keys.insert(m.key);
                        }
                    }
                    win.dirty = true;
                }
            }

            Action::RemoveDuplicatesFromLibrary(keys) => self.remove_files_from_library(id, &keys),

            _ => unreachable!("non-library action routed to handle_library_action"),
        }
    }

    pub(crate) fn relink_root_from_picker(&mut self, id: WindowId, root_key: i64) {
        let root_name = self
            .snapshot
            .sidebar_data
            .roots
            .iter()
            .find(|r| r.key == root_key)
            .map(|r| r.name.clone())
            .unwrap_or_default();
        let Some(folder) = rfd::FileDialog::new().set_title(format!("Relink “{root_name}”…")).pick_folder() else {
            return;
        };
        self.spawn_relink_folder(id, folder);
    }


    pub(crate) fn spawn_relink_folder(&mut self, id: WindowId, folder: PathBuf) {
        let (activity_id, _) = self.begin_activity("Relink Missing Files", folder.display().to_string(), false);
        if let Some(win) = self.windows.get_mut(&id) {
            win.ui.relink_sheet.open = true;
            win.ui.relink_sheet.search_folder = Some(folder.clone());
            win.ui.relink_sheet.status = Some("Searching folder…".to_owned());
            win.dirty = true;
        }
        let handles = self.session_handles.clone();
        let session = Arc::clone(&self.session);
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-relink".into()).spawn(move || {
            let res = handles.relink_all_missing_from_folder(&folder);
            if res.as_ref().is_ok_and(|reports| !reports.is_empty()) {
                session.lock().unwrap_or_else(|e| e.into_inner()).sync_roots_and_reload();
            }
            let (relinked, missing_left, error) = match res {
                Ok(reports) => {
                    let count: usize = reports.iter().map(|r| r.relinked.len()).sum();
                    let missing: usize = reports.iter().map(|r| r.still_missing.len()).sum();
                    (count, missing, None)
                }
                Err(e) => (0, 0, Some(e.to_string())),
            };
            let _ = proxy.send_event(UserEvent::RelinkFinished {
                window: id,
                activity_id,
                folder,
                relinked,
                missing_left,
                error,
            });
        });
    }


    /// Removes a source folder from the library (database only — files on disk are never touched).
    /// Immediately hides the root from the in-memory snapshot and deletes its SQLite rows and
    /// cached thumbnails in bounded background chunks so huge folders never freeze the UI.
    pub(crate) fn remove_root(&mut self, root_key: i64) {
        let Some(root_entry) = self.snapshot.sidebar_data.roots.iter().find(|r| r.key == root_key).cloned() else {
            return;
        };
        {
            let mut rem = self.removing_roots.lock().unwrap_or_else(|e| e.into_inner());
            if !rem.insert(root_key) {
                return;
            }
        }
        self.removing_roots_count.fetch_add(1, Ordering::AcqRel);

        for win in self.windows.values_mut() {
            win.workspace.for_each_tab_mut(|tab| {
                let stale = |s: &SidebarScope| match s {
                    SidebarScope::Root(rk) => *rk == root_key,
                    SidebarScope::Folder { root_key: rk, .. } => *rk == root_key,
                    _ => false,
                };
                if stale(&tab.scope) {
                    tab.scope = SidebarScope::AllMedia;
                }
                tab.multi_scopes.retain(|s| !stale(s));
            });
        }

        // Immediately remove from the live snapshot so the sidebar & grid update on the very next frame.
        self.snapshot.remove_root_in_memory(root_key);
        self.sync_windows_from_current_snapshot();

        let (activity_id, _) = self.begin_activity(
            format!("Removing “{}”", root_entry.name),
            "Removing catalog entries…",
            false,
        );
        let library = Arc::clone(&self.library);
        let thumbs = Arc::clone(&self.thumbs);
        let removing_roots = Arc::clone(&self.removing_roots);
        let removing_roots_count = Arc::clone(&self.removing_roots_count);
        let proxy = self.proxy.clone();
        let root_name = root_entry.name;

        let spawned = std::thread::Builder::new().name("mirume-remove-root".into()).spawn(move || {
            let mut last_report = Instant::now() - Duration::from_secs(1);
            let res = library.remove_root_chunked(root_key, 2_000, |done, total| {
                if total > 0 && last_report.elapsed() >= Duration::from_millis(120) {
                    last_report = Instant::now();
                    let frac = (done as f32 / total as f32).clamp(0.0, 0.9);
                    let _ = proxy.send_event(UserEvent::ActivityUpdate {
                        id: activity_id,
                        title: format!("Removing “{root_name}”"),
                        detail: format!("Removed {done} of {total} catalog entries…"),
                        fraction: Some(frac),
                        finished: false,
                    });
                }
            });
            let (removed_files, error) = match res {
                Ok((_, deleted_keys)) => {
                    let count = deleted_keys.len();
                    if !deleted_keys.is_empty() {
                        let _ = proxy.send_event(UserEvent::ActivityUpdate {
                            id: activity_id,
                            title: format!("Removing “{root_name}”"),
                            detail: format!("Cleaning up {count} cached thumbnails…"),
                            fraction: Some(0.95),
                            finished: false,
                        });
                        let _ = thumbs.remove_chunked(&deleted_keys, 2_000);
                    }
                    (count, None)
                }
                Err(e) => (0, Some(e.to_string())),
            };
            removing_roots.lock().unwrap_or_else(|e| e.into_inner()).remove(&root_key);
            removing_roots_count.fetch_sub(1, Ordering::AcqRel);
            let _ = proxy.send_event(UserEvent::RootRemoved {
                root_key,
                activity_id,
                removed_files,
                error,
            });
        });
        if spawned.is_err() {
            self.removing_roots.lock().unwrap_or_else(|e| e.into_inner()).remove(&root_key);
            self.removing_roots_count.fetch_sub(1, Ordering::AcqRel);
        }
    }


    pub(crate) fn handle_opened_paths(&mut self, window: Option<WindowId>, paths: Vec<PathBuf>) {
        let mut folders_to_add = Vec::new();
        let mut single_files = Vec::new();
        for path in paths {
            match classify_opened_path(&path) {
                OpenedFileKind::Project => {
                    self.open_project_path(path);
                }
                OpenedFileKind::Style => {
                    let handles = self.session_handles.clone();
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new().name("mirume-import-style".into()).spawn(move || {
                        if let Err(e) = handles.import_style_file(&path) {
                            eprintln!("mirume: import style {}: {e}", path.display());
                        }
                        let _ = proxy.send_event(UserEvent::StyleImported);
                    });
                }
                OpenedFileKind::CubeLut => {
                    let target = window.or(self.focused).or_else(|| self.order.first().copied());
                    if let Some(wid) = target
                        && let Ok((name, digest)) = self.import_user_lut(&path)
                    {
                        let lib = Arc::clone(&self.library);
                        if let Some(win) = self.windows.get_mut(&wid)
                            && let Some(edit) = &win.active_edit
                        {
                            let mut recipe = edit.recipe.clone();
                            apply_lut_to_recipe(&mut recipe, 0, name, digest);
                            win.commit_recipe(&lib, recipe);
                        }
                    }
                }
                OpenedFileKind::FolderOrMedia => {
                    if path.is_dir() {
                        folders_to_add.push(path);
                    } else {
                        single_files.push(path);
                    }
                }
            }
        }
        if !single_files.is_empty() {
            self.route_single_media_files(window, single_files);
        }
        if !folders_to_add.is_empty() {
            folders_to_add.sort();
            folders_to_add.dedup();
            let mut jobs: Vec<_> = folders_to_add
                .into_iter()
                .map(|p| (catalog::LIBRARY_ADD_FOLDER, vec![p.to_string_lossy().into_owned()]))
                .collect();
            jobs.push((catalog::LIBRARY_SCAN, vec![]));
            self.spawn_session_job(jobs);
        }
    }


    /// Finder drops: left half opens the Copy & Import sheet; right half adds in place.
    pub(crate) fn handle_dropped_paths(&mut self, drops: Vec<(Option<WindowId>, PathBuf, bool)>) {
        let mut add_in_place: Vec<(Option<WindowId>, PathBuf)> = Vec::new();
        for (wid, path, copy_and_import) in drops {
            let is_media_or_folder = classify_opened_path(&path) == OpenedFileKind::FolderOrMedia;
            if copy_and_import && is_media_or_folder {
                let source = if path.is_dir() { Some(path) } else { path.parent().map(PathBuf::from) };
                let target = wid.or(self.focused).or_else(|| self.order.first().copied());
                if let Some(t) = target {
                    self.open_import_sheet_for(t, source);
                }
            } else {
                add_in_place.push((wid, path));
            }
        }
        if let Some(wid) = add_in_place.first().and_then(|(w, _)| *w).or(self.focused) {
            let paths = add_in_place.into_iter().map(|(_, p)| p).collect::<Vec<_>>();
            if !paths.is_empty() {
                self.handle_opened_paths(Some(wid), paths);
            }
        } else if !add_in_place.is_empty() {
            let paths = add_in_place.into_iter().map(|(_, p)| p).collect();
            self.handle_opened_paths(None, paths);
        }
    }


    pub(crate) fn open_import_sheet_for(&mut self, id: WindowId, source: Option<PathBuf>) {
        let mut copy_companions = true;
        if let Some(win) = self.windows.get_mut(&id) {
            win.ui.import_sheet.open = true;
            win.ui.import_sheet.status_is_error = false;
            copy_companions = win.ui.import_sheet.copy_companions;
            if let Some(src) = &source {
                win.ui.import_sheet.source = Some(src.clone());
                win.ui.import_sheet.discovered_count = 0;
                win.ui.import_sheet.discovered_groups = 0;
                win.ui.import_sheet.already_imported_count = 0;
                win.ui.import_sheet.total_files = 0;
                win.ui.import_sheet.status = Some("Scanning source folder…".to_owned());
            } else {
                win.ui.import_sheet.status = None;
            }
            win.dirty = true;
        }
        if let Some(src) = source {
            self.spawn_import_discovery(id, src, copy_companions);
        }
    }


    pub(crate) fn spawn_import_discovery(&self, id: WindowId, source: PathBuf, copy_companions: bool) {
        let handles = self.session_handles.clone();
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-import-discover".into()).spawn(move || {
            let summary = handles
                .summarize_import_source(&source, copy_companions)
                .unwrap_or_default();
            let _ = proxy.send_event(UserEvent::ImportDiscoveryReady {
                window: id,
                source,
                summary,
            });
        });
    }


    pub(crate) fn handle_volume_events(&mut self, events: &[VolumeEvent]) {
        if events.is_empty() {
            return;
        }
        self.gate.invalidate_card_roots_cache();
        for ev in events {
            if let VolumeEvent::Unmounted(unmounted_path) = ev {
                self.card_media_counts.retain(|p, _| !p.starts_with(unmounted_path));

                // Cancel any active import reading from the unmounted volume.
                let affected_imports: Vec<u64> = self
                    .active_import_sources
                    .iter()
                    .filter(|(_, src)| src.starts_with(unmounted_path))
                    .map(|(&act_id, _)| act_id)
                    .collect();
                for act_id in affected_imports {
                    if let Some(token) = self.activity_cancellers.get(&act_id) {
                        token.store(true, Ordering::Release);
                    }
                    self.update_activity(act_id, None, "Volume unmounted — stopping import…".to_owned(), None, false);
                }

                for win in self.windows.values_mut() {
                    let mut scope_changed = false;
                    win.workspace.for_each_tab_mut(|tab| {
                        if let SidebarScope::CameraCard(p) = &tab.scope
                            && p.starts_with(unmounted_path)
                        {
                            tab.scope = SidebarScope::AllMedia;
                            scope_changed = true;
                        }
                        let before = tab.multi_scopes.len();
                        tab.multi_scopes.retain(|s| !matches!(s, SidebarScope::CameraCard(p) if p.starts_with(unmounted_path)));
                        if tab.multi_scopes.len() != before {
                            scope_changed = true;
                        }
                    });
                    if scope_changed {
                        win.activate_current_tab(&self.snapshot, false);
                    }
                    if win.ui.import_sheet.open
                        && !win.ui.import_sheet.running
                        && win.ui.import_sheet.source.as_ref().is_some_and(|s| s.starts_with(unmounted_path))
                    {
                        win.ui.import_sheet.source = None;
                        win.ui.import_sheet.discovered_count = 0;
                        win.ui.import_sheet.discovered_groups = 0;
                        win.ui.import_sheet.already_imported_count = 0;
                        win.ui.import_sheet.total_files = 0;
                        win.ui.import_sheet.status = Some("Selected volume was unmounted.".to_owned());
                        win.ui.import_sheet.status_is_error = true;
                    }
                    win.dirty = true;
                }
            }
        }
        self.refresh_session_views();
        self.refresh_snapshot(None);
        self.mark_all_dirty();
    }


    /// Individual media files never add their parent (e.g. `~/Downloads`) as a library root:
    /// files inside an existing root rescan only that root; files outside every root open
    /// the import sheet with the parent folder prefilled.
    /// Adds dropped files in place (PLAN.md, "Adding single files in place"):
    /// nothing is copied. A file already under a root rescans that root; any
    /// other makes its own folder a partial root reading only the files
    /// dropped from it. The first file is selected once the scan is done.
    pub(crate) fn route_single_media_files(&mut self, _window: Option<WindowId>, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        let args: Vec<String> = files.iter().map(|f| f.to_string_lossy().into_owned()).collect();
        if self.busy.swap(true, Ordering::AcqRel) {
            self.queued.push((catalog::LIBRARY_ADD_FILES, args));
            self.queued.push((catalog::LIBRARY_SCAN, vec![]));
            return;
        }
        let _ = self.session_cancel.reset();
        let session_cancel = self.session_cancel.clone();
        let select_path = files.first().cloned();
        let handles = self.session_handles.clone();
        let (session, busy, proxy) = (self.session.clone(), self.busy.clone(), self.proxy.clone());
        let spawned = std::thread::Builder::new().name("mirume-add-files".into()).spawn(move || {
            let _ = proxy.send_event(UserEvent::Progress(Some(ProgressState::Scanning)));
            let add_res = {
                let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                s.add_files(&files)
            };
            let (root_keys, stats) = match add_res {
                Ok(keys) if !session_cancel.is_cancelled() => {
                    let stats = handles
                        .scan_roots(Some(&keys))
                        .map_err(|e| eprintln!("mirume: add files: {e}"))
                        .ok();
                    if let Some(ref st) = stats {
                        session.lock().unwrap_or_else(|e| e.into_inner()).record_scan_result(st.clone());
                    }
                    (keys, stats)
                }
                Ok(keys) => (keys, None),
                Err(e) => {
                    eprintln!("mirume: add files: {e}");
                    (Vec::new(), None)
                }
            };
            let _ = proxy.send_event(UserEvent::Progress(None));
            busy.store(false, Ordering::Release);
            let _ = proxy.send_event(UserEvent::RootScanFinished { root_keys, stats, select_path });
        });
        if spawned.is_err() {
            self.busy.store(false, Ordering::Release);
        }
        self.mark_all_dirty();
    }


    /// Opens a `.mirume` or legacy `.imagelancer` project document off the main thread,
    /// then resets stale sidebar scopes to `AllMedia` and scans mounted project roots.
    pub(crate) fn open_project_path(&mut self, path: PathBuf) {
        logging::info("project", format!("opening project: {}", path.display()));
        let session = Arc::clone(&self.session);
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("mirume-open-project".into()).spawn(move || {
            let res = {
                let mut s = session.lock().unwrap_or_else(|e| e.into_inner());
                s.open_project(&path).map(|_| ()).map_err(|e| e.to_string())
            };
            let _ = proxy.send_event(UserEvent::ProjectOpened { path, result: res });
        });
    }


    /// Scans a opened project's mounted library roots off the main thread so its
    /// media populates the grid and thumbnail store without blocking UI frames.
    pub(crate) fn spawn_project_roots_scan(&mut self, root_keys: Vec<i64>) {
        if root_keys.is_empty() {
            return;
        }
        if self.busy.swap(true, Ordering::AcqRel) {
            self.queued.push((catalog::LIBRARY_SCAN, vec![]));
            return;
        }
        let _ = self.session_cancel.reset();
        let session_cancel = self.session_cancel.clone();
        for &rk in &root_keys {
            self.scanning_roots.insert(rk);
        }
        let handles = self.session_handles.clone();
        let (session, busy, proxy) = (self.session.clone(), self.busy.clone(), self.proxy.clone());
        let scan_keys = root_keys.clone();
        logging::info("scan", format!("starting project roots scan root_keys={scan_keys:?}"));
        let spawned = std::thread::Builder::new().name("mirume-project-scan".into()).spawn(move || {
            let _ = proxy.send_event(UserEvent::Progress(Some(ProgressState::Scanning)));
            let stats = if session_cancel.is_cancelled() {
                None
            } else {
                match handles.scan_roots(Some(&scan_keys)) {
                    Ok(st) => {
                        session.lock().unwrap_or_else(|e| e.into_inner()).record_scan_result(st.clone());
                        logging::info(
                            "scan",
                            format!(
                                "project roots scan finished: items={} unreadable_dirs={} in {:.2}s",
                                st.items, st.unreadable_dirs, st.seconds
                            ),
                        );
                        Some(st)
                    }
                    Err(e) => {
                        logging::error("scan", format!("project roots scan failed: {e}"));
                        None
                    }
                }
            };
            let _ = proxy.send_event(UserEvent::Progress(None));
            busy.store(false, Ordering::Release);
            let _ = proxy.send_event(UserEvent::SessionChanged(stats));
        });
        if spawned.is_err() {
            self.busy.store(false, Ordering::Release);
            for rk in root_keys {
                self.scanning_roots.remove(&rk);
            }
        }
        self.mark_all_dirty();
    }


    /// Rescans a single library root off the main thread (Swift `ScanCoordinator.rescan(root:)`).
    pub(crate) fn spawn_root_rescan(&mut self, root_key: i64, select_path: Option<PathBuf>) {
        if self.busy.swap(true, Ordering::AcqRel) {
            self.queued.push((catalog::LIBRARY_SCAN, vec![]));
            return;
        }
        let _ = self.session_cancel.reset();
        let session_cancel = self.session_cancel.clone();
        self.scanning_roots.insert(root_key);
        let handles = self.session_handles.clone();
        let (session, busy, proxy) = (self.session.clone(), self.busy.clone(), self.proxy.clone());
        let spawned = std::thread::Builder::new().name("mirume-rescan-root".into()).spawn(move || {
            let _ = proxy.send_event(UserEvent::Progress(Some(ProgressState::Scanning)));
            let stats = if session_cancel.is_cancelled() {
                None
            } else {
                let res = handles
                    .scan_roots(Some(&[root_key]))
                    .map_err(|e| eprintln!("mirume: rescan root {root_key}: {e}"))
                    .ok();
                if let Some(ref st) = res {
                    session.lock().unwrap_or_else(|e| e.into_inner()).record_scan_result(st.clone());
                }
                res
            };
            let _ = proxy.send_event(UserEvent::Progress(None));
            busy.store(false, Ordering::Release);
            let _ = proxy.send_event(UserEvent::RootScanFinished { root_keys: vec![root_key], stats, select_path });
        });
        if spawned.is_err() {
            self.busy.store(false, Ordering::Release);
            self.scanning_roots.remove(&root_key);
        }
        self.mark_all_dirty();
    }

}
