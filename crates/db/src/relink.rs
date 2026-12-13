//! Subtree relink engine (`RelinkEngine`), mirroring `Sources/MirumeDB/RelinkEngine.swift`.
//!
//! Assesses a candidate folder against a root's missing files using tiered
//! evidence (`RelativePathAndSize` > `FilenameAndSize` > `FilenameOnly`),
//! consuming candidates as they are claimed so two missing files never alias
//! onto the same file, then applies the relink atomically in one transaction.

use std::collections::{HashMap, HashSet};

use mirume_core::ObservedFile;
use rusqlite::{OptionalExtension, params};

use crate::{DbError, Library, Result, kind_text, now};

/// Strength of evidence matching a missing file to a candidate on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RelinkEvidence {
    /// Same filename only (different size). Offer to user; never apply in bulk by default.
    FilenameOnly = 0,
    /// Same filename and exact byte length anywhere under the candidate folder.
    FilenameAndSize = 1,
    /// Same relative path under the root and exact byte length (moved/renamed folder).
    RelativePathAndSize = 2,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RelinkMatch {
    pub file_key: i64,
    pub file_id: String,
    pub previous_relative_path: String,
    pub new_relative_path: String,
    pub evidence: RelinkEvidence,
    pub candidate: ObservedFile,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RelinkAssessment {
    pub root_key: i64,
    pub candidate_path: String,
    pub candidate_volume_id: String,
    pub matches: Vec<RelinkMatch>,
    pub unmatched: Vec<i64>,
    pub total_missing: usize,
}

impl RelinkAssessment {
    /// Fraction of the root's missing files matched by the candidate folder.
    pub fn coverage(&self) -> f64 {
        if self.total_missing == 0 {
            0.0
        } else {
            self.matches.len() as f64 / self.total_missing as f64
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RelinkReport {
    pub root_key: i64,
    pub relinked: Vec<i64>,
    pub still_missing: Vec<i64>,
    /// Matches skipped because another file already occupies the target relative path.
    pub blocked_by_collision: Vec<i64>,
}

struct PendingMissing {
    file_key: i64,
    file_id: String,
    relative_path: String,
    filename_lower: String,
    size: u64,
}

impl Library {
    /// Evaluates what relinking `root_key` to `candidate_path` (holding
    /// `candidates`) would match, without mutating the database.
    pub fn assess_relink(
        &self,
        root_key: i64,
        candidate_path: &str,
        candidate_volume_id: &str,
        candidates: &[ObservedFile],
    ) -> Result<RelinkAssessment> {
        let pending: Vec<PendingMissing> = self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT key, id, relative_path, filename_lower, size
                 FROM file WHERE root_key = ?1 AND missing_since IS NOT NULL ORDER BY key",
            )?;
            let rows = st
                .query_map([root_key], |r| {
                    Ok(PendingMissing {
                        file_key: r.get(0)?,
                        file_id: r.get(1)?,
                        relative_path: r.get(2)?,
                        filename_lower: r.get(3)?,
                        size: r.get::<_, i64>(4)?.max(0) as u64,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })?;

        let mut by_path: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut by_name_size: HashMap<(String, u64), Vec<usize>> = HashMap::new();
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();

        for (idx, cand) in candidates.iter().enumerate() {
            by_path.entry(cand.rel.as_str()).or_default().push(idx);
            let name_lower = cand.name().to_lowercase();
            by_name_size.entry((name_lower.clone(), cand.size)).or_default().push(idx);
            by_name.entry(name_lower).or_default().push(idx);
        }

        let mut consumed: HashSet<usize> = HashSet::new();
        let mut matched: HashMap<i64, RelinkMatch> = HashMap::new();

        // Pass 1: exact relative path + exact byte size.
        for item in &pending {
            if let Some(indices) = by_path.get(item.relative_path.as_str())
                && let Some(&idx) = indices.iter().find(|&&i| !consumed.contains(&i) && candidates[i].size == item.size)
            {
                consumed.insert(idx);
                matched.insert(
                    item.file_key,
                    RelinkMatch {
                        file_key: item.file_key,
                        file_id: item.file_id.clone(),
                        previous_relative_path: item.relative_path.clone(),
                        new_relative_path: candidates[idx].rel.clone(),
                        evidence: RelinkEvidence::RelativePathAndSize,
                        candidate: candidates[idx].clone(),
                    },
                );
            }
        }

        // Pass 2: filename (lowercased) + exact byte size.
        for item in &pending {
            if matched.contains_key(&item.file_key) {
                continue;
            }
            if let Some(indices) = by_name_size.get(&(item.filename_lower.clone(), item.size))
                && let Some(&idx) = indices.iter().find(|&&i| !consumed.contains(&i))
            {
                consumed.insert(idx);
                matched.insert(
                    item.file_key,
                    RelinkMatch {
                        file_key: item.file_key,
                        file_id: item.file_id.clone(),
                        previous_relative_path: item.relative_path.clone(),
                        new_relative_path: candidates[idx].rel.clone(),
                        evidence: RelinkEvidence::FilenameAndSize,
                        candidate: candidates[idx].clone(),
                    },
                );
            }
        }

        // Pass 3: filename only (weakest — never applied in bulk unless requested).
        for item in &pending {
            if matched.contains_key(&item.file_key) {
                continue;
            }
            if let Some(indices) = by_name.get(&item.filename_lower)
                && let Some(&idx) = indices.iter().find(|&&i| !consumed.contains(&i))
            {
                consumed.insert(idx);
                matched.insert(
                    item.file_key,
                    RelinkMatch {
                        file_key: item.file_key,
                        file_id: item.file_id.clone(),
                        previous_relative_path: item.relative_path.clone(),
                        new_relative_path: candidates[idx].rel.clone(),
                        evidence: RelinkEvidence::FilenameOnly,
                        candidate: candidates[idx].clone(),
                    },
                );
            }
        }

        let mut matches = Vec::new();
        let mut unmatched = Vec::new();
        for item in &pending {
            if let Some(m) = matched.remove(&item.file_key) {
                matches.push(m);
            } else {
                unmatched.push(item.file_key);
            }
        }

        Ok(RelinkAssessment {
            root_key,
            candidate_path: candidate_path.to_owned(),
            candidate_volume_id: candidate_volume_id.to_owned(),
            matches,
            unmatched,
            total_missing: pending.len(),
        })
    }

    /// Applies an assessment: repoints the root row, updates matched files to
    /// present (`missing_since = NULL`), skips collisions, and leaves weaker
    /// matches untouched.
    pub fn apply_relink(
        &self,
        assessment: &RelinkAssessment,
        minimum_evidence: RelinkEvidence,
    ) -> Result<RelinkReport> {
        let normalized_path = normalize_root_path(&assessment.candidate_path);
        let t = now();
        let mut applicable = Vec::new();
        let mut rejected = Vec::new();
        for m in &assessment.matches {
            if m.evidence >= minimum_evidence {
                applicable.push(m);
            } else {
                rejected.push(m.file_key);
            }
        }

        self.write(|tx| {
            // Ensure target volume row exists so FK on root(volume_id) & file(volume_id) succeeds.
            tx.execute(
                "INSERT INTO volume (id, mount_point, name, is_local, supports_persistent_ids, first_seen_at, last_seen_at)
                 VALUES (?1, '/', NULL, 1, 0, ?2, ?2)
                 ON CONFLICT(id) DO UPDATE SET last_seen_at = excluded.last_seen_at",
                params![assessment.candidate_volume_id, t],
            )?;
            let updated_root = tx.execute(
                "UPDATE root SET path = ?2, volume_id = ?3 WHERE key = ?1",
                params![assessment.root_key, normalized_path, assessment.candidate_volume_id],
            )?;
            if updated_root == 0 {
                return Err(DbError::Refused(format!("root {} not found", assessment.root_key)));
            }

            let mut relinked = Vec::new();
            let mut blocked = Vec::new();

            for m in applicable {
                let occupant: Option<i64> = tx
                    .prepare_cached("SELECT key FROM file WHERE root_key = ?1 AND relative_path = ?2")?
                    .query_row(params![assessment.root_key, m.new_relative_path], |r| r.get(0))
                    .optional()?;
                if let Some(occ) = occupant
                    && occ != m.file_key
                {
                    blocked.push(m.file_key);
                    continue;
                }
                let name = m.candidate.name();
                tx.execute(
                    "UPDATE file
                     SET relative_path = ?2, filename = ?3, filename_lower = ?4, file_extension = ?5,
                         kind = ?6, volume_id = ?7, size = ?8, modification_date = ?9,
                         last_seen_at = ?10, missing_since = NULL
                     WHERE key = ?1",
                    params![
                        m.file_key,
                        m.new_relative_path,
                        name,
                        name.to_lowercase(),
                        m.candidate.extension(),
                        kind_text(m.candidate.kind),
                        assessment.candidate_volume_id,
                        m.candidate.size as i64,
                        m.candidate.modified,
                        t,
                    ],
                )?;
                relinked.push(m.file_key);
            }

            let mut still_missing = assessment.unmatched.clone();
            still_missing.extend(rejected);
            still_missing.extend(blocked.iter().copied());

            Ok(RelinkReport {
                root_key: assessment.root_key,
                relinked,
                still_missing,
                blocked_by_collision: blocked,
            })
        })
    }

    /// Counts missing files per `root_key` for roots with at least one missing file.
    pub fn roots_with_missing_files(&self) -> Result<HashMap<i64, i64>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT root_key, COUNT(*) FROM file WHERE missing_since IS NOT NULL GROUP BY root_key",
            )?;
            let mut out = HashMap::new();
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                out.insert(r.get(0)?, r.get(1)?);
            }
            Ok(out)
        })
    }
}

fn normalize_root_path(path: &str) -> String {
    let mut s = path.trim().to_owned();
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    s
}
