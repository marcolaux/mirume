use std::collections::{HashMap, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

use mirume_db::Library;
use mirume_fsio::SourceFs;
use mirume_media::log_detect::LogDetectionOutcome;
use mirume_session::{Scheduler, detect_foreign_xmp_with, detect_log_profile_with, priority};
use mirume_ui::chrome::ForeignXmpBannerUi;
use winit::event_loop::EventLoopProxy;
use winit::window::WindowId;

use crate::events::UserEvent;

pub(crate) struct SelectionProbeRequest {
    pub(crate) window: WindowId,
    pub(crate) item_key: i64,
    pub(crate) master_key: i64,
    pub(crate) path: PathBuf,
    pub(crate) read_foreign_xmp: bool,
    pub(crate) need_log: bool,
}

/// Coalescing 1-slot background worker for foreign-XMP and video-LOG probing
/// on selection changes (replaces unbounded per-selection OS thread spawns).
pub(crate) struct SelectionProbeWorker {
    pub(crate) slot: Arc<(Mutex<Option<SelectionProbeRequest>>, Condvar)>,
}

impl SelectionProbeWorker {
    pub(crate) fn spawn(fs: Arc<dyn SourceFs>, library: Arc<Library>, proxy: EventLoopProxy<UserEvent>) -> Self {
        let slot: Arc<(Mutex<Option<SelectionProbeRequest>>, Condvar)> =
            Arc::new((Mutex::new(None), Condvar::new()));
        let slot_bg = Arc::clone(&slot);
        let _ = std::thread::Builder::new().name("mirume-sel-probe".into()).spawn(move || {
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
                let foreign_xmp = if req.read_foreign_xmp {
                    detect_foreign_xmp_with(&*fs, &library, Some(req.master_key), &req.path)
                        .ok()
                        .flatten()
                        .map(|info| ForeignXmpBannerUi {
                            item_key: req.item_key,
                            source_app: info.source_app,
                        })
                } else {
                    None
                };
                let log_profile = if req.need_log {
                    match detect_log_profile_with(&*fs, &req.path, None) {
                        LogDetectionOutcome::Log(det) if det.confidence.applies_automatically() => {
                            Some(det.profile)
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                if foreign_xmp.is_some() || log_profile.is_some() {
                    let _ = proxy.send_event(UserEvent::SelectionProbeReady {
                        window: req.window,
                        item_key: req.item_key,
                        foreign_xmp,
                        log_profile,
                    });
                }
            }
        });
        Self { slot }
    }

    pub(crate) fn submit(&self, req: SelectionProbeRequest) {
        let (lock, cvar) = &*self.slot;
        if let Ok(mut guard) = lock.lock() {
            *guard = Some(req);
            cvar.notify_one();
        }
    }
}

pub(crate) struct VideoOpenRequest {
    pub(crate) window: WindowId,
    pub(crate) generation: u64,
    pub(crate) item_key: i64,
    pub(crate) path: PathBuf,
}

#[derive(Default)]
pub(crate) struct VideoOpenState {
    pub(crate) pending: HashMap<WindowId, VideoOpenRequest>,
    pub(crate) order: VecDeque<WindowId>,
    pub(crate) latest_gen: HashMap<WindowId, u64>,
}

/// Coalescing per-window background worker with per-window generation cancellation
/// that probes reachability and pre-warms MP4/MOV container headers (`ftyp`/`moov`
/// at head and tail) via `Scheduler` (`priority::VIEWER`) off the main UI thread so
/// clicking a sleeping NAS video or scrubbing across clips never freezes UI frames,
/// and multiple windows never cancel each other's pending video opens.
#[derive(Clone)]
pub(crate) struct VideoOpenWorker {
    pub(crate) state: Arc<(Mutex<VideoOpenState>, Condvar)>,
}

impl VideoOpenWorker {
    pub(crate) fn spawn(fs: Arc<dyn SourceFs>, scheduler: Arc<Scheduler>, proxy: EventLoopProxy<UserEvent>) -> Self {
        let state: Arc<(Mutex<VideoOpenState>, Condvar)> =
            Arc::new((Mutex::new(VideoOpenState::default()), Condvar::new()));
        let state_bg = Arc::clone(&state);
        let _ = std::thread::Builder::new().name("mirume-video-open".into()).spawn(move || {
            let (lock, cvar) = &*state_bg;
            loop {
                let req = {
                    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        while guard.pending.is_empty() {
                            guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                        let next_win = guard
                            .order
                            .pop_front()
                            .or_else(|| guard.pending.keys().next().copied());
                        let Some(win_id) = next_win else { continue };
                        let Some(req) = guard.pending.remove(&win_id) else { continue };
                        if guard.latest_gen.get(&req.window).copied() == Some(req.generation) {
                            break req;
                        }
                    }
                };
                let fs_io = Arc::clone(&fs);
                let path_io = req.path.clone();
                let prewarm = move || -> bool {
                    let Ok(mut f) = fs_io.open(&path_io) else {
                        return false;
                    };
                    let mut buf = [0u8; 64 * 1024];
                    let _ = f.read(&mut buf);
                    if let Ok(len) = f.seek(SeekFrom::End(0))
                        && len > buf.len() as u64
                    {
                        let tail_start = len.saturating_sub(buf.len() as u64);
                        if f.seek(SeekFrom::Start(tail_start)).is_ok() {
                            let _ = f.read(&mut buf);
                        }
                    }
                    true
                };
                let reachable = if let Some(vol) = req
                    .path
                    .parent()
                    .and_then(|p| mirume_fsio::probe(p).ok())
                    .or_else(|| mirume_fsio::probe(&req.path).ok())
                {
                    let queue = scheduler.queue(&vol);
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    queue.submit(priority::VIEWER, None, move || {
                        let _ = tx.send(prewarm());
                    });
                    rx.recv().unwrap_or(false)
                } else {
                    prewarm()
                };
                let still_current = {
                    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    guard.latest_gen.get(&req.window).copied() == Some(req.generation)
                };
                if !still_current {
                    continue;
                }
                let _ = proxy.send_event(UserEvent::VideoOpenReady {
                    window: req.window,
                    generation: req.generation,
                    item_key: req.item_key,
                    path: req.path,
                    reachable,
                });
            }
        });
        Self { state }
    }

    pub(crate) fn cancel_window(&self, window: WindowId, next_gen: u64) {
        let (lock, _) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.latest_gen.insert(window, next_gen);
        guard.pending.remove(&window);
    }

    pub(crate) fn remove_window(&self, window: WindowId) {
        let (lock, _) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.latest_gen.remove(&window);
        guard.pending.remove(&window);
    }

    pub(crate) fn submit(&self, req: VideoOpenRequest) {
        let (lock, cvar) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.latest_gen.insert(req.window, req.generation);
        if !guard.pending.contains_key(&req.window) {
            guard.order.push_back(req.window);
        }
        guard.pending.insert(req.window, req);
        cvar.notify_one();
    }
}

