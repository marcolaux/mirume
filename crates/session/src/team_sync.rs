//! Team sync coordinator (mirrors Swift `MirumeCoordinator/TeamSync.swift`).
//!
//! Coordinates [`Library`] + [`TeamFolder`] through [`WriteGate`]:
//! create/join/leave team, share roots (with relative anchor calculation),
//! publish dirty changes into outbox, flush immutable segments, read & apply
//! colleagues' segments, retry parked ops, maintain advisory claims & editing
//! presence, and update device heartbeats.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mirume_core::team::{
    TeamClaim, TeamDeviceId, TeamDeviceRecord, TeamManifest, TeamPath, TeamPresence, TeamPresenceItem, TeamRootId,
    TeamRootRecord,
};
use mirume_db::{Library, TeamMembership, TeamRootMappedBy, TeamRootState};
use mirume_fsio::write::WriteGate;

use crate::team_folder::{TeamFolder, TeamFolderError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TeamPhase {
    NotJoined,
    Offline,
    Idle,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct TeamStatus {
    pub phase: TeamPhase,
    pub membership: Option<TeamMembership>,
    pub roots: Vec<TeamRootState>,
    pub members: Vec<TeamDeviceRecord>,
    pub claims: Vec<TeamClaim>,
    pub presences: Vec<TeamPresence>,
    pub outbox: usize,
    pub parked: BTreeMap<TeamRootId, usize>,
    pub unreadable_lines: usize,
    pub last_applied: usize,
    pub last_sync_secs: Option<f64>,
}

impl Default for TeamStatus {
    fn default() -> Self {
        Self {
            phase: TeamPhase::NotJoined,
            membership: None,
            roots: Vec::new(),
            members: Vec::new(),
            claims: Vec::new(),
            presences: Vec::new(),
            outbox: 0,
            parked: BTreeMap::new(),
            unreadable_lines: 0,
            last_applied: 0,
            last_sync_secs: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaimOutcome {
    Started,
    HeldBy(TeamClaim),
}

pub struct TeamSync {
    library: Arc<Library>,
    gate: Arc<WriteGate>,
    platform: String,
    app_version: String,
    status: TeamStatus,
    parked_retry_watermark: i64,
    held_claims: HashMap<String, TeamClaim>,
    editing: Vec<TeamPresenceItem>,
    editing_unsent: bool,
}

impl TeamSync {
    pub fn new(library: Arc<Library>, gate: Arc<WriteGate>, platform: impl Into<String>, app_version: impl Into<String>) -> Self {
        Self {
            library,
            gate,
            platform: platform.into(),
            app_version: app_version.into(),
            status: TeamStatus::default(),
            parked_retry_watermark: -1,
            held_claims: HashMap::new(),
            editing: Vec::new(),
            editing_unsent: false,
        }
    }

    pub fn status(&self) -> &TeamStatus {
        &self.status
    }

    pub fn create_team(&mut self, parent: &Path, name: &str, author: &str) -> Result<TeamStatus, String> {
        let now_secs = mirume_db::now();
        let now_ms = (now_secs * 1000.0).floor() as i64;
        let (folder, manifest) =
            TeamFolder::create(parent, name, now_ms, Arc::clone(&self.gate)).map_err(|e| e.to_string())?;
        self.join_with(folder, manifest, author, now_secs)
    }

    pub fn join_team(&mut self, path: &Path, author: &str) -> Result<TeamStatus, String> {
        let now_secs = mirume_db::now();
        let (folder, manifest) = TeamFolder::open(path, Arc::clone(&self.gate)).map_err(|e| e.to_string())?;
        self.join_with(folder, manifest, author, now_secs)
    }

    fn join_with(&mut self, folder: TeamFolder, manifest: TeamManifest, author: &str, now_secs: f64) -> Result<TeamStatus, String> {
        let existing = self.library.team_membership().map_err(|e| e.to_string())?;
        let device = match existing.as_ref() {
            Some(ex) if ex.team_id == manifest.id => ex.device.clone(),
            _ => TeamDeviceId::mint(),
        };
        let joined_at = existing.as_ref().map_or(now_secs, |e| e.joined_at);
        let membership = TeamMembership {
            team_id: manifest.id,
            team_name: manifest.name,
            folder_path: folder.path().to_string_lossy().into_owned(),
            device,
            author: author.to_owned(),
            joined_at,
        };
        self.library.join_team(&membership).map_err(|e| e.to_string())?;
        Ok(self.sync())
    }

    pub fn leave_team(&mut self) -> Result<(), String> {
        if let Ok(Some(m)) = self.library.team_membership()
            && let Ok(folder) = TeamFolder::at(PathBuf::from(&m.folder_path), Arc::clone(&self.gate))
            && folder.is_reachable()
        {
            for claim in self.held_claims.values() {
                let _ = folder.release_claim(&claim.root, &claim.folder, &m.device);
            }
            let now_ms = (mirume_db::now() * 1000.0).floor() as i64;
            let _ = folder.write_presence(&TeamPresence {
                device: m.device.clone(),
                author: m.author.clone(),
                items: Vec::new(),
                heartbeat_at_ms: now_ms,
            });
        }
        self.held_claims.clear();
        self.editing.clear();
        self.editing_unsent = false;
        self.library.leave_team().map_err(|e| e.to_string())?;
        self.status = TeamStatus::default();
        Ok(())
    }

    pub fn add_root(&mut self, local_path: &Path, name: &str) -> Result<TeamRootId, String> {
        let Some(m) = self.library.team_membership().map_err(|e| e.to_string())? else {
            return Err(TeamFolderError::NotATeam.to_string());
        };
        let folder = TeamFolder::at(PathBuf::from(&m.folder_path), Arc::clone(&self.gate)).map_err(|e| e.to_string())?;
        let canonical_local = local_path.canonicalize().unwrap_or_else(|_| local_path.to_path_buf());
        let local_str = self.spell_in_library(&canonical_local);
        let real_local = canonical_local.to_string_lossy().into_owned();
        let real_team = folder.path().canonicalize().unwrap_or_else(|_| folder.path().to_path_buf());
        let anchor = TeamPath::anchor(&real_local, &real_team.to_string_lossy());
        let now_ms = (mirume_db::now() * 1000.0).floor() as i64;
        let record = TeamRootRecord::new(name, anchor.clone(), None, m.author, now_ms);
        folder.add_root(&record).map_err(|e| e.to_string())?;
        self.library
            .update_team_roots(&[(record.id.clone(), record.name.clone(), record.anchor.clone(), record.immich_server_path.clone())])
            .map_err(|e| e.to_string())?;
        let by = if anchor.is_some() { TeamRootMappedBy::Anchor } else { TeamRootMappedBy::User };
        self.library.map_team_root(&record.id, Some(&local_str), by).map_err(|e| e.to_string())?;
        let _ = self.sync();
        Ok(record.id)
    }

    pub fn map_root(&mut self, root: &TeamRootId, local_path: Option<&Path>) -> Result<(), String> {
        let spelled = local_path.map(|p| self.spell_in_library(p));
        self.library.map_team_root(root, spelled.as_deref(), TeamRootMappedBy::User).map_err(|e| e.to_string())?;
        self.parked_retry_watermark = -1;
        let _ = self.sync();
        Ok(())
    }

    pub fn start_review(&mut self, root: &TeamRootId, folder_rel: &str, take_over: bool) -> Result<ClaimOutcome, String> {
        let Some(m) = self.library.team_membership().map_err(|e| e.to_string())? else {
            return Err(TeamFolderError::NotATeam.to_string());
        };
        let folder = TeamFolder::at(PathBuf::from(&m.folder_path), Arc::clone(&self.gate)).map_err(|e| e.to_string())?;
        let now_ms = (mirume_db::now() * 1000.0).floor() as i64;
        if let Some(cur) = folder.claim(root, folder_rel).map_err(|e| e.to_string())?
            && cur.device != m.device
            && !cur.is_lapsed(now_ms)
            && !take_over
        {
            return Ok(ClaimOutcome::HeldBy(cur));
        }
        let claim = TeamClaim {
            root: root.clone(),
            folder: folder_rel.to_owned(),
            device: m.device.clone(),
            author: m.author.clone(),
            started_at_ms: now_ms,
            heartbeat_at_ms: now_ms,
        };
        folder.write_claim(&claim).map_err(|e| e.to_string())?;
        let key = TeamClaim::file_name(root, folder_rel);
        self.held_claims.insert(key.clone(), claim);
        if let Some(written) = folder.claim(root, folder_rel).map_err(|e| e.to_string())?
            && written.device != m.device
        {
            self.held_claims.remove(&key);
            return Ok(ClaimOutcome::HeldBy(written));
        }
        self.status.claims = live_claims(&folder, now_ms);
        Ok(ClaimOutcome::Started)
    }

    pub fn end_review(&mut self, root: &TeamRootId, folder_rel: &str) -> Result<(), String> {
        let Some(m) = self.library.team_membership().map_err(|e| e.to_string())? else {
            return Ok(());
        };
        let folder = TeamFolder::at(PathBuf::from(&m.folder_path), Arc::clone(&self.gate)).map_err(|e| e.to_string())?;
        self.held_claims.remove(&TeamClaim::file_name(root, folder_rel));
        folder.release_claim(root, folder_rel, &m.device).map_err(|e| e.to_string())?;
        let now_ms = (mirume_db::now() * 1000.0).floor() as i64;
        self.status.claims = live_claims(&folder, now_ms);
        Ok(())
    }

    pub fn set_editing(&mut self, items: Vec<TeamPresenceItem>) -> Vec<TeamPresence> {
        if items == self.editing {
            return self.status.presences.clone();
        }
        self.editing = items;
        self.editing_unsent = true;
        if let Ok(Some(m)) = self.library.team_membership()
            && let Ok(folder) = TeamFolder::at(PathBuf::from(&m.folder_path), Arc::clone(&self.gate))
            && folder.is_reachable()
        {
            let now_ms = (mirume_db::now() * 1000.0).floor() as i64;
            let p = TeamPresence {
                device: m.device.clone(),
                author: m.author.clone(),
                items: self.editing.clone(),
                heartbeat_at_ms: now_ms,
            };
            if folder.write_presence(&p).is_ok() {
                self.editing_unsent = false;
            }
            self.status.presences = live_colleague_presences(&folder, &m.device, now_ms);
        }
        self.status.presences.clone()
    }

    /// Runs one complete sync pass (never panics; errors populate `TeamPhase::Failed`).
    pub fn sync(&mut self) -> TeamStatus {
        match self.sync_inner() {
            Ok(()) => {}
            Err(e) => self.status.phase = TeamPhase::Failed(e),
        }
        self.status.clone()
    }

    /// Resets colleague journal cursors and parked retry watermark, then re-reads
    /// every colleague segment cleanly (`TeamForceReadAgain`).
    pub fn force_read_again(&mut self) -> TeamStatus {
        if let Err(e) = self.library.reset_team_cursors() {
            self.status.phase = TeamPhase::Failed(e.to_string());
            return self.status.clone();
        }
        self.parked_retry_watermark = -1;
        self.sync()
    }

    fn sync_inner(&mut self) -> Result<(), String> {
        let Some(m) = self.library.team_membership().map_err(|e| e.to_string())? else {
            self.status = TeamStatus::default();
            return Ok(());
        };
        self.status.membership = Some(m.clone());
        let _ = self.library.publish_team_changes().map_err(|e| e.to_string())?;

        let folder = TeamFolder::at(PathBuf::from(&m.folder_path), Arc::clone(&self.gate)).map_err(|e| e.to_string())?;
        if !folder.is_reachable() {
            self.status.phase = TeamPhase::Offline;
            self.status.roots = self.library.team_roots().unwrap_or_default();
            self.status.outbox = self.library.team_outbox_count().unwrap_or(0);
            return Ok(());
        }

        let placed = self.place_roots(&folder)?;
        self.seed_newly_placed_roots()?;
        self.flush_outbox(&folder, &m.device)?;
        let mut applied = self.read_colleagues(&folder, &m.device)?;

        let watermark = self.library.file_key_watermark().map_err(|e| e.to_string())?;
        if placed || watermark != self.parked_retry_watermark {
            self.parked_retry_watermark = watermark;
            if !self.library.team_parked_counts().map_err(|e| e.to_string())?.is_empty() {
                applied += self.library.retry_parked_team_operations(false).map_err(|e| e.to_string())?.applied;
            }
        } else if applied > 0 && !self.library.team_parked_counts().map_err(|e| e.to_string())?.is_empty() {
            applied += self.library.retry_parked_team_operations(true).map_err(|e| e.to_string())?.applied;
        }

        let now_secs = mirume_db::now();
        let now_ms = (now_secs * 1000.0).floor() as i64;
        self.heartbeat(&folder, &m, now_ms)?;

        self.status.last_applied = applied;
        self.status.phase = TeamPhase::Idle;
        self.status.last_sync_secs = Some(now_secs);
        self.status.roots = self.library.team_roots().unwrap_or_default();
        self.status.outbox = self.library.team_outbox_count().unwrap_or(0);
        self.status.parked = self.library.team_parked_counts().unwrap_or_default();
        self.status.members = folder.devices().unwrap_or_default();
        self.status.claims = live_claims(&folder, now_ms);
        self.status.presences = live_colleague_presences(&folder, &m.device, now_ms);
        Ok(())
    }

    fn place_roots(&self, folder: &TeamFolder) -> Result<bool, String> {
        let records = folder.roots().map_err(|e| e.to_string())?;
        let tuples: Vec<_> = records
            .iter()
            .map(|r| (r.id.clone(), r.name.clone(), r.anchor.clone(), r.immich_server_path.clone()))
            .collect();
        self.library.update_team_roots(&tuples).map_err(|e| e.to_string())?;

        let mut placed = false;
        let mut bases = Vec::new();
        if let Ok(real) = folder.path().canonicalize() {
            bases.push(real.to_string_lossy().into_owned());
        }
        let lit = folder.path().to_string_lossy().into_owned();
        if !bases.contains(&lit) {
            bases.push(lit);
        }

        for root in self.library.team_roots().map_err(|e| e.to_string())? {
            if let Some(ref current) = root.local_path {
                let spelled = self.spell_in_library(Path::new(current));
                if spelled != *current {
                    self.library
                        .map_team_root(&root.id, Some(&spelled), root.mapped_by.unwrap_or(TeamRootMappedBy::User))
                        .map_err(|e| e.to_string())?;
                    placed = true;
                }
            } else if let Some(ref anchor) = root.anchor {
                for base in &bases {
                    if let Some(resolved) = TeamPath::resolve_anchor(anchor, base)
                        && Path::new(&resolved).is_dir()
                    {
                        let spelled = self.spell_in_library(Path::new(&resolved));
                        self.library
                            .map_team_root(&root.id, Some(&spelled), TeamRootMappedBy::Anchor)
                            .map_err(|e| e.to_string())?;
                        placed = true;
                        break;
                    }
                }
            }
        }
        Ok(placed)
    }

    fn spell_in_library(&self, path: &Path) -> String {
        let Ok(real) = path.canonicalize() else {
            return path.to_string_lossy().into_owned();
        };
        let lib_roots = self.library.roots().unwrap_or_default();
        for r in &lib_roots {
            if let Ok(r_real) = Path::new(&r.path).canonicalize()
                && let Ok(rel) = real.strip_prefix(&r_real)
            {
                if rel.as_os_str().is_empty() {
                    return r.path.clone();
                }
                return Path::new(&r.path).join(rel).to_string_lossy().into_owned();
            }
        }
        real.to_string_lossy().into_owned()
    }

    fn seed_newly_placed_roots(&self) -> Result<(), String> {
        for root in self.library.team_roots().map_err(|e| e.to_string())? {
            if root.local_path.is_some() && root.seeded_at.is_none() {
                self.library.seed_team_root(&root.id).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    fn flush_outbox(&self, folder: &TeamFolder, device: &TeamDeviceId) -> Result<(), String> {
        loop {
            let pending = self.library.pending_team_operations(10_000).map_err(|e| e.to_string())?;
            let Some((last_seq, _)) = pending.last() else { return Ok(()) };
            let ops: Vec<_> = pending.iter().map(|(_, op)| op.clone()).collect();
            folder.append_segments(&ops, device).map_err(|e| e.to_string())?;
            self.library.remove_sent_team_operations(*last_seq).map_err(|e| e.to_string())?;
            if pending.len() < 10_000 {
                return Ok(());
            }
        }
    }

    fn read_colleagues(&mut self, folder: &TeamFolder, me: &TeamDeviceId) -> Result<usize, String> {
        let cursors = self.library.team_cursors().map_err(|e| e.to_string())?;
        let mut applied = 0usize;
        let mut unreadable = 0usize;
        for device in folder.journal_devices().map_err(|e| e.to_string())? {
            if &device == me {
                continue;
            }
            let after = cursors.get(&device).copied().unwrap_or(0);
            for number in folder.segment_numbers(&device, after).map_err(|e| e.to_string())? {
                let contents = folder.read_segment(&device, number).map_err(|e| e.to_string())?;
                unreadable += contents.skipped_lines;
                applied += self.library.apply_team_operations(&contents.operations).map_err(|e| e.to_string())?.applied;
                self.library.set_team_cursor(&device, number).map_err(|e| e.to_string())?;
            }
        }
        self.status.unreadable_lines += unreadable;
        Ok(applied)
    }

    fn heartbeat(&mut self, folder: &TeamFolder, m: &TeamMembership, now_ms: i64) -> Result<(), String> {
        folder
            .write_device(&TeamDeviceRecord {
                id: m.device.clone(),
                author: m.author.clone(),
                platform: self.platform.clone(),
                app: self.app_version.clone(),
                last_seen_ms: now_ms,
            })
            .map_err(|e| e.to_string())?;

        if !self.editing.is_empty() || self.editing_unsent {
            folder
                .write_presence(&TeamPresence {
                    device: m.device.clone(),
                    author: m.author.clone(),
                    items: self.editing.clone(),
                    heartbeat_at_ms: now_ms,
                })
                .map_err(|e| e.to_string())?;
            self.editing_unsent = false;
        }

        let keys: Vec<String> = self.held_claims.keys().cloned().collect();
        for key in keys {
            let Some(mut claim) = self.held_claims.get(&key).cloned() else { continue };
            if let Ok(Some(cur)) = folder.claim(&claim.root, &claim.folder)
                && cur.device != m.device
            {
                self.held_claims.remove(&key);
                continue;
            }
            claim.heartbeat_at_ms = now_ms;
            claim.author = m.author.clone();
            folder.write_claim(&claim).map_err(|e| e.to_string())?;
            self.held_claims.insert(key, claim);
        }
        Ok(())
    }
}

fn live_claims(folder: &TeamFolder, now_ms: i64) -> Vec<TeamClaim> {
    folder.claims().unwrap_or_default().into_iter().filter(|c| !c.is_lapsed(now_ms)).collect()
}

fn live_colleague_presences(folder: &TeamFolder, me: &TeamDeviceId, now_ms: i64) -> Vec<TeamPresence> {
    folder
        .presences()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| &p.device != me && !p.items.is_empty() && !p.is_lapsed(now_ms))
        .collect()
}
