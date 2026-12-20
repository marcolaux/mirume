//! Smart Album SQL compiler and CRUD for `album_group`, `album`, and `smart_album`.
//!
//! Mirrors `Sources/MirumeDB/LibraryDatabase+SmartAlbums.swift` with 14 fields,
//! 12 operators, parameterized SQLite binding (zero string interpolation of
//! user values), external XMP rating/label fallback, and Swift-compatible JSON.

use std::collections::HashMap;

use mirume_core::smart_album::{
    ColorLabel, MatchKind, SmartAlbumField, SmartAlbumOperator, SmartAlbumPredicate, SmartAlbumRule, SmartAlbumValue,
    parse_iso8601_utc,
};
use rusqlite::types::Value as SqlValue;
use rusqlite::{OptionalExtension, params, params_from_iter};

use crate::{AlbumGroupRecord, AlbumRecord, DbError, Library, Result, SmartAlbumRecord, new_id, now};

/// Effective star rating SQL expression: user `rating` row wins over external XMP.
pub const EFFECTIVE_STARS_EXPR: &str =
    "(CASE WHEN r.file_key IS NOT NULL THEN r.stars WHEN m.external_rating >= 0 THEN m.external_rating ELSE NULL END)";

/// Effective rejected SQL expression: user `rating` row wins over external XMP `-1`.
pub const EFFECTIVE_REJECTED_EXPR: &str =
    "(CASE WHEN r.file_key IS NOT NULL THEN COALESCE(r.is_rejected, 0) WHEN m.external_rating = -1 THEN 1 ELSE 0 END)";

/// Effective color label SQL expression: user `rating` row wins over external XMP.
pub const EFFECTIVE_LABEL_EXPR: &str = "(CASE WHEN r.file_key IS NOT NULL THEN r.label ELSE m.external_label END)";

/// Shared base `WHERE` filter applied to every smart album query:
/// present displayable media (`photo`/`raw`/`video`), not binned, not locked in
/// Immich, and not residing on a camera card volume (checked on both `f.volume_id`
/// via alias `fv` and `f.root_key`'s volume). Expects aliases `f` (`file`) and
/// `fv` (`volume`).
pub const SMART_ALBUM_BASE_WHERE: &str =
    "f.missing_since IS NULL \
     AND f.kind IN ('photo', 'raw', 'video') \
     AND COALESCE(fv.is_card, 0) = 0 \
     AND NOT EXISTS (SELECT 1 FROM file_bin fb WHERE fb.file_key = f.key) \
     AND NOT EXISTS (SELECT 1 FROM immich_asset ia WHERE ia.file_key = f.key AND ia.visibility = 'locked') \
     AND NOT EXISTS (SELECT 1 FROM root rt JOIN volume v ON v.id = rt.volume_id WHERE rt.key = f.root_key AND v.is_card = 1)";

/// Parameterized SQL predicate fragment produced by [`SmartAlbumSqlCompiler`].
#[derive(Clone, Debug, PartialEq)]
pub struct CompiledSql {
    pub sql: String,
    pub params: Vec<SqlValue>,
}

impl CompiledSql {
    fn always_true() -> Self {
        Self { sql: "1".to_owned(), params: Vec::new() }
    }

    fn new(sql: impl Into<String>, params: Vec<SqlValue>) -> Self {
        Self { sql: sql.into(), params }
    }
}

/// Compiles a [`SmartAlbumPredicate`] tree into a parameterized SQLite `WHERE`
/// clause expecting aliases `f` (`file`), `m` (`file_metadata`), and `r` (`rating`).
pub struct SmartAlbumSqlCompiler;

impl SmartAlbumSqlCompiler {
    pub fn compile(predicate: &SmartAlbumPredicate, now_secs: f64) -> CompiledSql {
        let tree = Self::compile_node(predicate, now_secs);
        CompiledSql {
            sql: format!("({SMART_ALBUM_BASE_WHERE} AND ({}))", tree.sql),
            params: tree.params,
        }
    }

    fn compile_node(predicate: &SmartAlbumPredicate, now_secs: f64) -> CompiledSql {
        match predicate {
            SmartAlbumPredicate::Group { match_kind, children } => {
                let mut parts = Vec::new();
                for child in children {
                    if !child.is_empty() {
                        parts.push(Self::compile_node(child, now_secs));
                    }
                }
                if parts.is_empty() {
                    return CompiledSql::always_true();
                }
                let joiner = match match_kind {
                    MatchKind::All => " AND ",
                    MatchKind::Any => " OR ",
                };
                let sql = format!(
                    "({})",
                    parts.iter().map(|p| format!("({})", p.sql)).collect::<Vec<_>>().join(joiner)
                );
                let mut params = Vec::new();
                for p in parts {
                    params.extend(p.params);
                }
                CompiledSql { sql, params }
            }
            SmartAlbumPredicate::Rule(rule) => Self::compile_rule(rule, now_secs),
        }
    }

    fn compile_rule(rule: &SmartAlbumRule, now_secs: f64) -> CompiledSql {
        match rule.field {
            SmartAlbumField::Tag => compile_tag(rule.op, &rule.value),
            SmartAlbumField::Rating => compile_rating(rule.op, &rule.value),
            SmartAlbumField::ColorLabel => compile_color_label(rule.op, &rule.value),
            SmartAlbumField::MediaKind => compile_media_kind(rule.op, &rule.value),
            SmartAlbumField::FileExtension => compile_extension(rule.op, &rule.value),
            SmartAlbumField::Filename => compile_text_column("f.filename_lower", rule.op, &rule.value),
            SmartAlbumField::CameraModel => compile_text_column("lower(COALESCE(m.camera_model, ''))", rule.op, &rule.value),
            SmartAlbumField::LensModel => compile_text_column("lower(COALESCE(m.lens_model, ''))", rule.op, &rule.value),
            SmartAlbumField::CaptureDate => compile_capture_date(rule.op, &rule.value, now_secs),
            SmartAlbumField::Iso => compile_numeric_column("m.iso", rule.op, &rule.value),
            SmartAlbumField::FNumber => compile_numeric_column("m.f_number", rule.op, &rule.value),
            SmartAlbumField::FocalLengthMm => compile_numeric_column("m.focal_length_mm", rule.op, &rule.value),
            SmartAlbumField::IsEdited => compile_is_edited(rule.op, &rule.value),
            SmartAlbumField::AnyText => compile_any_text(rule.op, &rule.value),
        }
    }
}

fn compile_tag(op: SmartAlbumOperator, value: &SmartAlbumValue) -> CompiledSql {
    let needle = value.text_value().trim().to_lowercase();
    match op {
        SmartAlbumOperator::IsEmpty => {
            CompiledSql::new("NOT EXISTS (SELECT 1 FROM file_tag ft WHERE ft.file_key = f.key)", vec![])
        }
        SmartAlbumOperator::IsNotEmpty => {
            CompiledSql::new("EXISTS (SELECT 1 FROM file_tag ft WHERE ft.file_key = f.key)", vec![])
        }
        SmartAlbumOperator::Equals => {
            if needle.is_empty() {
                return CompiledSql::always_true();
            }
            CompiledSql::new(
                "EXISTS (SELECT 1 FROM file_tag ft JOIN tag t ON t.key = ft.tag_key WHERE ft.file_key = f.key AND t.name_key = ?)",
                vec![SqlValue::Text(needle)],
            )
        }
        SmartAlbumOperator::NotEquals => {
            if needle.is_empty() {
                return CompiledSql::always_true();
            }
            CompiledSql::new(
                "NOT EXISTS (SELECT 1 FROM file_tag ft JOIN tag t ON t.key = ft.tag_key WHERE ft.file_key = f.key AND t.name_key = ?)",
                vec![SqlValue::Text(needle)],
            )
        }
        SmartAlbumOperator::Contains => {
            if needle.is_empty() {
                return CompiledSql::always_true();
            }
            CompiledSql::new(
                "EXISTS (SELECT 1 FROM file_tag ft JOIN tag t ON t.key = ft.tag_key WHERE ft.file_key = f.key AND instr(t.name_key, ?) > 0)",
                vec![SqlValue::Text(needle)],
            )
        }
        SmartAlbumOperator::NotContains => {
            if needle.is_empty() {
                return CompiledSql::always_true();
            }
            CompiledSql::new(
                "NOT EXISTS (SELECT 1 FROM file_tag ft JOIN tag t ON t.key = ft.tag_key WHERE ft.file_key = f.key AND instr(t.name_key, ?) > 0)",
                vec![SqlValue::Text(needle)],
            )
        }
        SmartAlbumOperator::StartsWith => {
            if needle.is_empty() {
                return CompiledSql::always_true();
            }
            CompiledSql::new(
                "EXISTS (SELECT 1 FROM file_tag ft JOIN tag t ON t.key = ft.tag_key WHERE ft.file_key = f.key AND instr(t.name_key, ?) = 1)",
                vec![SqlValue::Text(needle)],
            )
        }
        _ => CompiledSql::always_true(),
    }
}

fn compile_rating(op: SmartAlbumOperator, value: &SmartAlbumValue) -> CompiledSql {
    let target: i64 = match value {
        SmartAlbumValue::Int(n) => *n,
        SmartAlbumValue::Double(d) => d.round() as i64,
        SmartAlbumValue::Text(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    };
    if target == -1 {
        return match op {
            SmartAlbumOperator::Equals => CompiledSql::new(format!("{EFFECTIVE_REJECTED_EXPR} = 1"), vec![]),
            SmartAlbumOperator::NotEquals => CompiledSql::new(format!("{EFFECTIVE_REJECTED_EXPR} = 0"), vec![]),
            _ => CompiledSql::always_true(),
        };
    }

    let eff = format!("COALESCE({EFFECTIVE_STARS_EXPR}, 0)");
    match op {
        SmartAlbumOperator::Equals => {
            if target == 0 {
                CompiledSql::new(format!("{eff} = 0 AND {EFFECTIVE_REJECTED_EXPR} = 0"), vec![])
            } else {
                CompiledSql::new(
                    format!("{eff} = ? AND {EFFECTIVE_REJECTED_EXPR} = 0"),
                    vec![SqlValue::Integer(target)],
                )
            }
        }
        SmartAlbumOperator::NotEquals => {
            if target == 0 {
                CompiledSql::new(format!("{eff} > 0 AND {EFFECTIVE_REJECTED_EXPR} = 0"), vec![])
            } else {
                CompiledSql::new(
                    format!("({eff} != ? OR {EFFECTIVE_REJECTED_EXPR} = 1)"),
                    vec![SqlValue::Integer(target)],
                )
            }
        }
        SmartAlbumOperator::GreaterThan => {
            CompiledSql::new(format!("{eff} > ? AND {EFFECTIVE_REJECTED_EXPR} = 0"), vec![SqlValue::Integer(target)])
        }
        SmartAlbumOperator::GreaterThanOrEqual => {
            CompiledSql::new(format!("{eff} >= ? AND {EFFECTIVE_REJECTED_EXPR} = 0"), vec![SqlValue::Integer(target)])
        }
        SmartAlbumOperator::LessThan => {
            CompiledSql::new(format!("{eff} < ? AND {EFFECTIVE_REJECTED_EXPR} = 0"), vec![SqlValue::Integer(target)])
        }
        SmartAlbumOperator::LessThanOrEqual => {
            CompiledSql::new(format!("{eff} <= ? AND {EFFECTIVE_REJECTED_EXPR} = 0"), vec![SqlValue::Integer(target)])
        }
        SmartAlbumOperator::IsEmpty => {
            CompiledSql::new(format!("{EFFECTIVE_STARS_EXPR} IS NULL AND {EFFECTIVE_REJECTED_EXPR} = 0"), vec![])
        }
        SmartAlbumOperator::IsNotEmpty => {
            CompiledSql::new(format!("({eff} > 0 OR {EFFECTIVE_REJECTED_EXPR} = 1)"), vec![])
        }
        _ => CompiledSql::always_true(),
    }
}

fn compile_color_label(op: SmartAlbumOperator, value: &SmartAlbumValue) -> CompiledSql {
    let raw = value.text_value();
    let trimmed = raw.trim();
    let normalized = if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        String::new()
    } else {
        ColorLabel::from_xmp_label(trimmed)
            .map(|c| c.xmp_name().to_lowercase())
            .unwrap_or_else(|| trimmed.to_lowercase())
    };
    match op {
        SmartAlbumOperator::IsEmpty => {
            CompiledSql::new(format!("({EFFECTIVE_LABEL_EXPR} IS NULL OR {EFFECTIVE_LABEL_EXPR} = '')"), vec![])
        }
        SmartAlbumOperator::IsNotEmpty => {
            CompiledSql::new(format!("({EFFECTIVE_LABEL_EXPR} IS NOT NULL AND {EFFECTIVE_LABEL_EXPR} != '')"), vec![])
        }
        SmartAlbumOperator::Equals => {
            if normalized.is_empty() {
                CompiledSql::new(format!("({EFFECTIVE_LABEL_EXPR} IS NULL OR {EFFECTIVE_LABEL_EXPR} = '')"), vec![])
            } else {
                CompiledSql::new(
                    format!("lower(COALESCE({EFFECTIVE_LABEL_EXPR}, '')) = ?"),
                    vec![SqlValue::Text(normalized)],
                )
            }
        }
        SmartAlbumOperator::NotEquals => {
            if normalized.is_empty() {
                CompiledSql::new(format!("({EFFECTIVE_LABEL_EXPR} IS NOT NULL AND {EFFECTIVE_LABEL_EXPR} != '')"), vec![])
            } else {
                CompiledSql::new(
                    format!("lower(COALESCE({EFFECTIVE_LABEL_EXPR}, '')) != ?"),
                    vec![SqlValue::Text(normalized)],
                )
            }
        }
        _ => CompiledSql::always_true(),
    }
}

fn compile_media_kind(op: SmartAlbumOperator, value: &SmartAlbumValue) -> CompiledSql {
    let raw = value.text_value().trim().to_lowercase();
    let db_kind = match raw.as_str() {
        "photo" | "image" => "photo",
        "raw" => "raw",
        "video" => "video",
        "companion" | "sidecar" => "companion",
        _ => return CompiledSql::always_true(),
    };
    match op {
        SmartAlbumOperator::Equals => CompiledSql::new("f.kind = ?", vec![SqlValue::Text(db_kind.to_owned())]),
        SmartAlbumOperator::NotEquals => CompiledSql::new("f.kind != ?", vec![SqlValue::Text(db_kind.to_owned())]),
        _ => CompiledSql::always_true(),
    }
}

fn compile_extension(op: SmartAlbumOperator, value: &SmartAlbumValue) -> CompiledSql {
    let raw = value.text_value();
    let ext = raw.trim().trim_start_matches('.').to_lowercase();
    if ext.is_empty() {
        return CompiledSql::always_true();
    }
    let aliases: Vec<&str> = match ext.as_str() {
        "jpg" | "jpeg" => vec!["jpg", "jpeg"],
        "tif" | "tiff" => vec!["tif", "tiff"],
        _ => vec![ext.as_str()],
    };
    match op {
        SmartAlbumOperator::Equals => {
            if aliases.len() == 1 {
                CompiledSql::new("lower(f.file_extension) = ?", vec![SqlValue::Text(aliases[0].to_owned())])
            } else {
                let ph = vec!["?"; aliases.len()].join(", ");
                CompiledSql::new(
                    format!("lower(f.file_extension) IN ({ph})"),
                    aliases.into_iter().map(|s| SqlValue::Text(s.to_owned())).collect(),
                )
            }
        }
        SmartAlbumOperator::NotEquals => {
            if aliases.len() == 1 {
                CompiledSql::new("lower(f.file_extension) != ?", vec![SqlValue::Text(aliases[0].to_owned())])
            } else {
                let ph = vec!["?"; aliases.len()].join(", ");
                CompiledSql::new(
                    format!("lower(f.file_extension) NOT IN ({ph})"),
                    aliases.into_iter().map(|s| SqlValue::Text(s.to_owned())).collect(),
                )
            }
        }
        SmartAlbumOperator::Contains => {
            CompiledSql::new("instr(lower(f.file_extension), ?) > 0", vec![SqlValue::Text(ext)])
        }
        SmartAlbumOperator::NotContains => {
            CompiledSql::new("instr(lower(f.file_extension), ?) = 0", vec![SqlValue::Text(ext)])
        }
        _ => CompiledSql::always_true(),
    }
}

fn compile_text_column(column: &str, op: SmartAlbumOperator, value: &SmartAlbumValue) -> CompiledSql {
    let needle = value.text_value().trim().to_lowercase();
    match op {
        SmartAlbumOperator::IsEmpty => CompiledSql::new(format!("{column} = ''"), vec![]),
        SmartAlbumOperator::IsNotEmpty => CompiledSql::new(format!("{column} != ''"), vec![]),
        SmartAlbumOperator::Equals => CompiledSql::new(format!("{column} = ?"), vec![SqlValue::Text(needle)]),
        SmartAlbumOperator::NotEquals => CompiledSql::new(format!("{column} != ?"), vec![SqlValue::Text(needle)]),
        SmartAlbumOperator::Contains => {
            if needle.is_empty() {
                return CompiledSql::always_true();
            }
            CompiledSql::new(format!("instr({column}, ?) > 0"), vec![SqlValue::Text(needle)])
        }
        SmartAlbumOperator::NotContains => {
            if needle.is_empty() {
                return CompiledSql::always_true();
            }
            CompiledSql::new(format!("instr({column}, ?) = 0"), vec![SqlValue::Text(needle)])
        }
        SmartAlbumOperator::StartsWith => {
            if needle.is_empty() {
                return CompiledSql::always_true();
            }
            CompiledSql::new(format!("instr({column}, ?) = 1"), vec![SqlValue::Text(needle)])
        }
        _ => CompiledSql::always_true(),
    }
}

fn compile_capture_date(op: SmartAlbumOperator, value: &SmartAlbumValue, now_secs: f64) -> CompiledSql {
    let col = "COALESCE(m.capture_date, f.modification_date)";
    if op == SmartAlbumOperator::InLastDays {
        let days: f64 = match value {
            SmartAlbumValue::Int(n) => *n as f64,
            SmartAlbumValue::Double(d) => *d,
            SmartAlbumValue::Text(s) => s.trim().parse().unwrap_or(30.0),
            _ => 30.0,
        };
        let cutoff = now_secs - days.max(0.0) * 86_400.0;
        return CompiledSql::new(format!("{col} >= ?"), vec![SqlValue::Real(cutoff)]);
    }
    let timestamp: Option<f64> = match value {
        SmartAlbumValue::Date(ts) | SmartAlbumValue::Double(ts) => Some(*ts),
        SmartAlbumValue::Int(i) => Some(*i as f64),
        SmartAlbumValue::Text(s) => parse_iso8601_utc(s).or_else(|| s.trim().parse().ok()),
        _ => None,
    };
    let Some(ts) = timestamp else {
        return CompiledSql::always_true();
    };
    match op {
        SmartAlbumOperator::GreaterThan => CompiledSql::new(format!("{col} > ?"), vec![SqlValue::Real(ts)]),
        SmartAlbumOperator::GreaterThanOrEqual => CompiledSql::new(format!("{col} >= ?"), vec![SqlValue::Real(ts)]),
        SmartAlbumOperator::LessThan => CompiledSql::new(format!("{col} < ?"), vec![SqlValue::Real(ts)]),
        SmartAlbumOperator::LessThanOrEqual => CompiledSql::new(format!("{col} <= ?"), vec![SqlValue::Real(ts)]),
        SmartAlbumOperator::Equals => CompiledSql::new(format!("{col} = ?"), vec![SqlValue::Real(ts)]),
        _ => CompiledSql::always_true(),
    }
}

fn compile_numeric_column(column: &str, op: SmartAlbumOperator, value: &SmartAlbumValue) -> CompiledSql {
    let num: Option<f64> = match value {
        SmartAlbumValue::Double(d) => Some(*d),
        SmartAlbumValue::Int(i) => Some(*i as f64),
        SmartAlbumValue::Text(s) => s.trim().parse().ok(),
        _ => None,
    };
    let Some(n) = num else {
        return CompiledSql::always_true();
    };
    match op {
        SmartAlbumOperator::Equals => CompiledSql::new(format!("{column} = ?"), vec![SqlValue::Real(n)]),
        SmartAlbumOperator::NotEquals => {
            CompiledSql::new(format!("({column} IS NULL OR {column} != ?)"), vec![SqlValue::Real(n)])
        }
        SmartAlbumOperator::GreaterThan => CompiledSql::new(format!("{column} > ?"), vec![SqlValue::Real(n)]),
        SmartAlbumOperator::GreaterThanOrEqual => CompiledSql::new(format!("{column} >= ?"), vec![SqlValue::Real(n)]),
        SmartAlbumOperator::LessThan => CompiledSql::new(format!("{column} < ?"), vec![SqlValue::Real(n)]),
        SmartAlbumOperator::LessThanOrEqual => CompiledSql::new(format!("{column} <= ?"), vec![SqlValue::Real(n)]),
        _ => CompiledSql::always_true(),
    }
}

fn compile_is_edited(op: SmartAlbumOperator, value: &SmartAlbumValue) -> CompiledSql {
    let wanted = match value {
        SmartAlbumValue::Bool(b) => *b,
        SmartAlbumValue::Int(i) => *i != 0,
        SmartAlbumValue::Text(s) => {
            let l = s.trim().to_lowercase();
            l != "false" && l != "0" && l != "no"
        }
        _ => true,
    };
    let positive = if op == SmartAlbumOperator::NotEquals { !wanted } else { wanted };
    if positive {
        CompiledSql::new("EXISTS (SELECT 1 FROM file_edit fe WHERE fe.file_key = f.key)", vec![])
    } else {
        CompiledSql::new("NOT EXISTS (SELECT 1 FROM file_edit fe WHERE fe.file_key = f.key)", vec![])
    }
}

fn compile_any_text(op: SmartAlbumOperator, value: &SmartAlbumValue) -> CompiledSql {
    let needle = value.text_value().trim().to_lowercase();
    if needle.is_empty() {
        return CompiledSql::always_true();
    }
    let match_sql = "(instr(f.filename_lower, ?) > 0 \
        OR instr(lower(COALESCE(m.camera_model, '')), ?) > 0 \
        OR instr(lower(COALESCE(m.lens_model, '')), ?) > 0 \
        OR EXISTS (SELECT 1 FROM file_tag ft JOIN tag t ON t.key = ft.tag_key \
                   WHERE ft.file_key = f.key AND instr(t.name_key, ?) > 0))";
    let params = vec![
        SqlValue::Text(needle.clone()),
        SqlValue::Text(needle.clone()),
        SqlValue::Text(needle.clone()),
        SqlValue::Text(needle),
    ];
    match op {
        SmartAlbumOperator::NotContains | SmartAlbumOperator::NotEquals => {
            CompiledSql::new(format!("NOT {match_sql}"), params)
        }
        _ => CompiledSql::new(match_sql, params),
    }
}

const SMART_ALBUM_FROM: &str = "file f \
    LEFT JOIN volume fv ON fv.id = f.volume_id \
    LEFT JOIN file_metadata m ON m.file_key = f.key \
    LEFT JOIN rating r ON r.file_key = f.key";

impl Library {
    // ---- Album Group CRUD ----

    pub fn create_album_group(&self, name: &str, parent_key: Option<i64>) -> Result<AlbumGroupRecord> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(DbError::Refused("album group name cannot be empty".into()));
        }
        let id = new_id();
        let created_at = now();
        self.write(|tx| {
            tx.execute(
                "INSERT INTO album_group (id, name, parent_key, external_id, created_at) VALUES (?1, ?2, ?3, NULL, ?4)",
                params![id, trimmed, parent_key, created_at],
            )?;
            let key = tx.last_insert_rowid();
            Ok(AlbumGroupRecord { key, id, name: trimmed.to_owned(), parent_key, created_at })
        })
    }

    pub fn upsert_album_group(
        &self,
        external_id: &str,
        name: &str,
        parent_key: Option<i64>,
    ) -> Result<(AlbumGroupRecord, bool)> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(DbError::Refused("album group name cannot be empty".into()));
        }
        let created_at = now();
        self.write(|tx| {
            if let Some((key, id, orig_created)) = tx
                .prepare_cached("SELECT key, id, created_at FROM album_group WHERE external_id = ?1")?
                .query_row([external_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, f64>(2)?)))
                .optional()?
            {
                tx.execute(
                    "UPDATE album_group SET name = ?2, parent_key = ?3 WHERE key = ?1",
                    params![key, trimmed, parent_key],
                )?;
                return Ok((
                    AlbumGroupRecord { key, id, name: trimmed.to_owned(), parent_key, created_at: orig_created },
                    false,
                ));
            }
            let id = new_id();
            tx.execute(
                "INSERT INTO album_group (id, name, parent_key, external_id, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, trimmed, parent_key, external_id, created_at],
            )?;
            let key = tx.last_insert_rowid();
            Ok((AlbumGroupRecord { key, id, name: trimmed.to_owned(), parent_key, created_at }, true))
        })
    }

    pub fn rename_album_group(&self, group_key: i64, name: &str) -> Result<()> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(DbError::Refused("album group name cannot be empty".into()));
        }
        self.write(|tx| {
            tx.execute("UPDATE album_group SET name = ?2 WHERE key = ?1", params![group_key, trimmed])?;
            Ok(())
        })
    }

    pub fn move_album_group(&self, group_key: i64, parent_key: Option<i64>) -> Result<()> {
        if parent_key == Some(group_key) {
            return Err(DbError::Refused("album group cannot be its own parent".into()));
        }
        self.write(|tx| {
            tx.execute("UPDATE album_group SET parent_key = ?2 WHERE key = ?1", params![group_key, parent_key])?;
            Ok(())
        })
    }

    pub fn delete_album_group(&self, group_key: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM album_group WHERE key = ?1", [group_key])?;
            Ok(())
        })
    }

    /// Moves a manual album into `parent_key` (or top-level when `None`).
    pub fn move_album(&self, album_key: i64, parent_key: Option<i64>) -> Result<()> {
        self.write(|tx| {
            tx.execute("UPDATE album SET parent_key = ?2 WHERE key = ?1", params![album_key, parent_key])?;
            Ok(())
        })
    }

    pub fn upsert_album(&self, external_id: &str, name: &str, parent_key: Option<i64>) -> Result<(AlbumRecord, bool)> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(DbError::Refused("album name cannot be empty".into()));
        }
        let created_at = now();
        self.write(|tx| {
            if let Some((key, id, orig_created)) = tx
                .prepare_cached("SELECT key, id, created_at FROM album WHERE external_id = ?1")?
                .query_row([external_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, f64>(2)?)))
                .optional()?
            {
                tx.execute(
                    "UPDATE album SET name = ?2, parent_key = ?3 WHERE key = ?1",
                    params![key, trimmed, parent_key],
                )?;
                let member_count: i64 = tx.query_row(
                    "SELECT count(*)
                     FROM album_member m
                     JOIN file f ON f.key = m.file_key
                     LEFT JOIN file_bin b ON b.file_key = f.key
                     WHERE m.album_key = ?1 AND f.missing_since IS NULL AND b.file_key IS NULL",
                    [key],
                    |r| r.get(0),
                )?;
                return Ok((
                    AlbumRecord { key, id, name: trimmed.to_owned(), parent_key, created_at: orig_created, member_count },
                    false,
                ));
            }
            let id = new_id();
            tx.execute(
                "INSERT INTO album (id, name, created_at, parent_key, external_id) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, trimmed, created_at, parent_key, external_id],
            )?;
            let key = tx.last_insert_rowid();
            Ok((AlbumRecord { key, id, name: trimmed.to_owned(), parent_key, created_at, member_count: 0 }, true))
        })
    }

    // ---- Smart Album CRUD & Queries ----

    pub fn create_smart_album(
        &self,
        name: &str,
        predicate: &SmartAlbumPredicate,
        parent_key: Option<i64>,
    ) -> Result<SmartAlbumRecord> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(DbError::Refused("smart album name cannot be empty".into()));
        }
        let predicate_json = serde_json::to_string(predicate).map_err(|e| DbError::Refused(e.to_string()))?;
        let id = new_id();
        let t = now();
        self.write(|tx| {
            tx.execute(
                "INSERT INTO smart_album (id, name, parent_key, external_id, predicate_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?5)",
                params![id, trimmed, parent_key, predicate_json, t],
            )?;
            let key = tx.last_insert_rowid();
            Ok(SmartAlbumRecord {
                key,
                id,
                name: trimmed.to_owned(),
                parent_key,
                predicate_json,
                created_at: t,
                updated_at: t,
            })
        })
    }

    pub fn upsert_smart_album(
        &self,
        external_id: &str,
        name: &str,
        predicate: &SmartAlbumPredicate,
        parent_key: Option<i64>,
    ) -> Result<(SmartAlbumRecord, bool)> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(DbError::Refused("smart album name cannot be empty".into()));
        }
        let predicate_json = serde_json::to_string(predicate).map_err(|e| DbError::Refused(e.to_string()))?;
        let t = now();
        self.write(|tx| {
            if let Some((key, id, orig_created)) = tx
                .prepare_cached("SELECT key, id, created_at FROM smart_album WHERE external_id = ?1")?
                .query_row([external_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, f64>(2)?)))
                .optional()?
            {
                tx.execute(
                    "UPDATE smart_album SET name = ?2, parent_key = ?3, predicate_json = ?4, updated_at = ?5 WHERE key = ?1",
                    params![key, trimmed, parent_key, predicate_json, t],
                )?;
                return Ok((
                    SmartAlbumRecord {
                        key,
                        id,
                        name: trimmed.to_owned(),
                        parent_key,
                        predicate_json,
                        created_at: orig_created,
                        updated_at: t,
                    },
                    false,
                ));
            }
            let id = new_id();
            tx.execute(
                "INSERT INTO smart_album (id, name, parent_key, external_id, predicate_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                params![id, trimmed, parent_key, external_id, predicate_json, t],
            )?;
            let key = tx.last_insert_rowid();
            Ok((
                SmartAlbumRecord {
                    key,
                    id,
                    name: trimmed.to_owned(),
                    parent_key,
                    predicate_json,
                    created_at: t,
                    updated_at: t,
                },
                true,
            ))
        })
    }

    pub fn smart_album_parent_key(&self, smart_key: i64) -> Result<Option<i64>> {
        self.read(|c| {
            Ok(c.prepare_cached("SELECT parent_key FROM smart_album WHERE key = ?1")?
                .query_row([smart_key], |r| r.get::<_, Option<i64>>(0))
                .optional()?
                .flatten())
        })
    }

    pub fn update_smart_album_preserving_parent(
        &self,
        smart_key: i64,
        name: &str,
        predicate: &SmartAlbumPredicate,
    ) -> Result<()> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(DbError::Refused("smart album name cannot be empty".into()));
        }
        let predicate_json = serde_json::to_string(predicate).map_err(|e| DbError::Refused(e.to_string()))?;
        let t = now();
        self.write(|tx| {
            tx.execute(
                "UPDATE smart_album SET name = ?2, predicate_json = ?3, updated_at = ?4 WHERE key = ?1",
                params![smart_key, trimmed, predicate_json, t],
            )?;
            Ok(())
        })
    }

    pub fn update_smart_album(
        &self,
        smart_key: i64,
        name: &str,
        predicate: &SmartAlbumPredicate,
        parent_key: Option<i64>,
    ) -> Result<()> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(DbError::Refused("smart album name cannot be empty".into()));
        }
        let predicate_json = serde_json::to_string(predicate).map_err(|e| DbError::Refused(e.to_string()))?;
        let t = now();
        self.write(|tx| {
            tx.execute(
                "UPDATE smart_album SET name = ?2, parent_key = ?3, predicate_json = ?4, updated_at = ?5 WHERE key = ?1",
                params![smart_key, trimmed, parent_key, predicate_json, t],
            )?;
            Ok(())
        })
    }

    pub fn rename_smart_album(&self, smart_key: i64, name: &str) -> Result<()> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(DbError::Refused("smart album name cannot be empty".into()));
        }
        self.write(|tx| {
            tx.execute("UPDATE smart_album SET name = ?2, updated_at = ?3 WHERE key = ?1", params![smart_key, trimmed, now()])?;
            Ok(())
        })
    }

    pub fn move_smart_album(&self, smart_key: i64, parent_key: Option<i64>) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "UPDATE smart_album SET parent_key = ?2, updated_at = ?3 WHERE key = ?1",
                params![smart_key, parent_key, now()],
            )?;
            Ok(())
        })
    }

    pub fn delete_smart_album(&self, smart_key: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute("DELETE FROM smart_album WHERE key = ?1", [smart_key])?;
            Ok(())
        })
    }

    /// Returns all present, non-card media `file.key` values matching `predicate`.
    pub fn smart_album_file_keys(&self, predicate: &SmartAlbumPredicate) -> Result<Vec<i64>> {
        self.smart_album_file_keys_at(predicate, now())
    }

    /// Same as [`Self::smart_album_file_keys`] with an explicit reference clock
    /// (for deterministic `InLastDays` evaluation in tests).
    pub fn smart_album_file_keys_at(&self, predicate: &SmartAlbumPredicate, now_secs: f64) -> Result<Vec<i64>> {
        let compiled = SmartAlbumSqlCompiler::compile(predicate, now_secs);
        let sql = format!(
            "SELECT f.key FROM {SMART_ALBUM_FROM} WHERE {} \
             ORDER BY f.modification_date, f.filename_lower, f.key",
            compiled.sql
        );
        self.read(|c| {
            let mut st = c.prepare(&sql)?;
            let rows = st
                .query_map(params_from_iter(compiled.params.iter()), |r| r.get::<_, i64>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }

    /// Returns the number of present, non-card media rows matching `predicate` without
    /// materialising or sorting every matching `file.key`.
    pub fn smart_album_match_count(&self, predicate: &SmartAlbumPredicate) -> Result<usize> {
        let compiled = SmartAlbumSqlCompiler::compile(predicate, now());
        let sql = format!("SELECT COUNT(*) FROM {SMART_ALBUM_FROM} WHERE {}", compiled.sql);
        self.read(|c| {
            let n: i64 = c.query_row(&sql, params_from_iter(compiled.params.iter()), |r| r.get(0))?;
            Ok(n.max(0) as usize)
        })
    }

    /// Evaluates live item counts for every stored smart album, keyed by `smart_album.key`.
    pub fn smart_album_counts(&self) -> Result<HashMap<i64, i64>> {
        self.smart_album_counts_at(now())
    }

    pub fn smart_album_counts_at(&self, now_secs: f64) -> Result<HashMap<i64, i64>> {
        let albums = self.smart_albums()?;
        if albums.is_empty() {
            return Ok(HashMap::new());
        }
        // Compile all valid predicates first, then evaluate up to 32 albums per
        // single-pass aggregate query so the base table scan + joins run once.
        const MAX_ALBUMS_PER_QUERY: usize = 32;
        const MAX_PARAMS_PER_QUERY: usize = 500;

        let mut counts = HashMap::with_capacity(albums.len());
        let mut compiled_albums: Vec<(i64, CompiledSql)> = Vec::with_capacity(albums.len());
        for album in &albums {
            let Ok(pred) = serde_json::from_str::<SmartAlbumPredicate>(&album.predicate_json) else {
                counts.insert(album.key, 0);
                continue;
            };
            compiled_albums.push((album.key, SmartAlbumSqlCompiler::compile_node(&pred, now_secs)));
        }
        if compiled_albums.is_empty() {
            return Ok(counts);
        }

        self.read(|c| {
            let mut batch_keys: Vec<i64> = Vec::with_capacity(MAX_ALBUMS_PER_QUERY);
            let mut batch_exprs: Vec<String> = Vec::with_capacity(MAX_ALBUMS_PER_QUERY);
            let mut batch_params: Vec<SqlValue> = Vec::new();

            let flush = |keys: &mut Vec<i64>,
                         exprs: &mut Vec<String>,
                         params: &mut Vec<SqlValue>,
                         out: &mut HashMap<i64, i64>|
             -> Result<()> {
                if keys.is_empty() {
                    return Ok(());
                }
                let sql = format!(
                    "SELECT {} FROM {SMART_ALBUM_FROM} WHERE {SMART_ALBUM_BASE_WHERE}",
                    exprs.join(", ")
                );
                let row_counts: Vec<i64> = c.query_row(&sql, params_from_iter(params.iter()), |r| {
                    (0..keys.len()).map(|i| r.get::<_, i64>(i)).collect()
                })?;
                for (&album_key, n) in keys.iter().zip(row_counts) {
                    out.insert(album_key, n);
                }
                keys.clear();
                exprs.clear();
                params.clear();
                Ok(())
            };

            for (album_key, compiled) in compiled_albums {
                if !batch_keys.is_empty()
                    && (batch_keys.len() >= MAX_ALBUMS_PER_QUERY
                        || batch_params.len() + compiled.params.len() > MAX_PARAMS_PER_QUERY)
                {
                    flush(&mut batch_keys, &mut batch_exprs, &mut batch_params, &mut counts)?;
                }
                batch_keys.push(album_key);
                batch_exprs.push(format!("COALESCE(SUM(CASE WHEN ({}) THEN 1 ELSE 0 END), 0)", compiled.sql));
                batch_params.extend(compiled.params);
            }
            flush(&mut batch_keys, &mut batch_exprs, &mut batch_params, &mut counts)?;
            Ok(counts)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirume_core::{MediaKind, ObservedFile};

    #[test]
    fn excludes_files_whose_own_volume_is_camera_card() {
        let lib = Library::open_in_memory().expect("open library");
        let local_vol = mirume_fsio::Volume {
            id: "vol-local".into(),
            mount_point: "/".into(),
            is_local: true,
            fs_type: "apfs".into(),
        };
        let root = lib.add_root("/photos", &local_vol).expect("add root");
        // Register card volume with `is_card = 1` in the `volume` table.
        lib.write(|tx| {
            tx.execute(
                "INSERT INTO volume (id, mount_point, name, is_local, is_card, first_seen_at, last_seen_at)
                 VALUES (?1, '/Volumes/EOS_DIGITAL', 'EOS_DIGITAL', 1, 1, 1.0, 1.0)",
                params!["vol-card"],
            )?;
            Ok(())
        })
        .expect("insert card volume");

        let make_file = |rel: &str| ObservedFile {
            rel: rel.into(),
            kind: MediaKind::Image,
            size: 1024,
            modified: Some(1_700_000_000.0),
        };
        let local_keys = lib
            .apply_listing(root.key, &local_vol.id, &[make_file("local.jpg")], &[])
            .expect("insert local file");
        let card_keys = lib
            .apply_listing(root.key, "vol-card", &[make_file("card.jpg")], &[])
            .expect("insert card-volume file under non-card root");
        assert_eq!(local_keys.len(), 1);
        assert_eq!(card_keys.len(), 1);

        let pred = SmartAlbumPredicate::all([SmartAlbumRule::new(
            SmartAlbumField::MediaKind,
            SmartAlbumOperator::Equals,
            SmartAlbumValue::Text("photo".into()),
        )]);
        let sa = lib.create_smart_album("All Photos", &pred, None).expect("create smart album");

        assert_eq!(lib.smart_album_file_keys(&pred).expect("file keys"), local_keys);
        assert_eq!(lib.smart_album_match_count(&pred).expect("match count"), 1);
        assert_eq!(lib.smart_album_counts().expect("counts").get(&sa.key), Some(&1));
    }
}
