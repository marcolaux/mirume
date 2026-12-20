//! Grid projections, missing-file queries, metadata lookups, and summary counts.

use std::collections::HashMap;

use mirume_core::{FileMetadata, MediaKind};
use rusqlite::OptionalExtension;

use crate::{CompatCounts, Counts, GridRow, Library, Result, RichGridRow, VirtualCopyGridRow, kind_from_text};

impl Library {
    pub fn compat_counts(&self) -> Result<CompatCounts> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT (SELECT count(*) FROM rating),
                        (SELECT count(*) FROM album),
                        (SELECT count(*) FROM album_member),
                        (SELECT count(*) FROM file_edit),
                        (SELECT count(*) FROM virtual_copy),
                        (SELECT count(*) FROM edit_snapshot),
                        (SELECT count(*) FROM edit_style),
                        (SELECT count(*) FROM file_note),
                        (SELECT count(*) FROM file_tag WHERE source = 1),
                        (SELECT count(*) FROM file_bin)",
                [],
                |r| {
                    Ok(CompatCounts {
                        ratings: r.get(0)?,
                        albums: r.get(1)?,
                        album_members: r.get(2)?,
                        file_edits: r.get(3)?,
                        virtual_copies: r.get(4)?,
                        edit_snapshots: r.get(5)?,
                        edit_styles: r.get(6)?,
                        notes: r.get(7)?,
                        user_tags: r.get(8)?,
                        binned: r.get(9)?,
                    })
                },
            )?)
        })
    }

    // ---- The grid ----

    /// Every present file, in grid order: modification date, then name, then
    /// key. One walk of `rust_file_on_grid_order`.
    pub fn grid_rows(&self) -> Result<Vec<GridRow>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT f.key, f.root_key, f.relative_path, f.kind, f.size, f.modification_date,
                        m.capture_date, m.pixel_width, m.pixel_height, m.orientation,
                        (CASE WHEN r.file_key IS NOT NULL THEN r.stars WHEN m.external_rating > 0 THEN m.external_rating ELSE NULL END),
                        (CASE WHEN r.file_key IS NOT NULL THEN COALESCE(r.is_rejected, 0) WHEN m.external_rating = -1 THEN 1 ELSE 0 END),
                        (CASE WHEN r.file_key IS NOT NULL THEN r.label ELSE m.external_label END),
                        m.camera_make, m.camera_model,
                        (e.file_key IS NOT NULL),
                        (n.file_key IS NOT NULL),
                        (b.file_key IS NOT NULL),
                        m.duration_seconds
                 FROM file f INDEXED BY rust_file_on_grid_order
                 LEFT JOIN file_metadata m ON m.file_key = f.key
                 LEFT JOIN rating r ON r.file_key = f.key
                 LEFT JOIN file_edit e ON e.file_key = f.key
                 LEFT JOIN file_note n ON n.file_key = f.key
                 LEFT JOIN file_bin b ON b.file_key = f.key
                 WHERE f.missing_since IS NULL
                   AND f.kind != 'companion'
                   AND NOT EXISTS (SELECT 1 FROM immich_asset ia WHERE ia.file_key = f.key AND ia.visibility = 'locked')
                 ORDER BY f.modification_date, f.filename_lower, f.key",
            )?;
            let rows = st.query_map([], grid_row_from_row)?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    /// Capture-date-ordered grid projection returning BOTH original present files
    /// (`copy_id == None`, `copy_number == 0`) AND their virtual copies
    /// (`copy_id == Some(id)`, `copy_number >= 1`), with `file_metadata` joined
    /// strictly on validity (`m.source_size = f.size AND m.source_modification_date IS f.modification_date`)
    /// and ordered by `COALESCE(m.capture_date, f.modification_date) ASC, f.key ASC, copy_number ASC`.
    pub fn rich_grid_rows(&self) -> Result<Vec<RichGridRow>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT file_key, copy_id, copy_number, root_key, relative_path, kind, size, modification_date,
                        capture_date, pixel_width, pixel_height, orientation,
                        stars, is_rejected, label, camera_make, camera_model,
                        has_edit, has_note, is_binned, duration_seconds
                 FROM (
                     SELECT f.key AS file_key,
                            NULL AS copy_id,
                            0 AS copy_number,
                            f.root_key,
                            f.relative_path,
                            f.kind,
                            f.size,
                            f.modification_date,
                            m.capture_date,
                            m.pixel_width,
                            m.pixel_height,
                            m.orientation,
                            (CASE WHEN r.file_key IS NOT NULL THEN r.stars WHEN m.external_rating > 0 THEN m.external_rating ELSE NULL END) AS stars,
                            (CASE WHEN r.file_key IS NOT NULL THEN COALESCE(r.is_rejected, 0) WHEN m.external_rating = -1 THEN 1 ELSE 0 END) AS is_rejected,
                            (CASE WHEN r.file_key IS NOT NULL THEN r.label ELSE m.external_label END) AS label,
                            m.camera_make,
                            m.camera_model,
                            (e.file_key IS NOT NULL) AS has_edit,
                            (n.file_key IS NOT NULL) AS has_note,
                            (b.file_key IS NOT NULL) AS is_binned,
                            m.duration_seconds,
                            COALESCE(m.capture_date, f.modification_date) AS sort_date
                     FROM file f
                     LEFT JOIN file_metadata m
                            ON m.file_key = f.key
                           AND m.source_size = f.size
                           AND m.source_modification_date IS f.modification_date
                     LEFT JOIN rating r ON r.file_key = f.key
                     LEFT JOIN file_edit e ON e.file_key = f.key
                     LEFT JOIN file_note n ON n.file_key = f.key
                     LEFT JOIN file_bin b ON b.file_key = f.key
                     WHERE f.missing_since IS NULL
                       AND f.kind != 'companion'
                       AND NOT EXISTS (SELECT 1 FROM immich_asset ia WHERE ia.file_key = f.key AND ia.visibility = 'locked')

                     UNION ALL

                     SELECT f.key AS file_key,
                            vc.id AS copy_id,
                            vc.number AS copy_number,
                            f.root_key,
                            f.relative_path,
                            f.kind,
                            f.size,
                            f.modification_date,
                            m.capture_date,
                            m.pixel_width,
                            m.pixel_height,
                            m.orientation,
                            vc.stars AS stars,
                            COALESCE(vc.is_rejected, 0) AS is_rejected,
                            vc.label AS label,
                            m.camera_make,
                            m.camera_model,
                            (vc.edit_recipe IS NOT NULL) AS has_edit,
                            (vc.note IS NOT NULL AND vc.note <> '') AS has_note,
                            (vc.binned_at IS NOT NULL) AS is_binned,
                            m.duration_seconds,
                            COALESCE(m.capture_date, f.modification_date) AS sort_date
                     FROM virtual_copy vc
                     JOIN file f ON f.key = vc.file_key
                     LEFT JOIN file_metadata m
                            ON m.file_key = f.key
                           AND m.source_size = f.size
                           AND m.source_modification_date IS f.modification_date
                     WHERE f.missing_since IS NULL
                       AND f.kind != 'companion'
                       AND NOT EXISTS (SELECT 1 FROM immich_asset ia WHERE ia.file_key = f.key AND ia.visibility = 'locked')
                 )
                 ORDER BY sort_date ASC, file_key ASC, copy_number ASC",
            )?;
            let rows = st.query_map([], rich_grid_row_from_row)?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    /// Returns every `virtual_copy` row for present files joined with `file` and
    /// valid `file_metadata`, ordered by `COALESCE(m.capture_date, f.modification_date) ASC, f.key ASC, vc.number ASC`.
    pub fn virtual_copy_grid_rows(&self) -> Result<Vec<VirtualCopyGridRow>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT vc.id, vc.file_key, vc.number, f.root_key, f.relative_path, f.kind, f.size, f.modification_date,
                        m.capture_date, m.pixel_width, m.pixel_height, m.orientation,
                        vc.stars, COALESCE(vc.is_rejected, 0), vc.label,
                        m.camera_make, m.camera_model,
                        (vc.edit_recipe IS NOT NULL),
                        (vc.note IS NOT NULL AND vc.note <> ''),
                        (vc.binned_at IS NOT NULL),
                        m.duration_seconds
                 FROM virtual_copy vc
                 JOIN file f ON f.key = vc.file_key
                 LEFT JOIN file_metadata m
                        ON m.file_key = f.key
                       AND m.source_size = f.size
                       AND m.source_modification_date IS f.modification_date
                 WHERE f.missing_since IS NULL
                   AND f.kind != 'companion'
                   AND NOT EXISTS (SELECT 1 FROM immich_asset ia WHERE ia.file_key = f.key AND ia.visibility = 'locked')
                 ORDER BY COALESCE(m.capture_date, f.modification_date) ASC, f.key ASC, vc.number ASC",
            )?;
            let rows = st
                .query_map([], virtual_copy_grid_row_from_row)?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    /// Every missing file (`missing_since IS NOT NULL`), using the same
    /// enriched [`GridRow`] projection as [`Self::grid_rows`].
    pub fn missing_rows(&self) -> Result<Vec<GridRow>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT f.key, f.root_key, f.relative_path, f.kind, f.size, f.modification_date,
                        m.capture_date, m.pixel_width, m.pixel_height, m.orientation,
                        (CASE WHEN r.file_key IS NOT NULL THEN r.stars WHEN m.external_rating > 0 THEN m.external_rating ELSE NULL END),
                        (CASE WHEN r.file_key IS NOT NULL THEN COALESCE(r.is_rejected, 0) WHEN m.external_rating = -1 THEN 1 ELSE 0 END),
                        (CASE WHEN r.file_key IS NOT NULL THEN r.label ELSE m.external_label END),
                        m.camera_make, m.camera_model,
                        (e.file_key IS NOT NULL),
                        (n.file_key IS NOT NULL),
                        (b.file_key IS NOT NULL),
                        m.duration_seconds
                 FROM file f
                 LEFT JOIN file_metadata m ON m.file_key = f.key
                 LEFT JOIN rating r ON r.file_key = f.key
                 LEFT JOIN file_edit e ON e.file_key = f.key
                 LEFT JOIN file_note n ON n.file_key = f.key
                 LEFT JOIN file_bin b ON b.file_key = f.key
                 WHERE f.missing_since IS NOT NULL
                   AND f.kind != 'companion'
                   AND NOT EXISTS (SELECT 1 FROM immich_asset ia WHERE ia.file_key = f.key AND ia.visibility = 'locked')
                 ORDER BY f.missing_since DESC, f.filename_lower, f.key",
            )?;
            let rows = st.query_map([], grid_row_from_row)?.collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    pub fn metadata(&self, key: i64) -> Result<Option<FileMetadata>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT capture_date, capture_date_source, utc_offset_seconds, camera_make, camera_model, lens_model,
                        pixel_width, pixel_height, orientation, iso, exposure_time_seconds, f_number, focal_length_mm,
                        duration_seconds, codec_four_cc
                 FROM file_metadata WHERE file_key = ?1",
            )?;
            Ok(st
                .query_row([key], |r| {
                    Ok(FileMetadata {
                        capture_date: r.get(0)?,
                        capture_date_source: r.get(1)?,
                        utc_offset_seconds: r.get(2)?,
                        camera_make: r.get(3)?,
                        camera_model: r.get(4)?,
                        lens_model: r.get(5)?,
                        pixel_width: r.get(6)?,
                        pixel_height: r.get(7)?,
                        orientation: r.get(8)?,
                        iso: r.get(9)?,
                        exposure_time_seconds: r.get(10)?,
                        f_number: r.get(11)?,
                        focal_length_mm: r.get(12)?,
                        duration_seconds: r.get(13)?,
                        codec_four_cc: r.get(14)?,
                    })
                })
                .optional()?)
        })
    }

    /// Loads `file_metadata` rows for `keys` in chunked `IN (...)` queries instead of one
    /// round-trip per key.
    pub fn metadata_batch(&self, keys: &[i64]) -> Result<HashMap<i64, FileMetadata>> {
        if keys.is_empty() {
            return Ok(HashMap::new());
        }
        self.read(|c| {
            let mut out = HashMap::with_capacity(keys.len());
            for chunk in keys.chunks(500) {
                let placeholders = std::iter::repeat_n("?", chunk.len()).collect::<Vec<_>>().join(",");
                let sql = format!(
                    "SELECT file_key, capture_date, capture_date_source, utc_offset_seconds, camera_make, camera_model,
                            lens_model, pixel_width, pixel_height, orientation, iso, exposure_time_seconds, f_number,
                            focal_length_mm, duration_seconds, codec_four_cc
                     FROM file_metadata WHERE file_key IN ({placeholders})"
                );
                let mut st = c.prepare(&sql)?;
                let mut rows = st.query(rusqlite::params_from_iter(chunk.iter()))?;
                while let Some(r) = rows.next()? {
                    let fk: i64 = r.get(0)?;
                    out.insert(
                        fk,
                        FileMetadata {
                            capture_date: r.get(1)?,
                            capture_date_source: r.get(2)?,
                            utc_offset_seconds: r.get(3)?,
                            camera_make: r.get(4)?,
                            camera_model: r.get(5)?,
                            lens_model: r.get(6)?,
                            pixel_width: r.get(7)?,
                            pixel_height: r.get(8)?,
                            orientation: r.get(9)?,
                            iso: r.get(10)?,
                            exposure_time_seconds: r.get(11)?,
                            f_number: r.get(12)?,
                            focal_length_mm: r.get(13)?,
                            duration_seconds: r.get(14)?,
                            codec_four_cc: r.get(15)?,
                        },
                    );
                }
            }
            Ok(out)
        })
    }

    pub fn counts(&self) -> Result<Counts> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT (SELECT count(*) FROM root),
                        (SELECT count(*) FROM file WHERE missing_since IS NULL),
                        (SELECT count(*) FROM file WHERE missing_since IS NOT NULL),
                        (SELECT count(*) FROM file_metadata)",
                [],
                |r| Ok(Counts { roots: r.get(0)?, present: r.get(1)?, missing: r.get(2)?, with_metadata: r.get(3)? }),
            )?)
        })
    }
}

fn grid_row_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<GridRow> {
    let kind: String = r.get(3)?;
    let rating: Option<i64> = r.get(10)?;
    Ok(GridRow {
        key: r.get(0)?,
        root_key: r.get(1)?,
        rel: r.get(2)?,
        kind: kind_from_text(&kind).unwrap_or(MediaKind::Image),
        size: r.get::<_, i64>(4)? as u64,
        modified: r.get(5)?,
        capture_date: r.get(6)?,
        pixel_width: r.get(7)?,
        pixel_height: r.get(8)?,
        orientation: r.get(9)?,
        rating: rating.and_then(|v| (1..=5).contains(&v).then_some(v as u8)),
        is_rejected: r.get(11)?,
        label: r.get(12)?,
        camera_make: r.get(13)?,
        camera_model: r.get(14)?,
        has_edit: r.get(15)?,
        has_note: r.get(16)?,
        is_binned: r.get(17)?,
        duration_seconds: r.get(18)?,
    })
}

fn rich_grid_row_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<RichGridRow> {
    let kind: String = r.get(5)?;
    let rating: Option<i64> = r.get(12)?;
    Ok(RichGridRow {
        key: r.get(0)?,
        copy_id: r.get(1)?,
        copy_number: r.get(2)?,
        root_key: r.get(3)?,
        rel: r.get(4)?,
        kind: kind_from_text(&kind).unwrap_or(MediaKind::Image),
        size: r.get::<_, i64>(6)? as u64,
        modified: r.get(7)?,
        capture_date: r.get(8)?,
        pixel_width: r.get(9)?,
        pixel_height: r.get(10)?,
        orientation: r.get(11)?,
        rating: rating.and_then(|v| (1..=5).contains(&v).then_some(v as u8)),
        is_rejected: r.get(13)?,
        label: r.get(14)?,
        camera_make: r.get(15)?,
        camera_model: r.get(16)?,
        has_edit: r.get(17)?,
        has_note: r.get(18)?,
        is_binned: r.get(19)?,
        duration_seconds: r.get(20)?,
    })
}

fn virtual_copy_grid_row_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<VirtualCopyGridRow> {
    let kind: String = r.get(5)?;
    let stars: Option<i64> = r.get(12)?;
    Ok(VirtualCopyGridRow {
        id: r.get(0)?,
        file_key: r.get(1)?,
        number: r.get(2)?,
        root_key: r.get(3)?,
        rel: r.get(4)?,
        kind: kind_from_text(&kind).unwrap_or(MediaKind::Image),
        size: r.get::<_, i64>(6)? as u64,
        modified: r.get(7)?,
        capture_date: r.get(8)?,
        pixel_width: r.get(9)?,
        pixel_height: r.get(10)?,
        orientation: r.get(11)?,
        stars: stars.and_then(|v| (1..=5).contains(&v).then_some(v as u8)),
        is_rejected: r.get(13)?,
        label: r.get(14)?,
        camera_make: r.get(15)?,
        camera_model: r.get(16)?,
        has_edit: r.get(17)?,
        has_note: r.get(18)?,
        is_binned: r.get(19)?,
        duration_seconds: r.get(20)?,
    })
}
