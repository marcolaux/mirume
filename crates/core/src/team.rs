//! Platform-neutral wire vocabulary for `.mirume-team` shared team journals
//! (`docs/TEAM-SYNC.md`).
//!
//! Matches the Swift `MirumeCore/Team` and `MirumeTeam/TeamFolder` wire format
//! byte-for-byte so macOS (Swift or Rust), Windows, and Linux clients share
//! the same `.mirume-team` folder seamlessly:
//! - UTF-8 JSON with recursively sorted keys and unescaped `/`
//! - `/` path separators, Unicode NFC, SFM private-use character unmapping
//! - Fixed-width hybrid logical clock stamps (`0001765540000123-0000-d-…`)
//! - `v2:<hex>` partial content hashes (`SHA-256(u64_le(size) || first 1 MiB || last 256 KiB)`)
//! - Explicit `"v": 1` on every file and journal line (rejects higher versions)

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

/// The `.mirume-team` folder name on a shared drive.
pub const TEAM_FOLDER_NAME: &str = ".mirume-team";
/// Current wire format version (`"v": 1`).
pub const TEAM_FORMAT_VERSION: i64 = 1;
/// Maximum operations written into one immutable journal segment.
pub const SEGMENT_CAPACITY: usize = 2000;
/// Advisory folder review claim lapse duration (5 minutes).
pub const CLAIM_LAPSE_SECS: f64 = 5.0 * 60.0;
/// Advisory editing presence lapse duration (90 seconds).
pub const PRESENCE_LAPSE_SECS: f64 = 90.0;

// ---- IDs ---------------------------------------------------------------------

/// One device of a team (`d-<lowercase-uuid>`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TeamDeviceId(pub String);

impl TeamDeviceId {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    pub fn mint() -> Self {
        Self(format!("d-{}", uuid::Uuid::new_v4().hyphenated()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TeamDeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One shared folder of a team (`r-<lowercase-uuid>`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TeamRootId(pub String);

impl TeamRootId {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    pub fn mint() -> Self {
        Self(format!("r-{}", uuid::Uuid::new_v4().hyphenated()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TeamRootId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

// ---- Partial content hash (v2) -----------------------------------------------

/// Versioned partial content fingerprint matching Swift's `ContentKey`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ContentKey {
    pub algorithm: i32,
    pub digest: Vec<u8>,
}

impl ContentKey {
    pub const ALGO_SAMPLED_64K_V1: i32 = 1;
    pub const ALGO_SAMPLED_HEAD_TAIL_V2: i32 = 2;

    pub const HEAD_WINDOW_SIZE: u64 = 1024 * 1024;
    pub const TAIL_WINDOW_SIZE: u64 = 256 * 1024;
    pub const WHOLE_FILE_THRESHOLD: u64 = Self::HEAD_WINDOW_SIZE + Self::TAIL_WINDOW_SIZE;

    pub fn v2(digest: Vec<u8>) -> Self {
        Self { algorithm: Self::ALGO_SAMPLED_HEAD_TAIL_V2, digest }
    }

    /// Byte ranges `[start, end)` v2 reads in ascending order.
    pub fn v2_ranges(size: u64) -> Vec<std::ops::Range<u64>> {
        if size == 0 {
            return Vec::new();
        }
        if size <= Self::WHOLE_FILE_THRESHOLD {
            return std::iter::once(0..size).collect();
        }
        vec![0..Self::HEAD_WINDOW_SIZE, (size - Self::TAIL_WINDOW_SIZE)..size]
    }

    /// Wire representation (`"v2:<lowercase-hex>"`), or `None` for non-v2 keys.
    pub fn hash_text(&self) -> Option<String> {
        if self.algorithm != Self::ALGO_SAMPLED_HEAD_TAIL_V2 || self.digest.is_empty() {
            return None;
        }
        Some(format!("v2:{}", hex_lower(&self.digest)))
    }

    /// Parses `"v2:<hex>"` back into a `ContentKey`.
    pub fn from_hash_text(text: &str) -> Option<Self> {
        let hex = text.strip_prefix("v2:")?;
        let bytes = parse_hex(hex)?;
        if bytes.is_empty() {
            return None;
        }
        Some(Self::v2(bytes))
    }
}

// ---- Path canonicalisation ---------------------------------------------------

/// Platform-neutral path rules for `.mirume-team` (mirrors `MirumeCore/TeamPath.swift`).
pub struct TeamPath;

impl TeamPath {
    /// Maps macOS/Samba Services-for-Macintosh private-use characters back to
    /// the plain ASCII characters Windows forbids.
    pub fn unmap_sfm(c: char) -> char {
        let v = c as u32;
        match v {
            0xF001..=0xF01F => char::from_u32(v - 0xF000).unwrap_or(c),
            0xF020 => '"',
            0xF021 => '*',
            0xF022 => ':',
            0xF023 => '<',
            0xF024 => '>',
            0xF025 => '?',
            0xF026 => '\\',
            0xF027 => '|',
            0xF028 => ' ',
            0xF029 => '.',
            _ => c,
        }
    }

    /// Canonical form of one path component, or `None` for empty / `.` / `..`.
    pub fn canonical_component(component: &str) -> Option<String> {
        let unmapped: String = component.chars().map(Self::unmap_sfm).collect();
        let composed: String = unmapped.nfc().collect();
        if composed.is_empty() || composed == "." || composed == ".." {
            return None;
        }
        Some(composed)
    }

    /// Canonical path for already-split components (`/` joined, NFC, SFM-unmapped).
    pub fn canonical_components<S: AsRef<str>>(components: &[S]) -> Option<String> {
        let mut parts = Vec::with_capacity(components.len());
        for raw in components {
            let s = raw.as_ref();
            if s.is_empty() {
                continue;
            }
            parts.push(Self::canonical_component(s)?);
        }
        if parts.is_empty() { None } else { Some(parts.join("/")) }
    }

    /// Canonical form of a POSIX relative path (splits at `/`, ignores empty segments).
    pub fn canonical_posix_relative(path: &str) -> Option<String> {
        let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        Self::canonical_components(&parts)
    }

    /// Canonical relative path of `absolute` inside `base` (both POSIX absolute).
    /// Returns `None` if equal or outside `base`.
    pub fn relative_under(absolute: &str, base: &str) -> Option<String> {
        let file_parts: Vec<&str> = absolute.split('/').filter(|s| !s.is_empty()).collect();
        let base_parts: Vec<&str> = base.split('/').filter(|s| !s.is_empty()).collect();
        if file_parts.len() <= base_parts.len() {
            return None;
        }
        for (lhs, rhs) in file_parts.iter().zip(base_parts.iter()) {
            if Self::canonical_component(lhs) != Self::canonical_component(rhs) {
                return None;
            }
        }
        Self::canonical_components(&file_parts[base_parts.len()..])
    }

    /// Case-insensitive comparison key of a canonical path (fallback match only).
    pub fn fold_key(canonical_path: &str) -> String {
        canonical_path.to_lowercase()
    }

    /// Relative path of `target` as seen from `from` (e.g. `"../Kunden"`).
    /// Returns `None` if they share nothing beyond `/` (or `/Volumes` on macOS).
    pub fn anchor(target: &str, from: &str) -> Option<String> {
        let target_parts: Vec<&str> = target.split('/').filter(|s| !s.is_empty()).collect();
        let from_parts: Vec<&str> = from.split('/').filter(|s| !s.is_empty()).collect();
        let mut common = 0usize;
        while common < target_parts.len()
            && common < from_parts.len()
            && Self::canonical_component(target_parts[common]) == Self::canonical_component(from_parts[common])
        {
            common += 1;
        }
        let min_shared = if from_parts.first().copied() == Some("Volumes") { 2 } else { 1 };
        if common < min_shared {
            return None;
        }
        let mut all = Vec::with_capacity((from_parts.len() - common) + (target_parts.len() - common));
        for _ in 0..(from_parts.len() - common) {
            all.push("..".to_owned());
        }
        for part in &target_parts[common..] {
            all.push(Self::canonical_component(part)?);
        }
        if all.is_empty() { Some(".".to_owned()) } else { Some(all.join("/")) }
    }

    /// Resolves a relative anchor against `from` on this machine.
    pub fn resolve_anchor(anchor: &str, from: &str) -> Option<String> {
        if anchor.starts_with('/') {
            return None;
        }
        let mut parts: Vec<String> = from.split('/').filter(|s| !s.is_empty()).map(str::to_owned).collect();
        for part in anchor.split('/').filter(|s| !s.is_empty()) {
            match part {
                "." => {}
                ".." => {
                    parts.pop()?;
                }
                p => parts.push(p.to_owned()),
            }
        }
        Some(format!("/{}", parts.join("/")))
    }
}

// ---- Hybrid logical clock ----------------------------------------------------

/// Hybrid logical clock timestamp (`0001765540000123-0000-d-…`).
///
/// Lexicographic text order matches structural `(wall_ms, counter, device)` order.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TeamStamp {
    pub wall_ms: i64,
    pub counter: u16,
    pub device: TeamDeviceId,
}

impl TeamStamp {
    pub const MAX_COUNTER: u16 = 0xFFFF;

    pub fn new(wall_ms: i64, counter: u16, device: TeamDeviceId) -> Self {
        Self { wall_ms: wall_ms.max(0), counter, device }
    }

    pub fn from_secs(secs: f64, device: TeamDeviceId) -> Self {
        let ms = (secs * 1000.0).floor() as i64;
        Self::new(ms, 0, device)
    }

    pub fn parse(text: &str) -> Option<Self> {
        let (wall_str, rest) = text.split_once('-')?;
        let (counter_str, device_str) = rest.split_once('-')?;
        if wall_str.len() != 16 || counter_str.len() != 4 || device_str.is_empty() {
            return None;
        }
        let wall_ms = wall_str.parse::<i64>().ok()?;
        let counter = u16::from_str_radix(counter_str, 16).ok()?;
        Some(Self::new(wall_ms, counter, TeamDeviceId::new(device_str)))
    }
}

impl Ord for TeamStamp {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.wall_ms
            .cmp(&other.wall_ms)
            .then_with(|| self.counter.cmp(&other.counter))
            .then_with(|| self.device.0.cmp(&other.device.0))
    }
}

impl PartialOrd for TeamStamp {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for TeamStamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016}-{:04x}-{}", self.wall_ms, self.counter, self.device.0)
    }
}

impl Serialize for TeamStamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for TeamStamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| serde::de::Error::custom(format!("not a team stamp: {text}")))
    }
}

/// One device's hybrid logical clock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamClock {
    pub wall_ms: i64,
    pub counter: u16,
    pub device: TeamDeviceId,
}

impl TeamClock {
    pub fn new(device: TeamDeviceId, wall_ms: i64, counter: u16) -> Self {
        Self { wall_ms: wall_ms.max(0), counter, device }
    }

    pub fn tick(&mut self, now_ms: i64) -> TeamStamp {
        let physical = now_ms.max(0);
        if physical > self.wall_ms {
            self.wall_ms = physical;
            self.counter = 0;
        } else {
            self.advance_counter();
        }
        TeamStamp::new(self.wall_ms, self.counter, self.device.clone())
    }

    pub fn receive(&mut self, stamp: &TeamStamp, now_ms: i64) {
        let physical = now_ms.max(0);
        let wall = self.wall_ms.max(stamp.wall_ms).max(physical);
        if wall == self.wall_ms && wall == stamp.wall_ms {
            self.counter = self.counter.max(stamp.counter);
            self.advance_counter();
        } else if wall == self.wall_ms {
            self.advance_counter();
        } else if wall == stamp.wall_ms {
            self.wall_ms = wall;
            self.counter = stamp.counter;
            self.advance_counter();
        } else {
            self.wall_ms = wall;
            self.counter = 0;
        }
    }

    fn advance_counter(&mut self) {
        if self.counter == TeamStamp::MAX_COUNTER {
            self.wall_ms += 1;
            self.counter = 0;
        } else {
            self.counter += 1;
        }
    }
}

// ---- Merge field names -------------------------------------------------------

/// Standard field identifiers for team journal operations (`TeamField.swift`).
pub struct TeamField;

impl TeamField {
    pub const RATING: &'static str = "rating";
    pub const LABEL: &'static str = "label";
    pub const NOTE: &'static str = "note";
    pub const BIN: &'static str = "bin";
    pub const LOG: &'static str = "log";

    pub fn tag_key(name: &str) -> String {
        name.trim().to_lowercase()
    }

    pub fn tag(name: &str) -> String {
        format!("tag:{}", Self::tag_key(name))
    }

    pub fn recipe(part: &str) -> String {
        format!("recipe:{part}")
    }

    pub fn member(album_id: &str) -> String {
        format!("member:{album_id}")
    }

    pub fn snapshot(id: &str) -> String {
        format!("snap:{id}")
    }

    pub fn copy(id: &str) -> String {
        format!("copy:{id}")
    }

    pub fn copy_field(copy_id: &str, field: &str) -> String {
        format!("c:{copy_id}:{field}")
    }

    pub fn album(id: &str) -> String {
        format!("album:{id}")
    }

    pub fn group(id: &str) -> String {
        format!("group:{id}")
    }

    pub fn smart_album(id: &str) -> String {
        format!("smart:{id}")
    }

    pub fn style(id: &str) -> String {
        format!("style:{id}")
    }

    pub fn camera_log(model: &str) -> String {
        format!("cameraLog:{model}")
    }

    pub fn export_folder(root: &TeamRootId, path: &str) -> String {
        format!("export:{}:{}", root.0, TeamPath::fold_key(path))
    }

    pub fn is_recipe(field: &str) -> bool {
        field.starts_with("recipe:")
    }

    pub fn split_copy_field(field: &str) -> Option<(&str, &str)> {
        let rest = field.strip_prefix("c:")?;
        rest.split_once(':')
    }
}

// ---- Wire records ------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TeamWireError {
    UnsupportedVersion(i64),
    Json(String),
}

impl fmt::Display for TeamWireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion(v) => write!(f, "unsupported team wire format version {v}"),
            Self::Json(msg) => write!(f, "team JSON error: {msg}"),
        }
    }
}

impl std::error::Error for TeamWireError {}

/// A file reference inside a journal operation.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TeamFileRef {
    pub root: TeamRootId,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
}

impl TeamFileRef {
    pub fn new(root: TeamRootId, path: impl Into<String>) -> Self {
        Self { root, path: path.into(), size: None, hash: None }
    }

    pub fn content_key(&self) -> Option<ContentKey> {
        self.hash.as_deref().and_then(ContentKey::from_hash_text)
    }
}

/// One line of a `.jsonl` journal segment.
#[derive(Clone, Debug, PartialEq)]
pub struct TeamOperation {
    pub stamp: TeamStamp,
    pub author: String,
    pub file: Option<TeamFileRef>,
    pub field: String,
    pub value: Option<Value>,
}

#[derive(Serialize, Deserialize)]
struct WireOperation {
    v: i64,
    t: TeamStamp,
    #[serde(default)]
    by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file: Option<TeamFileRef>,
    field: String,
    #[serde(default)]
    value: Value,
}

impl TeamOperation {
    /// Encodes one single-line UTF-8 JSON operation with sorted keys and no
    /// escaped `/`. Cleared values serialize explicitly as `"value":null`.
    pub fn encoded_line(&self) -> Result<Vec<u8>, TeamWireError> {
        let mut obj = Map::new();
        obj.insert("by".into(), Value::String(self.author.clone()));
        obj.insert("field".into(), Value::String(self.field.clone()));
        if let Some(ref f) = self.file {
            let fv = serde_json::to_value(f).map_err(|e| TeamWireError::Json(e.to_string()))?;
            obj.insert("file".into(), canonicalize_value(&fv));
        }
        obj.insert("t".into(), Value::String(self.stamp.to_string()));
        obj.insert("v".into(), Value::from(TEAM_FORMAT_VERSION));
        let val = match &self.value {
            Some(v) => canonicalize_value(v),
            None => Value::Null,
        };
        obj.insert("value".into(), val);
        Ok(canonical_json_bytes(&Value::Object(obj)))
    }

    /// Decodes one JSONL line, rejecting unknown future format versions (`v > 1`).
    pub fn decode_line(bytes: &[u8]) -> Result<Self, TeamWireError> {
        let raw: Value = serde_json::from_slice(bytes).map_err(|e| TeamWireError::Json(e.to_string()))?;
        let version = raw
            .get("v")
            .and_then(Value::as_i64)
            .ok_or_else(|| TeamWireError::Json("missing integer version 'v'".into()))?;
        if version > TEAM_FORMAT_VERSION {
            return Err(TeamWireError::UnsupportedVersion(version));
        }
        let wire: WireOperation = serde_json::from_value(raw).map_err(|e| TeamWireError::Json(e.to_string()))?;
        let value = match wire.value {
            Value::Null => None,
            other => Some(other),
        };
        Ok(Self { stamp: wire.t, author: wire.by, file: wire.file, field: wire.field, value })
    }

    /// Every `(digest, name)` LUT named inside this operation's value.
    pub fn named_luts(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let collect = |luts: &[Value], out: &mut Vec<(String, String)>| {
            for lut in luts {
                if let Some(digest) = lut.get("digest").and_then(Value::as_str)
                    && !digest.is_empty()
                {
                    let name = lut.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
                    out.push((digest.to_owned(), name));
                }
            }
        };
        if let Some(ref val) = self.value {
            if self.field.ends_with("recipe:luts")
                && let Some(arr) = val.as_array()
            {
                collect(arr, &mut out);
            }
            for_each_object(val, &mut |obj| {
                if let Some(arr) = obj.get("luts").and_then(Value::as_array) {
                    collect(arr, &mut out);
                }
            });
        }
        out
    }
}

/// `team.json` manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamManifest {
    pub version: i64,
    pub id: String,
    pub name: String,
    pub created_at_ms: i64,
}

#[derive(Serialize, Deserialize)]
struct WireManifest {
    v: i64,
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default, rename = "createdAt")]
    created_at: i64,
}

impl TeamManifest {
    pub fn new(name: impl Into<String>, created_at_ms: i64) -> Self {
        Self {
            version: TEAM_FORMAT_VERSION,
            id: format!("t-{}", uuid::Uuid::new_v4().hyphenated()),
            name: name.into(),
            created_at_ms,
        }
    }

    pub fn to_pretty_json(&self) -> Result<Vec<u8>, TeamWireError> {
        let wire = WireManifest {
            v: self.version,
            id: self.id.clone(),
            name: self.name.clone(),
            created_at: self.created_at_ms,
        };
        pretty_sorted_json(&wire)
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, TeamWireError> {
        let wire: WireManifest = serde_json::from_slice(bytes).map_err(|e| TeamWireError::Json(e.to_string()))?;
        Ok(Self { version: wire.v, id: wire.id, name: wire.name, created_at_ms: wire.created_at })
    }
}

/// `roots/<id>.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamRootRecord {
    pub version: i64,
    pub id: TeamRootId,
    pub name: String,
    pub anchor: Option<String>,
    pub immich_server_path: Option<String>,
    pub created_by: String,
    pub created_at_ms: i64,
}

#[derive(Serialize, Deserialize)]
struct WireRootRecord {
    v: i64,
    id: TeamRootId,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    anchor: Option<String>,
    #[serde(default, rename = "immichServerPath", skip_serializing_if = "Option::is_none")]
    immich_server_path: Option<String>,
    #[serde(default)]
    by: String,
    #[serde(default, rename = "createdAt")]
    created_at: i64,
}

impl TeamRootRecord {
    pub fn new(
        name: impl Into<String>,
        anchor: Option<String>,
        immich_server_path: Option<String>,
        created_by: impl Into<String>,
        created_at_ms: i64,
    ) -> Self {
        Self {
            version: TEAM_FORMAT_VERSION,
            id: TeamRootId::mint(),
            name: name.into(),
            anchor,
            immich_server_path,
            created_by: created_by.into(),
            created_at_ms,
        }
    }

    pub fn to_pretty_json(&self) -> Result<Vec<u8>, TeamWireError> {
        let wire = WireRootRecord {
            v: self.version,
            id: self.id.clone(),
            name: self.name.clone(),
            anchor: self.anchor.clone(),
            immich_server_path: self.immich_server_path.clone(),
            by: self.created_by.clone(),
            created_at: self.created_at_ms,
        };
        pretty_sorted_json(&wire)
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, TeamWireError> {
        let wire: WireRootRecord = serde_json::from_slice(bytes).map_err(|e| TeamWireError::Json(e.to_string()))?;
        Ok(Self {
            version: wire.v,
            id: wire.id,
            name: wire.name,
            anchor: wire.anchor,
            immich_server_path: wire.immich_server_path,
            created_by: wire.by,
            created_at_ms: wire.created_at,
        })
    }
}

/// `devices/<id>.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamDeviceRecord {
    pub id: TeamDeviceId,
    pub author: String,
    pub platform: String,
    pub app: String,
    pub last_seen_ms: i64,
}

#[derive(Serialize, Deserialize)]
struct WireDeviceRecord {
    #[serde(default = "default_v1")]
    v: i64,
    id: TeamDeviceId,
    #[serde(default)]
    by: String,
    #[serde(default)]
    platform: String,
    #[serde(default)]
    app: String,
    #[serde(default, rename = "lastSeen")]
    last_seen: i64,
}

impl TeamDeviceRecord {
    pub fn to_pretty_json(&self) -> Result<Vec<u8>, TeamWireError> {
        let wire = WireDeviceRecord {
            v: TEAM_FORMAT_VERSION,
            id: self.id.clone(),
            by: self.author.clone(),
            platform: self.platform.clone(),
            app: self.app.clone(),
            last_seen: self.last_seen_ms,
        };
        pretty_sorted_json(&wire)
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, TeamWireError> {
        let wire: WireDeviceRecord = serde_json::from_slice(bytes).map_err(|e| TeamWireError::Json(e.to_string()))?;
        Ok(Self {
            id: wire.id,
            author: wire.by,
            platform: wire.platform,
            app: wire.app,
            last_seen_ms: wire.last_seen,
        })
    }
}

/// `claims/c-<hash>.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamClaim {
    pub root: TeamRootId,
    pub folder: String,
    pub device: TeamDeviceId,
    pub author: String,
    pub started_at_ms: i64,
    pub heartbeat_at_ms: i64,
}

#[derive(Serialize, Deserialize)]
struct WireClaim {
    #[serde(default = "default_v1")]
    v: i64,
    root: TeamRootId,
    folder: String,
    device: TeamDeviceId,
    #[serde(default)]
    by: String,
    #[serde(rename = "startedAt")]
    started_at: i64,
    #[serde(rename = "heartbeatAt")]
    heartbeat_at: i64,
}

impl TeamClaim {
    /// Deterministic claim filename (`c-<24-hex>.json`), matching `TeamFolder.claimName`.
    pub fn file_name(root: &TeamRootId, folder: &str) -> String {
        let key = format!("{}\n{}", root.0, TeamPath::fold_key(folder));
        let digest = Sha256::digest(key.as_bytes());
        format!("c-{}.json", hex_lower(&digest[..12]))
    }

    pub fn is_lapsed(&self, now_ms: i64) -> bool {
        (now_ms - self.heartbeat_at_ms) as f64 > CLAIM_LAPSE_SECS * 1000.0
    }

    pub fn covers(&self, root: &TeamRootId, path: &str) -> bool {
        if root != &self.root {
            return false;
        }
        if self.folder.is_empty() {
            return true;
        }
        let lhs = TeamPath::fold_key(path);
        let rhs = TeamPath::fold_key(&self.folder);
        lhs == rhs || lhs.starts_with(&format!("{rhs}/"))
    }

    pub fn to_pretty_json(&self) -> Result<Vec<u8>, TeamWireError> {
        let wire = WireClaim {
            v: TEAM_FORMAT_VERSION,
            root: self.root.clone(),
            folder: self.folder.clone(),
            device: self.device.clone(),
            by: self.author.clone(),
            started_at: self.started_at_ms,
            heartbeat_at: self.heartbeat_at_ms,
        };
        pretty_sorted_json(&wire)
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, TeamWireError> {
        let wire: WireClaim = serde_json::from_slice(bytes).map_err(|e| TeamWireError::Json(e.to_string()))?;
        Ok(Self {
            root: wire.root,
            folder: wire.folder,
            device: wire.device,
            author: wire.by,
            started_at_ms: wire.started_at,
            heartbeat_at_ms: wire.heartbeat_at,
        })
    }
}

/// `editing/<device>.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamPresence {
    pub device: TeamDeviceId,
    pub author: String,
    pub items: Vec<TeamPresenceItem>,
    pub heartbeat_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TeamPresenceItem {
    pub root: TeamRootId,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<String>,
}

impl TeamPresenceItem {
    pub fn matches(&self, other: &Self) -> bool {
        self.root == other.root
            && self.copy == other.copy
            && TeamPath::fold_key(&self.path) == TeamPath::fold_key(&other.path)
    }
}

#[derive(Serialize, Deserialize)]
struct WirePresence {
    #[serde(default = "default_v1")]
    v: i64,
    device: TeamDeviceId,
    #[serde(default)]
    by: String,
    #[serde(default)]
    items: Vec<TeamPresenceItem>,
    #[serde(rename = "heartbeatAt")]
    heartbeat_at: i64,
}

impl TeamPresence {
    pub fn is_lapsed(&self, now_ms: i64) -> bool {
        (now_ms - self.heartbeat_at_ms) as f64 > PRESENCE_LAPSE_SECS * 1000.0
    }

    pub fn to_pretty_json(&self) -> Result<Vec<u8>, TeamWireError> {
        let wire = WirePresence {
            v: TEAM_FORMAT_VERSION,
            device: self.device.clone(),
            by: self.author.clone(),
            items: self.items.clone(),
            heartbeat_at: self.heartbeat_at_ms,
        };
        pretty_sorted_json(&wire)
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, TeamWireError> {
        let wire: WirePresence = serde_json::from_slice(bytes).map_err(|e| TeamWireError::Json(e.to_string()))?;
        Ok(Self {
            device: wire.device,
            author: wire.by,
            items: wire.items,
            heartbeat_at_ms: wire.heartbeat_at,
        })
    }
}

fn default_v1() -> i64 {
    TEAM_FORMAT_VERSION
}

// ---- Canonical JSON & digests ------------------------------------------------

/// Recursively sorts object keys so canonical serialization is deterministic
/// regardless of `serde_json` feature flags.
pub fn canonicalize_value(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let sorted: BTreeMap<&String, Value> = map.iter().map(|(k, v)| (k, canonicalize_value(v))).collect();
            let mut out = Map::with_capacity(sorted.len());
            for (k, v) in sorted {
                out.insert(k.clone(), v);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(canonicalize_value).collect()),
        other => other.clone(),
    }
}

/// Compact UTF-8 JSON with sorted keys and unescaped `/`.
pub fn canonical_json_bytes(val: &Value) -> Vec<u8> {
    let canon = canonicalize_value(val);
    serde_json::to_vec(&canon).unwrap_or_default()
}

/// Pretty-printed UTF-8 JSON with sorted keys and unescaped `/` (for `team.json`, `roots/`, `devices/`, etc.).
fn pretty_sorted_json<T: Serialize>(v: &T) -> Result<Vec<u8>, TeamWireError> {
    let val = serde_json::to_value(v).map_err(|e| TeamWireError::Json(e.to_string()))?;
    let canon = canonicalize_value(&val);
    serde_json::to_vec_pretty(&canon).map_err(|e| TeamWireError::Json(e.to_string()))
}

/// 12-byte (24-hex) SHA-256 digest of a field's canonical JSON, or `""` for `None`.
/// Matches `LibraryDatabase.teamDigest` in Swift.
pub fn team_digest(value: Option<&Value>) -> String {
    let Some(v) = value else { return String::new() };
    let digest = Sha256::digest(canonical_json_bytes(v));
    hex_lower(&digest[..12])
}

/// Formats a journal segment filename (`0000000001.jsonl`).
pub fn segment_name(number: u64) -> String {
    format!("{number:010}.jsonl")
}

/// Parses a journal segment filename (`0000000001.jsonl` -> `Some(1)`).
pub fn parse_segment_number(name: &str) -> Option<u64> {
    if name.starts_with('.') {
        return None;
    }
    let stem = name.strip_suffix(".jsonl")?;
    if stem.len() != 10 || !stem.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    stem.parse().ok()
}

fn for_each_object(val: &Value, f: &mut impl FnMut(&Map<String, Value>)) {
    match val {
        Value::Object(map) => {
            f(map);
            for v in map.values() {
                for_each_object(v, f);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                for_each_object(v, f);
            }
        }
        _ => {}
    }
}

pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

pub fn parse_hex(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    if b.is_empty() || !b.len().is_multiple_of(2) {
        return None;
    }
    let hex_val = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    let mut out = Vec::with_capacity(b.len() / 2);
    let (pairs, _) = b.as_chunks::<2>();
    for pair in pairs {
        let hi = hex_val(pair[0])?;
        let lo = hex_val(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn paths_match_swift_team_format_tests() {
        // Composed Unicode (NFC).
        let decomposed = "Hochzeit Mu\u{0308}ller/IMG_1.CR3";
        let composed = "Hochzeit M\u{00FC}ller/IMG_1.CR3";
        assert_eq!(TeamPath::canonical_posix_relative(decomposed).as_deref(), Some(composed));
        assert_eq!(TeamPath::canonical_posix_relative(composed).as_deref(), Some(composed));

        // Separators and rejected dot components.
        assert_eq!(TeamPath::canonical_posix_relative("/a//b/c.jpg/").as_deref(), Some("a/b/c.jpg"));
        assert_eq!(TeamPath::canonical_posix_relative("a/../b.jpg"), None);
        assert_eq!(TeamPath::canonical_posix_relative("./b.jpg"), None);
        assert_eq!(TeamPath::canonical_posix_relative(""), None);
        assert_eq!(TeamPath::canonical_components(&["Kunden", "2026", "IMG.ARW"]).as_deref(), Some("Kunden/2026/IMG.ARW"));

        // SFM private-use characters mapped back.
        let mapped = "Take 1\u{F022} Wide\u{F025}.mov";
        assert_eq!(TeamPath::canonical_posix_relative(mapped).as_deref(), Some("Take 1: Wide?.mov"));
        assert_eq!(TeamPath::canonical_posix_relative("a\u{F021}b\u{F027}c\u{F020}").as_deref(), Some("a*b|c\""));
        assert_eq!(TeamPath::canonical_posix_relative("name\u{F029}").as_deref(), Some("name."));

        // Relative paths match across normalisation.
        let root = "/Volumes/Media/Kunden";
        assert_eq!(TeamPath::relative_under("/Volumes/Media/Kunden/2026/IMG.ARW", root).as_deref(), Some("2026/IMG.ARW"));
        assert_eq!(TeamPath::relative_under("/Volumes/Media/Kunden", root), None);
        assert_eq!(TeamPath::relative_under("/Volumes/Media/Kundenarchiv/IMG.ARW", root), None);
        assert_eq!(
            TeamPath::relative_under("/Volumes/Media/Mu\u{0308}ller/x.jpg", "/Volumes/Media/M\u{00FC}ller").as_deref(),
            Some("x.jpg")
        );

        // Anchors point across the share but not across shares.
        let team = "/Volumes/Media/.mirume-team";
        assert_eq!(TeamPath::anchor("/Volumes/Media/Kunden", team).as_deref(), Some("../Kunden"));
        assert_eq!(TeamPath::anchor("/Volumes/Media/Archiv/2025", team).as_deref(), Some("../Archiv/2025"));
        assert_eq!(TeamPath::anchor("/Volumes/Other/Kunden", team), None);
        assert_eq!(TeamPath::resolve_anchor("../Kunden", "/Volumes/Media-1/.mirume-team").as_deref(), Some("/Volumes/Media-1/Kunden"));
        assert_eq!(TeamPath::resolve_anchor("/etc", team), None);
    }

    #[test]
    fn stamps_and_clock_match_swift() {
        let a = TeamDeviceId::new("d-a");
        let b = TeamDeviceId::new("d-b");
        let mut stamps = vec![
            TeamStamp::new(1_765_540_000_123, 0, b.clone()),
            TeamStamp::new(1_765_540_000_123, 1, a.clone()),
            TeamStamp::new(1_765_540_000_124, 0, a.clone()),
            TeamStamp::new(99, 0xFFFF, a.clone()),
        ];
        let mut texts: Vec<String> = stamps.iter().map(ToString::to_string).collect();
        stamps.sort();
        texts.sort();
        assert_eq!(stamps.iter().map(ToString::to_string).collect::<Vec<_>>(), texts);
        for s in &stamps {
            assert_eq!(TeamStamp::parse(&s.to_string()).as_ref(), Some(s));
        }

        let mut clock = TeamClock::new(TeamDeviceId::new("d-slow"), 0, 0);
        let first = clock.tick(1_000_000);
        let second = clock.tick(1_000_000);
        assert!(first < second);
        let ahead = TeamStamp::new(1_060_000, 3, TeamDeviceId::new("d-fast"));
        clock.receive(&ahead, 1_000_000);
        let next = clock.tick(1_000_000);
        assert!(next > ahead);
    }

    #[test]
    fn operations_round_trip_and_reject_newer_version() {
        let file = TeamFileRef {
            root: TeamRootId::new("r-1"),
            path: "2026/Hochzeit Müller/A7S_0412.ARW".into(),
            size: Some(25_165_824),
            hash: Some("v2:9c1e".into()),
        };
        let stamp = TeamStamp::new(1_765_540_000_123, 0, TeamDeviceId::new("d-1"));
        let cases = vec![
            (Some(file.clone()), TeamField::RATING.to_owned(), Some(json!({"stars": 4, "rejected": false}))),
            (Some(file.clone()), TeamField::LABEL.to_owned(), Some(json!("Red"))),
            (Some(file.clone()), TeamField::LABEL.to_owned(), None),
            (Some(file.clone()), TeamField::tag(" Hawaii "), Some(json!("Hawaii"))),
            (Some(file.clone()), TeamField::recipe("exposure"), Some(json!({"exposure": 0.7}))),
            (Some(file.clone()), TeamField::copy_field("C-1", TeamField::BIN), Some(json!(1_765_540_000_000_i64))),
            (None, TeamField::album("A-1"), Some(json!({"name": "Hochzeit", "at": 1}))),
        ];
        for (f, field, val) in cases {
            let op = TeamOperation { stamp: stamp.clone(), author: "Anna".into(), file: f, field, value: val };
            let line = op.encoded_line().unwrap();
            assert!(!line.contains(&b'\n'));
            assert!(!String::from_utf8_lossy(&line).contains("\\/"), "must not escape slashes");
            assert_eq!(TeamOperation::decode_line(&line).unwrap(), op);
        }

        // Cleared value is explicit null.
        let cleared = TeamOperation {
            stamp: stamp.clone(),
            author: String::new(),
            file: Some(file),
            field: TeamField::NOTE.into(),
            value: None,
        };
        let text = String::from_utf8(cleared.encoded_line().unwrap()).unwrap();
        assert!(text.contains(r#""value":null"#), "{text}");

        // Future version refused.
        let future = br#"{"v":2,"t":"0000000000000001-0000-d-x","by":"","file":{"root":"r","path":"a"},"field":"rating","value":null}"#;
        assert_eq!(TeamOperation::decode_line(future), Err(TeamWireError::UnsupportedVersion(2)));

        // LUT extraction.
        let lut_op = TeamOperation {
            stamp,
            author: String::new(),
            file: None,
            field: TeamField::recipe("luts"),
            value: Some(json!([{"digest": "abc", "name": "Kodak"}])),
        };
        assert_eq!(lut_op.named_luts(), vec![("abc".into(), "Kodak".into())]);
    }

    #[test]
    fn content_key_and_claims_and_segments_match_swift() {
        let key = ContentKey::v2(vec![0x9c, 0x1e, 0x00, 0xff]);
        assert_eq!(key.hash_text().as_deref(), Some("v2:9c1e00ff"));
        assert_eq!(ContentKey::from_hash_text("v2:9c1e00ff"), Some(key));
        assert_eq!(ContentKey { algorithm: ContentKey::ALGO_SAMPLED_64K_V1, digest: vec![1] }.hash_text(), None);

        assert_eq!(segment_name(1), "0000000001.jsonl");
        assert_eq!(parse_segment_number("0000000001.jsonl"), Some(1));
        assert_eq!(parse_segment_number(".0000000001.jsonl.tmp"), None);
        assert_eq!(parse_segment_number("1.jsonl"), None);

        let root = TeamRootId::new("r-1");
        assert_eq!(TeamClaim::file_name(&root, "2026/Hochzeit"), TeamClaim::file_name(&root, "2026/hochzeit"));
        let claim = TeamClaim {
            root: root.clone(),
            folder: "2026/Hochzeit".into(),
            device: TeamDeviceId::new("d-1"),
            author: "Anna".into(),
            started_at_ms: 30_000,
            heartbeat_at_ms: 30_000,
        };
        assert!(claim.covers(&root, "2026/Hochzeit/IMG.ARW"));
        assert!(!claim.covers(&root, "2026/Hochzeitsfeier/IMG.ARW"));
    }
}
