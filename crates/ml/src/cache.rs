//! Persistent `thumbs.sqlite` `ai_mask_cache` and [`CachedVisionService`].
//!
//! Stores R8 masks (with fast PackBits RLE compression), multi-instance segmentations,
//! face landmarks, 768-d feature prints, and horizon angles inside `thumbs.sqlite`,
//! gated through [`WriteGate`] and refused on network volumes (matching
//! `mirume-media::ThumbnailStore`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use mirume_fsio::write::WriteGate;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

use crate::error::{MlError, MlResult};
use crate::traits::VisionBackend;
use crate::types::{
    DetectedFaceLandmarks, FeaturePrint768, InstanceSegmentation, R8Mask, Rgba8ImageView,
    salient_region_fallback,
};

/// Default disk budget for `ai_mask_cache` inside `thumbs.sqlite` (256 MiB).
pub const DEFAULT_CACHE_MAX_BYTES: u64 = 256 * 1024 * 1024;

/// Default in-memory hot LRU entry cap for [`CachedVisionService`].
pub const DEFAULT_MEMORY_LRU_CAPACITY: usize = 64;

/// Minimum interval (ms) before a hot `get_raw` executes an `UPDATE updated_at`
/// in SQLite, avoiding write-lock contention on repeated reads.
const TOUCH_THROTTLE_MS: i64 = 60_000;

/// Cap on deferred in-memory LRU touch timestamps held between evictions.
const MAX_PENDING_TOUCHES: usize = 4096;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS ai_mask_cache (
    cache_key TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    source_hash TEXT NOT NULL,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    payload BLOB NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ai_mask_cache_updated_at ON ai_mask_cache (updated_at);
CREATE INDEX IF NOT EXISTS idx_ai_mask_cache_source_hash ON ai_mask_cache (source_hash);
";

/// Logical kind stored in `ai_mask_cache.kind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MaskKind {
    Subject,
    People,
    Instances,
    Select,
    Faces,
    FeaturePrint,
    Horizon,
}

impl MaskKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Subject => "subject",
            Self::People => "people",
            Self::Instances => "instances",
            Self::Select => "select",
            Self::Faces => "faces",
            Self::FeaturePrint => "feature_print",
            Self::Horizon => "horizon",
        }
    }
}

/// Builds a deterministic cache key from `(source_id_or_hash, orientation, kind, selection_hash)`.
pub fn build_cache_key(
    source_hash: &str,
    orientation: u8,
    kind: MaskKind,
    selection_hash: Option<&str>,
) -> String {
    match selection_hash {
        Some(sel) if !sel.is_empty() => {
            format!("v1:{}:{}:{}:{}", kind.as_str(), source_hash, orientation, sel)
        }
        _ => format!("v1:{}:{}:{}", kind.as_str(), source_hash, orientation),
    }
}

/// Computes a deterministic SHA-256 hex digest for an interactive `AiSelection` prompt.
pub fn hash_selection_prompt(
    positive_pts: &[[f32; 2]],
    negative_pts: &[[f32; 2]],
    bbox: Option<[f32; 4]>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"mirume-ai-select-v1:");
    hasher.update((positive_pts.len() as u32).to_le_bytes());
    for &[x, y] in positive_pts {
        hasher.update(canonical_f32_bits(x).to_le_bytes());
        hasher.update(canonical_f32_bits(y).to_le_bytes());
    }
    hasher.update((negative_pts.len() as u32).to_le_bytes());
    for &[x, y] in negative_pts {
        hasher.update(canonical_f32_bits(x).to_le_bytes());
        hasher.update(canonical_f32_bits(y).to_le_bytes());
    }
    match bbox {
        Some([x, y, w, h]) => {
            hasher.update([1u8]);
            for v in [x, y, w, h] {
                hasher.update(canonical_f32_bits(v).to_le_bytes());
            }
        }
        None => hasher.update([0u8]),
    }
    let digest = hasher.finalize();
    hex_lower(&digest[..16])
}

#[inline]
fn canonical_f32_bits(v: f32) -> u32 {
    let normalized = if v == 0.0 { 0.0 } else { v };
    normalized.to_bits()
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

// ---- Fast lossless R8 PackBits RLE codec -----------------------------------------

const R8_MAGIC_RAW: [u8; 4] = *b"MR8\x00";
const R8_MAGIC_RLE: [u8; 4] = *b"MR8\x01";

/// Compresses raw R8 mask pixels using PackBits RLE when smaller, or stores raw with header.
pub fn encode_r8_pixels(pixels: &[u8]) -> Vec<u8> {
    let mut rle = Vec::with_capacity((pixels.len() / 4).max(16) + 4);
    rle.extend_from_slice(&R8_MAGIC_RLE);

    let mut i = 0usize;
    let n = pixels.len();
    while i < n {
        // Measure identical run length up to 128.
        let byte = pixels[i];
        let mut run = 1usize;
        while i + run < n && run < 128 && pixels[i + run] == byte {
            run += 1;
        }
        if run >= 3 {
            // Header `0x80 | (run - 1)` followed by single repeated byte.
            rle.push(0x80 | ((run - 1) as u8));
            rle.push(byte);
            i += run;
            continue;
        }

        // Gather literal chunk up to 128 bytes until a run of >= 3 starts.
        let lit_start = i;
        let mut lit_len = 0usize;
        while i < n && lit_len < 128 {
            if i + 2 < n && pixels[i] == pixels[i + 1] && pixels[i] == pixels[i + 2] {
                break;
            }
            i += 1;
            lit_len += 1;
        }
        if lit_len > 0 {
            rle.push((lit_len - 1) as u8);
            rle.extend_from_slice(&pixels[lit_start..lit_start + lit_len]);
        }
    }

    if rle.len() < pixels.len() + 4 {
        rle
    } else {
        let mut raw = Vec::with_capacity(pixels.len() + 4);
        raw.extend_from_slice(&R8_MAGIC_RAW);
        raw.extend_from_slice(pixels);
        raw
    }
}

/// Decodes a payload produced by [`encode_r8_pixels`] back to `expected_len` R8 pixels.
pub fn decode_r8_pixels(payload: &[u8], expected_len: usize) -> MlResult<Vec<u8>> {
    if payload.len() < 4 {
        return Err(MlError::Cache("R8 cache payload truncated (missing header)".into()));
    }
    let magic = [payload[0], payload[1], payload[2], payload[3]];
    let body = &payload[4..];

    if magic == R8_MAGIC_RAW {
        if body.len() != expected_len {
            return Err(MlError::Cache(format!(
                "raw R8 payload length mismatch: expected {expected_len}, got {}",
                body.len()
            )));
        }
        return Ok(body.to_vec());
    }

    if magic != R8_MAGIC_RLE {
        return Err(MlError::Cache("unknown R8 cache payload magic".into()));
    }

    let mut out = Vec::with_capacity(expected_len);
    let mut i = 0usize;
    while i < body.len() {
        let ctrl = body[i];
        i += 1;
        if (ctrl & 0x80) != 0 {
            let run = (ctrl & 0x7F) as usize + 1;
            if i >= body.len() {
                return Err(MlError::Cache("truncated RLE run in R8 cache payload".into()));
            }
            let val = body[i];
            i += 1;
            if out.len() + run > expected_len {
                return Err(MlError::Cache("RLE run overflows expected R8 mask size".into()));
            }
            out.resize(out.len() + run, val);
        } else {
            let lit = ctrl as usize + 1;
            if i + lit > body.len() {
                return Err(MlError::Cache("truncated RLE literal in R8 cache payload".into()));
            }
            if out.len() + lit > expected_len {
                return Err(MlError::Cache("RLE literal overflows expected R8 mask size".into()));
            }
            out.extend_from_slice(&body[i..i + lit]);
            i += lit;
        }
    }

    if out.len() != expected_len {
        return Err(MlError::Cache(format!(
            "decoded R8 payload length mismatch: expected {expected_len}, got {}",
            out.len()
        )));
    }
    Ok(out)
}

// Compact binary codec for `InstanceSegmentation` (so multi-instance caches are tiny and < 0.5 ms).
const INST_MAGIC: [u8; 4] = *b"MIS1";

fn encode_instances(seg: &InstanceSegmentation) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&INST_MAGIC);
    out.extend_from_slice(&(seg.instances.len() as u32).to_le_bytes());
    for inst in &seg.instances {
        let encoded_mask = encode_r8_pixels(&inst.mask.pixels);
        out.extend_from_slice(&inst.id.to_le_bytes());
        out.extend_from_slice(&inst.mask.width.to_le_bytes());
        out.extend_from_slice(&inst.mask.height.to_le_bytes());
        out.extend_from_slice(&(encoded_mask.len() as u32).to_le_bytes());
        out.extend_from_slice(&encoded_mask);
    }
    out
}

fn decode_instances(payload: &[u8], width: u32, height: u32) -> MlResult<InstanceSegmentation> {
    if payload.len() < 8 || payload[..4] != INST_MAGIC {
        return Err(MlError::Cache("invalid instance segmentation cache payload".into()));
    }
    let count = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]) as usize;
    let mut pos = 8usize;
    let mut masks = Vec::with_capacity(count);

    for _ in 0..count {
        if pos + 16 > payload.len() {
            return Err(MlError::Cache("truncated instance header in cache payload".into()));
        }
        let id = u32::from_le_bytes([payload[pos], payload[pos + 1], payload[pos + 2], payload[pos + 3]]);
        let mw = u32::from_le_bytes([payload[pos + 4], payload[pos + 5], payload[pos + 6], payload[pos + 7]]);
        let mh = u32::from_le_bytes([payload[pos + 8], payload[pos + 9], payload[pos + 10], payload[pos + 11]]);
        let len = u32::from_le_bytes([payload[pos + 12], payload[pos + 13], payload[pos + 14], payload[pos + 15]]) as usize;
        pos += 16;
        if pos + len > payload.len() {
            return Err(MlError::Cache("truncated instance mask bytes in cache payload".into()));
        }
        let expected = (mw as usize)
            .checked_mul(mh as usize)
            .ok_or_else(|| MlError::Cache("cached instance mask dimensions overflow".into()))?;
        let pixels = decode_r8_pixels(&payload[pos..pos + len], expected)?;
        pos += len;
        masks.push((id, R8Mask { width: mw, height: mh, pixels }));
    }

    Ok(InstanceSegmentation::from_masks(width, height, masks))
}

// ---- Persistent SQLite cache (`thumbs.sqlite` `ai_mask_cache`) -------------------

struct CacheState {
    conn: Connection,
    pending_touches: HashMap<String, i64>,
}

/// Persistent SQLite cache (`ai_mask_cache` table inside `thumbs.sqlite`) with
/// [`WriteGate`] enforcement and byte-budget LRU eviction.
pub struct AiMaskCache {
    state: Mutex<CacheState>,
    path: Option<PathBuf>,
    max_bytes: u64,
    total_payload_bytes: AtomicU64,
    clock: AtomicI64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn unix_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(i64::MAX as u128) as i64)
}

fn configure_connection(conn: &Connection, on_disk: bool) -> MlResult<()> {
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "cache_size", -16_000)?;
    if on_disk {
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "wal_autocheckpoint", 10_000)?;
    }
    conn.set_prepared_statement_cache_capacity(32);
    Ok(())
}

impl AiMaskCache {
    /// Opens or initializes the `ai_mask_cache` table inside `thumbs.sqlite` at `path`
    /// with the default 256 MiB byte budget.
    pub fn open(path: &Path, gate: &WriteGate) -> MlResult<Self> {
        Self::open_with_budget(path, gate, DEFAULT_CACHE_MAX_BYTES)
    }

    /// Opens or initializes `ai_mask_cache` inside `thumbs.sqlite` at `path` with a
    /// custom maximum payload budget in bytes. Refused unless `gate` allows `path`
    /// (and its `-wal`/`-shm` siblings) and the volume is local.
    pub fn open_with_budget(path: &Path, gate: &WriteGate, max_bytes: u64) -> MlResult<Self> {
        let checked = gate.check(path).map_err(|e| MlError::WriteRefused(e.to_string()))?;
        let dir = checked.parent().unwrap_or(&checked);
        if let Ok(vol) = mirume_fsio::probe(dir)
            && !vol.is_local
        {
            return Err(MlError::NetworkVolume(checked));
        }
        for suffix in ["-wal", "-shm"] {
            let mut sibling = checked.clone().into_os_string();
            sibling.push(suffix);
            gate.check(Path::new(&sibling))
                .map_err(|e| MlError::WriteRefused(e.to_string()))?;
        }

        let conn = Connection::open(&checked)?;
        configure_connection(&conn, true)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(SCHEMA)?;
        let (initial_bytes, max_ts): (i64, i64) = conn.query_row(
            "SELECT COALESCE(SUM(length(payload)), 0), COALESCE(MAX(updated_at), 0) FROM ai_mask_cache",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;

        Ok(Self {
            state: Mutex::new(CacheState { conn, pending_touches: HashMap::new() }),
            path: Some(checked),
            max_bytes,
            total_payload_bytes: AtomicU64::new(initial_bytes.max(0) as u64),
            clock: AtomicI64::new(max_ts.max(unix_millis())),
        })
    }

    /// Opens an in-memory SQLite `ai_mask_cache` for unit and integration tests.
    pub fn open_in_memory() -> MlResult<Self> {
        Self::open_in_memory_with_budget(DEFAULT_CACHE_MAX_BYTES)
    }

    /// Opens an in-memory SQLite `ai_mask_cache` with a custom byte budget.
    pub fn open_in_memory_with_budget(max_bytes: u64) -> MlResult<Self> {
        let conn = Connection::open_in_memory()?;
        configure_connection(&conn, false)?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self {
            state: Mutex::new(CacheState { conn, pending_touches: HashMap::new() }),
            path: None,
            max_bytes,
            total_payload_bytes: AtomicU64::new(0),
            clock: AtomicI64::new(unix_millis()),
        })
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// Strictly monotonic LRU timestamp (unix ms or previous + 1).
    fn next_timestamp(&self) -> i64 {
        let now = unix_millis();
        match self
            .clock
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |prev| Some(now.max(prev + 1)))
        {
            Ok(prev) => now.max(prev + 1),
            Err(prev) => now.max(prev + 1),
        }
    }

    /// Upserts a raw cache row and enforces the byte-budget LRU cap.
    fn put_raw(
        &self,
        cache_key: &str,
        kind: MaskKind,
        source_hash: &str,
        width: u32,
        height: u32,
        payload: &[u8],
    ) -> MlResult<()> {
        let ts = self.next_timestamp();
        let mut state = lock(&self.state);
        let CacheState { conn, pending_touches } = &mut *state;
        let tx = conn.transaction()?;
        let old_len: u64 = tx
            .prepare_cached("SELECT length(payload) FROM ai_mask_cache WHERE cache_key = ?1")?
            .query_row(params![cache_key], |r| r.get::<_, i64>(0))
            .optional()?
            .unwrap_or(0)
            .max(0) as u64;
        {
            let mut st = tx.prepare_cached(
                "INSERT INTO ai_mask_cache (cache_key, kind, source_hash, width, height, payload, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(cache_key) DO UPDATE SET
                    kind = excluded.kind,
                    source_hash = excluded.source_hash,
                    width = excluded.width,
                    height = excluded.height,
                    payload = excluded.payload,
                    updated_at = excluded.updated_at",
            )?;
            st.execute(params![
                cache_key,
                kind.as_str(),
                source_hash,
                width as i64,
                height as i64,
                payload,
                ts
            ])?;
        }
        let mut running_total = self
            .total_payload_bytes
            .load(Ordering::Acquire)
            .saturating_sub(old_len)
            .saturating_add(payload.len() as u64);
        let flushed_touches = evict_lru_in_tx(
            &tx,
            self.max_bytes,
            cache_key,
            &mut running_total,
            pending_touches,
        )?;
        tx.commit()?;
        self.total_payload_bytes.store(running_total, Ordering::Release);
        if flushed_touches {
            pending_touches.clear();
        } else {
            pending_touches.remove(cache_key);
        }
        Ok(())
    }

    /// Fetches a raw cache row and throttles `updated_at` writes to once per 60 seconds
    /// per entry so hot cache reads never acquire a SQLite write lock.
    fn get_raw(&self, cache_key: &str, expected_kind: MaskKind) -> MlResult<Option<(u32, u32, Vec<u8>)>> {
        let mut state = lock(&self.state);
        let row: Option<(i64, i64, Vec<u8>, i64)> = {
            let mut st = state.conn.prepare_cached(
                "SELECT width, height, payload, updated_at FROM ai_mask_cache WHERE cache_key = ?1 AND kind = ?2",
            )?;
            st.query_row(params![cache_key, expected_kind.as_str()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?
        };

        let Some((w, h, payload, existing_updated_at)) = row else {
            return Ok(None);
        };
        let now_ms = unix_millis();
        if now_ms.saturating_sub(existing_updated_at) > TOUCH_THROTTLE_MS {
            let ts = self.next_timestamp();
            {
                let mut touch = state.conn.prepare_cached(
                    "UPDATE ai_mask_cache SET updated_at = ?1 WHERE cache_key = ?2",
                )?;
                let _ = touch.execute(params![ts, cache_key]);
            }
            state.pending_touches.remove(cache_key);
        } else {
            let ts = self.next_timestamp();
            if state.pending_touches.len() >= MAX_PENDING_TOUCHES
                && !state.pending_touches.contains_key(cache_key)
            {
                state.pending_touches.clear();
            }
            state.pending_touches.insert(cache_key.to_owned(), ts);
        }

        let width = u32::try_from(w).map_err(|_| MlError::Cache("negative cached width".into()))?;
        let height = u32::try_from(h).map_err(|_| MlError::Cache("negative cached height".into()))?;
        Ok(Some((width, height, payload)))
    }

    /// Stores an `R8Mask` under `cache_key`.
    pub fn put_mask(
        &self,
        cache_key: &str,
        kind: MaskKind,
        source_hash: &str,
        mask: &R8Mask,
    ) -> MlResult<()> {
        let payload = encode_r8_pixels(&mask.pixels);
        self.put_raw(cache_key, kind, source_hash, mask.width, mask.height, &payload)
    }

    /// Retrieves a cached `R8Mask` by `cache_key`.
    pub fn get_mask(&self, cache_key: &str, kind: MaskKind) -> MlResult<Option<R8Mask>> {
        let Some((width, height, payload)) = self.get_raw(cache_key, kind)? else {
            return Ok(None);
        };
        let expected = (width as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| MlError::Cache("cached mask dimensions overflow".into()))?;
        let pixels = decode_r8_pixels(&payload, expected)?;
        Ok(Some(R8Mask { width, height, pixels }))
    }

    /// Stores a multi-instance foreground segmentation under `cache_key`.
    pub fn put_instances(
        &self,
        cache_key: &str,
        source_hash: &str,
        seg: &InstanceSegmentation,
    ) -> MlResult<()> {
        let payload = encode_instances(seg);
        self.put_raw(cache_key, MaskKind::Instances, source_hash, seg.width, seg.height, &payload)
    }

    /// Retrieves a cached [`InstanceSegmentation`].
    pub fn get_instances(&self, cache_key: &str) -> MlResult<Option<InstanceSegmentation>> {
        let Some((width, height, payload)) = self.get_raw(cache_key, MaskKind::Instances)? else {
            return Ok(None);
        };
        Ok(Some(decode_instances(&payload, width, height)?))
    }

    /// Stores detected face landmarks (JSON payload) under `cache_key`.
    pub fn put_faces(
        &self,
        cache_key: &str,
        source_hash: &str,
        width: u32,
        height: u32,
        faces: &[DetectedFaceLandmarks],
    ) -> MlResult<()> {
        let payload = serde_json::to_vec(faces)?;
        self.put_raw(cache_key, MaskKind::Faces, source_hash, width, height, &payload)
    }

    /// Retrieves cached face landmarks.
    pub fn get_faces(&self, cache_key: &str) -> MlResult<Option<Vec<DetectedFaceLandmarks>>> {
        let Some((_, _, payload)) = self.get_raw(cache_key, MaskKind::Faces)? else {
            return Ok(None);
        };
        let faces: Vec<DetectedFaceLandmarks> = serde_json::from_slice(&payload)?;
        Ok(Some(faces))
    }

    /// Stores a 768-d feature print under `cache_key`.
    pub fn put_feature_print(
        &self,
        cache_key: &str,
        source_hash: &str,
        fp: &FeaturePrint768,
    ) -> MlResult<()> {
        let payload = serde_json::to_vec(fp)?;
        self.put_raw(cache_key, MaskKind::FeaturePrint, source_hash, 768, 1, &payload)
    }

    /// Retrieves a cached 768-d feature print.
    pub fn get_feature_print(&self, cache_key: &str) -> MlResult<Option<FeaturePrint768>> {
        let Some((_, _, payload)) = self.get_raw(cache_key, MaskKind::FeaturePrint)? else {
            return Ok(None);
        };
        let fp: FeaturePrint768 = serde_json::from_slice(&payload)?;
        Ok(Some(fp))
    }

    /// Stores a horizon angle result (`Option<f64>`) under `cache_key`.
    pub fn put_horizon(
        &self,
        cache_key: &str,
        source_hash: &str,
        angle_deg: Option<f64>,
    ) -> MlResult<()> {
        let payload = serde_json::to_vec(&angle_deg)?;
        self.put_raw(cache_key, MaskKind::Horizon, source_hash, 0, 0, &payload)
    }

    /// Retrieves a cached horizon angle result (`Some(None)` means "cached: no horizon found").
    pub fn get_horizon(&self, cache_key: &str) -> MlResult<Option<Option<f64>>> {
        let Some((_, _, payload)) = self.get_raw(cache_key, MaskKind::Horizon)? else {
            return Ok(None);
        };
        let angle: Option<f64> = serde_json::from_slice(&payload)?;
        Ok(Some(angle))
    }

    /// Deletes all cached entries for a given `source_hash`.
    pub fn remove_for_source(&self, source_hash: &str) -> MlResult<usize> {
        let mut state = lock(&self.state);
        let tx = state.conn.transaction()?;
        let removed_bytes: u64 = tx
            .prepare_cached(
                "SELECT COALESCE(SUM(length(payload)), 0) FROM ai_mask_cache WHERE source_hash = ?1",
            )?
            .query_row(params![source_hash], |r| r.get::<_, i64>(0))?
            .max(0) as u64;
        let deleted = tx.execute(
            "DELETE FROM ai_mask_cache WHERE source_hash = ?1",
            params![source_hash],
        )?;
        tx.commit()?;
        if removed_bytes > 0 {
            let _ = self.total_payload_bytes.try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                Some(cur.saturating_sub(removed_bytes))
            });
        }
        state.pending_touches.clear();
        Ok(deleted)
    }

    /// Removes every entry from `ai_mask_cache`.
    pub fn clear(&self) -> MlResult<usize> {
        let mut state = lock(&self.state);
        let deleted = state.conn.execute("DELETE FROM ai_mask_cache", [])?;
        self.total_payload_bytes.store(0, Ordering::Release);
        state.pending_touches.clear();
        Ok(deleted)
    }

    /// Total number of cached entries currently stored in SQLite.
    pub fn count(&self) -> MlResult<usize> {
        let state = lock(&self.state);
        let n: i64 = state.conn.query_row("SELECT COUNT(*) FROM ai_mask_cache", [], |r| r.get(0))?;
        Ok(n.max(0) as usize)
    }

    /// Total compressed payload bytes currently stored in `ai_mask_cache` (O(1) atomic counter).
    pub fn total_bytes(&self) -> MlResult<u64> {
        Ok(self.total_payload_bytes.load(Ordering::Acquire))
    }
}

fn evict_lru_in_tx(
    tx: &rusqlite::Transaction<'_>,
    max_bytes: u64,
    keep_key: &str,
    total_bytes: &mut u64,
    pending_touches: &HashMap<String, i64>,
) -> MlResult<bool> {
    if *total_bytes <= max_bytes {
        return Ok(false);
    }

    // Flush deferred hot-read LRU timestamps inside this eviction transaction so
    // recently-read entries are never evicted ahead of colder rows.
    if !pending_touches.is_empty() {
        let mut touch = tx.prepare_cached(
            "UPDATE ai_mask_cache SET updated_at = ?1 WHERE cache_key = ?2 AND updated_at < ?1",
        )?;
        for (key, &ts) in pending_touches {
            if key != keep_key {
                let _ = touch.execute(params![ts, key]);
            }
        }
    }

    let mut del = tx.prepare_cached("DELETE FROM ai_mask_cache WHERE cache_key = ?1")?;
    while *total_bytes > max_bytes {
        let candidates: Vec<(String, u64)> = {
            let mut st = tx.prepare_cached(
                "SELECT cache_key, length(payload) FROM ai_mask_cache
                 WHERE cache_key != ?1
                 ORDER BY updated_at ASC
                 LIMIT 256",
            )?;
            st.query_map(params![keep_key], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?.max(0) as u64))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
        };
        if candidates.is_empty() {
            break;
        }
        for (key, size) in candidates {
            if *total_bytes <= max_bytes {
                break;
            }
            del.execute(params![key])?;
            *total_bytes = total_bytes.saturating_sub(size);
        }
    }
    Ok(true)
}

// ---- CachedVisionService (hot in-memory LRU + SQLite cache + VisionBackend) ------

#[derive(Clone)]
enum HotValue {
    Mask(R8Mask),
    Instances(InstanceSegmentation),
    Faces(Vec<DetectedFaceLandmarks>),
    FeaturePrint(Box<FeaturePrint768>),
    Horizon(Option<f64>),
}

struct HotEntry {
    source_hash: String,
    value: HotValue,
    last_use: u64,
}

struct HotLru {
    entries: HashMap<String, HotEntry>,
    capacity: usize,
    tick: u64,
}

impl HotLru {
    fn new(capacity: usize) -> Self {
        Self { entries: HashMap::new(), capacity: capacity.max(1), tick: 0 }
    }

    fn get(&mut self, key: &str) -> Option<HotValue> {
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        let entry = self.entries.get_mut(key)?;
        entry.last_use = tick;
        Some(entry.value.clone())
    }

    fn insert(&mut self, key: String, source_hash: String, value: HotValue) {
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        self.entries.insert(key, HotEntry { source_hash, value, last_use: tick });
        while self.entries.len() > self.capacity {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_use)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                self.entries.remove(&k);
            } else {
                break;
            }
        }
    }

    fn remove_for_source(&mut self, source_hash: &str) {
        self.entries.retain(|_, v| v.source_hash != source_hash);
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Cache hit/miss diagnostics for [`CachedVisionService`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VisionCacheStats {
    pub memory_hits: u64,
    pub sqlite_hits: u64,
    pub provider_calls: u64,
}

/// Combines a [`VisionBackend`], a persistent [`AiMaskCache`] (`thumbs.sqlite`), and
/// a hot in-memory LRU cache so switching between photos rehydrates AI masks in `< 0.5 ms`
/// without re-running neural inference.
pub struct CachedVisionService {
    backend: VisionBackend,
    cache: AiMaskCache,
    hot: Mutex<HotLru>,
    memory_hits: AtomicU64,
    sqlite_hits: AtomicU64,
    provider_calls: AtomicU64,
}

impl CachedVisionService {
    pub fn new(backend: VisionBackend, cache: AiMaskCache) -> Self {
        Self::with_memory_capacity(backend, cache, DEFAULT_MEMORY_LRU_CAPACITY)
    }

    pub fn with_memory_capacity(
        backend: VisionBackend,
        cache: AiMaskCache,
        memory_capacity: usize,
    ) -> Self {
        Self {
            backend,
            cache,
            hot: Mutex::new(HotLru::new(memory_capacity)),
            memory_hits: AtomicU64::new(0),
            sqlite_hits: AtomicU64::new(0),
            provider_calls: AtomicU64::new(0),
        }
    }

    pub fn backend(&self) -> &VisionBackend {
        &self.backend
    }

    pub fn cache(&self) -> &AiMaskCache {
        &self.cache
    }

    pub fn stats(&self) -> VisionCacheStats {
        VisionCacheStats {
            memory_hits: self.memory_hits.load(Ordering::Relaxed),
            sqlite_hits: self.sqlite_hits.load(Ordering::Relaxed),
            provider_calls: self.provider_calls.load(Ordering::Relaxed),
        }
    }

    /// Evicts the hot in-memory LRU without touching SQLite.
    pub fn clear_memory_cache(&self) {
        lock(&self.hot).clear();
    }

    /// Invalidates all cached artifacts for `source_hash` in both memory and SQLite.
    pub fn invalidate_source(&self, source_hash: &str) -> MlResult<usize> {
        lock(&self.hot).remove_for_source(source_hash);
        self.cache.remove_for_source(source_hash)
    }

    pub fn segment_subject(
        &self,
        source_hash: &str,
        orientation: u8,
        img: &Rgba8ImageView<'_>,
    ) -> MlResult<R8Mask> {
        let key = build_cache_key(source_hash, orientation, MaskKind::Subject, None);
        if let Some(HotValue::Mask(mask)) = lock(&self.hot).get(&key) {
            self.memory_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(mask);
        }
        if let Some(mask) = self.cache.get_mask(&key, MaskKind::Subject)? {
            self.sqlite_hits.fetch_add(1, Ordering::Relaxed);
            lock(&self.hot).insert(key, source_hash.to_owned(), HotValue::Mask(mask.clone()));
            return Ok(mask);
        }
        self.provider_calls.fetch_add(1, Ordering::Relaxed);
        let mask = self.backend.segment_subject(img)?;
        self.cache.put_mask(&key, MaskKind::Subject, source_hash, &mask)?;
        lock(&self.hot).insert(key, source_hash.to_owned(), HotValue::Mask(mask.clone()));
        Ok(mask)
    }

    pub fn segment_people(
        &self,
        source_hash: &str,
        orientation: u8,
        img: &Rgba8ImageView<'_>,
    ) -> MlResult<R8Mask> {
        let key = build_cache_key(source_hash, orientation, MaskKind::People, None);
        if let Some(HotValue::Mask(mask)) = lock(&self.hot).get(&key) {
            self.memory_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(mask);
        }
        if let Some(mask) = self.cache.get_mask(&key, MaskKind::People)? {
            self.sqlite_hits.fetch_add(1, Ordering::Relaxed);
            lock(&self.hot).insert(key, source_hash.to_owned(), HotValue::Mask(mask.clone()));
            return Ok(mask);
        }
        self.provider_calls.fetch_add(1, Ordering::Relaxed);
        let mask = self.backend.segment_people(img)?;
        self.cache.put_mask(&key, MaskKind::People, source_hash, &mask)?;
        lock(&self.hot).insert(key, source_hash.to_owned(), HotValue::Mask(mask.clone()));
        Ok(mask)
    }

    pub fn segment_instances(
        &self,
        source_hash: &str,
        orientation: u8,
        img: &Rgba8ImageView<'_>,
    ) -> MlResult<InstanceSegmentation> {
        let key = build_cache_key(source_hash, orientation, MaskKind::Instances, None);
        if let Some(HotValue::Instances(seg)) = lock(&self.hot).get(&key) {
            self.memory_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(seg);
        }
        if let Some(seg) = self.cache.get_instances(&key)? {
            self.sqlite_hits.fetch_add(1, Ordering::Relaxed);
            lock(&self.hot).insert(key, source_hash.to_owned(), HotValue::Instances(seg.clone()));
            return Ok(seg);
        }
        self.provider_calls.fetch_add(1, Ordering::Relaxed);
        let seg = self.backend.segment_instances(img)?;
        self.cache.put_instances(&key, source_hash, &seg)?;
        lock(&self.hot).insert(key, source_hash.to_owned(), HotValue::Instances(seg.clone()));
        Ok(seg)
    }

    /// Resolves an interactive `AiSelection` prompt.
    ///
    /// First checks the exact selection cache key; on a miss, rehydrates cached
    /// `segment_instances` so subsequent click-to-select edits resolve instantaneously
    /// without re-running Vision inference!
    pub fn segment_selection(
        &self,
        source_hash: &str,
        orientation: u8,
        img: &Rgba8ImageView<'_>,
        positive_pts: &[[f32; 2]],
        negative_pts: &[[f32; 2]],
        bbox: Option<[f32; 4]>,
    ) -> MlResult<R8Mask> {
        let sel_hash = hash_selection_prompt(positive_pts, negative_pts, bbox);
        let key = build_cache_key(source_hash, orientation, MaskKind::Select, Some(&sel_hash));
        if let Some(HotValue::Mask(mask)) = lock(&self.hot).get(&key) {
            self.memory_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(mask);
        }
        if let Some(mask) = self.cache.get_mask(&key, MaskKind::Select)? {
            self.sqlite_hits.fetch_add(1, Ordering::Relaxed);
            lock(&self.hot).insert(key, source_hash.to_owned(), HotValue::Mask(mask.clone()));
            return Ok(mask);
        }

        // Reuse cached per-instance segmentation so multiple clicks on one photo
        // run neural inference at most once.
        let instances = self.segment_instances(source_hash, orientation, img)?;
        let mask = match instances.select_with_prompts(positive_pts, negative_pts, bbox) {
            Some(m) => m,
            None => salient_region_fallback(img, positive_pts, negative_pts, bbox)?,
        };
        self.cache.put_mask(&key, MaskKind::Select, source_hash, &mask)?;
        lock(&self.hot).insert(key, source_hash.to_owned(), HotValue::Mask(mask.clone()));
        Ok(mask)
    }

    pub fn detect_faces(
        &self,
        source_hash: &str,
        orientation: u8,
        img: &Rgba8ImageView<'_>,
    ) -> MlResult<Vec<DetectedFaceLandmarks>> {
        let key = build_cache_key(source_hash, orientation, MaskKind::Faces, None);
        if let Some(HotValue::Faces(faces)) = lock(&self.hot).get(&key) {
            self.memory_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(faces);
        }
        if let Some(faces) = self.cache.get_faces(&key)? {
            self.sqlite_hits.fetch_add(1, Ordering::Relaxed);
            lock(&self.hot).insert(key, source_hash.to_owned(), HotValue::Faces(faces.clone()));
            return Ok(faces);
        }
        self.provider_calls.fetch_add(1, Ordering::Relaxed);
        let faces = self.backend.detect_faces(img)?;
        self.cache.put_faces(&key, source_hash, img.width, img.height, &faces)?;
        lock(&self.hot).insert(key, source_hash.to_owned(), HotValue::Faces(faces.clone()));
        Ok(faces)
    }

    pub fn extract_feature_print(
        &self,
        source_hash: &str,
        orientation: u8,
        img: &Rgba8ImageView<'_>,
    ) -> MlResult<FeaturePrint768> {
        let key = build_cache_key(source_hash, orientation, MaskKind::FeaturePrint, None);
        if let Some(HotValue::FeaturePrint(fp)) = lock(&self.hot).get(&key) {
            self.memory_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(*fp);
        }
        if let Some(fp) = self.cache.get_feature_print(&key)? {
            self.sqlite_hits.fetch_add(1, Ordering::Relaxed);
            lock(&self.hot).insert(
                key,
                source_hash.to_owned(),
                HotValue::FeaturePrint(Box::new(fp.clone())),
            );
            return Ok(fp);
        }
        self.provider_calls.fetch_add(1, Ordering::Relaxed);
        let fp = self.backend.extract_feature_print(img)?;
        self.cache.put_feature_print(&key, source_hash, &fp)?;
        lock(&self.hot).insert(
            key,
            source_hash.to_owned(),
            HotValue::FeaturePrint(Box::new(fp.clone())),
        );
        Ok(fp)
    }

    pub fn detect_horizon_angle_deg(
        &self,
        source_hash: &str,
        orientation: u8,
        img: &Rgba8ImageView<'_>,
    ) -> MlResult<Option<f64>> {
        let key = build_cache_key(source_hash, orientation, MaskKind::Horizon, None);
        if let Some(HotValue::Horizon(angle)) = lock(&self.hot).get(&key) {
            self.memory_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(angle);
        }
        if let Some(angle) = self.cache.get_horizon(&key)? {
            self.sqlite_hits.fetch_add(1, Ordering::Relaxed);
            lock(&self.hot).insert(key, source_hash.to_owned(), HotValue::Horizon(angle));
            return Ok(angle);
        }
        self.provider_calls.fetch_add(1, Ordering::Relaxed);
        let angle = self.backend.detect_horizon_angle_deg(img)?;
        self.cache.put_horizon(&key, source_hash, angle)?;
        lock(&self.hot).insert(key, source_hash.to_owned(), HotValue::Horizon(angle));
        Ok(angle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttled_updated_at_touch_and_atomic_payload_byte_tracking() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("own");
        std::fs::create_dir_all(&own).unwrap();
        let gate = WriteGate::new();
        gate.allow(&own).unwrap();
        let db_path = own.join("thumbs.sqlite");

        let cache = AiMaskCache::open(&db_path, &gate).unwrap();
        let k1 = build_cache_key("src-1", 1, MaskKind::Subject, None);
        let k2 = build_cache_key("src-2", 1, MaskKind::Subject, None);

        let mask1 = R8Mask::filled(16, 16, 200);
        let mask2 = R8Mask::new(16, 16, (0..256).map(|i| (i * 73 % 256) as u8).collect()).unwrap();

        cache.put_mask(&k1, MaskKind::Subject, "src-1", &mask1).unwrap();
        cache.put_mask(&k2, MaskKind::Subject, "src-2", &mask2).unwrap();

        let sql_sum = |c: &AiMaskCache| -> u64 {
            let st = lock(&c.state);
            let n: i64 = st
                .conn
                .query_row("SELECT COALESCE(SUM(length(payload)), 0) FROM ai_mask_cache", [], |r| r.get(0))
                .unwrap();
            n as u64
        };
        let get_updated_at = |c: &AiMaskCache, key: &str| -> i64 {
            let st = lock(&c.state);
            st.conn
                .query_row("SELECT updated_at FROM ai_mask_cache WHERE cache_key = ?1", [key], |r| r.get(0))
                .unwrap()
        };

        // Atomic total_payload_bytes matches SQLite sum on insert.
        assert_eq!(cache.total_bytes().unwrap(), sql_sum(&cache));
        assert!(cache.total_bytes().unwrap() > 0);

        // Hot read within 60 seconds must NOT execute an UPDATE on updated_at in SQLite.
        let initial_ts = get_updated_at(&cache, &k1);
        assert!(cache.get_mask(&k1, MaskKind::Subject).unwrap().is_some());
        assert_eq!(
            get_updated_at(&cache, &k1),
            initial_ts,
            "hot read within 60s must not write updated_at to SQLite"
        );

        // Backdate updated_at by 120 seconds; next read MUST refresh updated_at in SQLite.
        let stale_ts = unix_millis() - 120_000;
        {
            let st = lock(&cache.state);
            st.conn
                .execute("UPDATE ai_mask_cache SET updated_at = ?1 WHERE cache_key = ?2", params![stale_ts, &k1])
                .unwrap();
        }
        assert!(cache.get_mask(&k1, MaskKind::Subject).unwrap().is_some());
        assert!(
            get_updated_at(&cache, &k1) > stale_ts + 60_000,
            "stale read (> 60s old) must refresh updated_at in SQLite"
        );

        // Overwrite existing key with larger payload -> atomic counter stays exact.
        cache.put_mask(&k1, MaskKind::Subject, "src-1", &mask2).unwrap();
        assert_eq!(cache.total_bytes().unwrap(), sql_sum(&cache));

        // Reopen initializes AtomicU64 from SQLite accurately.
        let expected_bytes = cache.total_bytes().unwrap();
        drop(cache);
        let reopened = AiMaskCache::open(&db_path, &gate).unwrap();
        assert_eq!(reopened.total_bytes().unwrap(), expected_bytes);
        assert_eq!(reopened.total_bytes().unwrap(), sql_sum(&reopened));

        // remove_for_source updates AtomicU64 accurately.
        assert_eq!(reopened.remove_for_source("src-1").unwrap(), 1);
        assert_eq!(reopened.total_bytes().unwrap(), sql_sum(&reopened));

        // clear resets AtomicU64 to 0.
        reopened.clear().unwrap();
        assert_eq!(reopened.total_bytes().unwrap(), 0);
        assert_eq!(sql_sum(&reopened), 0);
    }
}
