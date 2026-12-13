//! Duplicate detection queries (`Duplicates`), mirroring `Sources/MirumeDB/Duplicates.swift`.
//!
//! Uses size-collision narrowing (`unhashed_duplicate_candidates`) so only files
//! sharing a byte length ever pay for partial content hashing, then groups
//! present displayable media sharing `(hash_algo_version, content_hash)`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use mirume_core::MediaKind;
use rusqlite::{params, params_from_iter};

use crate::{Library, Result, kind_from_text};

#[derive(Clone, Debug, PartialEq)]
pub struct DuplicateFile {
    pub file_key: i64,
    pub id: String,
    pub path: PathBuf,
    pub filename: String,
    pub size: u64,
    pub kind: MediaKind,
    pub stars: Option<u8>,
    pub is_rejected: bool,
    pub label: Option<String>,
    pub first_seen_at: f64,
    pub root_key: i64,
    pub volume_id: String,
    pub is_hashed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DuplicateGroup {
    pub id: String,
    pub files: Vec<DuplicateFile>,
}

impl DuplicateGroup {
    /// Suggests which copy to keep: a lone rated copy wins; otherwise the
    /// earliest `first_seen_at` among rated copies (or all copies if none are rated).
    pub fn suggested_keep(&self) -> Option<i64> {
        let rated: Vec<&DuplicateFile> = self
            .files
            .iter()
            .filter(|f| f.stars.is_some() || f.is_rejected)
            .collect();
        if rated.len() == 1 {
            return Some(rated[0].file_key);
        }
        let pool: Vec<&DuplicateFile> = if rated.is_empty() { self.files.iter().collect() } else { rated };
        pool.into_iter()
            .min_by(|a, b| a.first_seen_at.total_cmp(&b.first_seen_at).then_with(|| a.file_key.cmp(&b.file_key)))
            .map(|f| f.file_key)
    }

    /// Bytes recoverable by removing every copy except one.
    pub fn redundant_bytes(&self) -> u64 {
        let Some(first) = self.files.first() else {
            return 0;
        };
        first.size.saturating_mul(self.files.len().saturating_sub(1) as u64)
    }
}

const DUPLICATE_KINDS: &str = "'photo', 'raw', 'video'";

impl Library {
    /// Present displayable files sharing a byte length with at least one other
    /// file that do not yet carry a `content_hash`.
    pub fn unhashed_duplicate_candidates(&self) -> Result<Vec<DuplicateFile>> {
        self.read(|c| {
            let sql = format!(
                "SELECT f.key, f.id, f.root_key, f.volume_id, f.relative_path, f.filename,
                        f.size, f.kind, f.first_seen_at, f.content_hash, f.hash_algo_version,
                        rt.path, r.stars, COALESCE(r.is_rejected, 0), r.label
                 FROM file f
                 JOIN root rt ON rt.key = f.root_key
                 LEFT JOIN rating r ON r.file_key = f.key
                 WHERE f.missing_since IS NULL AND f.size > 0
                   AND f.kind IN ({DUPLICATE_KINDS})
                   AND f.content_hash IS NULL
                   AND f.size IN (
                       SELECT size FROM file
                       WHERE missing_since IS NULL AND size > 0 AND kind IN ({DUPLICATE_KINDS})
                       GROUP BY size HAVING COUNT(*) > 1
                   )
                 ORDER BY f.size, f.first_seen_at, f.key"
            );
            let mut st = c.prepare(&sql)?;
            let rows = st.query_map([], duplicate_file_from_row)?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    /// Every set of two or more present displayable files sharing `(hash_algo_version, content_hash)`.
    pub fn duplicate_groups(&self) -> Result<Vec<DuplicateGroup>> {
        let pairs: Vec<(String, DuplicateFile)> = self.read(|c| {
            let sql = format!(
                "SELECT f.key, f.id, f.root_key, f.volume_id, f.relative_path, f.filename,
                        f.size, f.kind, f.first_seen_at, f.content_hash, f.hash_algo_version,
                        rt.path, r.stars, COALESCE(r.is_rejected, 0), r.label
                 FROM file f
                 JOIN root rt ON rt.key = f.root_key
                 LEFT JOIN rating r ON r.file_key = f.key
                 WHERE f.missing_since IS NULL AND f.size > 0
                   AND f.kind IN ({DUPLICATE_KINDS})
                   AND f.content_hash IS NOT NULL
                   AND (f.hash_algo_version, f.content_hash) IN (
                       SELECT hash_algo_version, content_hash FROM file
                       WHERE missing_since IS NULL AND content_hash IS NOT NULL
                         AND kind IN ({DUPLICATE_KINDS})
                       GROUP BY hash_algo_version, content_hash HAVING COUNT(*) > 1
                   )
                 ORDER BY f.hash_algo_version, f.content_hash, f.first_seen_at, f.key"
            );
            let mut st = c.prepare(&sql)?;
            let mut rows = st.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                let file = duplicate_file_from_row(r)?;
                let digest: Vec<u8> = r.get(9)?;
                let version: i32 = r.get(10)?;
                let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
                out.push((format!("{version}-{hex}"), file));
            }
            Ok(out)
        })?;

        let mut order: Vec<String> = Vec::new();
        let mut by_key: HashMap<String, Vec<DuplicateFile>> = HashMap::new();
        for (key, file) in pairs {
            if !by_key.contains_key(&key) {
                order.push(key.clone());
            }
            by_key.entry(key).or_default().push(file);
        }

        let mut groups = Vec::new();
        for key in order {
            if let Some(files) = by_key.remove(&key)
                && files.len() > 1
            {
                groups.push(DuplicateGroup { id: key, files });
            }
        }
        Ok(groups)
    }

    /// Stores content hashes only for rows that currently have `content_hash IS NULL`.
    pub fn store_content_hashes_if_missing(&self, entries: &[(i64, i32, &[u8])]) -> Result<usize> {
        if entries.is_empty() {
            return Ok(0);
        }
        self.write(|tx| {
            let mut st = tx.prepare_cached(
                "UPDATE file SET content_hash = ?2, hash_algo_version = ?3 WHERE key = ?1 AND content_hash IS NULL",
            )?;
            let mut updated = 0usize;
            for &(file_key, algo, digest) in entries {
                updated += st.execute(params![file_key, digest, algo])?;
            }
            Ok(updated)
        })
    }

    /// Returns every 32-byte `v2` partial SHA-256 `content_hash` currently held
    /// by present, non-card library files.
    pub fn non_card_v2_content_hashes(&self) -> Result<HashSet<[u8; 32]>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT f.content_hash
                 FROM file f
                 JOIN volume v ON v.id = f.volume_id
                 WHERE f.missing_since IS NULL
                   AND v.is_card = 0
                   AND f.hash_algo_version = 2
                   AND f.content_hash IS NOT NULL",
            )?;
            let mut out = HashSet::new();
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let blob: Vec<u8> = r.get(0)?;
                if let Ok(arr) = <[u8; 32]>::try_from(blob.as_slice()) {
                    out.insert(arr);
                }
            }
            Ok(out)
        })
    }

    /// Present non-card displayable files matching any of `sizes` whose `content_hash` is still `NULL`.
    pub fn unhashed_non_card_files_matching_sizes(&self, sizes: &[u64]) -> Result<Vec<(i64, PathBuf)>> {
        if sizes.is_empty() {
            return Ok(Vec::new());
        }
        let unique: Vec<i64> = sizes
            .iter()
            .copied()
            .filter(|&s| s > 0)
            .map(|s| s as i64)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        if unique.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; unique.len()].join(", ");
        let sql = format!(
            "SELECT f.key, rt.path, f.relative_path
             FROM file f
             JOIN root rt ON rt.key = f.root_key
             JOIN volume v ON v.id = f.volume_id
             WHERE f.missing_since IS NULL
               AND v.is_card = 0
               AND f.content_hash IS NULL
               AND f.kind IN ({DUPLICATE_KINDS})
               AND f.size IN ({placeholders})"
        );
        self.read(|c| {
            let mut st = c.prepare(&sql)?;
            let rows = st
                .query_map(params_from_iter(unique.iter()), |r| {
                    let key: i64 = r.get(0)?;
                    let root_path: String = r.get(1)?;
                    let rel: String = r.get(2)?;
                    Ok((key, PathBuf::from(root_path).join(rel)))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }
}

fn duplicate_file_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DuplicateFile> {
    let root_path: String = r.get(11)?;
    let rel: String = r.get(4)?;
    let kind_str: String = r.get(7)?;
    let stars: Option<i64> = r.get(12)?;
    let digest: Option<Vec<u8>> = r.get(9)?;
    Ok(DuplicateFile {
        file_key: r.get(0)?,
        id: r.get(1)?,
        root_key: r.get(2)?,
        volume_id: r.get(3)?,
        path: PathBuf::from(root_path).join(rel),
        filename: r.get(5)?,
        size: r.get::<_, i64>(6)?.max(0) as u64,
        kind: kind_from_text(&kind_str).unwrap_or(MediaKind::Image),
        first_seen_at: r.get(8)?,
        is_hashed: digest.is_some(),
        stars: stars.and_then(|v| (0..=5).contains(&v).then_some(v as u8)),
        is_rejected: r.get(13)?,
        label: r.get(14)?,
    })
}
