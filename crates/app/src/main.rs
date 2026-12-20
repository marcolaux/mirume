//! Mirume, the Rust rewrite: cross-platform RAW photo & video darkroom.
//!
//! The "direct" layout (plan, section 1): we own each window, its wgpu
//! surface (`Rgba16Float`, extended linear sRGB) and a render thread
//! (`mirume-gpu`). egui is only the widget layer: the main thread runs it
//! when the chrome changes, renders it into an 8-bit texture and hands that
//! over; the render thread composites it over `GridLayer`, `ViewerLayer`,
//! `Split` (Grid + Viewer), or `TestPattern`.
//!
//! ```text
//! mirume [--open <folder>]… [--library <file> | --memory] [--exec '<command>']… [--sdr] [--test-image]
//! mirume --bench startup|idle|pacing [--seconds S] [--warmup W] [--chrome still|anim]
//! ```

#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

mod actions;
mod events;
mod layer;
mod logging;
mod look_previews;
#[cfg(target_os = "macos")]
mod mac;
mod power;
mod prefs;
mod storage;
mod updater;
mod wave3_actions;
mod window;
mod workers;
mod workspace;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use mirume_core::{CommandId, Registry};
use mirume_db::Library;
use mirume_develop::EditRecipe;
use mirume_fsio::volume::VolumeWatcher;
use mirume_fsio::write::WriteGate;
use mirume_fsio::{LocalFs, SourceFs};
use mirume_gpu::GpuContext;
use mirume_immich::{
    ImmichClient, ImmichClientConfig, ImmichPreviewResolver, PreviewDiscoveryCache, PreviewOrigin, SecretStore,
};
use mirume_media::{
    ThumbJob, ThumbOptions, ThumbnailStore, ViewportThumbHooks, ViewportThumbProgress, ViewportThumbService,
};
use mirume_ml::AiMaskCache;
use mirume_session::{Session, SessionCancelHandle, SessionHandles, TeamSync};
use mirume_ui::chrome::{
    ActivityEntryUi, Appearance, CameraCardUi, FilmLutNotesUi, FilmLutUi, ReferenceLookUi, Settings, SidebarScope,
    TeamClaimBannerUi, TeamPersonUi, TeamReviewUi, TeamSharedRootUi,
};
use mirume_ui::i18n::{Language, Tr};
use mirume_ui::theme::{Palette, SystemLook};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::WindowId;

use crate::events::{ProgressState, UserEvent};
use crate::prefs::UiPrefs;
use crate::wave3_actions::{
    CombinedLutResolver, SharedLutResolver, build_camera_cards_ui_from_handles, build_film_lut_notes,
    build_film_lut_ui_list, build_reference_look_ui_list_from_handles, load_persisted_user_luts,
};
use crate::window::{SettingsWin, TriageBatchOp, Win};
use crate::workers::{
    DbWriter, EditedThumbPool, LinearRawThumbCache, LiveThumbPreviewWorker, PrefsWriter, SelectionProbeWorker,
    SnapshotRequest, SnapshotWorker, VideoOpenWorker, XmpWriterWorker, spawn_db_watcher,
};
use crate::workspace::{ActiveProjectScope, LibrarySnapshot, primary_immich_account};

// ---- arguments -------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum BenchMode {
    Startup,
    Idle,
    Pacing,
}

#[derive(Clone, Debug)]
pub(crate) struct Args {
    pub(crate) open: Vec<PathBuf>,
    pub(crate) library: Option<PathBuf>,
    pub(crate) memory: bool,
    /// Commands to run at start, after the folders are scanned.
    pub(crate) exec: Vec<String>,
    pub(crate) sdr: bool,
    pub(crate) test_image: bool,
    pub(crate) bench: Option<BenchMode>,
    pub(crate) seconds: f64,
    pub(crate) warmup: f64,
    pub(crate) chrome_anim: bool,
    /// `hdr` or `sdr`: open on the display with the most or least EDR headroom.
    pub(crate) screen: Option<String>,
}

impl Args {
    fn parse() -> Self {
        let mut a = Args {
            open: vec![],
            library: None,
            memory: false,
            exec: vec![],
            sdr: false,
            test_image: false,
            bench: None,
            seconds: 10.0,
            warmup: 3.0,
            chrome_anim: false,
            screen: None,
        };
        let mut it = std::env::args().skip(1);
        while let Some(arg) = it.next() {
            match arg.as_str() {
                "--open" => a.open.extend(it.next().map(PathBuf::from)),
                "--library" => a.library = it.next().map(PathBuf::from),
                "--memory" => a.memory = true,
                "--sdr" => a.sdr = true,
                "--exec" => a.exec.extend(it.next()),
                "--test-image" => a.test_image = true,
                "--seconds" => a.seconds = it.next().and_then(|v| v.parse().ok()).unwrap_or(a.seconds),
                "--warmup" => a.warmup = it.next().and_then(|v| v.parse().ok()).unwrap_or(a.warmup),
                "--screen" => a.screen = it.next(),
                "--chrome" => a.chrome_anim = it.next().as_deref() == Some("anim"),
                "--bench" => {
                    a.bench = match it.next().as_deref() {
                        Some("startup") => Some(BenchMode::Startup),
                        Some("idle") => Some(BenchMode::Idle),
                        Some("pacing") => Some(BenchMode::Pacing),
                        other => {
                            eprintln!("unknown bench {other:?}");
                            std::process::exit(2);
                        }
                    }
                }
                // macOS passes -psn_… when launched from Finder on old systems.
                s if s.starts_with("-psn") => {}
                other if !other.starts_with('-') => a.open.push(PathBuf::from(other)),
                other => eprintln!("ignoring argument {other}"),
            }
        }
        if a.bench == Some(BenchMode::Pacing) {
            a.test_image = true;
        }
        // Benchmarks stay clean and isolated in memory unless `--library` is explicit.
        if a.bench.is_some() && a.library.is_none() {
            a.memory = true;
        }
        a
    }
}



// ---- the app ---------------------------------------------------------------------

pub(crate) type ImmichClientCache = Arc<Mutex<Option<(String, String, Arc<ImmichClient>)>>>;

pub(crate) struct App {
    pub(crate) args: Args,
    /// The device being created on a background thread at launch.
    pub(crate) gpu_init: Option<std::thread::JoinHandle<Result<Arc<GpuContext>, mirume_gpu::GpuError>>>,
    pub(crate) started: Instant,
    pub(crate) proxy: EventLoopProxy<UserEvent>,
    pub(crate) gpu: Option<Arc<GpuContext>>,
    pub(crate) windows: HashMap<WindowId, Win>,
    pub(crate) settings_window: Option<SettingsWin>,
    pub(crate) order: Vec<WindowId>,
    pub(crate) focused: Option<WindowId>,
    pub(crate) fs: Arc<dyn SourceFs>,
    pub(crate) gate: Arc<WriteGate>,
    pub(crate) library: Arc<Library>,
    pub(crate) thumbs: Arc<ThumbnailStore>,
    pub(crate) thumbs_path: Option<PathBuf>,
    pub(crate) viewport_thumbs: ViewportThumbService,
    pub(crate) last_viewport_demand_sig: Vec<(i64, u64, Option<u64>, u8)>,
    pub(crate) viewport_thumb_progress: Option<ViewportThumbProgress>,
    pub(crate) prefs_path: Option<PathBuf>,
    pub(crate) prefs: UiPrefs,
    pub(crate) prefs_last_saved: Instant,
    pub(crate) snapshot: LibrarySnapshot,
    pub(crate) snapshot_gen: u64,
    pub(crate) applied_snapshot_gen: u64,
    pub(crate) loading_initial_snapshot: bool,
    pub(crate) snapshot_worker: SnapshotWorker,
    /// Ordered background writer for UI SQLite writes (see [`DbWriter`]).
    pub(crate) db_writer: DbWriter,
    /// Single serialized background worker for all `.xmp` sidecar writes.
    pub(crate) xmp_writer: XmpWriterWorker,
    /// Debounced async background writer for `ui-prefs.json`.
    pub(crate) prefs_writer: PrefsWriter,
    /// Coalescing 1-slot worker for selection-change foreign-XMP and video-LOG probing.
    pub(crate) sel_probe_worker: SelectionProbeWorker,
    /// Coalescing 1-slot worker with generation cancellation for async video container pre-warm.
    pub(crate) video_open_worker: VideoOpenWorker,
    /// When to reload the library after a burst of our own culling or edit writes.
    pub(crate) own_write_reload_due: Option<Instant>,
    pub(crate) removing_roots: Arc<Mutex<HashSet<i64>>>,
    pub(crate) removing_roots_count: Arc<std::sync::atomic::AtomicUsize>,
    pub(crate) copied_recipe: Option<EditRecipe>,
    pub(crate) progress: Option<ProgressState>,
    pub(crate) session: Arc<Mutex<Session>>,
    pub(crate) session_handles: SessionHandles,
    pub(crate) team_sync: Arc<Mutex<TeamSync>>,
    pub(crate) session_cancel: SessionCancelHandle,
    pub(crate) registry: Arc<Registry<Session>>,
    pub(crate) busy: Arc<AtomicBool>,
    pub(crate) queued: Vec<(CommandId, Vec<String>)>,
    /// `--exec` commands waiting until the initial `--open` scan finishes.
    pub(crate) after_scan_exec: Vec<(CommandId, Vec<String>)>,
    /// `(window, path, copy_and_import_left_zone)`
    pub(crate) pending_drops: Vec<(Option<WindowId>, PathBuf, bool)>,
    /// Set when a scan/import/relink/trash/remove completes so `apply_ready_snapshot`
    /// forces viewport thumbnail generation and flushes stale GPU/loader media caches
    /// *after* the new snapshot actually lands (never against the stale pre-snapshot).
    pub(crate) pending_force_thumb_sync: bool,
    pub(crate) pending_refresh_layer_media: bool,
    pub(crate) tr: Tr,
    pub(crate) settings: Settings,
    pub(crate) system_look: SystemLook,
    pub(crate) look: SystemLook,
    pub(crate) palette: Palette,
    pub(crate) battery_saver: bool,
    pub(crate) last_power_check: Instant,
    pub(crate) fonts: (Option<Vec<u8>>, Option<Vec<u8>>),
    #[cfg(target_os = "macos")]
    pub(crate) menu: Option<mirume_ui::menu::MenuBar>,
    pub(crate) updater: updater::Updater,
    pub(crate) bench: Option<Bench>,
    pub(crate) first_present: bool,
    // Wave-3 shared view-model caches & background services
    pub(crate) film_luts_ui: Vec<FilmLutUi>,
    pub(crate) user_luts_ui: Vec<FilmLutUi>,
    pub(crate) user_luts_base_dir: Option<PathBuf>,
    pub(crate) film_lut_notes: HashMap<String, FilmLutNotesUi>,
    pub(crate) reference_looks_ui: Vec<ReferenceLookUi>,
    pub(crate) camera_cards_ui: Vec<CameraCardUi>,
    pub(crate) card_media_counts: HashMap<PathBuf, usize>,
    pub(crate) active_import_sources: HashMap<u64, PathBuf>,
    pub(crate) recent_projects: Vec<PathBuf>,
    pub(crate) project_name: Option<String>,
    pub(crate) project_path: Option<PathBuf>,
    pub(crate) active_project: Option<ActiveProjectScope>,
    pub(crate) team_claim: Option<TeamClaimBannerUi>,
    pub(crate) team_shared_roots: Vec<TeamSharedRootUi>,
    pub(crate) team_people: Vec<TeamPersonUi>,
    pub(crate) team_reviews: Vec<TeamReviewUi>,
    pub(crate) team_scope_claims: HashMap<String, String>,
    pub(crate) local_scope_claims: HashMap<String, String>,
    pub(crate) scanning_roots: HashSet<i64>,
    pub(crate) can_put_back_trash: bool,
    pub(crate) trashed_items: Vec<mirume_ui::state::TrashedItemUi>,
    pub(crate) trashed_total_bytes: u64,
    pub(crate) trashed_thumbs_rgba: HashMap<i64, (u32, u32, Vec<u8>)>,
    pub(crate) trashed_thumbs_loaded: bool,
    pub(crate) trash_reconcile_in_flight: Arc<AtomicBool>,
    pub(crate) next_activity_id: u64,
    pub(crate) activities: Vec<ActivityEntryUi>,
    pub(crate) activity_cancellers: HashMap<u64, Arc<AtomicBool>>,
    pub(crate) last_team_sync: Instant,
    pub(crate) team_sync_in_flight: Arc<AtomicBool>,
    pub(crate) last_team_presence_key: Option<i64>,
    pub(crate) last_project_lock_refresh: Instant,
    pub(crate) last_immich_due_check: Instant,
    pub(crate) immich_sync_in_flight: Arc<AtomicBool>,
    pub(crate) db_changed_pending: Arc<AtomicBool>,
    pub(crate) immich_secrets: Arc<dyn SecretStore>,
    pub(crate) immich_remote_assets: Arc<RwLock<HashMap<i64, String>>>,
    pub(crate) immich_client_cache: ImmichClientCache,
    pub(crate) volume_watcher: VolumeWatcher,
    pub(crate) last_volume_poll: Instant,
    pub(crate) custom_luts: Arc<SharedLutResolver>,
    pub(crate) lut_resolver: Arc<CombinedLutResolver>,
    pub(crate) ai_cache: Arc<AiMaskCache>,
    pub(crate) raw_thumb_cache: Arc<LinearRawThumbCache>,
    pub(crate) live_thumb_worker: LiveThumbPreviewWorker,
    pub(crate) edited_thumb_pool: EditedThumbPool,
    /// `item_key -> seeded recipe_hash`; invalidated whenever a photo's recipe hash changes
    /// (e.g. via Team Sync or DB refresh) so edited grid thumbnails stay fresh.
    pub(crate) seeded_edited_thumbs: HashMap<i64, String>,
    /// `item_key -> latest requested recipe_hash` across both `LiveThumbPreviewWorker` and
    /// `EditedThumbPool`, so a late stale `EditedThumbReady` never overwrites a newer render.
    pub(crate) latest_requested_edited_hash: HashMap<i64, String>,
    /// `item_key -> recipe_hash` captured directly from the Viewer's GPU `DevelopEngine`
    /// so slower camera-JPEG CPU fallback renders can never overwrite a pixel-exact RAW capture.
    pub(crate) gpu_captured_edited_hash: HashMap<i64, String>,
    pub(crate) triage_undo: VecDeque<TriageBatchOp>,
    pub(crate) triage_redo: VecDeque<TriageBatchOp>,
}

pub(crate) struct Bench {
    pub(crate) mode: BenchMode,
    pub(crate) record_at: Instant,
    pub(crate) end_at: Instant,
    pub(crate) recording: bool,
    pub(crate) cpu0: f64,
    pub(crate) presents0: u64,
    pub(crate) chrome0: usize,
    pub(crate) wall0: Instant,
    pub(crate) done: bool,
}

/// Startup stage timings, printed when `MIRUME_TRACE_STARTUP` is set.
pub(crate) fn trace(started: Instant, what: &str) {
    if std::env::var_os("MIRUME_TRACE_STARTUP").is_some() {
        eprintln!("trace {:7.1} ms  {what}", started.elapsed().as_secs_f64() * 1000.0);
    }
}

pub(crate) fn process_cpu_seconds() -> f64 {
    #[cfg(unix)]
    {
        // SAFETY: getrusage writes into the struct we pass.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } == 0 {
            let t = |tv: libc::timeval| tv.tv_sec as f64 + tv.tv_usec as f64 / 1e6;
            return t(usage.ru_utime) + t(usage.ru_stime);
        }
    }
    0.0
}

pub(crate) fn pct(v: &mut [f32], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * p).round() as usize] as f64
}



pub(crate) fn decoded_app_icon() -> Option<(Vec<u8>, u32, u32)> {
    static ICON: std::sync::OnceLock<Option<(Vec<u8>, u32, u32)>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        const PNG: &[u8] = include_bytes!("../../../packaging/icons/mirume-128.png");
        let img = image::load_from_memory_with_format(PNG, image::ImageFormat::Png).ok()?.to_rgba8();
        let (w, h) = img.dimensions();
        Some((img.into_raw(), w, h))
    })
    .clone()
}

pub(crate) fn open_external_url(url: &str) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

pub(crate) fn reveal_path(path: &std::path::Path) {
    #[cfg(target_os = "macos")]
    mac::reveal(path);
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = if path.is_dir() { path } else { path.parent().unwrap_or(path) };
        let _ = std::process::Command::new("xdg-open").arg(target).spawn();
    }
}



impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if !self.windows.is_empty() {
            return;
        }
        trace(self.started, "resumed");
        #[cfg(target_os = "macos")]
        {
            mac::apply_app_appearance(self.settings.appearance);
            self.system_look = mac::system_look();
            self.look = self.effective_look();
            self.palette = Palette::new(self.look);
            self.rebuild_menu();
            let proxy = self.proxy.clone();
            muda::MenuEvent::set_event_handler(Some(Arc::new(move |e: muda::MenuEvent| {
                let _ = proxy.send_event(UserEvent::Menu(e.id));
            })));
            let open_proxy = self.proxy.clone();
            mac::install_open_files_handler(move |paths| {
                let _ = open_proxy.send_event(UserEvent::OpenFiles(paths));
            });
            let power_proxy = self.proxy.clone();
            mac::install_power_state_observer(move || {
                let _ = power_proxy.send_event(UserEvent::PowerStateChanged);
            });
        }
        trace(self.started, "menu");
        self.refresh_session_views();
        self.reconcile_trash_entries(false);
        self.open_window(event_loop);
        let initial_open = self.args.open.clone();
        let has_initial_scan = !initial_open.is_empty();
        if has_initial_scan {
            self.handle_opened_paths(None, initial_open);
        }
        let mut parsed_exec = Vec::new();
        for line in self.args.exec.clone() {
            match mirume_core::parse_line(&line) {
                Ok(Some((id, args))) => match self.registry.spec(&id).copied() {
                    Some(spec) => parsed_exec.push((spec.id, args)),
                    None => eprintln!("mirume: unknown command {id}"),
                },
                Ok(None) => {}
                Err(e) => eprintln!("mirume: {line}: {e}"),
            }
        }
        if has_initial_scan || self.loading_initial_snapshot {
            // Defer `--exec` until the initial snapshot / `--open` scan has populated window items.
            self.after_scan_exec.extend(parsed_exec);
        } else {
            for (id, args) in parsed_exec {
                self.dispatch(event_loop, None, id, args);
            }
        }
        if let Some(mode) = self.args.bench {
            let now = Instant::now();
            let warmup = Duration::from_secs_f64(self.args.warmup);
            self.bench = Some(Bench {
                mode,
                record_at: now + warmup,
                end_at: now + warmup + Duration::from_secs_f64(self.args.seconds),
                recording: false,
                cpu0: 0.0,
                presents0: 0,
                chrome0: 0,
                wall0: now,
                done: false,
            });
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        self.handle_window_event(event_loop, id, event);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        self.handle_user_event(event_loop, event);
    }


    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // Enqueue any last committed XMP develop edit before draining the workers.
        self.flush_pending_xmp_edits();
        // Queued SQLite, XMP, and prefs writes must land before exit.
        if !self.db_writer.flush(Duration::from_secs(5)) {
            logging::info("app", "db writer did not drain within 5 s at exit");
        }
        if !self.xmp_writer.flush(Duration::from_secs(3)) {
            logging::info("app", "xmp writer did not drain within 3 s at exit");
        }
        if !self.prefs_writer.flush(Duration::from_secs(2)) {
            logging::info("app", "prefs writer did not drain within 2 s at exit");
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if !self.pending_drops.is_empty() {
            for win in self.windows.values_mut() {
                win.drop_batch_copy_and_import = None;
            }
            let drops = std::mem::take(&mut self.pending_drops);
            self.handle_dropped_paths(drops);
        }
        self.flush_pending_xmp_edits();
        let dirty_thumb_wins: Vec<WindowId> = self
            .windows
            .iter_mut()
            .filter_map(|(&wid, win)| {
                if win.edited_thumb_dirty {
                    win.edited_thumb_dirty = false;
                    Some(wid)
                } else {
                    None
                }
            })
            .collect();
        for wid in dirty_thumb_wins {
            self.schedule_edited_thumb_for_window(wid);
        }
        // Harvest any settled GPU-developed thumbnails captured asynchronously by ViewerRenderer
        // (pixel-exact RAW demosaic, tone curve, lens correction, masks, LUTs) and hand them to
        // `EditedThumbPool` for off-thread JPEG encoding + `thumbs.sqlite` persistence.
        let mut captured_thumbs: Vec<(WindowId, mirume_viewer::DevelopedThumbCapture)> = Vec::new();
        for (&wid, win) in &self.windows {
            if let Some(cap) = win.layer.developed_thumb_slot().take() {
                captured_thumbs.push((wid, cap));
            }
        }
        for (wid, cap) in captured_thumbs {
            self.handle_viewer_developed_thumb_capture(wid, cap);
        }
        let now = Instant::now();

        // Drain any buffered OS mount/unmount notifications (primary path is immediate
        // `UserEvent::VolumeChanged` pushed from `VolumeWatcher::start_with_wakeup`).
        if now.duration_since(self.last_volume_poll) >= Duration::from_secs(2) {
            self.last_volume_poll = now;
            let events = self.volume_watcher.poll_events();
            if !events.is_empty() {
                self.handle_volume_events(&events);
            }
        }

        // Refresh OS Battery Saver / Low Power Mode periodically while active (updates Windows/Linux live too).
        if now.duration_since(self.last_power_check) >= Duration::from_secs(5) {
            self.refresh_power_state();
        }

        // Live Team editing presence when focused window's active selection changes (off main thread).
        if self.snapshot.team_status.connected {
            let active_item_key = self
                .focused
                .and_then(|fid| self.windows.get(&fid))
                .and_then(|w| w.selected.and_then(|i| w.items.get(i)).map(|it| it.key));
            if active_item_key != self.last_team_presence_key {
                self.last_team_presence_key = active_item_key;
                let presence_items = active_item_key
                    .and_then(|k| self.build_team_presence_item(k))
                    .into_iter()
                    .collect::<Vec<_>>();
                let team_sync = Arc::clone(&self.team_sync);
                let _ = std::thread::Builder::new().name("mirume-team-presence".into()).spawn(move || {
                    if let Ok(mut ts) = team_sync.try_lock() {
                        let _ = ts.set_editing(presence_items);
                    }
                });
            }
        } else if self.last_team_presence_key.is_some() {
            self.last_team_presence_key = None;
        }

        // Non-blocking 10s background TeamSync when connected to a `.mirume-team` folder.
        if self.snapshot.team_status.connected
            && now.duration_since(self.last_team_sync) >= Duration::from_secs(10)
            && !self.busy.load(Ordering::Acquire)
            && !self.team_sync_in_flight.swap(true, Ordering::AcqRel)
        {
            self.last_team_sync = now;
            let team_sync = Arc::clone(&self.team_sync);
            let proxy = self.proxy.clone();
            let flag = Arc::clone(&self.team_sync_in_flight);
            let spawned = std::thread::Builder::new().name("mirume-team-tick".into()).spawn(move || {
                let applied = if let Ok(mut ts) = team_sync.try_lock() {
                    ts.sync().last_applied
                } else {
                    0
                };
                let _ = proxy.send_event(UserEvent::TeamSyncFinished { applied });
            });
            if spawned.is_err() {
                flag.store(false, Ordering::Release);
            }
        }

        // `.mirume` project lock heartbeat (Swift `ProjectLock` refreshes every 60 s, off main thread).
        if self.active_project.is_some()
            && now.duration_since(self.last_project_lock_refresh) >= Duration::from_secs(60)
        {
            self.last_project_lock_refresh = now;
            let session = Arc::clone(&self.session);
            let _ = std::thread::Builder::new().name("mirume-project-lock".into()).spawn(move || {
                if let Ok(mut s) = session.try_lock() {
                    let _ = s.refresh_project_lock();
                }
            });
        }

        // Non-blocking 15-minute Immich mirror sync, checked once a minute without locking
        // `Session` or touching macOS Keychain on the main thread.
        if now.duration_since(self.last_immich_due_check) >= Duration::from_secs(60)
            && !self.busy.load(Ordering::Acquire)
            && !self.immich_sync_in_flight.load(Ordering::Acquire)
        {
            self.last_immich_due_check = now;
            let now_secs = mirume_db::now();
            let due = primary_immich_account(&self.library).is_some_and(|acc| {
                !acc.server_url.trim().is_empty()
                    && acc
                        .last_sync_at
                        .is_none_or(|last| (now_secs - last) >= mirume_immich::DEFAULT_SYNC_INTERVAL_SECS as f64)
            });
            if due {
                self.spawn_immich_sync(None, "auto");
            }
        }

        self.tick_bench(event_loop);

        let mut wake: Option<Instant> = self.bench.as_ref().map(|b| if b.recording { b.end_at } else { b.record_at });
        if self.snapshot.team_status.connected {
            let next_team = self.last_team_sync + Duration::from_secs(10);
            wake = Some(wake.map_or(next_team, |w| w.min(next_team)));
        }
        if let Some(due) = self.run_due_own_write_reload(now) {
            wake = Some(wake.map_or(due, |w| w.min(due)));
        }
        for win in self.windows.values_mut() {
            if win.video_player.is_some() {
                win.sync_frame_rate(self.battery_saver);
            }
            #[cfg(target_os = "macos")]
            if win.ui.hovered_files > 0 {
                let prev = win.last_drag_cursor_pts;
                if win.update_drag_cursor_from_macos() != prev {
                    win.dirty = true;
                }
                let drag_wake = now + Duration::from_millis(33);
                wake = Some(wake.map_or(drag_wake, |w| w.min(drag_wake)));
            }
            let hist_ptr = win.layer.histogram_slot().latest().map_or(0, |h| Arc::as_ptr(&h) as usize);
            if hist_ptr != win.last_histogram_ptr {
                win.dirty = true;
            }
            if win.layer.active_viewer_image_size() != win.last_viewer_image_size {
                win.dirty = true;
            }

            let presents = win.renderer.presents();
            let (t, p) = win.fps_window;
            if now.duration_since(t) >= Duration::from_millis(500) {
                let fps = (presents - p) as f32 / now.duration_since(t).as_secs_f32();
                let shown = (fps >= 10.0).then_some(fps);
                if shown.map(|v| v.round()) != win.fps.map(|v| v.round()) {
                    win.fps = shown;
                    win.dirty = true;
                }
                win.fps_window = (now, presents);
            }
            if let Some(due) = win.filter_sync_due {
                if now >= due {
                    win.sync_items(&self.snapshot);
                } else {
                    wake = Some(wake.map_or(due, |w| w.min(due)));
                }
            }
            if win.next_repaint.is_some_and(|t| now >= t)
                || win.viewer.is_animating()
                || win.grid.is_animating()
                || win.extra_grids.values().any(|g| g.grid.is_animating())
                || win.extra_viewers.values().any(|v| v.viewer.is_animating())
            {
                win.dirty = true;
            }
            if win.dirty {
                if win.renderer.presented_ticket() >= win.last_ticket {
                    win.window.request_redraw();
                } else {
                    win.want_present.store(true, Ordering::Release);
                    if win.renderer.presented_ticket() >= win.last_ticket {
                        win.want_present.store(false, Ordering::Release);
                        win.window.request_redraw();
                    }
                }
            } else if let Some(t) = win.next_repaint {
                wake = Some(wake.map_or(t, |w| w.min(t)));
            }
            if win.fps.is_some() || self.settings.animate {
                let t = win.fps_window.0 + Duration::from_millis(500);
                wake = Some(wake.map_or(t, |w| w.min(t)));
            }
        }
        if let Some(sw) = self.settings_window.as_mut() {
            if sw.next_repaint.is_some_and(|t| now >= t) {
                sw.dirty = true;
            }
            if sw.dirty {
                if sw.renderer.presented_ticket() >= sw.last_ticket {
                    sw.window.request_redraw();
                } else {
                    sw.want_present.store(true, Ordering::Release);
                    if sw.renderer.presented_ticket() >= sw.last_ticket {
                        sw.want_present.store(false, Ordering::Release);
                        sw.window.request_redraw();
                    }
                }
            } else if let Some(t) = sw.next_repaint {
                wake = Some(wake.map_or(t, |w| w.min(t)));
            }
        }
        self.save_prefs_from_focused(false);
        event_loop.set_control_flow(match wake {
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
    }
}



fn main() {
    let started = Instant::now();
    let log_path = logging::init();
    let args = Args::parse();
    logging::info(
        "app",
        format!(
            "startup release_bundle={} memory={} open_args={} log={}",
            storage::is_release_channel_bundle(),
            args.memory,
            args.open.len(),
            log_path.display()
        ),
    );
    trace(started, "main");
    let gpu_init = std::thread::Builder::new().name("mirume-gpu-init".into()).spawn(GpuContext::new_headless).ok();
    #[cfg(target_os = "macos")]
    let fonts_init = std::thread::Builder::new()
        .name("mirume-fonts-init".into())
        .spawn(|| {
            let f = mac::system_fonts();
            (f.proportional, f.monospace)
        })
        .ok();
    let event_loop = match EventLoop::<UserEvent>::with_user_event().build() {
        Ok(e) => e,
        Err(e) => {
            logging::error("app", format!("event loop build failed: {e}"));
            std::process::exit(1);
        }
    };
    trace(started, "event loop");
    let proxy = event_loop.create_proxy();
    let gate = Arc::new(WriteGate::new());
    let fs: Arc<dyn SourceFs> = Arc::new(LocalFs);
    let (library, thumbs, thumbs_path) = storage::open_storage(args.library.as_deref(), args.memory, &gate);
    logging::info(
        "app",
        format!(
            "storage ready library={} thumbs={}",
            library.path().map_or_else(|| "<in-memory>".to_owned(), |p| p.display().to_string()),
            thumbs_path.as_ref().map_or_else(|| "<in-memory>".to_owned(), |p| p.display().to_string())
        ),
    );
    let immich_sync_in_flight = Arc::new(AtomicBool::new(false));
    let db_changed_pending = Arc::new(AtomicBool::new(false));
    let removing_roots = Arc::new(Mutex::new(HashSet::<i64>::new()));
    let removing_roots_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    spawn_db_watcher(
        &library,
        proxy.clone(),
        Arc::clone(&db_changed_pending),
        Arc::clone(&immich_sync_in_flight),
        Arc::clone(&removing_roots_count),
    );
    let prefs_path = if args.memory { None } else { UiPrefs::path_for_library(library.path()) };
    let prefs = UiPrefs::load(prefs_path.as_deref());
    let recent_projects = prefs.recent_projects.clone();
    let mut session_inner = Session::with_shared_no_items(
        Arc::clone(&fs),
        Arc::clone(&gate),
        Arc::clone(&library),
        Arc::clone(&thumbs),
    );
    session_inner.set_recent_projects(recent_projects.clone());
    let film_luts_ui = build_film_lut_ui_list(&session_inner);
    let film_lut_notes = build_film_lut_notes(&session_inner);
    let session_handles = session_inner.handles();
    let team_sync = Arc::new(Mutex::new(session_handles.make_team_sync()));
    let reference_looks_ui = build_reference_look_ui_list_from_handles(&session_handles);
    let camera_cards_ui = build_camera_cards_ui_from_handles(&session_handles);
    let bundled_luts = session_inner.film_lut_registry().cloned();
    let session_cancel = session_inner.cancel_handle();
    let scheduler = session_inner.scheduler_arc();
    let immich_secrets = Arc::clone(session_inner.immich_secret_store());
    let session = Arc::new(Mutex::new(session_inner));

    // Fast <1 ms root lookup: protect every known source root via WriteGate
    // immediately without blocking window creation on a full 100k+ item snapshot.
    let initial_roots = library.roots().unwrap_or_default();
    for root in &initial_roots {
        let _ = gate.protect(Path::new(&root.path));
    }
    let has_persisted_data = !initial_roots.is_empty() || primary_immich_account(&library).is_some();
    let loading_initial_snapshot = has_persisted_data && !args.test_image;
    let snapshot = LibrarySnapshot::default();
    let immich_remote_assets: Arc<RwLock<HashMap<i64, String>>> = Arc::new(RwLock::new(HashMap::new()));
    let immich_client_cache: ImmichClientCache = Arc::new(Mutex::new(None));
    let preview_discovery_cache = Arc::new(PreviewDiscoveryCache::new());

    let hook_lib = Arc::clone(&library);
    let hook_fs = Arc::clone(&fs);
    let hook_secrets = Arc::clone(&immich_secrets);
    let hook_remote = Arc::clone(&immich_remote_assets);
    let hook_client_cache = Arc::clone(&immich_client_cache);
    let hook_preview_cache = Arc::clone(&preview_discovery_cache);
    let hook_hits = Arc::new(AtomicU64::new(0));
    let hook_errs = Arc::new(AtomicU64::new(0));
    let thumb_err_count = Arc::new(AtomicU64::new(0));

    let vp_hooks = ViewportThumbHooks {
        preview_override: Some(Arc::new(move |job: &ThumbJob| -> Option<Vec<u8>> {
            let (account_id, asset_id) = if job.key < 0 {
                let aid = hook_remote.read().unwrap_or_else(|e| e.into_inner()).get(&job.key).cloned()?;
                let acc = hook_lib.immich_asset(&aid).ok().flatten().map(|a| a.account_id)?;
                (acc, aid)
            } else {
                let rec = hook_lib.immich_asset_for_file_key(job.key).ok().flatten()?;
                (rec.account_id, rec.asset_id)
            };

            let client: Option<Arc<ImmichClient>> = {
                let mut guard = hook_client_cache.lock().unwrap_or_else(|e| e.into_inner());
                let acc_url = hook_lib
                    .immich_accounts()
                    .ok()
                    .and_then(|v| v.into_iter().find(|a| a.id == account_id))
                    .map(|a| a.server_url);
                match (guard.as_ref(), acc_url.as_deref()) {
                    (Some((cid, curl, c)), Some(url)) if cid == &account_id && curl == url => Some(Arc::clone(c)),
                    (_, Some(url)) if !url.trim().is_empty() => {
                        match lookup_immich_api_key(&*hook_secrets, &hook_lib, &account_id, url).ok().flatten() {
                            Some(key) => {
                                let thumb_cfg = ImmichClientConfig {
                                    connect_timeout: Duration::from_secs(5),
                                    request_timeout: Duration::from_secs(12),
                                };
                                match ImmichClient::with_config(url, key, thumb_cfg) {
                                    Ok(c) => {
                                        let arc = Arc::new(c);
                                        *guard = Some((account_id.clone(), url.to_owned(), Arc::clone(&arc)));
                                        Some(arc)
                                    }
                                    Err(e) => {
                                        let n = hook_errs.fetch_add(1, Ordering::Relaxed) + 1;
                                        if n <= 10 || n.is_multiple_of(50) {
                                            logging::warn("immich-thumb", format!("client build failed ({n}): {e}"));
                                        }
                                        None
                                    }
                                }
                            }
                            None => None,
                        }
                    }
                    _ => None,
                }
            };

            let resolver = ImmichPreviewResolver::with_shared_cache(
                &hook_lib,
                &*hook_fs,
                Arc::clone(&hook_preview_cache),
            );
            match resolver.resolve_preview(&asset_id, client.as_deref(), None, None) {
                Ok(preview) => {
                    let n = hook_hits.fetch_add(1, Ordering::Relaxed) + 1;
                    if n <= 5 || n.is_multiple_of(200) {
                        let origin = match &preview.origin {
                            PreviewOrigin::ThumbCache => "cache",
                            PreviewOrigin::MountedNas(_) => "nas",
                            PreviewOrigin::ServerHttp => "http",
                        };
                        let short_id: String = asset_id.chars().take(8).collect();
                        logging::info(
                            "immich-thumb",
                            format!(
                                "resolved preview #{n} key={} asset={short_id} origin={origin} mime={} bytes={}",
                                job.key,
                                preview.content_type,
                                preview.bytes.len()
                            ),
                        );
                    }
                    Some(preview.bytes)
                }
                Err(e) => {
                    let n = hook_errs.fetch_add(1, Ordering::Relaxed) + 1;
                    if n <= 15 || n.is_multiple_of(50) {
                        let short_id: String = asset_id.chars().take(8).collect();
                        logging::warn(
                            "immich-thumb",
                            format!(
                                "preview resolve failed (#{n}) key={} asset={short_id}: {e}",
                                job.key,
                            ),
                        );
                    }
                    None
                }
            }
        })),
        on_error: Some(Arc::new(move |msg: &str| {
            let n = thumb_err_count.fetch_add(1, Ordering::Relaxed) + 1;
            if n <= 20 || n.is_multiple_of(50) {
                logging::warn("thumb", format!("#{n} {msg}"));
            }
        })),
    };

    let vp_proxy = proxy.clone();
    let vp_generated_total = Arc::new(AtomicU64::new(0));
    let viewport_thumbs = ViewportThumbService::spawn_with_hooks(
        Arc::clone(&fs),
        scheduler,
        Arc::clone(&thumbs),
        ThumbOptions::default(),
        vp_hooks,
        move |upd| {
            let batch = upd.generated.len() as u64;
            let total = if batch > 0 {
                vp_generated_total.fetch_add(batch, Ordering::Relaxed) + batch
            } else {
                vp_generated_total.load(Ordering::Relaxed)
            };
            if (batch > 0 && upd.progress.is_none()) || (batch > 0 && (total / 50) != (total - batch) / 50) {
                logging::info(
                    "thumb",
                    format!(
                        "viewport batch +{batch} (session_total={total}, progress={:?})",
                        upd.progress
                    ),
                );
            }
            let _ = vp_proxy.send_event(UserEvent::ViewportThumbnails(upd));
        },
    );

    // Persistent user `.cube` LUTs live next to `library.sqlite` (skipped in `--memory` mode).
    let user_luts_base_dir = if args.memory { None } else { library.path().and_then(Path::parent).map(PathBuf::from) };
    let custom_luts = Arc::new(SharedLutResolver::default());
    let user_luts_ui = load_persisted_user_luts(user_luts_base_dir.as_deref(), &gate, &custom_luts);
    let lut_resolver = Arc::new(CombinedLutResolver::new(bundled_luts, Arc::clone(&custom_luts)));
    let ai_cache = Arc::new(
        thumbs_path
            .as_deref()
            .and_then(|p| AiMaskCache::open(p, &gate).ok())
            .unwrap_or_else(|| AiMaskCache::open_in_memory().expect("in-memory AiMaskCache")),
    );
    let raw_thumb_cache = Arc::new(LinearRawThumbCache::new(Arc::clone(&fs)));
    let live_thumb_worker = LiveThumbPreviewWorker::spawn(
        Arc::clone(&thumbs),
        Arc::clone(&raw_thumb_cache),
        proxy.clone(),
    );
    let edited_thumb_pool = EditedThumbPool::spawn(
        Arc::clone(&thumbs),
        Arc::clone(&raw_thumb_cache),
        proxy.clone(),
    );
    let snapshot_worker = SnapshotWorker::spawn(Arc::clone(&library), Arc::clone(&thumbs), proxy.clone());
    let db_writer = DbWriter::spawn(Arc::clone(&library));
    let xmp_writer = XmpWriterWorker::spawn(session_handles.clone());
    let prefs_writer = PrefsWriter::spawn(prefs_path.clone(), Arc::clone(&gate));
    let sel_probe_worker = SelectionProbeWorker::spawn(Arc::clone(&fs), Arc::clone(&library), proxy.clone());
    let video_open_worker = VideoOpenWorker::spawn(
        Arc::clone(&fs),
        Arc::clone(&session_handles.scheduler),
        proxy.clone(),
    );
    if loading_initial_snapshot {
        // Start loading the full library snapshot on the background worker
        // immediately so SQLite queries overlap with window + GPU creation.
        let want_immich_remote = matches!(
            prefs.sidebar_scope(),
            SidebarScope::ImmichAll | SidebarScope::ImmichAlbum(_) | SidebarScope::ImmichBin
        );
        snapshot_worker.submit(SnapshotRequest {
            generation: 1,
            last_scan: None,
            active_project: None,
            load_immich_remote: want_immich_remote,
            excluded_roots: HashSet::new(),
            select_path: None,
        });
    }

    let updater_proxy = proxy.clone();
    let updater = updater::Updater::new(
        prefs.auto_check_updates,
        Arc::new(move || {
            let _ = updater_proxy.send_event(UserEvent::UpdaterChanged);
        }),
    );
    let settings = prefs.to_settings(updater.state().auto_checks);
    let language = settings.language.unwrap_or_else(Language::from_system);
    #[cfg(target_os = "macos")]
    let fonts = fonts_init
        .and_then(|h| h.join().ok())
        .unwrap_or_else(|| {
            let f = mac::system_fonts();
            (f.proportional, f.monospace)
        });
    #[cfg(not(target_os = "macos"))]
    let fonts = (None, None);
    trace(started, "fonts read");
    let system_look = SystemLook::default();
    let look = match settings.appearance {
        Appearance::System => system_look,
        Appearance::Light => SystemLook { dark: false, accent: system_look.accent },
        Appearance::Dark => SystemLook { dark: true, accent: system_look.accent },
    };
    let battery_saver = power::is_battery_saver_enabled();
    let now = Instant::now();
    let mut app = App {
        gpu_init,
        started,
        proxy,
        gpu: None,
        windows: HashMap::new(),
        settings_window: None,
        order: Vec::new(),
        focused: None,
        fs,
        gate,
        library,
        thumbs,
        thumbs_path,
        viewport_thumbs,
        last_viewport_demand_sig: Vec::new(),
        viewport_thumb_progress: None,
        prefs_path,
        prefs,
        prefs_last_saved: now,
        snapshot,
        snapshot_gen: 1,
        applied_snapshot_gen: if loading_initial_snapshot { 0 } else { 1 },
        loading_initial_snapshot,
        snapshot_worker,
        db_writer,
        xmp_writer,
        prefs_writer,
        sel_probe_worker,
        video_open_worker,
        own_write_reload_due: None,
        removing_roots,
        removing_roots_count,
        copied_recipe: None,
        progress: None,
        session,
        session_handles,
        team_sync,
        session_cancel,
        registry: Arc::new(mirume_session::registry()),
        busy: Arc::new(AtomicBool::new(false)),
        queued: Vec::new(),
        after_scan_exec: Vec::new(),
        pending_drops: Vec::new(),
        pending_force_thumb_sync: false,
        pending_refresh_layer_media: false,
        tr: Tr::new(language),
        settings,
        system_look,
        look,
        palette: Palette::new(look),
        battery_saver,
        last_power_check: now,
        fonts,
        #[cfg(target_os = "macos")]
        menu: None,
        updater,
        bench: None,
        first_present: false,
        film_luts_ui,
        user_luts_ui,
        user_luts_base_dir,
        film_lut_notes,
        reference_looks_ui,
        camera_cards_ui,
        card_media_counts: HashMap::new(),
        active_import_sources: HashMap::new(),
        recent_projects,
        project_name: None,
        project_path: None,
        active_project: None,
        team_claim: None,
        team_shared_roots: Vec::new(),
        team_people: Vec::new(),
        team_reviews: Vec::new(),
        team_scope_claims: HashMap::new(),
        local_scope_claims: HashMap::new(),
        scanning_roots: HashSet::new(),
        can_put_back_trash: false,
        trashed_items: Vec::new(),
        trashed_total_bytes: 0,
        trashed_thumbs_rgba: HashMap::new(),
        trashed_thumbs_loaded: false,
        trash_reconcile_in_flight: Arc::new(AtomicBool::new(false)),
        next_activity_id: 1,
        activities: Vec::new(),
        activity_cancellers: HashMap::new(),
        last_team_sync: now,
        team_sync_in_flight: Arc::new(AtomicBool::new(false)),
        last_team_presence_key: None,
        last_project_lock_refresh: now,
        last_immich_due_check: now,
        immich_sync_in_flight,
        db_changed_pending,
        immich_secrets,
        immich_remote_assets,
        immich_client_cache,
        volume_watcher: {
            let vol_proxy = event_loop.create_proxy();
            VolumeWatcher::start_with_wakeup(move |ev| {
                let _ = vol_proxy.send_event(UserEvent::VolumeChanged(ev));
            })
        },
        last_volume_poll: now,
        custom_luts,
        lut_resolver,
        ai_cache,
        raw_thumb_cache,
        live_thumb_worker,
        edited_thumb_pool,
        seeded_edited_thumbs: HashMap::new(),
        latest_requested_edited_hash: HashMap::new(),
        gpu_captured_edited_hash: HashMap::new(),
        triage_undo: VecDeque::new(),
        triage_redo: VecDeque::new(),
        args,
    };
    if let Err(e) = event_loop.run_app(&mut app) {
        logging::error("app", format!("event loop exited with error: {e}"));
    }
    logging::info("app", "shutdown complete");
}

/// Looks up the Immich API key for `account_id`, falling back to any sibling
/// configured account targeting the same normalized server URL (for example,
/// when a user saved a key under `"default"` alongside an upgraded Swift
/// account whose `id` is the server URL).
pub(crate) fn lookup_immich_api_key(
    secrets: &dyn SecretStore,
    library: &Library,
    account_id: &str,
    server_url: &str,
) -> Result<Option<String>, mirume_immich::ImmichError> {
    if let Some(key) = secrets.get_api_key(account_id)? {
        return Ok(Some(key));
    }
    let norm = server_url.trim().trim_end_matches('/');
    if norm.is_empty() {
        return Ok(None);
    }
    if let Ok(accounts) = library.immich_accounts() {
        for acc in accounts {
            if acc.id == account_id {
                continue;
            }
            if acc.server_url.trim().trim_end_matches('/').eq_ignore_ascii_case(norm)
                && let Some(key) = secrets.get_api_key(&acc.id)?
            {
                return Ok(Some(key));
            }
        }
    }
    Ok(None)
}

