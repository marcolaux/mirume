//! Team sync database layer (mirrors Swift `LibraryDatabase+Team.swift`).
//!
//! - Outgoing: SQLite triggers (`schema::v2_compat`) mark changed files and
//!   library entities in `team_dirty_file` / `team_dirty_entity`.
//!   [`Library::publish_team_changes`] diffs current state against
//!   `team_field_clock` / `team_entity_clock`, assigns HLC stamps, and queues
//!   wire JSON lines into `team_outbox`.
//! - Incoming: [`Library::apply_team_operations`] applies colleagues'
//!   operations last-writer-wins per field (including per-tool recipe merges),
//!   parking operations for files/albums/copies not yet present in `team_parked`
//!   and never echoing applied changes back out.

use std::collections::{BTreeMap, HashMap, HashSet};

use mirume_core::team::{
    ContentKey, TeamClock, TeamDeviceId, TeamField, TeamFileRef, TeamOperation, TeamPath, TeamRootId, TeamStamp,
    canonical_json_bytes, hex_lower, team_digest,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use crate::{DbError, Library, Result, new_id, now};

#[derive(Clone, Debug, PartialEq)]
pub struct TeamMembership {
    pub team_id: String,
    pub team_name: String,
    pub folder_path: String,
    pub device: TeamDeviceId,
    pub author: String,
    pub joined_at: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeamRootMappedBy {
    Anchor,
    Immich,
    User,
}

impl TeamRootMappedBy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Anchor => "anchor",
            Self::Immich => "immich",
            Self::User => "user",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "anchor" => Some(Self::Anchor),
            "immich" => Some(Self::Immich),
            "user" => Some(Self::User),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TeamRootState {
    pub id: TeamRootId,
    pub name: String,
    pub anchor: Option<String>,
    pub immich_server_path: Option<String>,
    pub local_path: Option<String>,
    pub mapped_by: Option<TeamRootMappedBy>,
    pub seeded_at: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TeamApplyReport {
    pub applied: usize,
    pub stale: usize,
    pub parked: usize,
    pub changed_files: HashSet<String>,
}

impl TeamApplyReport {
    pub fn add(&mut self, other: Self) {
        self.applied += other.applied;
        self.stale += other.stale;
        self.parked += other.parked;
        self.changed_files.extend(other.changed_files);
    }
}

struct TeamEntry {
    value: Value,
    at: Option<f64>,
}

fn ms_value(secs: f64) -> Value {
    Value::from((secs * 1000.0).round() as i64)
}

fn secs_from_value(v: Option<&Value>) -> Option<f64> {
    v.and_then(|val| val.as_f64().or_else(|| val.as_i64().map(|i| i as f64))).map(|ms| ms / 1000.0)
}

fn is_recipe_meta_key(key: &str) -> bool {
    key == "schema" || key == "processVersion"
}

fn recipe_parts(blob: Option<&[u8]>) -> BTreeMap<String, Value> {
    let Some(bytes) = blob else { return BTreeMap::new() };
    let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(bytes) else {
        return BTreeMap::new();
    };
    map.into_iter().filter(|(k, _)| !is_recipe_meta_key(k)).collect()
}

fn recipe_value(blob: Option<&[u8]>) -> Option<Value> {
    let bytes = blob?;
    let val: Value = serde_json::from_slice(bytes).ok()?;
    let obj = val.as_object()?;
    let has_tools = obj.keys().any(|k| !is_recipe_meta_key(k));
    if has_tools { Some(val) } else { None }
}

fn merge_recipe_part(existing: Option<&[u8]>, part: &str, value: Option<&Value>) -> Option<(Vec<u8>, String)> {
    let mut obj = match existing.and_then(|b| serde_json::from_slice::<Value>(b).ok()) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    obj.entry("schema".to_owned()).or_insert_with(|| Value::from(1));
    match value {
        Some(v) => {
            obj.insert(part.to_owned(), v.clone());
        }
        None => {
            obj.remove(part);
        }
    }
    let has_tools = obj.keys().any(|k| !is_recipe_meta_key(k));
    if !has_tools {
        return None;
    }
    let bytes = canonical_json_bytes(&Value::Object(obj));
    let hash = hex_lower(&Sha256::digest(&bytes));
    Some((bytes, hash))
}

fn file_fields(file_key: i64, c: &Connection) -> Result<BTreeMap<String, TeamEntry>> {
    let mut fields = BTreeMap::new();

    if let Some((stars, rejected, label, at)) = c
        .prepare_cached("SELECT stars, is_rejected, label, updated_at FROM rating WHERE file_key = ?1")?
        .query_row([file_key], |r| {
            Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, bool>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, f64>(3)?))
        })
        .optional()?
    {
        if stars.is_some() || rejected {
            let mut obj = Map::new();
            obj.insert("rejected".into(), Value::Bool(rejected));
            if let Some(s) = stars {
                obj.insert("stars".into(), Value::from(s));
            }
            fields.insert(TeamField::RATING.to_owned(), TeamEntry { value: Value::Object(obj), at: Some(at) });
        }
        if let Some(lbl) = label {
            fields.insert(TeamField::LABEL.to_owned(), TeamEntry { value: Value::String(lbl), at: Some(at) });
        }
    }

    if let Some((body, at)) = c
        .prepare_cached("SELECT body, updated_at FROM file_note WHERE file_key = ?1")?
        .query_row([file_key], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)))
        .optional()?
    {
        fields.insert(TeamField::NOTE.to_owned(), TeamEntry { value: Value::String(body), at: Some(at) });
    }

    {
        let mut st = c.prepare_cached(
            "SELECT t.name, ft.updated_at FROM file_tag ft JOIN tag t ON t.key = ft.tag_key
             WHERE ft.file_key = ?1 AND ft.source = 1",
        )?;
        let mut rows = st.query([file_key])?;
        while let Some(r) = rows.next()? {
            let name: String = r.get(0)?;
            let at = read_timestamp_column(r, 1);
            fields.insert(TeamField::tag(&name), TeamEntry { value: Value::String(name), at });
        }
    }

    if let Some((recipe, at)) = c
        .prepare_cached("SELECT recipe, updated_at FROM file_edit WHERE file_key = ?1")?
        .query_row([file_key], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, f64>(1)?)))
        .optional()?
    {
        for (part, val) in recipe_parts(Some(&recipe)) {
            fields.insert(TeamField::recipe(&part), TeamEntry { value: val, at: Some(at) });
        }
    }

    if let Some(at) = c
        .prepare_cached("SELECT binned_at FROM file_bin WHERE file_key = ?1")?
        .query_row([file_key], |r| r.get::<_, f64>(0))
        .optional()?
    {
        fields.insert(TeamField::BIN.to_owned(), TeamEntry { value: ms_value(at), at: Some(at) });
    }

    if let Some((profile, at)) = c
        .prepare_cached("SELECT profile, detected_at FROM log_detection WHERE file_key = ?1 AND origin = 'userPerClip'")?
        .query_row([file_key], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, f64>(1)?)))
        .optional()?
    {
        let mut obj = Map::new();
        if let Some(p) = profile {
            obj.insert("profile".into(), Value::String(p));
        }
        fields.insert(TeamField::LOG.to_owned(), TeamEntry { value: Value::Object(obj), at: Some(at) });
    }

    {
        let mut st = c.prepare_cached(
            "SELECT a.id FROM album_member m JOIN album a ON a.key = m.album_key WHERE m.file_key = ?1",
        )?;
        let mut rows = st.query([file_key])?;
        while let Some(r) = rows.next()? {
            let id: String = r.get(0)?;
            fields.insert(TeamField::member(&id), TeamEntry { value: Value::Bool(true), at: None });
        }
    }

    {
        let mut st = c.prepare_cached(
            "SELECT id, copy_id, name, recipe, created_at FROM edit_snapshot WHERE file_key = ?1",
        )?;
        let mut rows = st.query([file_key])?;
        while let Some(r) = rows.next()? {
            let id: String = r.get(0)?;
            let copy_id: Option<String> = r.get(1)?;
            let name: String = r.get(2)?;
            let recipe: Option<Vec<u8>> = r.get(3)?;
            let at: f64 = r.get(4)?;
            let mut obj = Map::new();
            obj.insert("name".into(), Value::String(name));
            obj.insert("at".into(), ms_value(at));
            if let Some(cid) = copy_id {
                obj.insert("copy".into(), Value::String(cid));
            }
            if let Some(rv) = recipe_value(recipe.as_deref()) {
                obj.insert("recipe".into(), rv);
            }
            fields.insert(TeamField::snapshot(&id), TeamEntry { value: Value::Object(obj), at: Some(at) });
        }
    }

    {
        let mut st = c.prepare_cached(
            "SELECT id, number, created_at, stars, is_rejected, label, rating_updated_at,
                    note, note_updated_at, log_override, log_profile,
                    edit_recipe, edit_updated_at, binned_at
             FROM virtual_copy WHERE file_key = ?1",
        )?;
        let mut rows = st.query([file_key])?;
        while let Some(r) = rows.next()? {
            let id: String = r.get(0)?;
            let number: i64 = r.get(1)?;
            let created: f64 = r.get(2)?;
            fields.insert(
                TeamField::copy(&id),
                TeamEntry { value: json!({ "n": number, "at": ms_value(created) }), at: Some(created) },
            );
            let stars: Option<i64> = r.get(3)?;
            let rejected: bool = r.get(4)?;
            let label: Option<String> = r.get(5)?;
            let rated_at: Option<f64> = r.get(6)?;
            if stars.is_some() || rejected {
                let mut obj = Map::new();
                obj.insert("rejected".into(), Value::Bool(rejected));
                if let Some(s) = stars {
                    obj.insert("stars".into(), Value::from(s));
                }
                fields.insert(TeamField::copy_field(&id, TeamField::RATING), TeamEntry { value: Value::Object(obj), at: rated_at });
            }
            if let Some(lbl) = label {
                fields.insert(TeamField::copy_field(&id, TeamField::LABEL), TeamEntry { value: Value::String(lbl), at: rated_at });
            }
            if let Some(note) = r.get::<_, Option<String>>(7)? {
                fields.insert(
                    TeamField::copy_field(&id, TeamField::NOTE),
                    TeamEntry { value: Value::String(note), at: r.get(8)? },
                );
            }
            if r.get::<_, bool>(9)? {
                let mut obj = Map::new();
                if let Some(p) = r.get::<_, Option<String>>(10)? {
                    obj.insert("profile".into(), Value::String(p));
                }
                fields.insert(TeamField::copy_field(&id, TeamField::LOG), TeamEntry { value: Value::Object(obj), at: None });
            }
            let edit_recipe: Option<Vec<u8>> = r.get(11)?;
            let edit_at: Option<f64> = r.get(12)?;
            for (part, val) in recipe_parts(edit_recipe.as_deref()) {
                fields.insert(
                    TeamField::copy_field(&id, &TeamField::recipe(&part)),
                    TeamEntry { value: val, at: edit_at },
                );
            }
            if let Some(binned) = r.get::<_, Option<f64>>(13)? {
                fields.insert(
                    TeamField::copy_field(&id, TeamField::BIN),
                    TeamEntry { value: ms_value(binned), at: Some(binned) },
                );
            }
        }
    }

    Ok(fields)
}

/// Reads a timestamp column that may be `DOUBLE` / `INTEGER` epoch seconds
/// (Rust / Swift most tables) or ISO-8601 `TEXT` (GRDB `Date` on Swift
/// `file_tag.updated_at`, e.g. `"2026-06-01 12:34:56.789"` or `"2026-06-01T12:34:56Z"`).
pub(crate) fn read_timestamp_column(row: &rusqlite::Row<'_>, idx: usize) -> Option<f64> {
    use rusqlite::types::ValueRef;
    match row.get_ref(idx).ok()? {
        ValueRef::Real(v) => v.is_finite().then_some(v),
        ValueRef::Integer(i) => Some(i as f64),
        ValueRef::Text(bytes) => {
            let s = std::str::from_utf8(bytes).ok()?.trim();
            if s.is_empty() {
                return None;
            }
            if let Ok(num) = s.parse::<f64>()
                && num.is_finite()
            {
                return Some(num);
            }
            mirume_core::smart_album::parse_iso8601_utc(s)
        }
        ValueRef::Null | ValueRef::Blob(_) => None,
    }
}

fn read_entity(field: &str, c: &Connection) -> Result<Option<TeamEntry>> {
    let Some((kind, id)) = field.split_once(':') else { return Ok(None) };
    match kind {
        "album" => {
            let row = c
                .prepare_cached(
                    "SELECT a.name, a.created_at, g.id FROM album a
                     LEFT JOIN album_group g ON g.key = a.parent_key WHERE a.id = ?1",
                )?
                .query_row([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?, r.get::<_, Option<String>>(2)?)))
                .optional()?;
            Ok(row.map(|(name, at, parent)| named_entry(&name, parent.as_deref(), at)))
        }
        "group" => {
            let row = c
                .prepare_cached(
                    "SELECT g.name, g.created_at, p.id FROM album_group g
                     LEFT JOIN album_group p ON p.key = g.parent_key WHERE g.id = ?1",
                )?
                .query_row([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?, r.get::<_, Option<String>>(2)?)))
                .optional()?;
            Ok(row.map(|(name, at, parent)| named_entry(&name, parent.as_deref(), at)))
        }
        "smart" => {
            let row = c
                .prepare_cached(
                    "SELECT s.name, s.created_at, s.updated_at, s.predicate_json, g.id
                     FROM smart_album s LEFT JOIN album_group g ON g.key = s.parent_key WHERE s.id = ?1",
                )?
                .query_row([id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, f64>(1)?,
                        r.get::<_, f64>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                })
                .optional()?;
            Ok(row.map(|(name, created, updated, pred_json, parent)| {
                let mut e = named_entry(&name, parent.as_deref(), created);
                if let (Value::Object(obj), Ok(pred)) = (&mut e.value, serde_json::from_str::<Value>(&pred_json)) {
                    obj.insert("predicate".into(), pred);
                }
                e.at = Some(updated);
                e
            }))
        }
        "style" => {
            let row = c
                .prepare_cached("SELECT name, kind, recipe, sort_index, created_at FROM edit_style WHERE id = ?1")?
                .query_row([id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Vec<u8>>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, f64>(4)?,
                    ))
                })
                .optional()?;
            Ok(row.map(|(name, style_kind, recipe, sort, at)| {
                let rv = recipe_value(Some(&recipe)).unwrap_or_else(|| json!({}));
                TeamEntry {
                    value: json!({
                        "name": name,
                        "kind": style_kind,
                        "sort": sort,
                        "at": ms_value(at),
                        "recipe": rv,
                    }),
                    at: Some(at),
                }
            }))
        }
        "cameraLog" => {
            let row = c
                .prepare_cached("SELECT camera_make, profile, updated_at FROM camera_log_override WHERE camera_model = ?1")?
                .query_row([id], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, f64>(2)?)))
                .optional()?;
            Ok(row.map(|(make, profile, at)| {
                let mut obj = Map::new();
                if let Some(m) = make {
                    obj.insert("make".into(), Value::String(m));
                }
                if let Some(p) = profile {
                    obj.insert("profile".into(), Value::String(p));
                }
                TeamEntry { value: Value::Object(obj), at: Some(at) }
            }))
        }
        _ => Ok(None),
    }
}

fn named_entry(name: &str, parent: Option<&str>, at: f64) -> TeamEntry {
    let mut obj = Map::new();
    obj.insert("name".into(), Value::String(name.to_owned()));
    obj.insert("at".into(), ms_value(at));
    if let Some(p) = parent {
        obj.insert("parent".into(), Value::String(p.to_owned()));
    }
    TeamEntry { value: Value::Object(obj), at: Some(at) }
}

// ---- Publisher ---------------------------------------------------------------

struct TeamPublisher {
    clock: TeamClock,
    author: String,
    roots: Vec<(TeamRootId, String)>,
    now_secs: f64,
    queued: usize,
}

impl TeamPublisher {
    fn load(c: &Connection, now_secs: f64) -> Result<Option<Self>> {
        let Some((device, author, wall, counter)) = c
            .prepare_cached("SELECT device_id, author, clock_wall, clock_counter FROM team_membership WHERE id = 1")?
            .query_row([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?))
            })
            .optional()?
        else {
            return Ok(None);
        };
        let mut st = c.prepare_cached("SELECT id, local_path FROM team_root WHERE local_path IS NOT NULL")?;
        let mut roots: Vec<(TeamRootId, String)> = st
            .query_map([], |r| Ok((TeamRootId::new(r.get::<_, String>(0)?), r.get::<_, String>(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        roots.sort_by_key(|a| std::cmp::Reverse(a.1.len()));
        Ok(Some(Self {
            clock: TeamClock::new(TeamDeviceId::new(device), wall, counter.clamp(0, i64::from(TeamStamp::MAX_COUNTER)) as u16),
            author,
            roots,
            now_secs,
            queued: 0,
        }))
    }

    fn save_clock(&self, tx: &Transaction<'_>) -> Result<()> {
        tx.execute(
            "UPDATE team_membership SET clock_wall = ?1, clock_counter = ?2 WHERE id = 1",
            params![self.clock.wall_ms, i64::from(self.clock.counter)],
        )?;
        Ok(())
    }

    fn reference(file_key: i64, roots: &[(TeamRootId, String)], c: &Connection) -> Result<Option<TeamFileRef>> {
        let Some((root_path, rel, size, hash, algo)) = c
            .prepare_cached(
                "SELECT r.path, f.relative_path, f.size, f.content_hash, f.hash_algo_version
                 FROM file f JOIN root r ON r.key = f.root_key WHERE f.key = ?1",
            )?
            .query_row([file_key], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<Vec<u8>>>(3)?,
                    r.get::<_, Option<i32>>(4)?,
                ))
            })
            .optional()?
        else {
            return Ok(None);
        };
        let abs = if root_path.ends_with('/') { format!("{root_path}{rel}") } else { format!("{root_path}/{rel}") };
        for (id, local_path) in roots {
            let Some(path) = TeamPath::relative_under(&abs, local_path) else { continue };
            let hash_text = match (hash, algo) {
                (Some(digest), Some(algorithm)) => ContentKey { algorithm, digest }.hash_text(),
                _ => None,
            };
            return Ok(Some(TeamFileRef { root: id.clone(), path, size: Some(size), hash: hash_text }));
        }
        Ok(None)
    }

    fn next_stamp(&mut self, held: Option<&str>, at: Option<f64>) -> TeamStamp {
        let now_ms = (self.now_secs * 1000.0).floor() as i64;
        if let Some(at_secs) = at {
            let clamped = at_secs.min(self.now_secs);
            let own = TeamStamp::from_secs(clamped, self.clock.device.clone());
            let newer = held.and_then(TeamStamp::parse).is_none_or(|h| own.wall_ms > h.wall_ms);
            if newer {
                self.clock.receive(&own, now_ms);
                return own;
            }
        }
        self.clock.tick(now_ms)
    }

    fn publish_file(&mut self, file_key: i64, tx: &Transaction<'_>) -> Result<()> {
        let Some(file_ref) = Self::reference(file_key, &self.roots, tx)? else { return Ok(()) };
        let current = file_fields(file_key, tx)?;
        let mut held: HashMap<String, String> = HashMap::new();
        let mut stamps: HashMap<String, String> = HashMap::new();
        {
            let mut st = tx.prepare_cached("SELECT field, digest, stamp FROM team_field_clock WHERE file_key = ?1")?;
            let mut rows = st.query([file_key])?;
            while let Some(r) = rows.next()? {
                let f: String = r.get(0)?;
                held.insert(f.clone(), r.get(1)?);
                stamps.insert(f, r.get(2)?);
            }
        }
        let mut all_fields: Vec<String> = current.keys().chain(held.keys()).cloned().collect();
        all_fields.sort_by(|a, b| {
            let pa = if a.starts_with("copy:") { 0u8 } else { 1u8 };
            let pb = if b.starts_with("copy:") { 0u8 } else { 1u8 };
            (pa, a).cmp(&(pb, b))
        });
        all_fields.dedup();

        for field in all_fields {
            let entry = current.get(&field);
            let digest = team_digest(entry.map(|e| &e.value));
            if held.get(&field).map(String::as_str) == Some(digest.as_str()) {
                continue;
            }
            if !held.contains_key(&field) && entry.is_none() {
                continue;
            }
            if entry.is_none()
                && let Some((copy_id, _)) = TeamField::split_copy_field(&field)
                && !current.contains_key(&TeamField::copy(copy_id))
            {
                tx.execute("DELETE FROM team_field_clock WHERE file_key = ?1 AND field = ?2", params![file_key, field])?;
                continue;
            }
            let stamp = self.next_stamp(stamps.get(&field).map(String::as_str), entry.and_then(|e| e.at));
            let op = TeamOperation {
                stamp: stamp.clone(),
                author: self.author.clone(),
                file: Some(file_ref.clone()),
                field: field.clone(),
                value: entry.map(|e| e.value.clone()),
            };
            enqueue_op(&op, tx)?;
            tx.execute(
                "INSERT INTO team_field_clock (file_key, field, stamp, digest) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(file_key, field) DO UPDATE SET stamp = excluded.stamp, digest = excluded.digest",
                params![file_key, field, stamp.to_string(), digest],
            )?;
            self.queued += 1;
        }
        Ok(())
    }

    fn publish_entity(&mut self, key: &str, tx: &Transaction<'_>) -> Result<()> {
        let (field, entry) = if let Some(rest) = key.strip_prefix("x:") {
            let Some((field, val, present)) = self.export_folder(rest, tx)? else { return Ok(()) };
            (field, present.then_some(TeamEntry { value: val, at: None }))
        } else {
            (key.to_owned(), read_entity(key, tx)?)
        };
        let data = entry.as_ref().map(|e| canonical_json_bytes(&e.value));
        let held = tx
            .prepare_cached("SELECT value, stamp FROM team_entity_clock WHERE field = ?1")?
            .query_row([&field], |r| Ok((r.get::<_, Option<Vec<u8>>>(0)?, r.get::<_, String>(1)?)))
            .optional()?;
        if let Some((held_val, _)) = &held
            && *held_val == data
        {
            return Ok(());
        }
        if held.is_none() && entry.is_none() {
            return Ok(());
        }
        let stamp = self.next_stamp(held.as_ref().map(|(_, s)| s.as_str()), entry.as_ref().and_then(|e| e.at));
        let op = TeamOperation {
            stamp: stamp.clone(),
            author: self.author.clone(),
            file: None,
            field: field.clone(),
            value: entry.map(|e| e.value),
        };
        enqueue_op(&op, tx)?;
        store_entity_clock(&field, &stamp, data.as_deref(), tx)?;
        self.queued += 1;
        Ok(())
    }

    fn export_folder(&self, rest: &str, tx: &Transaction<'_>) -> Result<Option<(String, Value, bool)>> {
        let Some((rk_str, rel)) = rest.split_once(':') else { return Ok(None) };
        let Ok(root_key) = rk_str.parse::<i64>() else { return Ok(None) };
        let Some(root_path) = tx
            .prepare_cached("SELECT path FROM root WHERE key = ?1")?
            .query_row([root_key], |r| r.get::<_, String>(0))
            .optional()?
        else {
            return Ok(None);
        };
        let abs = if root_path.ends_with('/') { format!("{root_path}{rel}") } else { format!("{root_path}/{rel}") };
        for (id, local_path) in &self.roots {
            let Some(path) = TeamPath::relative_under(&abs, local_path) else { continue };
            let present = tx
                .prepare_cached("SELECT 1 FROM export_folder WHERE root_key = ?1 AND relative_path = ?2")?
                .query_row(params![root_key, rel], |_| Ok(true))
                .optional()?
                .unwrap_or(false);
            return Ok(Some((
                TeamField::export_folder(id, &path),
                json!({ "root": id.as_str(), "path": path }),
                present,
            )));
        }
        Ok(None)
    }

    fn publish_dirty(&mut self, limit: usize, tx: &Transaction<'_>) -> Result<usize> {
        let files: Vec<i64> = {
            let mut st = tx.prepare_cached("SELECT file_key FROM team_dirty_file LIMIT ?1")?;
            st.query_map([limit as i64], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?
        };
        for file_key in &files {
            self.publish_file(*file_key, tx)?;
            tx.execute("DELETE FROM team_dirty_file WHERE file_key = ?1", [file_key])?;
        }
        let mut entities: Vec<String> = {
            let mut st = tx.prepare_cached("SELECT field FROM team_dirty_entity")?;
            st.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?
        };
        entities.sort_by_key(|e| entity_order(e));
        for key in entities {
            self.publish_entity(&key, tx)?;
            tx.execute("DELETE FROM team_dirty_entity WHERE field = ?1", [&key])?;
        }
        Ok(files.len())
    }
}

fn entity_order(field: &str) -> u8 {
    if field.starts_with("group:") {
        0
    } else if field.starts_with("album:") || field.starts_with("smart:") {
        1
    } else {
        2
    }
}

fn apply_order(op: &TeamOperation) -> u8 {
    if op.file.is_none() {
        entity_order(&op.field)
    } else if op.field.starts_with("copy:") {
        3
    } else {
        4
    }
}

fn enqueue_op(op: &TeamOperation, tx: &Transaction<'_>) -> Result<()> {
    let bytes = op.encoded_line().map_err(|e| DbError::Refused(e.to_string()))?;
    tx.execute("INSERT INTO team_outbox (operation) VALUES (?1)", [bytes])?;
    Ok(())
}

fn store_entity_clock(field: &str, stamp: &TeamStamp, value: Option<&[u8]>, tx: &Transaction<'_>) -> Result<()> {
    tx.execute(
        "INSERT INTO team_entity_clock (field, stamp, value) VALUES (?1, ?2, ?3)
         ON CONFLICT(field) DO UPDATE SET stamp = excluded.stamp, value = excluded.value",
        params![field, stamp.to_string(), value],
    )?;
    Ok(())
}

// ---- Apply context -----------------------------------------------------------

struct TeamApplyContext {
    publisher: Option<TeamPublisher>,
    team_roots: HashMap<TeamRootId, String>,
    library_roots: Vec<(i64, String)>,
}

impl TeamApplyContext {
    fn load(c: &Connection, now_secs: f64) -> Result<Self> {
        let publisher = TeamPublisher::load(c, now_secs)?;
        let mut team_roots = HashMap::new();
        {
            let mut st = c.prepare_cached("SELECT id, local_path FROM team_root WHERE local_path IS NOT NULL")?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                team_roots.insert(TeamRootId::new(r.get::<_, String>(0)?), r.get::<_, String>(1)?);
            }
        }
        let mut library_roots: Vec<(i64, String)> = {
            let mut st = c.prepare_cached("SELECT key, path FROM root")?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<std::result::Result<_, _>>()?
        };
        library_roots.sort_by_key(|a| std::cmp::Reverse(a.1.len()));
        Ok(Self { publisher, team_roots, library_roots })
    }

    fn place(&self, root: &TeamRootId, path: &str) -> Option<(i64, String)> {
        let base = self.team_roots.get(root)?;
        let abs = if path.is_empty() {
            base.clone()
        } else if base.ends_with('/') {
            format!("{base}{path}")
        } else {
            format!("{base}/{path}")
        };
        for (rk, lib_path) in &self.library_roots {
            if let Some(rel) = TeamPath::relative_under(&abs, lib_path) {
                return Some((*rk, rel));
            }
        }
        None
    }

    fn locate(&self, file_ref: &TeamFileRef, c: &Connection) -> Result<Option<(i64, String)>> {
        if let Some(base) = self.team_roots.get(&file_ref.root) {
            let abs = if base.ends_with('/') { format!("{base}{}", file_ref.path) } else { format!("{base}/{}", file_ref.path) };
            for (rk, lib_path) in &self.library_roots {
                let Some(rel) = TeamPath::relative_under(&abs, lib_path) else { continue };
                let nfd: String = rel.nfd().collect();
                for cand in [rel.as_str(), nfd.as_str()] {
                    if let Some(hit) = c
                        .prepare_cached("SELECT key, id FROM file WHERE root_key = ?1 AND relative_path = ?2")?
                        .query_row(params![rk, cand], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                        .optional()?
                    {
                        return Ok(Some(hit));
                    }
                }
                // Case-insensitive fallback match.
                let name = rel.rsplit('/').next().unwrap_or(&rel);
                let fold = TeamPath::fold_key(&rel);
                let mut lowered = HashSet::new();
                lowered.insert(name.to_lowercase());
                lowered.insert(name.nfd().collect::<String>().to_lowercase());
                for lname in lowered {
                    let mut st = c.prepare_cached("SELECT key, id, relative_path FROM file WHERE root_key = ?1 AND filename_lower = ?2")?;
                    let mut rows = st.query(params![rk, lname])?;
                    while let Some(r) = rows.next()? {
                        let p: String = r.get(2)?;
                        if let Some(canon) = TeamPath::canonical_posix_relative(&p)
                            && TeamPath::fold_key(&canon) == fold
                        {
                            return Ok(Some((r.get(0)?, r.get(1)?)));
                        }
                    }
                }
                break;
            }
        }

        // Content hash v2 fallback when renamed or moved.
        if let Some(ck) = file_ref.content_key() {
            let mut st = c.prepare_cached(
                "SELECT key, id, size FROM file WHERE content_hash = ?1 AND hash_algo_version = ?2 AND missing_since IS NULL LIMIT 2",
            )?;
            let rows: Vec<(i64, String, i64)> = st
                .query_map(params![ck.digest, ck.algorithm], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<std::result::Result<_, _>>()?;
            if rows.len() == 1 {
                let (key, id, size) = &rows[0];
                if file_ref.size.is_none() || file_ref.size == Some(*size) {
                    return Ok(Some((*key, id.clone())));
                }
            }
        }
        Ok(None)
    }
}

enum TeamWrite {
    Written,
    Unreadable,
    Waiting,
}

fn park_op(op: &TeamOperation, file_ref: &TeamFileRef, tx: &Transaction<'_>) -> Result<()> {
    let bytes = op.encoded_line().map_err(|e| DbError::Refused(e.to_string()))?;
    tx.execute(
        "INSERT INTO team_parked (root_id, path_key, field, stamp, operation) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(root_id, path_key, field) DO UPDATE SET
             stamp = excluded.stamp, operation = excluded.operation
         WHERE excluded.stamp > team_parked.stamp",
        params![file_ref.root.as_str(), TeamPath::fold_key(&file_ref.path), op.field, op.stamp.to_string(), bytes],
    )?;
    Ok(())
}

fn apply_one(
    op: &TeamOperation,
    ctx: &mut TeamApplyContext,
    report: &mut TeamApplyReport,
    park_if_missing: bool,
    now_secs: f64,
    tx: &Transaction<'_>,
) -> Result<()> {
    let now_ms = (now_secs * 1000.0).floor() as i64;
    if let Some(ref mut pubr) = ctx.publisher {
        pubr.clock.receive(&op.stamp, now_ms);
    }
    let Some(ref file_ref) = op.file else {
        return apply_entity_op(op, ctx, report, tx);
    };
    let Some((file_key, file_id)) = ctx.locate(file_ref, tx)? else {
        if park_if_missing {
            park_op(op, file_ref, tx)?;
        }
        report.parked += 1;
        return Ok(());
    };
    let is_dirty = tx
        .prepare_cached("SELECT 1 FROM team_dirty_file WHERE file_key = ?1")?
        .query_row([file_key], |_| Ok(true))
        .optional()?
        .unwrap_or(false);
    if is_dirty && let Some(ref mut pubr) = ctx.publisher {
        pubr.publish_file(file_key, tx)?;
    }
    let stamp_text = op.stamp.to_string();
    if let Some(held) = tx
        .prepare_cached("SELECT stamp FROM team_field_clock WHERE file_key = ?1 AND field = ?2")?
        .query_row(params![file_key, op.field], |r| r.get::<_, String>(0))
        .optional()?
        && held >= stamp_text
    {
        report.stale += 1;
        return Ok(());
    }
    let at = (op.stamp.wall_ms as f64) / 1000.0;
    match write_file_field(&op.field, op.value.as_ref(), file_key, at, tx)? {
        TeamWrite::Written => {}
        TeamWrite::Unreadable => {
            report.stale += 1;
            return Ok(());
        }
        TeamWrite::Waiting => {
            if park_if_missing {
                park_op(op, file_ref, tx)?;
            }
            report.parked += 1;
            return Ok(());
        }
    }
    let held_now = file_fields(file_key, tx)?.remove(&op.field);
    let digest = team_digest(held_now.as_ref().map(|e| &e.value));
    tx.execute(
        "INSERT INTO team_field_clock (file_key, field, stamp, digest) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(file_key, field) DO UPDATE SET stamp = excluded.stamp, digest = excluded.digest",
        params![file_key, op.field, stamp_text, digest],
    )?;
    if let Some(copy_id) = op.field.strip_prefix("copy:")
        && op.value.is_none()
    {
        tx.execute(
            "DELETE FROM team_field_clock WHERE file_key = ?1 AND field LIKE ?2",
            params![file_key, format!("c:{copy_id}:%")],
        )?;
    }
    tx.execute("DELETE FROM team_dirty_file WHERE file_key = ?1", [file_key])?;
    report.applied += 1;
    report.changed_files.insert(file_id);
    Ok(())
}

fn write_file_field(field: &str, value: Option<&Value>, file_key: i64, at: f64, tx: &Transaction<'_>) -> Result<TeamWrite> {
    if let Some((copy_id, sub)) = TeamField::split_copy_field(field) {
        return write_copy_field(sub, value, copy_id, file_key, at, tx);
    }
    match field {
        TeamField::RATING => {
            let stars = value.and_then(|v| v.get("stars")).and_then(Value::as_i64).map(|s| s.clamp(0, 5));
            let rejected = value.and_then(|v| v.get("rejected")).and_then(Value::as_bool).unwrap_or(false);
            tx.execute(
                "INSERT INTO rating (file_key, stars, is_rejected, label, updated_at) VALUES (?1, ?2, ?3, NULL, ?4)
                 ON CONFLICT(file_key) DO UPDATE SET stars = excluded.stars, is_rejected = excluded.is_rejected,
                   updated_at = excluded.updated_at",
                params![file_key, stars, rejected, at],
            )?;
        }
        TeamField::LABEL => {
            let lbl = value.and_then(Value::as_str);
            tx.execute(
                "INSERT INTO rating (file_key, stars, is_rejected, label, updated_at) VALUES (?1, NULL, 0, ?2, ?3)
                 ON CONFLICT(file_key) DO UPDATE SET label = excluded.label, updated_at = excluded.updated_at",
                params![file_key, lbl, at],
            )?;
        }
        TeamField::NOTE => {
            let trimmed = value.and_then(Value::as_str).map(str::trim).unwrap_or("");
            if trimmed.is_empty() {
                tx.execute("DELETE FROM file_note WHERE file_key = ?1", [file_key])?;
            } else {
                tx.execute(
                    "INSERT INTO file_note (file_key, body, updated_at) VALUES (?1, ?2, ?3)
                     ON CONFLICT(file_key) DO UPDATE SET body = excluded.body, updated_at = excluded.updated_at",
                    params![file_key, trimmed, at],
                )?;
            }
        }
        TeamField::BIN => {
            if let Some(binned) = secs_from_value(value) {
                tx.execute(
                    "INSERT INTO file_bin (file_key, binned_at) VALUES (?1, ?2)
                     ON CONFLICT(file_key) DO UPDATE SET binned_at = excluded.binned_at",
                    params![file_key, binned],
                )?;
            } else {
                tx.execute("DELETE FROM file_bin WHERE file_key = ?1", [file_key])?;
            }
        }
        TeamField::LOG => {
            if let Some(v) = value {
                let profile = v.get("profile").and_then(Value::as_str);
                tx.execute(
                    "INSERT INTO log_detection (file_key, profile, confidence, origin, detected_at)
                     VALUES (?1, ?2, 2, 'userPerClip', ?3)
                     ON CONFLICT(file_key) DO UPDATE SET profile = excluded.profile, confidence = excluded.confidence,
                       origin = excluded.origin, detected_at = excluded.detected_at",
                    params![file_key, profile, at],
                )?;
            } else {
                tx.execute("DELETE FROM log_detection WHERE file_key = ?1 AND origin = 'userPerClip'", [file_key])?;
            }
        }
        _ if field.starts_with("tag:") => {
            let key = &field[4..];
            if key.is_empty() {
                return Ok(TeamWrite::Unreadable);
            }
            if let Some(name) = value.and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                tx.execute(
                    "INSERT OR IGNORE INTO tag (id, name, name_key, created_at) VALUES (?1, ?2, ?3, ?4)",
                    params![new_id(), name, key, at],
                )?;
                let tag_key: i64 = tx.query_row("SELECT key FROM tag WHERE name_key = ?1", [key], |r| r.get(0))?;
                tx.execute(
                    "INSERT OR IGNORE INTO file_tag (file_key, tag_key, source, updated_at) VALUES (?1, ?2, 1, ?3)",
                    params![file_key, tag_key, at],
                )?;
            } else {
                tx.execute(
                    "DELETE FROM file_tag WHERE file_key = ?1 AND source = 1
                     AND tag_key IN (SELECT key FROM tag WHERE name_key = ?2)",
                    params![file_key, key],
                )?;
                tx.execute("DELETE FROM tag WHERE key NOT IN (SELECT DISTINCT tag_key FROM file_tag)", [])?;
            }
        }
        _ if field.starts_with("recipe:") => {
            let part = &field[7..];
            let existing: Option<Vec<u8>> = tx
                .prepare_cached("SELECT recipe FROM file_edit WHERE file_key = ?1")?
                .query_row([file_key], |r| r.get(0))
                .optional()?;
            match merge_recipe_part(existing.as_deref(), part, value) {
                None => {
                    tx.execute("DELETE FROM file_edit WHERE file_key = ?1", [file_key])?;
                }
                Some((bytes, hash)) => {
                    tx.execute(
                        "INSERT INTO file_edit (file_key, recipe, recipe_hash, updated_at) VALUES (?1, ?2, ?3, ?4)
                         ON CONFLICT(file_key) DO UPDATE SET recipe = excluded.recipe, recipe_hash = excluded.recipe_hash,
                           updated_at = excluded.updated_at",
                        params![file_key, bytes, hash, at],
                    )?;
                }
            }
        }
        _ if field.starts_with("member:") => {
            let album_id = &field[7..];
            let Some(album_key) = tx
                .prepare_cached("SELECT key FROM album WHERE id = ?1")?
                .query_row([album_id], |r| r.get::<_, i64>(0))
                .optional()?
            else {
                return Ok(TeamWrite::Waiting);
            };
            if value.is_some() {
                tx.execute("INSERT OR IGNORE INTO album_member (album_key, file_key) VALUES (?1, ?2)", params![album_key, file_key])?;
            } else {
                tx.execute("DELETE FROM album_member WHERE album_key = ?1 AND file_key = ?2", params![album_key, file_key])?;
            }
        }
        _ if field.starts_with("snap:") => {
            let id = &field[5..];
            let Some(v) = value else {
                tx.execute("DELETE FROM edit_snapshot WHERE id = ?1 AND file_key = ?2", params![id, file_key])?;
                return Ok(TeamWrite::Written);
            };
            let Some(name) = v.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                return Ok(TeamWrite::Unreadable);
            };
            let copy = v.get("copy").and_then(Value::as_str);
            if let Some(cid) = copy {
                let exists = tx
                    .prepare_cached("SELECT 1 FROM virtual_copy WHERE id = ?1 AND file_key = ?2")?
                    .query_row(params![cid, file_key], |_| Ok(true))
                    .optional()?
                    .unwrap_or(false);
                if !exists {
                    return Ok(TeamWrite::Waiting);
                }
            }
            let stored = v.get("recipe").map(canonical_json_bytes);
            let created = secs_from_value(v.get("at")).unwrap_or(at);
            tx.execute(
                "INSERT INTO edit_snapshot (id, file_key, copy_id, name, recipe, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, recipe = excluded.recipe",
                params![id, file_key, copy, name, stored, created],
            )?;
        }
        _ if field.starts_with("copy:") => {
            let id = &field[5..];
            let Some(v) = value else {
                tx.execute("DELETE FROM virtual_copy WHERE id = ?1 AND file_key = ?2", params![id, file_key])?;
                return Ok(TeamWrite::Written);
            };
            let exists = tx
                .prepare_cached("SELECT 1 FROM virtual_copy WHERE id = ?1")?
                .query_row([id], |_| Ok(true))
                .optional()?
                .unwrap_or(false);
            if exists {
                return Ok(TeamWrite::Written);
            }
            let wanted = v.get("n").and_then(Value::as_i64).unwrap_or(1);
            let taken = tx
                .prepare_cached("SELECT 1 FROM virtual_copy WHERE file_key = ?1 AND number = ?2")?
                .query_row(params![file_key, wanted], |_| Ok(true))
                .optional()?
                .unwrap_or(false);
            let number = if taken {
                tx.query_row("SELECT IFNULL(MAX(number), 0) + 1 FROM virtual_copy WHERE file_key = ?1", [file_key], |r| {
                    r.get::<_, i64>(0)
                })?
            } else {
                wanted
            };
            let created = secs_from_value(v.get("at")).unwrap_or(at);
            tx.execute(
                "INSERT INTO virtual_copy (id, file_key, number, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![id, file_key, number, created],
            )?;
        }
        _ => return Ok(TeamWrite::Unreadable),
    }
    Ok(TeamWrite::Written)
}

fn write_copy_field(
    field: &str,
    value: Option<&Value>,
    copy_id: &str,
    file_key: i64,
    at: f64,
    tx: &Transaction<'_>,
) -> Result<TeamWrite> {
    let Some(existing_recipe) = tx
        .prepare_cached("SELECT edit_recipe FROM virtual_copy WHERE id = ?1 AND file_key = ?2")?
        .query_row(params![copy_id, file_key], |r| r.get::<_, Option<Vec<u8>>>(0))
        .optional()?
    else {
        return Ok(TeamWrite::Waiting);
    };
    match field {
        TeamField::RATING => {
            let stars = value.and_then(|v| v.get("stars")).and_then(Value::as_i64).map(|s| s.clamp(0, 5));
            let rejected = value.and_then(|v| v.get("rejected")).and_then(Value::as_bool).unwrap_or(false);
            tx.execute(
                "UPDATE virtual_copy SET stars = ?1, is_rejected = ?2, rating_updated_at = ?3 WHERE id = ?4",
                params![stars, rejected, at, copy_id],
            )?;
        }
        TeamField::LABEL => {
            tx.execute(
                "UPDATE virtual_copy SET label = ?1, rating_updated_at = ?2 WHERE id = ?3",
                params![value.and_then(Value::as_str), at, copy_id],
            )?;
        }
        TeamField::NOTE => {
            let trimmed = value.and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
            let note_at = trimmed.map(|_| at);
            tx.execute(
                "UPDATE virtual_copy SET note = ?1, note_updated_at = ?2 WHERE id = ?3",
                params![trimmed, note_at, copy_id],
            )?;
        }
        TeamField::BIN => {
            tx.execute("UPDATE virtual_copy SET binned_at = ?1 WHERE id = ?2", params![secs_from_value(value), copy_id])?;
        }
        TeamField::LOG => {
            let profile = value.and_then(|v| v.get("profile")).and_then(Value::as_str);
            tx.execute(
                "UPDATE virtual_copy SET log_override = ?1, log_profile = ?2 WHERE id = ?3",
                params![value.is_some(), value.and(profile), copy_id],
            )?;
        }
        _ if field.starts_with("recipe:") => {
            let part = &field[7..];
            match merge_recipe_part(existing_recipe.as_deref(), part, value) {
                None => {
                    tx.execute(
                        "UPDATE virtual_copy SET edit_recipe = NULL, edit_recipe_hash = NULL, edit_updated_at = NULL WHERE id = ?1",
                        [copy_id],
                    )?;
                }
                Some((bytes, hash)) => {
                    tx.execute(
                        "UPDATE virtual_copy SET edit_recipe = ?1, edit_recipe_hash = ?2, edit_updated_at = ?3 WHERE id = ?4",
                        params![bytes, hash, at, copy_id],
                    )?;
                }
            }
        }
        _ => return Ok(TeamWrite::Unreadable),
    }
    Ok(TeamWrite::Written)
}

fn apply_entity_op(
    op: &TeamOperation,
    ctx: &mut TeamApplyContext,
    report: &mut TeamApplyReport,
    tx: &Transaction<'_>,
) -> Result<()> {
    let field = &op.field;
    let is_export = field.starts_with("export:");
    if is_export {
        let keys: Vec<String> = {
            let mut st = tx.prepare_cached("SELECT field FROM team_dirty_entity WHERE field LIKE 'x:%'")?;
            st.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?
        };
        if let Some(ref mut pubr) = ctx.publisher {
            for k in keys {
                pubr.publish_entity(&k, tx)?;
            }
        }
    } else {
        let dirty = tx
            .prepare_cached("SELECT 1 FROM team_dirty_entity WHERE field = ?1")?
            .query_row([field], |_| Ok(true))
            .optional()?
            .unwrap_or(false);
        if dirty && let Some(ref mut pubr) = ctx.publisher {
            pubr.publish_entity(field, tx)?;
        }
    }

    let stamp_text = op.stamp.to_string();
    if let Some(held) = tx
        .prepare_cached("SELECT stamp FROM team_entity_clock WHERE field = ?1")?
        .query_row([field], |r| r.get::<_, String>(0))
        .optional()?
        && held >= stamp_text
    {
        report.stale += 1;
        return Ok(());
    }

    let at = (op.stamp.wall_ms as f64) / 1000.0;
    if !write_entity_field(field, op.value.as_ref(), at, ctx, tx)? {
        report.stale += 1;
        return Ok(());
    }
    let canon = op.value.as_ref().map(canonical_json_bytes);
    store_entity_clock(field, &op.stamp, canon.as_deref(), tx)?;
    if is_export {
        tx.execute("DELETE FROM team_dirty_entity WHERE field LIKE 'x:%'", [])?;
    } else {
        tx.execute("DELETE FROM team_dirty_entity WHERE field = ?1", [field])?;
    }
    report.applied += 1;
    Ok(())
}

fn write_entity_field(
    field: &str,
    value: Option<&Value>,
    at: f64,
    ctx: &TeamApplyContext,
    tx: &Transaction<'_>,
) -> Result<bool> {
    let Some((kind, id)) = field.split_once(':') else { return Ok(false) };
    let name = value.and_then(|v| v.get("name")).and_then(Value::as_str).map(str::trim);
    let created = secs_from_value(value.and_then(|v| v.get("at"))).unwrap_or(at);
    let group_key = |val: Option<&Value>, tx: &Transaction<'_>| -> Result<Option<i64>> {
        let Some(pid) = val.and_then(|v| v.get("parent")).and_then(Value::as_str) else { return Ok(None) };
        Ok(tx.prepare_cached("SELECT key FROM album_group WHERE id = ?1")?.query_row([pid], |r| r.get(0)).optional()?)
    };

    match kind {
        "album" => {
            let Some(v) = value else {
                tx.execute("DELETE FROM album WHERE id = ?1", [id])?;
                return Ok(true);
            };
            let Some(n) = name.filter(|s| !s.is_empty()) else { return Ok(false) };
            tx.execute(
                "INSERT INTO album (id, name, created_at, parent_key) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, parent_key = excluded.parent_key",
                params![id, n, created, group_key(Some(v), tx)?],
            )?;
        }
        "group" => {
            let Some(v) = value else {
                tx.execute("DELETE FROM album_group WHERE id = ?1", [id])?;
                return Ok(true);
            };
            let Some(n) = name.filter(|s| !s.is_empty()) else { return Ok(false) };
            tx.execute(
                "INSERT INTO album_group (id, name, parent_key, created_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, parent_key = excluded.parent_key",
                params![id, n, group_key(Some(v), tx)?, created],
            )?;
            for (table, prefix) in [("album", "album:"), ("album_group", "group:"), ("smart_album", "smart:")] {
                tx.execute(
                    &format!(
                        "UPDATE {table} SET parent_key = (SELECT key FROM album_group WHERE id = ?1)
                         WHERE parent_key IS NULL AND ?2 || id IN (
                             SELECT field FROM team_entity_clock
                             WHERE field LIKE ?3 AND json_extract(CAST(value AS TEXT), '$.parent') = ?1)"
                    ),
                    params![id, prefix, format!("{prefix}%")],
                )?;
            }
        }
        "smart" => {
            let Some(v) = value else {
                tx.execute("DELETE FROM smart_album WHERE id = ?1", [id])?;
                return Ok(true);
            };
            let (Some(n), Some(pred)) = (name.filter(|s| !s.is_empty()), v.get("predicate")) else {
                return Ok(false);
            };
            let json_str = String::from_utf8_lossy(&canonical_json_bytes(pred)).into_owned();
            tx.execute(
                "INSERT INTO smart_album (id, name, parent_key, predicate_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, parent_key = excluded.parent_key,
                   predicate_json = excluded.predicate_json, updated_at = excluded.updated_at",
                params![id, n, group_key(Some(v), tx)?, json_str, created, at],
            )?;
        }
        "style" => {
            let Some(v) = value else {
                tx.execute("DELETE FROM edit_style WHERE id = ?1", [id])?;
                return Ok(true);
            };
            let Some(n) = name.filter(|s| !s.is_empty()) else { return Ok(false) };
            let Some(sk) = v.get("kind").and_then(Value::as_str).filter(|k| matches!(*k, "style" | "preset")) else {
                return Ok(false);
            };
            let recipe_bytes = canonical_json_bytes(v.get("recipe").unwrap_or(&json!({})));
            let sort = v.get("sort").and_then(Value::as_i64).unwrap_or(0);
            tx.execute(
                "INSERT INTO edit_style (id, name, kind, recipe, sort_index, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, kind = excluded.kind,
                   recipe = excluded.recipe, sort_index = excluded.sort_index",
                params![id, n, sk, recipe_bytes, sort, created],
            )?;
        }
        "cameraLog" => {
            let Some(v) = value else {
                tx.execute("DELETE FROM camera_log_override WHERE camera_model = ?1", [id])?;
                return Ok(true);
            };
            let make = v.get("make").and_then(Value::as_str);
            let profile = v.get("profile").and_then(Value::as_str);
            tx.execute(
                "INSERT INTO camera_log_override (camera_model, camera_make, profile, updated_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(camera_model) DO UPDATE SET camera_make = excluded.camera_make,
                   profile = excluded.profile, updated_at = excluded.updated_at",
                params![id, make, profile, at],
            )?;
        }
        "export" => {
            if let Some(v) = value {
                let (Some(root), Some(path)) =
                    (v.get("root").and_then(Value::as_str), v.get("path").and_then(Value::as_str))
                else {
                    return Ok(false);
                };
                if let Some((rk, rel)) = ctx.place(&TeamRootId::new(root), path) {
                    tx.execute(
                        "INSERT OR IGNORE INTO export_folder (root_key, relative_path, created_at) VALUES (?1, ?2, ?3)",
                        params![rk, rel, at],
                    )?;
                }
            } else if let Some(old) = tx
                .prepare_cached("SELECT value FROM team_entity_clock WHERE field = ?1")?
                .query_row([field], |r| r.get::<_, Option<Vec<u8>>>(0))
                .optional()?
                .flatten()
                && let Ok(prev) = serde_json::from_slice::<Value>(&old)
                && let (Some(root), Some(path)) =
                    (prev.get("root").and_then(Value::as_str), prev.get("path").and_then(Value::as_str))
                && let Some((rk, rel)) = ctx.place(&TeamRootId::new(root), path)
            {
                tx.execute("DELETE FROM export_folder WHERE root_key = ?1 AND relative_path = ?2", params![rk, rel])?;
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn realize_export_folders(ctx: &TeamApplyContext, tx: &Transaction<'_>) -> Result<()> {
    let values: Vec<Vec<u8>> = {
        let mut st = tx.prepare_cached("SELECT value FROM team_entity_clock WHERE field LIKE 'export:%' AND value IS NOT NULL")?;
        st.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?
    };
    let t = now();
    for data in values {
        if let Ok(v) = serde_json::from_slice::<Value>(&data)
            && let (Some(root), Some(path)) =
                (v.get("root").and_then(Value::as_str), v.get("path").and_then(Value::as_str))
            && let Some((rk, rel)) = ctx.place(&TeamRootId::new(root), path)
        {
            tx.execute(
                "INSERT OR IGNORE INTO export_folder (root_key, relative_path, created_at) VALUES (?1, ?2, ?3)",
                params![rk, rel, t],
            )?;
        }
    }
    tx.execute("DELETE FROM team_dirty_entity WHERE field LIKE 'x:%'", [])?;
    Ok(())
}

fn mark_team_entities(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "INSERT OR IGNORE INTO team_dirty_entity (field)
         SELECT 'group:' || id FROM album_group
         UNION ALL SELECT 'album:' || id FROM album
         UNION ALL SELECT 'smart:' || id FROM smart_album
         UNION ALL SELECT 'style:' || id FROM edit_style
         UNION ALL SELECT 'cameraLog:' || camera_model FROM camera_log_override
         UNION ALL SELECT 'x:' || root_key || ':' || relative_path FROM export_folder;",
    )?;
    Ok(())
}

fn forget_team(tx: &Transaction<'_>) -> Result<()> {
    for table in [
        "team_root",
        "team_field_clock",
        "team_entity_clock",
        "team_outbox",
        "team_cursor",
        "team_parked",
        "team_dirty_file",
        "team_dirty_entity",
    ] {
        tx.execute(&format!("DELETE FROM {table} WHERE 1"), [])?;
    }
    Ok(())
}

fn file_keys_under(base: &str, c: &Connection) -> Result<Vec<i64>> {
    let mut keys = Vec::new();
    let base_canon = TeamPath::fold_key(&TeamPath::canonical_posix_relative(base).unwrap_or_else(|| base.to_owned()));
    let mut st = c.prepare_cached("SELECT key, path FROM root")?;
    let roots: Vec<(i64, String)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<std::result::Result<_, _>>()?;
    for (rk, rpath) in roots {
        let r_canon = TeamPath::fold_key(&TeamPath::canonical_posix_relative(&rpath).unwrap_or_else(|| rpath.clone()));
        if r_canon == base_canon || TeamPath::relative_under(&rpath, base).is_some() {
            let mut fs = c.prepare_cached("SELECT key FROM file WHERE root_key = ?1")?;
            let rows = fs.query_map([rk], |r| r.get::<_, i64>(0))?.collect::<std::result::Result<Vec<_>, _>>()?;
            keys.extend(rows);
        } else if let Some(inside) = TeamPath::relative_under(base, &rpath) {
            let prefix = format!("{inside}/");
            let mut fs = c.prepare_cached("SELECT key, relative_path FROM file WHERE root_key = ?1")?;
            let mut rows = fs.query([rk])?;
            while let Some(r) = rows.next()? {
                let rel: String = r.get(1)?;
                if let Some(canon) = TeamPath::canonical_posix_relative(&rel)
                    && canon.starts_with(&prefix)
                {
                    keys.push(r.get(0)?);
                }
            }
        }
    }
    Ok(keys)
}

// ---- Public Library methods for Team Sync ------------------------------------

impl Library {
    pub fn team_membership(&self) -> Result<Option<TeamMembership>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT team_id, team_name, folder_path, device_id, author, joined_at FROM team_membership WHERE id = 1",
            )?;
            Ok(st
                .query_row([], |r| {
                    Ok(TeamMembership {
                        team_id: r.get(0)?,
                        team_name: r.get(1)?,
                        folder_path: r.get(2)?,
                        device: TeamDeviceId::new(r.get::<_, String>(3)?),
                        author: r.get(4)?,
                        joined_at: r.get(5)?,
                    })
                })
                .optional()?)
        })
    }

    pub fn join_team(&self, m: &TeamMembership) -> Result<()> {
        self.write(|tx| {
            let current: Option<String> = tx
                .query_row("SELECT team_id FROM team_membership WHERE id = 1", [], |r| r.get(0))
                .optional()?;
            if let Some(cur) = current
                && cur != m.team_id
            {
                forget_team(tx)?;
            }
            tx.execute(
                "INSERT INTO team_membership (id, team_id, team_name, folder_path, device_id, author, joined_at)
                 VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET team_name = excluded.team_name, folder_path = excluded.folder_path,
                   author = excluded.author",
                params![m.team_id, m.team_name, m.folder_path, m.device.as_str(), m.author, m.joined_at],
            )?;
            mark_team_entities(tx)?;
            Ok(())
        })
    }

    pub fn leave_team(&self) -> Result<()> {
        self.write(|tx| {
            forget_team(tx)?;
            tx.execute("DELETE FROM team_membership WHERE id = 1", [])?;
            Ok(())
        })
    }

    pub fn set_team_author(&self, author: &str) -> Result<()> {
        self.write(|tx| {
            tx.execute("UPDATE team_membership SET author = ?1 WHERE id = 1", [author])?;
            Ok(())
        })
    }

    pub fn team_roots(&self) -> Result<Vec<TeamRootState>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT id, name, anchor, immich_server_path, local_path, mapped_by, seeded_at
                 FROM team_root ORDER BY name COLLATE NOCASE",
            )?;
            let rows = st
                .query_map([], |r| {
                    let mapped_by: Option<String> = r.get(5)?;
                    Ok(TeamRootState {
                        id: TeamRootId::new(r.get::<_, String>(0)?),
                        name: r.get(1)?,
                        anchor: r.get(2)?,
                        immich_server_path: r.get(3)?,
                        local_path: r.get(4)?,
                        mapped_by: mapped_by.as_deref().and_then(TeamRootMappedBy::parse),
                        seeded_at: r.get(6)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn update_team_roots(&self, roots: &[(TeamRootId, String, Option<String>, Option<String>)]) -> Result<()> {
        self.write(|tx| {
            for (id, name, anchor, immich) in roots {
                tx.execute(
                    "INSERT INTO team_root (id, name, anchor, immich_server_path) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(id) DO UPDATE SET name = excluded.name, anchor = excluded.anchor,
                       immich_server_path = excluded.immich_server_path",
                    params![id.as_str(), name, anchor, immich],
                )?;
            }
            Ok(())
        })
    }

    pub fn map_team_root(&self, id: &TeamRootId, local_path: Option<&str>, by: TeamRootMappedBy) -> Result<()> {
        let trimmed = local_path.map(|p| if p.len() > 1 { p.trim_end_matches('/') } else { p });
        let by_str = trimmed.map(|_| by.as_str());
        self.write(|tx| {
            tx.execute(
                "UPDATE team_root SET local_path = ?1, mapped_by = ?2,
                     seeded_at = CASE WHEN local_path IS ?1 THEN seeded_at ELSE NULL END
                 WHERE id = ?3",
                params![trimmed, by_str, id.as_str()],
            )?;
            Ok(())
        })
    }

    pub fn publish_team_changes(&self) -> Result<usize> {
        let mut total = 0usize;
        loop {
            let t = now();
            let (converted, queued) = self.write(|tx| {
                let Some(mut pubr) = TeamPublisher::load(tx, t)? else {
                    tx.execute("DELETE FROM team_dirty_file WHERE 1", [])?;
                    tx.execute("DELETE FROM team_dirty_entity WHERE 1", [])?;
                    return Ok((0, 0));
                };
                let converted = pubr.publish_dirty(500, tx)?;
                pubr.save_clock(tx)?;
                Ok((converted, pubr.queued))
            })?;
            total += queued;
            if converted < 500 {
                return Ok(total);
            }
        }
    }

    pub fn seed_team_root(&self, id: &TeamRootId) -> Result<usize> {
        let candidates: Option<Vec<i64>> = self.read(|c| {
            let in_team = c
                .query_row("SELECT 1 FROM team_membership WHERE id = 1", [], |_| Ok(true))
                .optional()?
                .unwrap_or(false);
            let base: Option<String> = c
                .query_row("SELECT local_path FROM team_root WHERE id = ?1", [id.as_str()], |r| r.get(0))
                .optional()?
                .flatten();
            let (true, Some(base)) = (in_team, base) else { return Ok(None) };
            let mut st = c.prepare(
                "SELECT file_key FROM rating
                 UNION SELECT file_key FROM file_note
                 UNION SELECT file_key FROM file_edit
                 UNION SELECT file_key FROM file_tag WHERE source = 1
                 UNION SELECT file_key FROM file_bin
                 UNION SELECT file_key FROM virtual_copy
                 UNION SELECT file_key FROM edit_snapshot
                 UNION SELECT file_key FROM album_member
                 UNION SELECT file_key FROM log_detection WHERE origin = 'userPerClip'",
            )?;
            let holding: HashSet<i64> = st.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            let under = file_keys_under(&base, c)?;
            Ok(Some(under.into_iter().filter(|k| holding.contains(k)).collect()))
        })?;
        let Some(candidates) = candidates else { return Ok(0) };
        for chunk in candidates.chunks(5000) {
            self.write(|tx| {
                let mut st = tx.prepare_cached("INSERT OR IGNORE INTO team_dirty_file (file_key) VALUES (?1)")?;
                for k in chunk {
                    st.execute([k])?;
                }
                Ok(())
            })?;
        }
        self.write(mark_team_entities)?;
        let queued = self.publish_team_changes()?;
        let t = now();
        self.write(|tx| {
            tx.execute("UPDATE team_root SET seeded_at = ?1 WHERE id = ?2", params![t, id.as_str()])?;
            Ok(())
        })?;
        Ok(queued)
    }

    pub fn pending_team_operations(&self, limit: usize) -> Result<Vec<(i64, TeamOperation)>> {
        self.read(|c| {
            let mut st = c.prepare_cached("SELECT seq, operation FROM team_outbox ORDER BY seq LIMIT ?1")?;
            let mut rows = st.query([limit as i64])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                let seq: i64 = r.get(0)?;
                let data: Vec<u8> = r.get(1)?;
                if let Ok(op) = TeamOperation::decode_line(&data) {
                    out.push((seq, op));
                }
            }
            Ok(out)
        })
    }

    pub fn remove_sent_team_operations(&self, through_seq: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM team_outbox WHERE seq <= ?1", [through_seq])?;
            Ok(())
        })
    }

    pub fn team_outbox_count(&self) -> Result<usize> {
        self.read(|c| Ok(c.query_row("SELECT count(*) FROM team_outbox", [], |r| r.get::<_, i64>(0))? as usize))
    }

    pub fn team_cursors(&self) -> Result<HashMap<TeamDeviceId, u64>> {
        self.read(|c| {
            let mut st = c.prepare_cached("SELECT device_id, segment FROM team_cursor")?;
            let mut out = HashMap::new();
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let dev: String = r.get(0)?;
                let seg: i64 = r.get(1)?;
                out.insert(TeamDeviceId::new(dev), seg.max(0) as u64);
            }
            Ok(out)
        })
    }

    pub fn set_team_cursor(&self, device: &TeamDeviceId, segment: u64) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO team_cursor (device_id, segment) VALUES (?1, ?2)
                 ON CONFLICT(device_id) DO UPDATE SET segment = excluded.segment",
                params![device.as_str(), segment as i64],
            )?;
            Ok(())
        })
    }

    pub fn reset_team_cursors(&self) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM team_cursor WHERE 1", [])?;
            Ok(())
        })
    }

    pub fn team_parked_counts(&self) -> Result<BTreeMap<TeamRootId, usize>> {
        self.read(|c| {
            let mut st = c.prepare_cached("SELECT root_id, count(*) FROM team_parked GROUP BY root_id")?;
            let mut out = BTreeMap::new();
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                out.insert(TeamRootId::new(r.get::<_, String>(0)?), r.get::<_, i64>(1)? as usize);
            }
            Ok(out)
        })
    }

    pub fn file_key_watermark(&self) -> Result<i64> {
        self.read(|c| Ok(c.query_row("SELECT IFNULL(MAX(key), 0) FROM file", [], |r| r.get(0))?))
    }

    pub fn apply_team_operations(&self, operations: &[TeamOperation]) -> Result<TeamApplyReport> {
        if operations.is_empty() {
            return Ok(TeamApplyReport::default());
        }
        let mut total = TeamApplyReport::default();
        for chunk in operations.chunks(1000) {
            let mut ordered: Vec<(usize, &TeamOperation)> = chunk.iter().enumerate().collect();
            ordered.sort_by_key(|(idx, op)| (apply_order(op), *idx));
            let t = now();
            let partial = self.write(|tx| {
                let mut ctx = TeamApplyContext::load(tx, t)?;
                let mut report = TeamApplyReport::default();
                for (_, op) in ordered {
                    apply_one(op, &mut ctx, &mut report, true, t, tx)?;
                }
                if let Some(ref pubr) = ctx.publisher {
                    pubr.save_clock(tx)?;
                }
                Ok(report)
            })?;
            total.add(partial);
        }
        Ok(total)
    }

    pub fn retry_parked_team_operations(&self, waiting_only: bool) -> Result<TeamApplyReport> {
        let filter = if waiting_only {
            "AND (field LIKE 'c:%' OR field LIKE 'snap:%' OR field LIKE 'member:%')"
        } else {
            ""
        };
        let parked: Vec<(String, String, String, TeamOperation)> = self.read(|c| {
            let mut st = c.prepare(&format!(
                "SELECT root_id, path_key, field, operation FROM team_parked
                 WHERE root_id IN (SELECT id FROM team_root WHERE local_path IS NOT NULL) {filter}
                 ORDER BY stamp"
            ))?;
            let mut out = Vec::new();
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let data: Vec<u8> = r.get(3)?;
                if let Ok(op) = TeamOperation::decode_line(&data) {
                    out.push((r.get(0)?, r.get(1)?, r.get(2)?, op));
                }
            }
            Ok(out)
        })?;
        let mut total = TeamApplyReport::default();
        for chunk in parked.chunks(500) {
            let t = now();
            let partial = self.write(|tx| {
                let mut ctx = TeamApplyContext::load(tx, t)?;
                let mut report = TeamApplyReport::default();
                for (root_id, path_key, field, op) in chunk {
                    let mut single = TeamApplyReport::default();
                    apply_one(op, &mut ctx, &mut single, false, t, tx)?;
                    if single.parked == 0 {
                        tx.execute(
                            "DELETE FROM team_parked WHERE root_id = ?1 AND path_key = ?2 AND field = ?3",
                            params![root_id, path_key, field],
                        )?;
                        report.add(single);
                    } else {
                        report.parked += 1;
                    }
                }
                if let Some(ref pubr) = ctx.publisher {
                    pubr.save_clock(tx)?;
                }
                Ok(report)
            })?;
            total.add(partial);
        }
        let t = now();
        self.write(|tx| {
            let ctx = TeamApplyContext::load(tx, t)?;
            realize_export_folders(&ctx, tx)
        })?;
        Ok(total)
    }
}
