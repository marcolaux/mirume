//! Naming templates, subfolder path-traversal validation, and collision-safe destination resolution.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::export::ExportError;

/// Token values substituted into [`ExportTemplate`] file names and subfolders.
#[derive(Clone, Debug, Default)]
pub struct TemplateValues {
    /// Original filename stem without extension.
    pub filename: String,
    /// Capture date `(year, month, day)` if known.
    pub capture_date: Option<(i32, u32, u32)>,
    /// Export date `(year, month, day)`.
    pub today: Option<(i32, u32, u32)>,
    /// Camera model name (e.g. `"ILCE-7M4"`).
    pub camera: Option<String>,
    /// Star rating `0..=5`.
    pub rating: Option<u8>,
    /// 1-based item index in the export batch.
    pub counter: usize,
    /// Preset file tag (`"web-2048"`, `"tiff-16bit"`).
    pub preset: String,
    /// Optional virtual copy suffix (e.g. `"_copy2"`, or `""` for master).
    pub copy_suffix: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderTemplateProblem {
    Absolute,
    RelativeStep,
    EmptyPart,
}

/// Token expander for file names and subfolder paths.
///
/// Supported tokens: `{filename}`, `{name}`, `{date}`, `{year}`, `{month}`, `{day}`,
/// `{today}`, `{camera}`, `{rating}`, `{counter}`, `{seq:N}` (e.g. `{seq:4}`),
/// `{preset}`, `{copy}`.
pub struct ExportTemplate;

impl ExportTemplate {
    pub fn expand_name(template: &str, values: &TemplateValues) -> String {
        let substituted = substitute_tokens(template, values);
        let cleaned = sanitize_component(&substituted);
        if cleaned.is_empty() {
            let fallback = sanitize_component(&values.filename);
            if fallback.is_empty() { "export".to_owned() } else { fallback }
        } else {
            cleaned
        }
    }

    pub fn validate_folder_template(template: &str) -> Option<FolderTemplateProblem> {
        let trimmed = template.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with('/') || trimmed.starts_with('~') || trimmed.starts_with('\\') {
            return Some(FolderTemplateProblem::Absolute);
        }
        let mut parts: Vec<&str> = trimmed.split('/').collect();
        if parts.last().is_some_and(|p| p.is_empty()) {
            parts.pop();
        }
        for part in parts {
            let name = part.trim();
            if name.is_empty() {
                return Some(FolderTemplateProblem::EmptyPart);
            }
            if name == "." || name == ".." {
                return Some(FolderTemplateProblem::RelativeStep);
            }
        }
        None
    }

    /// Expands a subfolder template into safe relative path components.
    /// Returns `Err` if the template attempts path traversal (`..`, `.`, leading `/`).
    pub fn expand_folder(template: &str, values: &TemplateValues) -> Result<Vec<String>, FolderTemplateProblem> {
        if let Some(problem) = Self::validate_folder_template(template) {
            return Err(problem);
        }
        let trimmed = template.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for part in trimmed.split('/').filter(|s| !s.is_empty()) {
            let expanded = sanitize_component(&substitute_tokens(part, values));
            out.push(if expanded.is_empty() { "_".to_owned() } else { expanded });
        }
        Ok(out)
    }

    /// Converts a human-readable preset name into a safe lowercase ASCII tag.
    pub fn tag_from_name(name: &str) -> String {
        let mut out = String::new();
        let mut pending_dash = false;
        for ch in name.chars() {
            if ch.is_ascii_alphanumeric() {
                if pending_dash && !out.is_empty() {
                    out.push('-');
                }
                out.push(ch.to_ascii_lowercase());
                pending_dash = false;
            } else {
                pending_dash = true;
            }
        }
        if out.is_empty() { "export".to_owned() } else { out }
    }
}

fn substitute_tokens(template: &str, values: &TemplateValues) -> String {
    let (date_str, year_str, month_str, day_str) = match values.capture_date {
        Some((y, m, d)) => (
            format!("{y:04}-{m:02}-{d:02}"),
            format!("{y:04}"),
            format!("{m:02}"),
            format!("{d:02}"),
        ),
        None => ("undated".into(), "undated".into(), "undated".into(), "undated".into()),
    };
    let today_str = match values.today {
        Some((y, m, d)) => format!("{y:04}-{m:02}-{d:02}"),
        None => "today".into(),
    };
    let camera_str = values.camera.as_deref().unwrap_or("unknown");
    let rating_str = values.rating.map(|r| r.to_string()).unwrap_or_else(|| "0".into());
    let counter_str = format!("{:03}", values.counter);

    let mut out = template
        .replace("{filename}", &values.filename)
        .replace("{name}", &values.filename)
        .replace("{date}", &date_str)
        .replace("{year}", &year_str)
        .replace("{month}", &month_str)
        .replace("{day}", &day_str)
        .replace("{today}", &today_str)
        .replace("{camera}", camera_str)
        .replace("{rating}", &rating_str)
        .replace("{counter}", &counter_str)
        .replace("{preset}", &values.preset)
        .replace("{copy}", &values.copy_suffix);

    // Expand `{seq:N}` width-formatted sequence tokens (e.g. `{seq:4}` -> `0001`).
    while let Some(start) = out.find("{seq:") {
        let rest = &out[start + 5..];
        let Some(end_rel) = rest.find('}') else {
            break;
        };
        let width_str = &rest[..end_rel];
        let width: usize = width_str.parse().unwrap_or(4).clamp(1, 12);
        let formatted = format!("{:0width$}", values.counter, width = width);
        out.replace_range(start..start + 5 + end_rel + 1, &formatted);
    }
    out
}

fn sanitize_component(text: &str) -> String {
    let mut s: String = text
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | ':' | '\0') { '-' } else { c })
        .collect();
    s = s.trim().to_owned();
    while s.starts_with('.') {
        s.remove(0);
    }
    s.trim().to_owned()
}

/// Resolves a collision-safe output path inside `folder` as `<stem>.<ext>`,
/// `<stem>_1.<ext>`, `<stem>_2.<ext>`, ... checking BOTH existing files on disk
/// AND paths already reserved earlier in the same batch (`reserved`).
pub fn resolve_collision_safe_path(
    folder: &Path,
    stem: &str,
    ext: &str,
    reserved: &mut HashSet<PathBuf>,
) -> Result<PathBuf, ExportError> {
    let clean_stem = sanitize_component(stem);
    let clean_stem = if clean_stem.is_empty() { "export".to_owned() } else { clean_stem };
    for n in 0u32..100_000 {
        let filename = if n == 0 {
            format!("{clean_stem}.{ext}")
        } else {
            format!("{clean_stem}_{n}.{ext}")
        };
        let candidate = folder.join(filename);
        let key = candidate.clone();
        if !reserved.contains(&key) && !candidate.exists() {
            reserved.insert(key);
            return Ok(candidate);
        }
    }
    Err(ExportError::Encode(format!(
        "exhausted collision-safe filenames for {clean_stem}.{ext} in {}",
        folder.display()
    )))
}
