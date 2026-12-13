//! On-disk `.mirume-team` shared folder I/O (mirrors Swift `MirumeTeam/TeamFolder.swift`).
//!
//! Every write strictly passes through [`WriteGate`]'s `.mirume-team` allow-list
//! (`create_team_dir`, `write_team_file`, `remove_team_claim`). No file is ever
//! written by two devices, and immutable journal segments are written with
//! `create_only = true`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mirume_core::team::{
    SEGMENT_CAPACITY, TEAM_FOLDER_NAME, TEAM_FORMAT_VERSION, TeamClaim, TeamDeviceId, TeamDeviceRecord, TeamManifest,
    TeamOperation, TeamPresence, TeamRootId, TeamRootRecord, parse_segment_number, segment_name,
};
use mirume_fsio::SourceFs;
use mirume_fsio::write::{WriteError, WriteGate};

#[derive(Debug)]
pub enum TeamFolderError {
    NotATeam,
    NewerFormat(i64),
    AlreadyExists,
    Unreadable(String),
    Write(WriteError),
    Io(std::io::Error),
    Wire(String),
}

impl fmt::Display for TeamFolderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotATeam => write!(f, "folder does not contain a .mirume-team team"),
            Self::NewerFormat(v) => write!(f, "team folder uses newer format version {v}"),
            Self::AlreadyExists => write!(f, "a .mirume-team already exists in this folder"),
            Self::Unreadable(p) => write!(f, "unreadable team manifest at {p}"),
            Self::Write(e) => write!(f, "{e}"),
            Self::Io(e) => write!(f, "{e}"),
            Self::Wire(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for TeamFolderError {}

impl From<WriteError> for TeamFolderError {
    fn from(e: WriteError) -> Self {
        Self::Write(e)
    }
}

impl From<std::io::Error> for TeamFolderError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

pub struct SegmentContents {
    pub operations: Vec<TeamOperation>,
    /// Lines skipped because of a newer wire version (`v > 1`) or unknown format.
    pub skipped_lines: usize,
}

#[derive(Clone)]
pub struct TeamFolder {
    path: PathBuf,
    gate: Arc<WriteGate>,
}

impl TeamFolder {
    /// Wraps an already-registered `.mirume-team` folder path.
    pub fn at(path: PathBuf, gate: Arc<WriteGate>) -> Result<Self, TeamFolderError> {
        let resolved = gate.allow_team_folder(&path)?;
        Ok(Self { path: resolved, gate })
    }

    /// Creates a new `.mirume-team` folder under `parent`. Refuses if `team.json`
    /// already exists there.
    pub fn create(
        parent: &Path,
        name: &str,
        now_ms: i64,
        gate: Arc<WriteGate>,
    ) -> Result<(Self, TeamManifest), TeamFolderError> {
        let dir = parent.join(TEAM_FOLDER_NAME);
        if dir.join("team.json").exists() {
            return Err(TeamFolderError::AlreadyExists);
        }
        let resolved = gate.allow_team_folder(&dir)?;
        gate.create_team_dir(&resolved)?;
        for sub in ["roots", "devices", "journal", "claims", "luts"] {
            gate.create_team_dir(&resolved.join(sub))?;
        }
        let manifest = TeamManifest::new(name, now_ms);
        let bytes = manifest.to_pretty_json().map_err(|e| TeamFolderError::Wire(e.to_string()))?;
        gate.write_team_file(&resolved.join("team.json"), &bytes, true)?;
        Ok((Self { path: resolved, gate }, manifest))
    }

    /// Opens an existing team at `path` (either the `.mirume-team` folder itself
    /// or its parent directory).
    pub fn open(path: &Path, gate: Arc<WriteGate>) -> Result<(Self, TeamManifest), TeamFolderError> {
        let candidates: Vec<PathBuf> = if path.file_name().and_then(|n| n.to_str()) == Some(TEAM_FOLDER_NAME) {
            vec![path.to_path_buf()]
        } else {
            vec![path.join(TEAM_FOLDER_NAME), path.to_path_buf()]
        };
        for cand in candidates {
            let manifest_path = cand.join("team.json");
            let Ok(bytes) = std::fs::read(&manifest_path) else { continue };
            let manifest = TeamManifest::from_json(&bytes)
                .map_err(|_| TeamFolderError::Unreadable(manifest_path.display().to_string()))?;
            if manifest.version > TEAM_FORMAT_VERSION {
                return Err(TeamFolderError::NewerFormat(manifest.version));
            }
            let resolved = gate.allow_team_folder(&cand)?;
            return Ok((Self { path: resolved, gate }, manifest));
        }
        Err(TeamFolderError::NotATeam)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_reachable(&self) -> bool {
        self.path.join("team.json").is_file()
    }

    pub fn manifest(&self) -> Result<TeamManifest, TeamFolderError> {
        let bytes = std::fs::read(self.path.join("team.json"))?;
        TeamManifest::from_json(&bytes).map_err(|e| TeamFolderError::Wire(e.to_string()))
    }

    // ---- Roots ----

    pub fn roots(&self) -> Result<Vec<TeamRootRecord>, TeamFolderError> {
        let mut list = read_all_json(&self.path.join("roots"), TeamRootRecord::from_json)?;
        list.retain(|r| r.version <= TEAM_FORMAT_VERSION);
        list.sort_by_key(|a| a.name.to_lowercase());
        Ok(list)
    }

    pub fn add_root(&self, root: &TeamRootRecord) -> Result<(), TeamFolderError> {
        let dir = self.path.join("roots");
        self.gate.create_team_dir(&dir)?;
        let bytes = root.to_pretty_json().map_err(|e| TeamFolderError::Wire(e.to_string()))?;
        self.gate.write_team_file(&dir.join(format!("{}.json", root.id.as_str())), &bytes, true)?;
        Ok(())
    }

    // ---- Devices ----

    pub fn write_device(&self, device: &TeamDeviceRecord) -> Result<(), TeamFolderError> {
        let dir = self.path.join("devices");
        self.gate.create_team_dir(&dir)?;
        let bytes = device.to_pretty_json().map_err(|e| TeamFolderError::Wire(e.to_string()))?;
        self.gate.write_team_file(&dir.join(format!("{}.json", device.id.as_str())), &bytes, false)?;
        Ok(())
    }

    pub fn devices(&self) -> Result<Vec<TeamDeviceRecord>, TeamFolderError> {
        let mut list = read_all_json(&self.path.join("devices"), TeamDeviceRecord::from_json)?;
        list.sort_by_key(|a| a.author.to_lowercase());
        Ok(list)
    }

    // ---- Journal ----

    pub fn journal_dir(&self, device: &TeamDeviceId) -> PathBuf {
        self.path.join("journal").join(device.as_str())
    }

    pub fn journal_devices(&self) -> Result<Vec<TeamDeviceId>, TeamFolderError> {
        let dir = self.path.join("journal");
        if !dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut devices = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
            if !name.starts_with('.') {
                devices.push(TeamDeviceId::new(name));
            }
        }
        devices.sort();
        Ok(devices)
    }

    pub fn segment_numbers(&self, device: &TeamDeviceId, after: u64) -> Result<Vec<u64>, TeamFolderError> {
        let dir = self.journal_dir(device);
        if !dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut nums = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
            if let Some(n) = parse_segment_number(&name)
                && n > after
            {
                nums.push(n);
            }
        }
        nums.sort_unstable();
        Ok(nums)
    }

    /// Appends immutable `.jsonl` segments (up to `SEGMENT_CAPACITY = 2000` ops
    /// each) for `device`. Never overwrites an existing segment number.
    pub fn append_segments(&self, ops: &[TeamOperation], device: &TeamDeviceId) -> Result<Vec<u64>, TeamFolderError> {
        if ops.is_empty() {
            return Ok(Vec::new());
        }
        let dir = self.journal_dir(device);
        self.gate.create_team_dir(&dir)?;
        let mut next = self.segment_numbers(device, 0)?.last().copied().unwrap_or(0) + 1;
        let mut written = Vec::new();
        let mut start = 0usize;
        while start < ops.len() {
            let end = (start + SEGMENT_CAPACITY).min(ops.len());
            let mut data = Vec::new();
            for op in &ops[start..end] {
                let line = op.encoded_line().map_err(|e| TeamFolderError::Wire(e.to_string()))?;
                data.extend_from_slice(&line);
                data.push(b'\n');
            }
            loop {
                let target = dir.join(segment_name(next));
                if target.exists() {
                    next += 1;
                    continue;
                }
                self.gate.write_team_file(&target, &data, true)?;
                written.push(next);
                next += 1;
                break;
            }
            start = end;
        }
        Ok(written)
    }

    pub fn read_segment(&self, device: &TeamDeviceId, number: u64) -> Result<SegmentContents, TeamFolderError> {
        let path = self.journal_dir(device).join(segment_name(number));
        let data = std::fs::read(&path)?;
        let mut operations = Vec::new();
        let mut skipped_lines = 0usize;
        for line in data.split(|&b| b == b'\n') {
            if line.is_empty() {
                continue;
            }
            match TeamOperation::decode_line(line) {
                Ok(op) => operations.push(op),
                Err(_) => skipped_lines += 1,
            }
        }
        Ok(SegmentContents { operations, skipped_lines })
    }

    // ---- Claims ----

    pub fn claims(&self) -> Result<Vec<TeamClaim>, TeamFolderError> {
        read_all_json(&self.path.join("claims"), TeamClaim::from_json)
    }

    pub fn claim(&self, root: &TeamRootId, folder: &str) -> Result<Option<TeamClaim>, TeamFolderError> {
        let file = self.path.join("claims").join(TeamClaim::file_name(root, folder));
        let Ok(bytes) = std::fs::read(&file) else { return Ok(None) };
        Ok(TeamClaim::from_json(&bytes).ok())
    }

    pub fn write_claim(&self, claim: &TeamClaim) -> Result<(), TeamFolderError> {
        let dir = self.path.join("claims");
        self.gate.create_team_dir(&dir)?;
        let bytes = claim.to_pretty_json().map_err(|e| TeamFolderError::Wire(e.to_string()))?;
        let target = dir.join(TeamClaim::file_name(&claim.root, &claim.folder));
        self.gate.write_team_file(&target, &bytes, false)?;
        Ok(())
    }

    pub fn release_claim(&self, root: &TeamRootId, folder: &str, device: &TeamDeviceId) -> Result<(), TeamFolderError> {
        let Some(current) = self.claim(root, folder)? else { return Ok(()) };
        if &current.device != device {
            return Ok(());
        }
        let target = self.path.join("claims").join(TeamClaim::file_name(root, folder));
        self.gate.remove_team_claim(&target)?;
        Ok(())
    }

    // ---- Presence ----

    pub fn write_presence(&self, presence: &TeamPresence) -> Result<(), TeamFolderError> {
        let dir = self.path.join("editing");
        self.gate.create_team_dir(&dir)?;
        let bytes = presence.to_pretty_json().map_err(|e| TeamFolderError::Wire(e.to_string()))?;
        self.gate.write_team_file(&dir.join(format!("{}.json", presence.device.as_str())), &bytes, false)?;
        Ok(())
    }

    pub fn presences(&self) -> Result<Vec<TeamPresence>, TeamFolderError> {
        read_all_json(&self.path.join("editing"), TeamPresence::from_json)
    }

    // ---- LUTs ----

    pub fn lut_path(&self, digest: &str) -> PathBuf {
        self.path.join("luts").join(format!("{digest}.cube"))
    }

    pub fn has_lut(&self, digest: &str) -> bool {
        self.lut_path(digest).is_file()
    }

    pub fn put_lut(&self, fs: &dyn SourceFs, source: &Path, digest: &str) -> Result<(), TeamFolderError> {
        if self.has_lut(digest) {
            return Ok(());
        }
        let mut f = fs.open(source)?;
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut f, &mut bytes)?;
        let dir = self.path.join("luts");
        self.gate.create_team_dir(&dir)?;
        self.gate.write_team_file(&self.lut_path(digest), &bytes, true)?;
        Ok(())
    }
}

fn read_all_json<T, E>(dir: &Path, parse: fn(&[u8]) -> Result<T, E>) -> Result<Vec<T>, TeamFolderError> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
        if name.ends_with(".json") && !name.starts_with('.') {
            names.push(name);
        }
    }
    names.sort();
    let mut out = Vec::new();
    for name in names {
        if let Ok(bytes) = std::fs::read(dir.join(&name))
            && let Ok(val) = parse(&bytes)
        {
            out.push(val);
        }
    }
    Ok(out)
}
