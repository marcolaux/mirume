//! Non-destructive Immich `__edit` publisher and publish safety guard.
//!
//! Mirrors `ImmichPublishGuard.swift` and `ImmichEditPublisher.swift`:
//! - Renders an edited asset into `<stem>__edit[-N].{heic,jpg}` strictly inside
//!   a registered `edits_root` via [`WriteGate::write_immich_edit`].
//! - Verifies [`ImmichPublishGuard`] on every write: never inside or containing
//!   a source root, never inside app data, never overwriting an original or
//!   untracked third-party file.
//! - Records `recipe_hash` and stack state in `published_render`.
//! - Optionally triggers an Immich external-library scan and stacks the render
//!   as primary cover over the original (`POST /stacks` or `PUT /stacks/{id}`).
//! - Removes `__edit` renders strictly via [`WriteGate::remove_immich_edit`]
//!   when an edit is reset to identity.

use std::path::{Path, PathBuf};

use mirume_db::{Library, PublishedRenderRecord, now as db_now};
use mirume_develop::{EditRecipe, ExportFormat, MomentsQuality, TileImage, render_cpu_tiled};
use mirume_fsio::write::WriteGate;

use crate::client::ImmichClient;
use crate::error::{ImmichError, Result};
use crate::mapper::normalize_local_path;

/// Output format for published Immich `__edit` renders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishFormat {
    Heic,
    Jpeg,
}

impl PublishFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Heic => "heic",
            Self::Jpeg => "jpg",
        }
    }
}

/// Configuration for [`ImmichEditPublisher`].
#[derive(Clone, Debug, PartialEq)]
pub struct PublishConfig {
    pub edits_root: PathBuf,
    pub enabled: bool,
    pub paused: bool,
    pub format: PublishFormat,
    /// Quiet period (seconds) an edit must rest before automatic publishing.
    pub rest_seconds: f64,
    /// Optional Immich external library ID to trigger `POST /libraries/{id}/scan`.
    pub library_id: Option<String>,
}

/// Why an `edits_root` is unacceptable for publishing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RootProblem {
    InsideSourceRoot(PathBuf),
    ContainsSourceRoot(PathBuf),
    InsideAppData(PathBuf),
    NotAFolder,
}

/// Pure path & root validation guard keeping published renders strictly inside
/// the dedicated `edits_root` and away from source originals.
pub struct ImmichPublishGuard;

impl ImmichPublishGuard {
    /// Returns `None` if `edits_root` is safe to publish into, or the first blocking [`RootProblem`].
    pub fn validate(edits_root: &Path, source_roots: &[PathBuf], data_folders: &[PathBuf]) -> Option<RootProblem> {
        let root_norm = normalize_local_path(&edits_root.to_string_lossy());
        let root_prefix = format!("{root_norm}/");
        for src in source_roots {
            let src_norm = normalize_local_path(&src.to_string_lossy());
            let src_prefix = format!("{src_norm}/");
            if root_norm == src_norm || root_norm.starts_with(&src_prefix) {
                return Some(RootProblem::InsideSourceRoot(src.clone()));
            }
            if src_norm.starts_with(&root_prefix) {
                return Some(RootProblem::ContainsSourceRoot(src.clone()));
            }
        }
        for data in data_folders {
            let data_norm = normalize_local_path(&data.to_string_lossy());
            let data_prefix = format!("{data_norm}/");
            if root_norm == data_norm || root_norm.starts_with(&data_prefix) {
                return Some(RootProblem::InsideAppData(data.clone()));
            }
        }
        if !edits_root.is_dir() {
            return Some(RootProblem::NotAFolder);
        }
        None
    }

    /// Computes `<edits_root>/<source_root_name>/<rel_dir>/<stem><stem_suffix>__edit[-N].<ext>`.
    ///
    /// Rejects any empty component, `.`, `..`, or empty stem.
    pub fn render_path(
        edits_root: &Path,
        root_path: &Path,
        relative_path: &str,
        copy_number: u32,
        file_extension: &str,
        stem_suffix: &str,
    ) -> Option<PathBuf> {
        let root_name = root_path.file_name()?.to_str()?;
        if root_name.is_empty() || root_name == "." || root_name == ".." {
            return None;
        }
        let parts: Vec<&str> = relative_path.split('/').collect();
        let file = *parts.last()?;
        let folders = &parts[..parts.len() - 1];
        for comp in folders.iter().copied().chain(std::iter::once(file)) {
            if comp.is_empty() || comp == "." || comp == ".." || comp.contains('\\') {
                return None;
            }
        }
        let stem = Path::new(file).file_stem()?.to_str()?;
        if stem.is_empty() {
            return None;
        }
        let copy_tag = if copy_number > 0 { format!("-{}", copy_number + 1) } else { String::new() };
        let mut out = edits_root.join(root_name);
        for folder in folders {
            out.push(folder);
        }
        out.push(format!("{stem}{stem_suffix}__edit{copy_tag}.{file_extension}"));
        Some(out)
    }

    /// Verifies `target` sits strictly under `edits_root`, contains `__edit` in
    /// its filename, and does not overlap any source root.
    pub fn may_write(target: &Path, edits_root: &Path, source_roots: &[PathBuf]) -> bool {
        let path_norm = normalize_local_path(&target.to_string_lossy());
        let root_norm = normalize_local_path(&edits_root.to_string_lossy());
        if !path_norm.starts_with(&format!("{root_norm}/")) {
            return false;
        }
        let Some(fname) = target.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        if !fname.contains("__edit") || fname.starts_with("__edit") {
            return false;
        }
        for src in source_roots {
            let src_norm = normalize_local_path(&src.to_string_lossy());
            if path_norm == src_norm
                || path_norm.starts_with(&format!("{src_norm}/"))
                || src_norm == root_norm
                || src_norm.starts_with(&format!("{root_norm}/"))
            {
                return false;
            }
        }
        true
    }
}

/// One edited asset eligible to be published to Immich.
#[derive(Clone, Debug)]
pub struct PublishCandidate {
    pub file_id: String,
    pub copy_id: String,
    pub copy_number: u32,
    pub root_path: PathBuf,
    pub relative_path: String,
    pub original_immich_asset_id: Option<String>,
    pub recipe: EditRecipe,
    pub recipe_hash: String,
}

impl PublishCandidate {
    /// Computes the canonical Swift-compatible SHA-256 hex digest of `recipe`.
    pub fn hash_recipe(recipe: &EditRecipe) -> String {
        recipe.content_hash()
    }
}

/// Outcome of publishing one edited render.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishOutcome {
    pub render_path: PathBuf,
    pub bytes_written: usize,
    pub recipe_hash: String,
    pub scan_triggered: bool,
    pub stack_id: Option<String>,
    pub stack_state: String,
}

/// Publishes edited renders into `edits_root` strictly through [`WriteGate`],
/// records them in `published_render`, triggers library scan, and creates/updates
/// Immich stacks.
pub struct ImmichEditPublisher<'a> {
    library: &'a Library,
    client: Option<&'a ImmichClient>,
    account_id: String,
    config: PublishConfig,
    source_roots: Vec<PathBuf>,
    data_folders: Vec<PathBuf>,
}

impl<'a> ImmichEditPublisher<'a> {
    pub fn new(
        library: &'a Library,
        client: Option<&'a ImmichClient>,
        account_id: impl Into<String>,
        config: PublishConfig,
        source_roots: Vec<PathBuf>,
        data_folders: Vec<PathBuf>,
    ) -> Self {
        Self {
            library,
            client,
            account_id: account_id.into(),
            config,
            source_roots,
            data_folders,
        }
    }

    /// Publishes an edited [`TileImage`] as `<stem>__edit.{heic,jpg}` strictly
    /// through `gate.write_immich_edit`, records `recipe_hash` in `published_render`,
    /// triggers external library scan when configured, and optionally stacks if
    /// `render_immich_asset_id` is already known.
    pub fn publish_tile_image(
        &self,
        candidate: &PublishCandidate,
        source_tiles: &TileImage,
        gate: &WriteGate,
        render_immich_asset_id: Option<&str>,
    ) -> Result<PublishOutcome> {
        if !self.config.enabled || self.config.paused {
            return Err(ImmichError::PublishGuard("Immich edit publishing is disabled or paused".into()));
        }
        if let Some(problem) = ImmichPublishGuard::validate(
            &self.config.edits_root,
            &self.source_roots,
            &self.data_folders,
        ) {
            return Err(ImmichError::PublishGuard(format!("invalid edits_root: {problem:?}")));
        }

        let ext = self.config.format.extension();
        let dest = ImmichPublishGuard::render_path(
            &self.config.edits_root,
            &candidate.root_path,
            &candidate.relative_path,
            candidate.copy_number,
            ext,
            "",
        )
        .ok_or_else(|| ImmichError::PublishGuard("could not compute safe __edit path".into()))?;

        if !ImmichPublishGuard::may_write(&dest, &self.config.edits_root, &self.source_roots) {
            return Err(ImmichError::PublishGuard(format!(
                "refused write target outside edits_root: {}",
                dest.display()
            )));
        }

        // Check existing ledger row so we never clobber an untracked third-party file.
        let existing_rows = self.library.published_renders_for_file(&candidate.file_id)?;
        let existing = existing_rows
            .iter()
            .find(|r| r.account_id == self.account_id && r.copy_id == candidate.copy_id);
        let dest_str = dest.to_string_lossy().into_owned();
        let owned = existing.is_some_and(|r| r.path == dest_str);
        if dest.exists() && !owned {
            return Err(ImmichError::PublishGuard(format!(
                "{} already exists and is not tracked in published_render; left untouched",
                dest.display()
            )));
        }

        // Develop & encode bytes (JPEG or HEIC).
        let developed = render_cpu_tiled(source_tiles, &candidate.recipe, MomentsQuality::Full);
        let encoded_bytes = encode_published_render(&developed, self.config.format)?;

        // Write strictly through WriteGate::write_immich_edit.
        let written_path = gate.write_immich_edit(&dest, &encoded_bytes)?;
        let written_str = written_path.to_string_lossy().into_owned();

        // Remove any previous render for this version if it lived at a different path.
        if let Some(old) = existing
            && old.path != written_str
        {
            let _ = gate.remove_immich_edit(Path::new(&old.path));
            let _ = self.library.delete_published_render(&old.path);
        }

        let mut stack_id = existing.and_then(|r| r.stack_id.clone());
        let mut stack_state = existing
            .map(|r| r.stack_state.clone())
            .unwrap_or_else(|| "pending".to_owned());
        let mut last_error: Option<String> = None;
        let asset_id = render_immich_asset_id
            .map(str::to_owned)
            .or_else(|| existing.and_then(|r| r.asset_id.clone()));

        let mut scan_triggered = false;
        if let (Some(client), Some(lib_id)) = (self.client, self.config.library_id.as_deref()) {
            match client.scan_library(lib_id) {
                Ok(()) => scan_triggered = true,
                Err(ImmichError::Forbidden) => {
                    last_error = Some("API key lacks library scan permission".into());
                }
                Err(_) => {}
            }
        }

        // If both the render asset ID and original asset ID are known, stack them
        // with the __edit render as the primary cover!
        if let (Some(client), Some(render_aid), Some(orig_aid)) = (
            self.client,
            asset_id.as_deref(),
            candidate.original_immich_asset_id.as_deref(),
        ) {
            if let Some(existing_sid) = stack_id.as_deref() {
                match client.update_stack(existing_sid, render_aid) {
                    Ok(stack) => {
                        stack_id = Some(stack.id);
                        stack_state = "stacked".to_owned();
                    }
                    Err(e) => {
                        last_error = Some(format!("stack update failed: {e}"));
                    }
                }
            } else {
                match client.create_stack(&[render_aid.to_owned(), orig_aid.to_owned()]) {
                    Ok(stack) => {
                        stack_id = Some(stack.id);
                        stack_state = "stacked".to_owned();
                    }
                    Err(ImmichError::Server { status, body }) if (400..500).contains(&status) => {
                        stack_state = "notStacked".to_owned();
                        last_error = Some(format!("not stacked: {body}"));
                    }
                    Err(e) => {
                        last_error = Some(format!("stack create failed: {e}"));
                    }
                }
            }
        }

        let record = PublishedRenderRecord {
            path: written_str,
            account_id: self.account_id.clone(),
            file_id: candidate.file_id.clone(),
            copy_id: candidate.copy_id.clone(),
            asset_id,
            stack_id: stack_id.clone(),
            stack_state: stack_state.clone(),
            recipe_hash: candidate.recipe_hash.clone(),
            format: ext.to_owned(),
            written_at: db_now(),
            last_error,
        };
        self.library.upsert_published_render(&record)?;

        Ok(PublishOutcome {
            render_path: written_path,
            bytes_written: encoded_bytes.len(),
            recipe_hash: candidate.recipe_hash.clone(),
            scan_triggered,
            stack_id,
            stack_state,
        })
    }

    /// Links a previously published render to its indexed Immich asset ID and
    /// creates/updates the stack over `original_asset_id`.
    pub fn settle_stack(
        &self,
        file_id: &str,
        copy_id: &str,
        render_asset_id: &str,
        original_asset_id: &str,
    ) -> Result<PublishedRenderRecord> {
        let client = self
            .client
            .ok_or_else(|| ImmichError::InvalidArgument("ImmichClient required to settle stack".into()))?;
        let mut row = self
            .library
            .published_renders_for_file(file_id)?
            .into_iter()
            .find(|r| r.account_id == self.account_id && r.copy_id == copy_id)
            .ok_or_else(|| ImmichError::NotFound)?;

        row.asset_id = Some(render_asset_id.to_owned());
        if let Some(sid) = row.stack_id.as_deref() {
            let stack = client.update_stack(sid, render_asset_id)?;
            row.stack_id = Some(stack.id);
            row.stack_state = "stacked".to_owned();
            row.last_error = None;
        } else {
            match client.create_stack(&[render_asset_id.to_owned(), original_asset_id.to_owned()]) {
                Ok(stack) => {
                    row.stack_id = Some(stack.id);
                    row.stack_state = "stacked".to_owned();
                    row.last_error = None;
                }
                Err(ImmichError::Server { status, body }) if (400..500).contains(&status) => {
                    row.stack_state = "notStacked".to_owned();
                    row.last_error = Some(format!("not stacked: {body}"));
                }
                Err(e) => return Err(e),
            }
        }
        self.library.upsert_published_render(&row)?;
        Ok(row)
    }

    /// Removes a published `__edit` render when an edit is reset to original,
    /// strictly via [`WriteGate::remove_immich_edit`], and deletes its ledger row.
    pub fn remove_published_edit(&self, file_id: &str, copy_id: &str, gate: &WriteGate) -> Result<bool> {
        let rows = self.library.published_renders_for_file(file_id)?;
        let Some(row) = rows
            .into_iter()
            .find(|r| r.account_id == self.account_id && r.copy_id == copy_id)
        else {
            return Ok(false);
        };
        let path = Path::new(&row.path);
        gate.remove_immich_edit(path)?;
        self.library.delete_published_render(&row.path)?;
        Ok(true)
    }
}

fn encode_published_render(developed: &TileImage, format: PublishFormat) -> Result<Vec<u8>> {
    match format {
        PublishFormat::Jpeg => mirume_develop::export::encode_tiles(developed, ExportFormat::Jpeg { quality: 92 })
            .map_err(|e| ImmichError::Develop(e.to_string())),
        PublishFormat::Heic => {
            #[cfg(target_os = "macos")]
            {
                mirume_develop::export_plan::encode_linear_heic_8bit(developed, 90)
                    .map_err(|e| ImmichError::Develop(e.to_string()))
            }
            #[cfg(not(target_os = "macos"))]
            {
                Err(ImmichError::Develop(
                    "HEIC publishing is only supported on macOS; configure PublishFormat::Jpeg on this platform".into(),
                ))
            }
        }
    }
}
