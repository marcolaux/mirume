//! Read-only Capture One catalog (`.cocatalog` / `.cocatalogdb`) inspector and
//! importer, mirroring `Sources/MirumeDB/CaptureOneCatalogImporter.swift`.
//!
//! - Opens the Capture One SQLite file strictly read-only (`SQLITE_OPEN_READ_ONLY`).
//! - Never modifies the Capture One catalog and never touches files on disk.
//! - Resolves Capture One image paths purely against files already scanned in
//!   Mirume's [`Library`] via user-confirmed root prefix mappings.
//! - Parses `ZSMARTCRITERIA` XML with a small self-contained recursive tag
//!   parser (`<MatchOperator Kind="AND|OR">` / `<Condition>` / `<Key>` /
//!   `<Operator>` / `<Criterion>`), adding zero extra dependencies to `mirume-db`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use mirume_core::smart_album::{
    ColorLabel, MatchKind, SmartAlbumField, SmartAlbumOperator, SmartAlbumPredicate, SmartAlbumRule, SmartAlbumValue,
    parse_iso8601_utc,
};
use rusqlite::{Connection, OpenFlags, params};
use unicode_normalization::UnicodeNormalization;

use crate::{DbError, Library, Result, Root, now};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogRoot {
    pub prefix: String,
    pub image_count: usize,
    pub album_member_count: usize,
    pub is_managed: bool,
    pub suggested_local_path: Option<String>,
    pub matched_images: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogGroup {
    pub id: i64,
    pub uuid: String,
    pub name: String,
    pub parent_group_id: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogAlbum {
    pub id: i64,
    pub uuid: String,
    pub name: String,
    pub parent_group_id: Option<i64>,
    pub image_pks: Vec<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CatalogSmartAlbum {
    pub id: i64,
    pub uuid: String,
    pub name: String,
    pub parent_group_id: Option<i64>,
    pub predicate: SmartAlbumPredicate,
    pub unsupported_rules: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct CaptureOneInspection {
    pub catalog_path: PathBuf,
    pub database_path: PathBuf,
    pub catalog_name: String,
    pub total_images: usize,
    pub roots: Vec<CatalogRoot>,
    pub groups: Vec<CatalogGroup>,
    pub albums: Vec<CatalogAlbum>,
    pub smart_albums: Vec<CatalogSmartAlbum>,
    pub rated_image_count: usize,
    pub labeled_image_count: usize,
    pub keyworded_image_count: usize,
    pub mirume_roots: Vec<Root>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureOneMappingPreview {
    pub root_matches: HashMap<String, usize>,
    pub total_matched_images: usize,
    pub total_matched_album_members: usize,
    pub total_album_members: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureOneImportOptions {
    pub import_albums: bool,
    pub import_smart_albums: bool,
    pub import_ratings: bool,
    pub overwrite_existing_ratings: bool,
    pub import_color_labels: bool,
    pub overwrite_existing_labels: bool,
    pub import_keywords: bool,
}

impl Default for CaptureOneImportOptions {
    fn default() -> Self {
        Self {
            import_albums: true,
            import_smart_albums: true,
            import_ratings: true,
            overwrite_existing_ratings: false,
            import_color_labels: true,
            overwrite_existing_labels: false,
            import_keywords: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptureOneImportReport {
    pub matched_images: usize,
    pub unmatched_images: usize,
    pub groups_created: usize,
    pub groups_updated: usize,
    pub albums_created: usize,
    pub albums_updated: usize,
    pub album_memberships_added: usize,
    pub smart_albums_created: usize,
    pub smart_albums_updated: usize,
    pub ratings_applied: usize,
    pub keyword_links_added: usize,
    pub warnings: Vec<String>,
}

struct LoadedImage {
    pk: i64,
    root_prefix: String,
    relative_file_path: String,
    is_managed: bool,
    rating: Option<u8>,
    color_label: Option<ColorLabel>,
    keywords: Vec<String>,
}

struct LoadedCatalog {
    database_path: PathBuf,
    catalog_name: String,
    images: HashMap<i64, LoadedImage>,
    groups: Vec<CatalogGroup>,
    albums: Vec<CatalogAlbum>,
    smart_albums: Vec<CatalogSmartAlbum>,
}

pub struct CaptureOneCatalogImporter;

impl CaptureOneCatalogImporter {
    /// Resolves a `.cocatalog` package directory or direct `.cocatalogdb` file
    /// to its SQLite database path.
    pub fn resolve_database_path(path: &Path) -> Result<PathBuf> {
        if !path.exists() {
            return Err(DbError::Refused(format!("Capture One catalog not found: {}", path.display())));
        }
        if !path.is_dir() {
            return Ok(path.to_path_buf());
        }
        let entries: Vec<PathBuf> = std::fs::read_dir(path)
            .map_err(|e| DbError::Refused(e.to_string()))?
            .filter_map(|e| e.ok().map(|d| d.path()))
            .collect();
        if let Some(db) = entries.iter().find(|p| has_ext(p, &["cocatalogdb"])) {
            return Ok(db.clone());
        }
        if let Some(db) = entries.iter().find(|p| has_ext(p, &["db", "sqlite", "sqlite3"])) {
            return Ok(db.clone());
        }
        Err(DbError::Refused(format!("No .cocatalogdb found inside {}", path.display())))
    }

    /// Inspects a Capture One catalog strictly read-only and suggests root
    /// prefix mappings against folders already scanned in `library`.
    pub fn inspect(catalog_path: &Path, library: &Library) -> Result<CaptureOneInspection> {
        let loaded = load_catalog(catalog_path)?;
        let (mirume_roots, file_index) = load_mirume_file_index(library)?;

        let mut album_member_pks: HashSet<i64> = HashSet::new();
        for album in &loaded.albums {
            album_member_pks.extend(album.image_pks.iter().copied());
        }

        let mut by_prefix: HashMap<&str, Vec<&LoadedImage>> = HashMap::new();
        for img in loaded.images.values() {
            by_prefix.entry(img.root_prefix.as_str()).or_default().push(img);
        }

        let mut roots = Vec::new();
        for (prefix, imgs) in by_prefix {
            let is_managed = imgs.first().is_some_and(|i| i.is_managed);
            let album_member_count = imgs.iter().filter(|i| album_member_pks.contains(&i.pk)).count();
            let sample: Vec<&LoadedImage> = imgs.iter().copied().take(60).collect();
            let suggested = suggest_local_path(prefix, &sample, &mirume_roots, &file_index);
            let matched_images = suggested
                .as_deref()
                .map_or(0, |loc| count_matches(&imgs, loc, &file_index));
            roots.push(CatalogRoot {
                prefix: prefix.to_owned(),
                image_count: imgs.len(),
                album_member_count,
                is_managed,
                suggested_local_path: suggested,
                matched_images,
            });
        }
        roots.sort_by(|a, b| {
            b.album_member_count
                .cmp(&a.album_member_count)
                .then_with(|| b.image_count.cmp(&a.image_count))
                .then_with(|| a.prefix.cmp(&b.prefix))
        });

        let rated_image_count = loaded.images.values().filter(|i| i.rating.is_some()).count();
        let labeled_image_count = loaded.images.values().filter(|i| i.color_label.is_some()).count();
        let keyworded_image_count = loaded.images.values().filter(|i| !i.keywords.is_empty()).count();

        Ok(CaptureOneInspection {
            catalog_path: catalog_path.to_path_buf(),
            database_path: loaded.database_path,
            catalog_name: loaded.catalog_name,
            total_images: loaded.images.len(),
            roots,
            groups: loaded.groups,
            albums: loaded.albums,
            smart_albums: loaded.smart_albums,
            rated_image_count,
            labeled_image_count,
            keyworded_image_count,
            mirume_roots,
        })
    }

    /// Evaluates match counts for user-edited `c1_root_prefix -> local_path` mappings.
    pub fn evaluate_mappings(
        mappings: &HashMap<String, String>,
        catalog_path: &Path,
        library: &Library,
    ) -> Result<CaptureOneMappingPreview> {
        let loaded = load_catalog(catalog_path)?;
        let (_, file_index) = load_mirume_file_index(library)?;

        let mut by_prefix: HashMap<&str, Vec<&LoadedImage>> = HashMap::new();
        for img in loaded.images.values() {
            by_prefix.entry(img.root_prefix.as_str()).or_default().push(img);
        }

        let mut root_matches = HashMap::new();
        let mut matched_pks = HashSet::new();
        for (prefix, imgs) in by_prefix {
            let local = mappings.get(prefix).map(|s| s.trim()).filter(|s| !s.is_empty());
            let Some(local) = local else {
                root_matches.insert(prefix.to_owned(), 0);
                continue;
            };
            let mut count = 0;
            for img in imgs {
                if resolve_file_key(img, local, &file_index).is_some() {
                    count += 1;
                    matched_pks.insert(img.pk);
                }
            }
            root_matches.insert(prefix.to_owned(), count);
        }

        let mut total_album_members = 0;
        let mut total_matched_album_members = 0;
        for album in &loaded.albums {
            total_album_members += album.image_pks.len();
            total_matched_album_members += album.image_pks.iter().filter(|pk| matched_pks.contains(pk)).count();
        }

        Ok(CaptureOneMappingPreview {
            root_matches,
            total_matched_images: matched_pks.len(),
            total_matched_album_members,
            total_album_members,
        })
    }

    /// Imports groups, albums, smart albums, ratings, color labels, and keywords
    /// idempotently into `library` using `c1:<uuid>` external IDs.
    pub fn perform_import(
        catalog_path: &Path,
        mappings: &HashMap<String, String>,
        options: &CaptureOneImportOptions,
        library: &Library,
    ) -> Result<CaptureOneImportReport> {
        let loaded = load_catalog(catalog_path)?;
        let (_, file_index) = load_mirume_file_index(library)?;

        let mut report = CaptureOneImportReport::default();
        let mut resolved_keys: HashMap<i64, i64> = HashMap::with_capacity(loaded.images.len());

        for img in loaded.images.values() {
            let Some(local) = mappings.get(&img.root_prefix).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
                report.unmatched_images += 1;
                continue;
            };
            if let Some(fk) = resolve_file_key(img, local, &file_index) {
                resolved_keys.insert(img.pk, fk);
                report.matched_images += 1;
            } else {
                report.unmatched_images += 1;
            }
        }

        // 1. Groups in topological order (parents before children).
        let mut group_key_map: HashMap<i64, i64> = HashMap::new();
        if options.import_albums || options.import_smart_albums {
            for group in topological_groups(&loaded.groups) {
                let parent_key = group.parent_group_id.and_then(|pid| group_key_map.get(&pid).copied());
                let (rec, created) =
                    library.upsert_album_group(&format!("c1:{}", group.uuid), &group.name, parent_key)?;
                group_key_map.insert(group.id, rec.key);
                if created {
                    report.groups_created += 1;
                } else {
                    report.groups_updated += 1;
                }
            }
        }

        // 2. Manual Albums & memberships.
        if options.import_albums {
            for album in &loaded.albums {
                let parent_key = album.parent_group_id.and_then(|pid| group_key_map.get(&pid).copied());
                let (rec, created) = library.upsert_album(&format!("c1:{}", album.uuid), &album.name, parent_key)?;
                if created {
                    report.albums_created += 1;
                } else {
                    report.albums_updated += 1;
                }
                let file_keys: Vec<i64> = album
                    .image_pks
                    .iter()
                    .filter_map(|pk| resolved_keys.get(pk).copied())
                    .collect();
                if !file_keys.is_empty() {
                    let added = library.write(|tx| {
                        let mut st =
                            tx.prepare_cached("INSERT OR IGNORE INTO album_member (album_key, file_key) VALUES (?1, ?2)")?;
                        let mut n = 0usize;
                        for fk in &file_keys {
                            n += st.execute(params![rec.key, fk])?;
                        }
                        Ok(n)
                    })?;
                    report.album_memberships_added += added;
                }
            }
        }

        // 3. Smart Albums.
        if options.import_smart_albums {
            for smart in &loaded.smart_albums {
                let parent_key = smart.parent_group_id.and_then(|pid| group_key_map.get(&pid).copied());
                let (_, created) = library.upsert_smart_album(
                    &format!("c1:{}", smart.uuid),
                    &smart.name,
                    &smart.predicate,
                    parent_key,
                )?;
                if created {
                    report.smart_albums_created += 1;
                } else {
                    report.smart_albums_updated += 1;
                }
                if !smart.unsupported_rules.is_empty() {
                    report.warnings.push(format!(
                        "Smart View \"{}\": skipped unsupported Capture One rules ({}).",
                        smart.name,
                        smart.unsupported_rules.join(", ")
                    ));
                }
            }
        }

        // 4. Ratings & Color Labels.
        if options.import_ratings || options.import_color_labels {
            let t = now();
            let applied = library.write(|tx| {
                let mut count = 0usize;
                for (&pk, &fk) in &resolved_keys {
                    let Some(img) = loaded.images.get(&pk) else { continue };
                    let stars = if options.import_ratings { img.rating.map(i64::from) } else { None };
                    let label = if options.import_color_labels {
                        img.color_label.map(|c| c.xmp_name())
                    } else {
                        None
                    };
                    if stars.is_none() && label.is_none() {
                        continue;
                    }
                    let existing: Option<(Option<i64>, Option<String>)> = tx
                        .prepare_cached("SELECT stars, label FROM rating WHERE file_key = ?1")?
                        .query_row([fk], |r| Ok((r.get(0)?, r.get(1)?)))
                        .ok();
                    match existing {
                        None => {
                            tx.execute(
                                "INSERT INTO rating (file_key, stars, is_rejected, label, updated_at)
                                 VALUES (?1, ?2, 0, ?3, ?4)",
                                params![fk, stars, label, t],
                            )?;
                            count += 1;
                        }
                        Some((cur_stars, cur_label)) => {
                            let next_stars = if stars.is_some() && (options.overwrite_existing_ratings || cur_stars.is_none()) {
                                stars
                            } else {
                                cur_stars
                            };
                            let next_label = if label.is_some()
                                && (options.overwrite_existing_labels
                                    || cur_label.as_deref().is_none_or(str::is_empty))
                            {
                                label.map(str::to_owned)
                            } else {
                                cur_label.clone()
                            };
                            if next_stars != cur_stars || next_label != cur_label {
                                tx.execute(
                                    "UPDATE rating SET stars = ?2, label = ?3, updated_at = ?4 WHERE file_key = ?1",
                                    params![fk, next_stars, next_label, t],
                                )?;
                                count += 1;
                            }
                        }
                    }
                }
                Ok(count)
            })?;
            report.ratings_applied = applied;
        }

        // 5. Keywords merged as user tags (`source = 1`).
        if options.import_keywords {
            let t = now();
            let added = library.write(|tx| {
                let mut count = 0usize;
                for (&pk, &fk) in &resolved_keys {
                    let Some(img) = loaded.images.get(&pk) else { continue };
                    for kw in &img.keywords {
                        let trimmed = kw.trim();
                        let name_key = trimmed.to_lowercase();
                        if name_key.is_empty() {
                            continue;
                        }
                        tx.execute(
                            "INSERT OR IGNORE INTO tag (id, name, name_key, created_at) VALUES (?1, ?2, ?3, ?4)",
                            params![crate::new_id(), trimmed, name_key, t],
                        )?;
                        let tag_key: i64 =
                            tx.query_row("SELECT key FROM tag WHERE name_key = ?1", [&name_key], |r| r.get(0))?;
                        count += tx.execute(
                            "INSERT OR IGNORE INTO file_tag (file_key, tag_key, source, updated_at)
                             VALUES (?1, ?2, 1, ?3)",
                            params![fk, tag_key, t],
                        )?;
                    }
                }
                Ok(count)
            })?;
            report.keyword_links_added = added;
        }

        Ok(report)
    }
}

fn has_ext(path: &Path, exts: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

fn load_catalog(catalog_path: &Path) -> Result<LoadedCatalog> {
    let db_path = CaptureOneCatalogImporter::resolve_database_path(catalog_path)?;
    let catalog_name = catalog_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Capture One".to_owned());

    let conn = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI)?;
    let tables: HashSet<String> = {
        let mut st = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?;
        st.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?
    };
    if !tables.contains("ZCOLLECTION") || !tables.contains("ZIMAGE") || !tables.contains("ZPATHLOCATION") {
        return Err(DbError::Refused(
            "Unsupported Capture One catalog schema: missing ZCOLLECTION, ZIMAGE, or ZPATHLOCATION".into(),
        ));
    }

    // 1. Dynamic entity IDs from ZENTITIES (fallback Z_PRIMARYKEY).
    let mut ent_by_name: HashMap<String, i64> = HashMap::new();
    if tables.contains("ZENTITIES") {
        let mut st = conn.prepare("SELECT Z_ENT, ZNAME FROM ZENTITIES")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            if let (Ok(ent), Ok(name)) = (r.get::<_, i64>(0), r.get::<_, String>(1)) {
                ent_by_name.insert(name, ent);
            }
        }
    } else if tables.contains("Z_PRIMARYKEY") {
        let mut st = conn.prepare("SELECT Z_ENT, Z_NAME FROM Z_PRIMARYKEY")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            if let (Ok(ent), Ok(name)) = (r.get::<_, i64>(0), r.get::<_, String>(1)) {
                ent_by_name.insert(name, ent);
            }
        }
    }

    let album_ent = *ent_by_name.get("AlbumCollection").unwrap_or(&2);
    let smart_ent = *ent_by_name.get("SmartCollection").unwrap_or(&5);
    let group_ent = *ent_by_name.get("VirtualFolderCollection").unwrap_or(&8);
    let project_ent = *ent_by_name.get("ProjectCollection").unwrap_or(&7);

    // 2. Load ZPATHLOCATION.
    struct RawLoc {
        win_root: Option<String>,
        mac_root: Option<String>,
        rel_path: Option<String>,
        is_relative: bool,
    }
    let mut locations: HashMap<i64, RawLoc> = HashMap::new();
    {
        let mut st = conn.prepare("SELECT Z_PK, ZWINROOT, ZMACROOT, ZRELATIVEPATH, ZISRELATIVE FROM ZPATHLOCATION")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let pk: i64 = r.get(0)?;
            let is_rel: i64 = r.get::<_, Option<i64>>(4)?.unwrap_or(0);
            locations.insert(
                pk,
                RawLoc { win_root: r.get(1)?, mac_root: r.get(2)?, rel_path: r.get(3)?, is_relative: is_rel != 0 },
            );
        }
    }

    // 3. Variant metadata (ratings, color tags, keywords).
    #[derive(Default)]
    struct ImgMeta {
        rating: Option<u8>,
        color_label: Option<ColorLabel>,
        keywords: BTreeSet<String>,
    }
    let mut meta_by_img: HashMap<i64, ImgMeta> = HashMap::new();
    if tables.contains("ZVARIANT") && tables.contains("ZVARIANTLAYER") && tables.contains("ZVARIANTMETADATA") {
        let mut st = conn.prepare(
            "SELECT v.ZIMAGE, vm.ZBASIC_RATING, vm.ZCOLOR_TAG_INDEX, vm.ZBASIC_LABEL, vm.ZCONTENT_KEYWORDS
             FROM ZVARIANT v
             JOIN ZVARIANTLAYER vl ON vl.Z_PK = COALESCE(v.ZCOMBINEDSETTINGS, v.ZADJUSTMENTLAYER)
             JOIN ZVARIANTMETADATA vm ON vm.Z_PK = vl.ZMETADATA
             WHERE v.ZIMAGE IS NOT NULL
             ORDER BY v.ZIMAGE, COALESCE(v.ZINDEX, 0) ASC",
        )?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let img_pk: i64 = r.get(0)?;
            let entry = meta_by_img.entry(img_pk).or_default();
            if let Ok(Some(raw_rating)) = r.get::<_, Option<i64>>(1)
                && (1..=5).contains(&raw_rating)
            {
                let v = raw_rating as u8;
                entry.rating = Some(entry.rating.map_or(v, |cur| cur.max(v)));
            }
            if entry.color_label.is_none() {
                if let Ok(Some(idx)) = r.get::<_, Option<i32>>(2)
                    && let Some(c) = ColorLabel::from_capture_one_index(idx)
                {
                    entry.color_label = Some(c);
                } else if let Ok(Some(lbl)) = r.get::<_, Option<String>>(3)
                    && let Some(c) = ColorLabel::from_xmp_label(&lbl)
                {
                    entry.color_label = Some(c);
                }
            }
            if let Ok(Some(raw_kw)) = r.get::<_, Option<String>>(4) {
                for kw in parse_keywords(&raw_kw) {
                    entry.keywords.insert(kw);
                }
            }
        }
    }

    // 4. Non-trashed ZIMAGE rows.
    let mut images: HashMap<i64, LoadedImage> = HashMap::new();
    {
        let mut st = conn.prepare(
            "SELECT Z_PK, ZIMAGELOCATION, ZIMAGEFILENAME, ZISINSIDECATALOG
             FROM ZIMAGE WHERE COALESCE(ZISTRASHED, 0) = 0",
        )?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let pk: i64 = r.get(0)?;
            let Some(filename) = r.get::<_, Option<String>>(2)? else { continue };
            if filename.is_empty() {
                continue;
            }
            let loc_pk: Option<i64> = r.get(1)?;
            let inside = r.get::<_, Option<i64>>(3)?.unwrap_or(0) != 0;
            let raw_loc = loc_pk.and_then(|k| locations.get(&k));
            let (full_dir, is_managed) = canonical_directory(
                raw_loc.and_then(|l| l.win_root.as_deref()),
                raw_loc.and_then(|l| l.mac_root.as_deref()),
                raw_loc.and_then(|l| l.rel_path.as_deref()),
                raw_loc.is_some_and(|l| l.is_relative) || inside,
            );
            let (root_prefix, sub_dir) = split_root_prefix(&full_dir, is_managed);
            let relative_file_path = if sub_dir.is_empty() { filename } else { format!("{sub_dir}/{filename}") };
            let meta = meta_by_img.remove(&pk);
            images.insert(
                pk,
                LoadedImage {
                    pk,
                    root_prefix,
                    relative_file_path,
                    is_managed,
                    rating: meta.as_ref().and_then(|m| m.rating),
                    color_label: meta.as_ref().and_then(|m| m.color_label),
                    keywords: meta.map(|m| m.keywords.into_iter().collect()).unwrap_or_default(),
                },
            );
        }
    }

    // 5. System collection PKs to exclude.
    let mut excluded_pks: HashSet<i64> = HashSet::new();
    {
        let cols: HashSet<String> = {
            let mut st = conn.prepare("PRAGMA table_info(ZCOLLECTION)")?;
            st.query_map([], |r| r.get(1))?.filter_map(std::result::Result::ok).collect()
        };
        let sys_cols: Vec<&str> = [
            "ZLASTCAPTURESCOLLECTION",
            "ZLASTIMPORTSCOLLECTION",
            "ZTRASHCOLLECTION",
            "ZALLIMAGESCOLLECTION",
        ]
        .into_iter()
        .filter(|c| cols.contains(*c))
        .collect();
        if !sys_cols.is_empty() {
            let sql = format!("SELECT {} FROM ZCOLLECTION WHERE Z_ENT = ?1", sys_cols.join(", "));
            let mut st = conn.prepare(&sql)?;
            let mut rows = st.query([project_ent])?;
            while let Some(r) = rows.next()? {
                for i in 0..sys_cols.len() {
                    if let Ok(Some(pk)) = r.get::<_, Option<i64>>(i) {
                        excluded_pks.insert(pk);
                    }
                }
            }
        }
    }

    // 6. Collections: groups, albums, smart albums.
    struct RawCol {
        pk: i64,
        ent: i64,
        uuid: String,
        name: String,
        parent: Option<i64>,
        smart_xml: Option<String>,
    }
    let mut raw_cols = Vec::new();
    {
        let mut st = conn.prepare(
            "SELECT Z_PK, Z_ENT, ZUUID, ZNAME, ZPARENT, ZSMARTCRITERIA
             FROM ZCOLLECTION WHERE Z_ENT IN (?1, ?2, ?3)
             ORDER BY COALESCE(ZCOLLECTIONINDEX, Z_PK), Z_PK",
        )?;
        let mut rows = st.query(params![group_ent, album_ent, smart_ent])?;
        while let Some(r) = rows.next()? {
            let pk: i64 = r.get(0)?;
            let ent: i64 = r.get(1)?;
            let uuid = r
                .get::<_, Option<String>>(2)?
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("pk-{pk}"));
            let name = r.get::<_, Option<String>>(3)?.map(|s| s.trim().to_owned()).unwrap_or_default();
            let parent = r.get::<_, Option<i64>>(4)?.filter(|&p| p > 0);
            let smart_xml: Option<String> = r.get(5)?;
            raw_cols.push(RawCol { pk, ent, uuid, name, parent, smart_xml });
        }
    }

    let parent_by_pk: HashMap<i64, i64> = raw_cols.iter().filter_map(|c| c.parent.map(|p| (c.pk, p))).collect();
    let is_under_excluded = |pk: i64| -> bool {
        let mut cur = Some(pk);
        for _ in 0..64 {
            let Some(c) = cur else { break };
            if excluded_pks.contains(&c) {
                return true;
            }
            cur = parent_by_pk.get(&c).copied();
        }
        false
    };

    let mut group_pks: HashSet<i64> = HashSet::new();
    let mut raw_groups = Vec::new();
    let mut raw_albums = Vec::new();
    let mut smart_albums = Vec::new();

    for c in raw_cols {
        if c.name.is_empty() || is_under_excluded(c.pk) {
            continue;
        }
        if c.ent == group_ent {
            group_pks.insert(c.pk);
            raw_groups.push(c);
        } else if c.ent == album_ent {
            raw_albums.push(c);
        } else if c.ent == smart_ent {
            let parsed = parse_smart_criteria(c.smart_xml.as_deref().unwrap_or(""));
            smart_albums.push(CatalogSmartAlbum {
                id: c.pk,
                uuid: c.uuid,
                name: c.name,
                parent_group_id: c.parent,
                predicate: parsed.predicate,
                unsupported_rules: parsed.unsupported_rules,
            });
        }
    }

    let groups: Vec<CatalogGroup> = raw_groups
        .into_iter()
        .map(|g| CatalogGroup {
            id: g.pk,
            uuid: g.uuid,
            name: g.name,
            parent_group_id: g.parent.filter(|p| group_pks.contains(p)),
        })
        .collect();
    for s in &mut smart_albums {
        s.parent_group_id = s.parent_group_id.filter(|p| group_pks.contains(p));
    }

    // 7. Manual album memberships.
    let album_pk_set: HashSet<i64> = raw_albums.iter().map(|a| a.pk).collect();
    let mut members_by_album: HashMap<i64, Vec<i64>> = HashMap::new();
    if !album_pk_set.is_empty() {
        if tables.contains("ZVARIANTINCOLLECTION") && tables.contains("ZVARIANT") {
            let mut st = conn.prepare(
                "SELECT vc.ZCOLLECTION, v.ZIMAGE
                 FROM ZVARIANTINCOLLECTION vc JOIN ZVARIANT v ON v.Z_PK = vc.ZVARIANT
                 WHERE v.ZIMAGE IS NOT NULL",
            )?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let col_pk: i64 = r.get(0)?;
                let img_pk: i64 = r.get(1)?;
                if album_pk_set.contains(&col_pk) && images.contains_key(&img_pk) {
                    members_by_album.entry(col_pk).or_default().push(img_pk);
                }
            }
        }
        if tables.contains("ZIMAGEINCOLLECTION") {
            let mut st = conn.prepare("SELECT ZCOLLECTION, ZIMAGE FROM ZIMAGEINCOLLECTION")?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let col_pk: i64 = r.get(0)?;
                let img_pk: i64 = r.get(1)?;
                if album_pk_set.contains(&col_pk) && images.contains_key(&img_pk) {
                    members_by_album.entry(col_pk).or_default().push(img_pk);
                }
            }
        }
    }

    let albums: Vec<CatalogAlbum> = raw_albums
        .into_iter()
        .map(|a| {
            let mut seen = HashSet::new();
            let pks = members_by_album
                .remove(&a.pk)
                .unwrap_or_default()
                .into_iter()
                .filter(|pk| seen.insert(*pk))
                .collect();
            CatalogAlbum {
                id: a.pk,
                uuid: a.uuid,
                name: a.name,
                parent_group_id: a.parent.filter(|p| group_pks.contains(p)),
                image_pks: pks,
            }
        })
        .collect();

    Ok(LoadedCatalog { database_path: db_path, catalog_name, images, groups, albums, smart_albums })
}

fn load_mirume_file_index(library: &Library) -> Result<(Vec<Root>, HashMap<String, i64>)> {
    let roots = library.roots()?;
    let index = library.read(|c| {
        let mut map = HashMap::new();
        let mut st = c.prepare_cached(
            "SELECT f.key, rt.path, f.relative_path
             FROM file f JOIN root rt ON rt.key = f.root_key
             WHERE f.kind IN ('photo', 'raw', 'video')",
        )?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let key: i64 = r.get(0)?;
            let root_path: String = r.get(1)?;
            let rel_path: String = r.get(2)?;
            let norm = normalize_match_path(&format!("{root_path}/{rel_path}"));
            map.entry(norm).or_insert(key);
        }
        Ok(map)
    })?;
    Ok((roots, index))
}

fn canonical_directory(
    win_root: Option<&str>,
    mac_root: Option<&str>,
    relative_path: Option<&str>,
    is_relative: bool,
) -> (String, bool) {
    let rel = relative_path
        .unwrap_or("")
        .replace('\\', "/")
        .trim_matches('/')
        .to_owned();
    if is_relative {
        return (if rel.is_empty() { "<Catalog>".into() } else { format!("<Catalog>/{rel}") }, true);
    }
    if let Some(mac) = mac_root.map(str::trim).filter(|s| !s.is_empty()) {
        let clean = if mac == "/" { "" } else { mac.trim_matches('/') };
        let path = match (clean.is_empty(), rel.is_empty()) {
            (true, true) => "/".to_owned(),
            (true, false) => format!("/{rel}"),
            (false, true) => format!("/{clean}"),
            (false, false) => format!("/{clean}/{rel}"),
        };
        return (path, false);
    }
    if let Some(win) = win_root.map(str::trim).filter(|s| !s.is_empty()) {
        let clean = win.replace('\\', "/").trim_matches('/').to_owned();
        let path = if rel.is_empty() { clean } else { format!("{clean}/{rel}") };
        return (path, false);
    }
    (if rel.is_empty() { "<Unknown>".into() } else { format!("/{rel}") }, false)
}

fn split_root_prefix(full_dir: &str, is_managed: bool) -> (String, String) {
    if is_managed {
        let parts: Vec<&str> = full_dir.split('/').filter(|p| !p.is_empty()).collect();
        if parts.len() >= 2 {
            return (format!("{}/{}", parts[0], parts[1]), parts[2..].join("/"));
        }
        return (full_dir.to_owned(), String::new());
    }
    let is_unix = full_dir.starts_with('/');
    let parts: Vec<&str> = full_dir.split('/').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return (full_dir.to_owned(), String::new());
    }
    if is_unix {
        let n = if parts[0] == "Volumes" && parts.len() >= 2 {
            2
        } else if (parts[0] == "Users" || parts[0] == "home") && parts.len() >= 3 {
            3
        } else {
            parts.len().min(2)
        };
        (format!("/{}", parts[..n].join("/")), parts[n..].join("/"))
    } else {
        let n = if parts.len() >= 4 && parts[1].eq_ignore_ascii_case("users") { 4 } else { parts.len().min(2) };
        (parts[..n].join("/"), parts[n..].join("/"))
    }
}

fn suggest_local_path(
    prefix: &str,
    sample: &[&LoadedImage],
    mirume_roots: &[Root],
    file_index: &HashMap<String, i64>,
) -> Option<String> {
    if sample.is_empty() || file_index.is_empty() {
        return None;
    }
    let mut candidates = Vec::new();
    if prefix.starts_with('/') {
        candidates.push(prefix.to_owned());
    }
    let last_comp = prefix.split('/').rfind(|p| !p.is_empty());
    for root in mirume_roots {
        let p = root.path.trim_end_matches('/').to_owned();
        candidates.push(p.clone());
        if let Some(lc) = last_comp {
            candidates.push(format!("{p}/{lc}"));
            if let Some(parent) = Path::new(&p).parent().and_then(|x| x.to_str())
                && parent != "/"
                && parent != p
            {
                candidates.push(parent.to_owned());
            }
        }
    }
    let mut seen = HashSet::new();
    let mut best: Option<String> = None;
    let mut best_hits = 0usize;
    for cand in candidates {
        if !seen.insert(cand.clone()) {
            continue;
        }
        let hits = count_matches(sample, &cand, file_index);
        if hits > best_hits {
            best_hits = hits;
            best = Some(cand);
        }
    }
    (best_hits > 0).then_some(best).flatten()
}

fn count_matches(images: &[&LoadedImage], mapped_root: &str, file_index: &HashMap<String, i64>) -> usize {
    images.iter().filter(|i| resolve_file_key(i, mapped_root, file_index).is_some()).count()
}

fn resolve_file_key(img: &LoadedImage, mapped_root: &str, file_index: &HashMap<String, i64>) -> Option<i64> {
    let joined = format!("{mapped_root}/{}", img.relative_file_path);
    file_index.get(&normalize_match_path(&joined)).copied()
}

fn normalize_match_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let parts: Vec<&str> = replaced.split('/').filter(|p| !p.is_empty()).collect();
    let joined = format!("/{}", parts.join("/"));
    joined.nfc().collect::<String>().to_lowercase()
}

fn parse_keywords(raw: &str) -> Vec<String> {
    raw.split([',', ';', '|', '\n', '\r'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn topological_groups(groups: &[CatalogGroup]) -> Vec<CatalogGroup> {
    let mut remaining: Vec<CatalogGroup> = groups.to_vec();
    let mut emitted: HashSet<i64> = HashSet::new();
    let mut out = Vec::with_capacity(groups.len());
    while !remaining.is_empty() {
        let mut next = Vec::new();
        let mut rest = Vec::new();
        for g in remaining {
            if g.parent_group_id.is_none_or(|p| emitted.contains(&p)) {
                next.push(g);
            } else {
                rest.push(g);
            }
        }
        if next.is_empty() {
            out.extend(rest);
            break;
        }
        for g in next {
            emitted.insert(g.id);
            out.push(g);
        }
        remaining = rest;
    }
    out
}

// ---- Tiny Self-Contained Recursive Tag Parser for Capture One `ZSMARTCRITERIA` XML ----

pub struct SmartCriteriaParseResult {
    pub predicate: SmartAlbumPredicate,
    pub unsupported_rules: Vec<String>,
}

/// Parses Capture One's `<MatchOperator Kind="AND|OR">` / `<Condition>` XML
/// into a [`SmartAlbumPredicate`] tree.
pub fn parse_smart_criteria(xml: &str) -> SmartCriteriaParseResult {
    if xml.trim().is_empty() {
        return SmartCriteriaParseResult {
            predicate: SmartAlbumPredicate::Group { match_kind: MatchKind::All, children: Vec::new() },
            unsupported_rules: Vec::new(),
        };
    }

    struct GroupBuilder {
        match_kind: MatchKind,
        children: Vec<SmartAlbumPredicate>,
    }
    struct CondBuilder {
        enabled: bool,
        key: String,
        op_code: String,
        criterion: String,
    }

    let mut group_stack: Vec<GroupBuilder> = Vec::new();
    let mut active_cond: Option<CondBuilder> = None;
    let mut active_leaf: Option<&'static str> = None;
    let mut text_buf = String::new();
    let mut root: Option<SmartAlbumPredicate> = None;
    let mut unsupported = Vec::new();

    let mut cursor = xml;
    while let Some(lt) = cursor.find('<') {
        let text = &cursor[..lt];
        if active_leaf.is_some() {
            text_buf.push_str(&xml_unescape(text));
        }
        let after_lt = &cursor[lt + 1..];
        let Some(gt) = after_lt.find('>') else { break };
        let tag_raw = after_lt[..gt].trim();
        cursor = &after_lt[gt + 1..];

        if tag_raw.is_empty() || tag_raw.starts_with('?') || tag_raw.starts_with('!') {
            continue;
        }

        if let Some(close_name) = tag_raw.strip_prefix('/') {
            let name = close_name.trim();
            match name {
                "Key" => {
                    if let Some(c) = active_cond.as_mut() {
                        c.key = text_buf.trim().to_owned();
                    }
                    active_leaf = None;
                }
                "Operator" => {
                    if let Some(c) = active_cond.as_mut() {
                        c.op_code = text_buf.trim().to_owned();
                    }
                    active_leaf = None;
                }
                "Criterion" => {
                    if let Some(c) = active_cond.as_mut() {
                        c.criterion = text_buf.trim().to_owned();
                    }
                    active_leaf = None;
                }
                "Condition" => {
                    if let Some(cond) = active_cond.take()
                        && cond.enabled
                    {
                        if let Some(rule) = translate_c1_condition(&cond.key, &cond.op_code, &cond.criterion) {
                            if let Some(top) = group_stack.last_mut() {
                                top.children.push(SmartAlbumPredicate::Rule(rule));
                            } else {
                                root = Some(SmartAlbumPredicate::Rule(rule));
                            }
                        } else if !cond.key.is_empty() {
                            unsupported.push(cond.key);
                        }
                    }
                }
                "MatchOperator" => {
                    if let Some(finished) = group_stack.pop() {
                        let node = SmartAlbumPredicate::Group {
                            match_kind: finished.match_kind,
                            children: finished.children,
                        };
                        if let Some(top) = group_stack.last_mut() {
                            top.children.push(node);
                        } else {
                            root = Some(node);
                        }
                    }
                }
                _ => {}
            }
        } else {
            let self_closing = tag_raw.ends_with('/');
            let inner = tag_raw.trim_end_matches('/').trim();
            let mut parts = inner.splitn(2, char::is_whitespace);
            let name = parts.next().unwrap_or("");
            let attrs = parts.next().unwrap_or("");
            match name {
                "MatchOperator" if !self_closing => {
                    let kind = xml_attr(attrs, "Kind").unwrap_or("AND");
                    let match_kind = if kind.eq_ignore_ascii_case("OR") { MatchKind::Any } else { MatchKind::All };
                    group_stack.push(GroupBuilder { match_kind, children: Vec::new() });
                }
                "Condition" if !self_closing => {
                    let enabled = !xml_attr(attrs, "Enabled").is_some_and(|v| v.eq_ignore_ascii_case("NO"));
                    active_cond = Some(CondBuilder {
                        enabled,
                        key: String::new(),
                        op_code: String::new(),
                        criterion: String::new(),
                    });
                }
                "Key" if !self_closing => {
                    active_leaf = Some("Key");
                    text_buf.clear();
                }
                "Operator" if !self_closing => {
                    active_leaf = Some("Operator");
                    text_buf.clear();
                }
                "Criterion" if !self_closing => {
                    active_leaf = Some("Criterion");
                    text_buf.clear();
                }
                _ => {}
            }
        }
    }

    let pred = root.unwrap_or(SmartAlbumPredicate::Group { match_kind: MatchKind::All, children: Vec::new() });
    SmartCriteriaParseResult { predicate: simplify_predicate(pred), unsupported_rules: unsupported }
}

fn xml_attr<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{name}=");
    let pos = attrs.find(&needle)?;
    let rest = &attrs[pos + needle.len()..];
    let q = *rest.as_bytes().first().filter(|&&b| b == b'"' || b == b'\'')?;
    let end = rest[1..].find(q as char)?;
    Some(&rest[1..1 + end])
}

fn xml_unescape(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn simplify_predicate(pred: SmartAlbumPredicate) -> SmartAlbumPredicate {
    match pred {
        SmartAlbumPredicate::Rule(_) => pred,
        SmartAlbumPredicate::Group { match_kind, children } => {
            let simplified: Vec<SmartAlbumPredicate> = children
                .into_iter()
                .map(simplify_predicate)
                .filter(|c| !c.is_empty())
                .collect();
            if simplified.len() == 1 && matches!(simplified[0], SmartAlbumPredicate::Group { .. }) {
                return simplified.into_iter().next().unwrap_or(SmartAlbumPredicate::Group {
                    match_kind,
                    children: Vec::new(),
                });
            }
            SmartAlbumPredicate::Group { match_kind, children: simplified }
        }
    }
}

fn translate_c1_condition(key: &str, op_code: &str, criterion: &str) -> Option<SmartAlbumRule> {
    let op = translate_c1_operator(op_code.parse::<i32>().unwrap_or(0));
    match key {
        "IB_S_CONTENT_KEYWORDS" => Some(SmartAlbumRule::new(
            SmartAlbumField::Tag,
            op,
            SmartAlbumValue::Text(criterion.to_owned()),
        )),
        "IB_I_BASIC_RATING" => Some(SmartAlbumRule::new(
            SmartAlbumField::Rating,
            op,
            SmartAlbumValue::Int(criterion.parse().unwrap_or(0)),
        )),
        "IB_S_BASIC_URGENCY" | "IB_I_COLOR_TAG_INDEX" | "IB_S_BASIC_LABEL" => {
            let label = criterion
                .parse::<i32>()
                .ok()
                .and_then(ColorLabel::from_capture_one_index)
                .or_else(|| ColorLabel::from_xmp_label(criterion))
                .map(|c| c.xmp_name().to_owned())
                .unwrap_or_else(|| criterion.to_owned());
            Some(SmartAlbumRule::new(SmartAlbumField::ColorLabel, op, SmartAlbumValue::Text(label)))
        }
        "IB_S_EXP_FORMAT" => {
            let norm = criterion.to_lowercase();
            if norm == "raw" {
                let kind_op = if matches!(op, SmartAlbumOperator::NotEquals | SmartAlbumOperator::NotContains) {
                    SmartAlbumOperator::NotEquals
                } else {
                    SmartAlbumOperator::Equals
                };
                return Some(SmartAlbumRule::new(
                    SmartAlbumField::MediaKind,
                    kind_op,
                    SmartAlbumValue::Text("raw".into()),
                ));
            }
            let ext_op = match op {
                SmartAlbumOperator::NotContains => SmartAlbumOperator::NotEquals,
                SmartAlbumOperator::Contains => SmartAlbumOperator::Equals,
                other => other,
            };
            Some(SmartAlbumRule::new(SmartAlbumField::FileExtension, ext_op, SmartAlbumValue::Text(norm)))
        }
        "IB_S_IMAGE_FILENAME" | "IB_S_BASIC_FILENAME" => Some(SmartAlbumRule::new(
            SmartAlbumField::Filename,
            op,
            SmartAlbumValue::Text(criterion.to_owned()),
        )),
        "IB_S_CAMERA_MODEL" => Some(SmartAlbumRule::new(
            SmartAlbumField::CameraModel,
            op,
            SmartAlbumValue::Text(criterion.to_owned()),
        )),
        "IB_S_CAMERA_LENS" | "IB_S_LENS_MODEL" => Some(SmartAlbumRule::new(
            SmartAlbumField::LensModel,
            op,
            SmartAlbumValue::Text(criterion.to_owned()),
        )),
        "IB_I_EXP_ISO" | "IB_I_ISO" => Some(SmartAlbumRule::new(
            SmartAlbumField::Iso,
            op,
            SmartAlbumValue::Int(criterion.parse().unwrap_or(0)),
        )),
        "IB_F_EXP_APERTURE" => Some(SmartAlbumRule::new(
            SmartAlbumField::FNumber,
            op,
            SmartAlbumValue::Double(criterion.parse().unwrap_or(0.0)),
        )),
        "IB_F_EXP_FOCAL_LENGTH" | "IB_F_EXP_FOCALLENGTH" => Some(SmartAlbumRule::new(
            SmartAlbumField::FocalLengthMm,
            op,
            SmartAlbumValue::Double(criterion.parse().unwrap_or(0.0)),
        )),
        "IB_D_EXP_DATE" | "IB_DATE_CAPTURE" => {
            let val = parse_iso8601_utc(criterion)
                .map(SmartAlbumValue::Date)
                .unwrap_or_else(|| SmartAlbumValue::Text(criterion.to_owned()));
            Some(SmartAlbumRule::new(SmartAlbumField::CaptureDate, op, val))
        }
        "IB_B_IS_MODIFIED" | "isModified" => {
            let l = criterion.to_lowercase();
            let flag = l != "false" && l != "0" && l != "no";
            Some(SmartAlbumRule::new(
                SmartAlbumField::IsEdited,
                SmartAlbumOperator::Equals,
                SmartAlbumValue::Bool(flag),
            ))
        }
        "ANY" | "_textSearch" => {
            if criterion.is_empty() {
                return None;
            }
            Some(SmartAlbumRule::new(
                SmartAlbumField::AnyText,
                op,
                SmartAlbumValue::Text(criterion.to_owned()),
            ))
        }
        _ => None,
    }
}

fn translate_c1_operator(code: i32) -> SmartAlbumOperator {
    match code {
        0 => SmartAlbumOperator::Equals,
        1 => SmartAlbumOperator::NotEquals,
        2 => SmartAlbumOperator::LessThan,
        3 => SmartAlbumOperator::GreaterThan,
        4 => SmartAlbumOperator::LessThanOrEqual,
        5 => SmartAlbumOperator::GreaterThanOrEqual,
        6 => SmartAlbumOperator::Contains,
        7 => SmartAlbumOperator::StartsWith,
        8 => SmartAlbumOperator::NotContains,
        10 => SmartAlbumOperator::IsEmpty,
        11 => SmartAlbumOperator::IsNotEmpty,
        _ => SmartAlbumOperator::Contains,
    }
}
