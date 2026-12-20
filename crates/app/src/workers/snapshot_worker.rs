use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use mirume_core::MediaKind;
use mirume_db::Library;
use mirume_develop::EditRecipe;
use mirume_grid::{GridModel, Placed};
use mirume_media::{PRIORITY_AHEAD, PRIORITY_VISIBLE, ThumbJob, ThumbnailStore, ViewportThumbRequest};
use mirume_session::{Item as SessionItem, ScanStats};
use mirume_ui::chrome::{InspectorFace, TeamClaimBannerUi, TeamPersonUi, TeamReviewUi, TeamSharedRootUi};
use winit::event_loop::EventLoopProxy;
use winit::window::WindowId;

use crate::{App, logging};
use crate::events::UserEvent;
use crate::wave3_actions::{
    build_camera_cards_ui_from_handles, build_film_lut_notes, build_film_lut_ui_list,
    build_reference_look_ui_list_from_handles,
};
use crate::workspace::{
    ActiveProjectScope, LibrarySnapshot, read_snapshot_with_exclusions,
};

/// Latest-wins coalescing background worker that builds `LibrarySnapshot` off the UI thread.
pub(crate) struct SnapshotRequest {
    pub(crate) generation: u64,
    pub(crate) last_scan: Option<ScanStats>,
    pub(crate) active_project: Option<ActiveProjectScope>,
    pub(crate) load_immich_remote: bool,
    pub(crate) excluded_roots: HashSet<i64>,
    pub(crate) select_path: Option<PathBuf>,
}

pub(crate) struct SnapshotWorker {
    pub(crate) slot: Arc<(Mutex<Option<SnapshotRequest>>, Condvar)>,
}

/// Milliseconds since the Unix epoch, for cross-thread "recently" checks.
pub(crate) fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl SnapshotWorker {
    pub(crate) fn spawn(library: Arc<Library>, thumbs: Arc<ThumbnailStore>, proxy: EventLoopProxy<UserEvent>) -> Self {
        let slot: Arc<(Mutex<Option<SnapshotRequest>>, Condvar)> = Arc::new((Mutex::new(None), Condvar::new()));
        let slot_bg = Arc::clone(&slot);
        let _ = std::thread::Builder::new()
            .name("mirume-snapshot".into())
            .spawn(move || {
                let (lock, cvar) = &*slot_bg;
                loop {
                    let req = {
                        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                        while guard.is_none() {
                            guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                        guard.take()
                    };
                    let Some(req) = req else { continue };
                    let t0 = Instant::now();
                    let snap = read_snapshot_with_exclusions(
                        &library,
                        &thumbs,
                        req.last_scan,
                        req.active_project.as_ref(),
                        req.load_immich_remote,
                        &req.excluded_roots,
                    );
                    let elapsed = t0.elapsed();
                    if elapsed >= Duration::from_millis(500) {
                        logging::info(
                            "app",
                            format!(
                                "bg snapshot gen={} took {:.2}s (items={} immich_remote={} loaded_remote={})",
                                req.generation,
                                elapsed.as_secs_f64(),
                                snap.items.len(),
                                snap.immich_remote_items.len(),
                                req.load_immich_remote
                            ),
                        );
                    }
                    let _ = proxy.send_event(UserEvent::SnapshotReady {
                        generation: req.generation,
                        snapshot: Box::new(snap),
                        load_immich_remote: req.load_immich_remote,
                        select_path: req.select_path,
                    });
                }
            });
        Self { slot }
    }

    pub(crate) fn submit(&self, req: SnapshotRequest) {
        let (lock, cvar) = &*self.slot;
        if let Ok(mut guard) = lock.lock() {
            // Preserve any pending `last_scan` or `select_path` from a coalesced request if the newer one is None.
            let merged = if let Some(prev) = guard.take() {
                SnapshotRequest {
                    generation: req.generation,
                    last_scan: req.last_scan.or(prev.last_scan),
                    active_project: req.active_project,
                    load_immich_remote: req.load_immich_remote || prev.load_immich_remote,
                    excluded_roots: req.excluded_roots,
                    select_path: req.select_path.or(prev.select_path),
                }
            } else {
                req
            };
            *guard = Some(merged);
            cvar.notify_one();
        }
    }
}



impl App {
    pub(crate) fn refresh_session_views(&mut self) {
        self.reference_looks_ui = build_reference_look_ui_list_from_handles(&self.session_handles);
        self.camera_cards_ui = build_camera_cards_ui_from_handles(&self.session_handles);
        for card in &mut self.camera_cards_ui {
            if let Some(&cnt) = self.card_media_counts.get(&card.mount_path) {
                card.media_count = cnt;
            }
        }
        if let Ok(s) = self.session.try_lock() {
            self.film_luts_ui = build_film_lut_ui_list(&s);
            if self.film_lut_notes.is_empty() {
                self.film_lut_notes = build_film_lut_notes(&s);
            }
            self.can_put_back_trash = s.can_put_back_trash();
            if let Some(info) = s.project_info() {
                self.project_name = Some(info.name);
                self.project_path = Some(info.path);
                self.active_project = Some(ActiveProjectScope {
                    roots: s.active_project_roots().unwrap_or_default(),
                    root_ids: s.active_project_root_ids().unwrap_or_default(),
                    member_file_keys: s.active_project_member_file_keys().unwrap_or_default(),
                });
            } else {
                self.project_name = None;
                self.project_path = None;
                self.active_project = None;
            }
            if !s.recent_projects().is_empty() {
                self.recent_projects = s.recent_projects().to_vec();
            }
        }

        // Populate Team shared roots, online peers, active review claims & scope claims
        // under the dedicated `team_sync` mutex (never contends with `Session` or scans).
        if self.snapshot.team_status.connected {
            if let Ok(ts) = self.team_sync.try_lock() {
                let st = ts.status();
                let self_author = self.snapshot.team_status.author.clone();
                let db_roots = self.library.roots().unwrap_or_default();

                self.team_shared_roots = st
                    .roots
                    .iter()
                    .map(|tr| TeamSharedRootUi {
                        id: tr.id.as_str().to_owned(),
                        label: tr.name.clone(),
                        local_path: tr.local_path.as_deref().map(PathBuf::from),
                    })
                    .collect();

                let mut team_id_to_local_rk: HashMap<String, (i64, String)> = HashMap::new();
                for tr in &st.roots {
                    if let Some(loc) = tr.local_path.as_deref() {
                        let loc_p = PathBuf::from(loc);
                        let loc_c = loc_p.canonicalize().unwrap_or(loc_p);
                        if let Some(dr) = db_roots.iter().find(|r| {
                            let rp = PathBuf::from(&r.path);
                            rp.canonicalize().unwrap_or(rp) == loc_c
                        }) {
                            let name = Path::new(&dr.path)
                                .file_name()
                                .map_or_else(|| tr.name.clone(), |n| n.to_string_lossy().into_owned());
                            team_id_to_local_rk.insert(tr.id.as_str().to_owned(), (dr.key, name));
                        }
                    }
                }

                let mut people = Vec::new();
                let mut seen_authors = HashSet::new();
                for p in &st.presences {
                    if !p.author.is_empty() && seen_authors.insert(p.author.clone()) {
                        let active_scope = st
                            .claims
                            .iter()
                            .find(|c| c.author == p.author)
                            .map(|c| {
                                if c.folder.is_empty() {
                                    team_id_to_local_rk
                                        .get(c.root.as_str())
                                        .map_or_else(|| c.root.as_str().to_owned(), |(_, n)| n.clone())
                                } else {
                                    c.folder.clone()
                                }
                            });
                        people.push(TeamPersonUi {
                            author: p.author.clone(),
                            active_scope,
                            online: true,
                        });
                    }
                }
                for m in &st.members {
                    if !m.author.is_empty() && seen_authors.insert(m.author.clone()) {
                        people.push(TeamPersonUi {
                            author: m.author.clone(),
                            active_scope: None,
                            online: m.author == self_author,
                        });
                    }
                }
                self.team_people = people;

                let mut reviews = Vec::new();
                let mut scope_claims = self.local_scope_claims.clone();
                for c in &st.claims {
                    let clean_rel = c.folder.trim_matches('/');
                    let (scope_key, scope_label) = match team_id_to_local_rk.get(c.root.as_str()) {
                        Some((rk, root_name)) => {
                            if clean_rel.is_empty() {
                                (format!("root:{rk}"), root_name.clone())
                            } else {
                                (format!("folder:{rk}:{clean_rel}"), format!("{root_name}/{clean_rel}"))
                            }
                        }
                        None => {
                            let r_label = st
                                .roots
                                .iter()
                                .find(|r| r.id == c.root)
                                .map_or_else(|| c.root.as_str().to_owned(), |r| r.name.clone());
                            if clean_rel.is_empty() {
                                (format!("teamroot:{}", c.root.as_str()), r_label)
                            } else {
                                (format!("teamroot:{}:{clean_rel}", c.root.as_str()), format!("{r_label}/{clean_rel}"))
                            }
                        }
                    };
                    scope_claims.insert(scope_key.clone(), c.author.clone());
                    reviews.push(TeamReviewUi {
                        scope_key,
                        scope_label,
                        claimed_by: c.author.clone(),
                        claimed_by_self: c.author == self_author,
                    });
                }
                for (sk, who) in &self.local_scope_claims {
                    if !reviews.iter().any(|r| &r.scope_key == sk) {
                        reviews.push(TeamReviewUi {
                            scope_key: sk.clone(),
                            scope_label: sk.clone(),
                            claimed_by: who.clone(),
                            claimed_by_self: *who == self_author,
                        });
                    }
                }
                self.team_reviews = reviews;
                self.team_scope_claims = scope_claims;
            }
        } else {
            self.team_shared_roots.clear();
            self.team_people.clear();
            self.team_reviews.clear();
            self.team_scope_claims.clear();
            self.local_scope_claims.clear();
        }
        self.team_claim = if self.snapshot.team_status.connected {
            let active_peers = self
                .team_people
                .iter()
                .filter(|p| p.online && !p.author.is_empty() && p.author != self.snapshot.team_status.author)
                .map(|p| p.author.clone())
                .collect();
            let first_review = self.team_reviews.first();
            let claimed_by = first_review
                .map(|r| r.claimed_by.clone())
                .or_else(|| self.team_claim.as_ref().and_then(|c| c.claimed_by.clone()));
            let claimed_by_self = first_review
                .map(|r| r.claimed_by_self)
                .unwrap_or_else(|| self.team_claim.as_ref().is_some_and(|c| c.claimed_by_self));
            let scope_label = first_review
                .map(|r| r.scope_label.clone())
                .unwrap_or_else(|| self.snapshot.team_status.team_name.clone());
            Some(TeamClaimBannerUi {
                scope_label,
                claimed_by,
                claimed_by_self,
                active_peers,
            })
        } else {
            None
        };
    }


    /// Queues a coalesced background `LibrarySnapshot` rebuild without blocking the UI thread.
    pub(crate) fn refresh_snapshot(&mut self, last_scan: Option<ScanStats>) {
        self.refresh_snapshot_selecting(last_scan, None);
    }


    pub(crate) fn refresh_snapshot_selecting(&mut self, last_scan: Option<ScanStats>, select_path: Option<PathBuf>) {
        self.refresh_session_views();
        let scan = last_scan.or_else(|| self.snapshot.last_scan.clone());
        let load_immich_remote = self.any_window_uses_immich_scope();
        self.snapshot_gen = self.snapshot_gen.wrapping_add(1);
        let excluded_roots = self
            .removing_roots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        self.snapshot_worker.submit(SnapshotRequest {
            generation: self.snapshot_gen,
            last_scan: scan,
            active_project: self.active_project.clone(),
            load_immich_remote,
            excluded_roots,
            select_path,
        });
    }


    /// Syncs every open window immediately after an in-memory mutation to `self.snapshot`
    /// (rating, binning, tagging, album update, optimistic root removal) without blocking on SQLite.
    pub(crate) fn sync_windows_from_current_snapshot(&mut self) {
        self.snapshot_gen = self.snapshot_gen.wrapping_add(1);
        self.applied_snapshot_gen = self.snapshot_gen;
        let vc_masters = self.snapshot.virtual_copy_masters();
        for win in self.windows.values_mut() {
            win.last_thumb_refresh_rev = win.last_thumb_refresh_rev.wrapping_add(1);
            win.pending_grid_hist_sig = None;
            win.layer.set_virtual_copy_masters(vc_masters.clone());
            win.sync_items(&self.snapshot);
        }
        self.sync_viewport_thumbnails(false);
    }


    /// Installs a completed background `LibrarySnapshot` on the main thread.
    pub(crate) fn apply_ready_snapshot(
        &mut self,
        generation: u64,
        snapshot: LibrarySnapshot,
        load_immich_remote: bool,
        select_path: Option<PathBuf>,
    ) {
        if generation < self.applied_snapshot_gen {
            return;
        }
        let was_loading_initial = std::mem::take(&mut self.loading_initial_snapshot);
        self.applied_snapshot_gen = generation;
        if was_loading_initial {
            logging::info(
                "app",
                format!(
                    "initial snapshot ready at +{:.3}s roots={} items={} immich_connected={} immich_assets={} immich_albums={}",
                    self.started.elapsed().as_secs_f64(),
                    snapshot.roots.len(),
                    snapshot.items.len(),
                    snapshot.immich_connected,
                    snapshot.immich_all_count,
                    snapshot.immich_albums.len()
                ),
            );
        }
        let prev_connected = self.snapshot.team_status.connected;
        self.snapshot = snapshot;
        // If a local edit write is still settling through `DbWriter` / `OWN_WRITE_RELOAD_DELAY`,
        // preserve each window's committed active edit on the incoming snapshot so an older
        // in-flight snapshot can never wipe the freshly rendered edited thumbnail back to neutral.
        if self.own_write_reload_due.is_some() || self.db_writer.has_pending() {
            let active_edits: Vec<(i64, bool, Option<String>)> = self
                .windows
                .values()
                .filter_map(|w| {
                    let e = w.active_edit.as_ref()?;
                    let norm = e.recipe.normalized();
                    let has_edit = !norm.is_identity();
                    Some((e.item_key, has_edit, has_edit.then(|| norm.content_hash())))
                })
                .collect();
            if !active_edits.is_empty() {
                self.snapshot.patch_edit_in_memory(&active_edits);
            }
        }
        // Invalidate `seeded_edited_thumbs` whenever a photo's recipe hash changed or was
        // cleared (e.g. by Team Sync or DB refresh) so stale edited thumbnails re-render.
        let mut stale_seeded: Vec<i64> = Vec::new();
        let mut cleared_edits: Vec<i64> = Vec::new();
        for (&item_key, seeded_hash) in &self.seeded_edited_thumbs {
            match self.snapshot.edit_recipe_hashes.get(&item_key) {
                Some(current_hash) if current_hash == seeded_hash => {}
                Some(_) => stale_seeded.push(item_key),
                None => {
                    stale_seeded.push(item_key);
                    cleared_edits.push(item_key);
                }
            }
        }
        for k in stale_seeded {
            self.seeded_edited_thumbs.remove(&k);
            self.latest_requested_edited_hash.remove(&k);
            self.gpu_captured_edited_hash.remove(&k);
        }
        if !cleared_edits.is_empty() {
            let neutral_hash = EditRecipe::default().content_hash();
            for &k in &cleared_edits {
                self.latest_requested_edited_hash.insert(k, neutral_hash.clone());
            }
            for win in self.windows.values_mut() {
                let store = win.layer.edited_thumbs();
                for &k in &cleared_edits {
                    store.remove(k);
                    win.filmstrip_thumbs.invalidate(k);
                }
                win.layer.invalidate_thumb_ids(&cleared_edits);
            }
        }
        if load_immich_remote {
            let mut guard = self.immich_remote_assets.write().unwrap_or_else(|e| e.into_inner());
            *guard = self.snapshot.immich_remote_asset_ids.clone();
        }
        for root in &self.snapshot.roots {
            let _ = self.gate.protect(root);
        }
        if self.snapshot.team_status.connected != prev_connected || was_loading_initial {
            self.refresh_session_views();
        }
        let vc_masters = self.snapshot.virtual_copy_masters();
        let force_thumb_sync = std::mem::take(&mut self.pending_force_thumb_sync);
        let refresh_layer_media = std::mem::take(&mut self.pending_refresh_layer_media);

        // If the user just dropped/re-added files while looking at Bin or Missing Files,
        // switch the focused tab back to All Media so the newly added images are immediately
        // visible and selected instead of hidden behind the Bin/Missing filter.
        if select_path.is_some()
            && let Some(win) = self.focused.and_then(|f| self.windows.get_mut(&f))
            && matches!(win.tab().scope, mirume_ui::chrome::SidebarScope::Bin | mirume_ui::chrome::SidebarScope::MissingFiles)
        {
            win.tab_mut().scope = mirume_ui::chrome::SidebarScope::AllMedia;
            win.tab_mut().multi_scopes.clear();
            win.tab_mut().viewing = false;
        }

        for win in self.windows.values_mut() {
            win.last_thumb_refresh_rev = win.last_thumb_refresh_rev.wrapping_add(1);
            win.pending_grid_hist_sig = None;
            win.layer.set_virtual_copy_masters(vc_masters.clone());
            if refresh_layer_media {
                win.filmstrip_thumbs.clear();
                win.layer.clear_media_caches();
                win.renderer.request_frame();
            }
            if was_loading_initial {
                win.sync_items_for_tab_switch(&self.snapshot);
            } else {
                win.sync_items(&self.snapshot);
            }
        }
        if let Some(path) = select_path
            && let Some(win) = self.focused.and_then(|f| self.windows.get_mut(&f))
            && let Some(idx) = win.items.iter().position(|it| it.path == path)
        {
            win.set_selected(&self.snapshot, Some(idx), true);
        }
        self.sync_viewport_thumbnails(was_loading_initial || force_thumb_sync);
    }


    /// Reconciles Pass C thumbnail generation and edited-thumbnail seeding with
    /// the exact currently visible grid/filmstrip viewports (plus a tight
    /// look-ahead buffer in the scroll direction). Whenever the user scrolls,
    /// unstarted reads for the previous viewport are cancelled immediately.
    pub(crate) fn sync_viewport_thumbnails(&mut self, force: bool) {
        if self.args.bench.is_some() {
            return;
        }
        const MAX_AHEAD_THUMB_ITEMS: usize = 48;
        const SECONDARY_VISIBLE_PRIO: u8 = PRIORITY_VISIBLE - 20;
        const SECONDARY_AHEAD_PRIO: u8 = PRIORITY_AHEAD - 20;

        let root_paths: HashMap<i64, PathBuf> = self
            .snapshot
            .sidebar_data
            .roots
            .iter()
            .map(|r| (r.key, r.path.clone()))
            .collect();

        let mut win_ids: Vec<WindowId> = Vec::with_capacity(self.windows.len());
        if let Some(fid) = self.focused
            && self.windows.contains_key(&fid)
        {
            win_ids.push(fid);
        }
        for &wid in &self.order {
            if !win_ids.contains(&wid) && self.windows.contains_key(&wid) {
                win_ids.push(wid);
            }
        }

        let mut demands: Vec<ViewportThumbRequest> = Vec::new();
        let mut demand_pos: HashMap<i64, usize> = HashMap::new();
        let mut edited_to_seed: Vec<(i64, i64, bool)> = Vec::new();
        let latest_requested = &self.latest_requested_edited_hash;

        let push_item = |it: &SessionItem,
                         prio: u8,
                         snap: &LibrarySnapshot,
                         root_paths: &HashMap<i64, PathBuf>,
                         demands: &mut Vec<ViewportThumbRequest>,
                         demand_pos: &mut HashMap<i64, usize>,
                         seeded: &mut HashMap<i64, String>,
                         edited_to_seed: &mut Vec<(i64, i64, bool)>| {
            let master_key = snap.master_file_key(it.key);
            if snap.offline_roots.contains(&it.root_key)
                && !snap.immich_all_keys.contains(&master_key)
                && !snap.immich_bin_keys.contains(&master_key)
            {
                return;
            }
            if it.has_edit && snap.thumb_sizes.contains_key(&master_key) {
                let current_hash = snap.edit_recipe_hashes.get(&it.key).map(String::as_str).unwrap_or("");
                if seeded.get(&it.key).map(String::as_str) != Some(current_hash) {
                    seeded.insert(it.key, current_hash.to_owned());
                    let already_in_flight = !current_hash.is_empty()
                        && latest_requested.get(&it.key).map(String::as_str) == Some(current_hash);
                    if !already_in_flight {
                        edited_to_seed.push((it.key, master_key, it.kind == MediaKind::Raw));
                    }
                }
            }
            if let Some(&pos) = demand_pos.get(&master_key) {
                if prio > demands[pos].priority {
                    demands[pos].priority = prio;
                }
                return;
            }
            let root_path = root_paths
                .get(&it.root_key)
                .cloned()
                .or_else(|| it.path.parent().map(PathBuf::from))
                .unwrap_or_else(|| it.path.clone());
            demand_pos.insert(master_key, demands.len());
            demands.push(ViewportThumbRequest {
                job: ThumbJob {
                    key: master_key,
                    path: it.path.clone(),
                    kind: it.kind,
                    size: it.size,
                    modified: it.modified_secs,
                    orientation: it.orientation,
                },
                root_key: it.root_key,
                root_path,
                priority: prio,
            });
        };

        let collect_grid = |grid: &GridModel,
                            items: &[SessionItem],
                            last_scroll: &mut f64,
                            dir: &mut f64,
                            vis_prio: u8,
                            ahead_prio: u8,
                            snap: &LibrarySnapshot,
                            root_paths: &HashMap<i64, PathBuf>,
                            demands: &mut Vec<ViewportThumbRequest>,
                            demand_pos: &mut HashMap<i64, usize>,
                            seeded: &mut HashMap<i64, String>,
                            edited_to_seed: &mut Vec<(i64, i64, bool)>| {
            let layout = grid.layout();
            let len = layout.viewport_len();
            if len <= 1.0 || items.is_empty() {
                return;
            }
            let scroll = grid.scroll();
            let delta = scroll - *last_scroll;
            if delta.abs() > 0.5 {
                *dir = delta.signum();
            }
            *last_scroll = scroll;
            let (from, to) = (scroll, scroll + len);
            layout.visit(from, to, |p| {
                if let Placed::Tile { index, .. } = p
                    && let Some(it) = items.get(index as usize)
                {
                    push_item(it, vis_prio, snap, root_paths, demands, demand_pos, seeded, edited_to_seed);
                }
            });
            let ahead_len = (len * 0.5).max(layout.tile * 1.5);
            let (a0, a1) = if *dir >= 0.0 { (to, to + ahead_len) } else { ((from - ahead_len).max(0.0), from) };
            let mut ahead_indices = Vec::new();
            layout.visit(a0, a1, |p| {
                if let Placed::Tile { index, .. } = p {
                    ahead_indices.push(index);
                }
            });
            if *dir < 0.0 {
                ahead_indices.reverse();
            }
            for index in ahead_indices.into_iter().take(MAX_AHEAD_THUMB_ITEMS) {
                if let Some(it) = items.get(index as usize) {
                    push_item(it, ahead_prio, snap, root_paths, demands, demand_pos, seeded, edited_to_seed);
                }
            }
        };

        for (win_idx, wid) in win_ids.into_iter().enumerate() {
            let Some(win) = self.windows.get_mut(&wid) else { continue };
            let (vis_p, ahead_p) = if win_idx == 0 {
                (PRIORITY_VISIBLE, PRIORITY_AHEAD)
            } else {
                (SECONDARY_VISIBLE_PRIO, SECONDARY_AHEAD_PRIO)
            };
            let primary_grid_visible = !win.is_viewing() || win.tab().split;
            if primary_grid_visible {
                collect_grid(
                    &win.grid,
                    &win.items,
                    &mut win.last_thumb_scroll,
                    &mut win.thumb_scroll_dir,
                    vis_p,
                    ahead_p,
                    &self.snapshot,
                    &root_paths,
                    &mut demands,
                    &mut demand_pos,
                    &mut self.seeded_edited_thumbs,
                    &mut edited_to_seed,
                );
            }
            if win.workspace.has_split() {
                for sec in win.extra_grids.values_mut() {
                    collect_grid(
                        &sec.grid,
                        &sec.items,
                        &mut sec.last_thumb_scroll,
                        &mut sec.thumb_scroll_dir,
                        SECONDARY_VISIBLE_PRIO,
                        SECONDARY_AHEAD_PRIO,
                        &self.snapshot,
                        &root_paths,
                        &mut demands,
                        &mut demand_pos,
                        &mut self.seeded_edited_thumbs,
                        &mut edited_to_seed,
                    );
                }
            }
            let need_filmstrip = (win.is_viewing()
                && !win.ui.focus_mode
                && (win.ui.filmstrip_pinned || win.ui.filmstrip_peeked))
                || (win.ui.inspector && win.ui.inspector_face == InspectorFace::Edit && win.ui.navigator_open);
            if need_filmstrip && !win.items.is_empty() {
                let center = win.selected.unwrap_or(0).min(win.items.len() - 1);
                let start = center.saturating_sub(10);
                let end = (center + 14).min(win.items.len());
                let mut indices: Vec<usize> = (start..end).collect();
                indices.sort_by_key(|&i| i.abs_diff(center));
                for idx in indices {
                    let prio = if idx.abs_diff(center) <= 6 { vis_p } else { ahead_p };
                    push_item(
                        &win.items[idx],
                        prio,
                        &self.snapshot,
                        &root_paths,
                        &mut demands,
                        &mut demand_pos,
                        &mut self.seeded_edited_thumbs,
                        &mut edited_to_seed,
                    );
                }
            }
        }

        // Highest priority first while preserving visual/proximity order within each tier.
        demands.sort_by_key(|r| std::cmp::Reverse(r.priority));

        let sig: Vec<(i64, u64, Option<u64>, u8)> = demands
            .iter()
            .map(|r| (r.job.key, r.job.size, r.job.modified.map(f64::to_bits), r.priority))
            .collect();
        if force || sig != self.last_viewport_demand_sig {
            self.last_viewport_demand_sig = sig;
            self.viewport_thumbs.set_demand(demands);
        }

        for (item_key, master_key, is_raw) in edited_to_seed {
            let recipe = self.item_recipe(item_key);
            self.schedule_edited_thumb_with_context(item_key, master_key, recipe, None, is_raw, None, false);
        }
    }


    /// Applies a debounced search to window `id` now, if one is waiting.
    pub(crate) fn flush_pending_filter_sync(&mut self, id: WindowId) {
        if let Some(win) = self.windows.get_mut(&id)
            && win.filter_sync_due.is_some()
        {
            win.sync_items(&self.snapshot);
        }
    }


    /// Reloads the library once a burst of our own writes has settled, behind every queued write.
    pub(crate) fn run_due_own_write_reload(&mut self, now: Instant) -> Option<Instant> {
        let due = self.own_write_reload_due?;
        if now < due {
            return Some(due);
        }
        self.own_write_reload_due = None;
        let proxy = self.proxy.clone();
        self.db_writer.submit(&self.library, move |_| {
            let _ = proxy.send_event(UserEvent::OwnWritesSettled);
        });
        None
    }

}
