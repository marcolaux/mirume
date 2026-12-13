//! `.mirumestyle` JSON file codec for sharing styles and presets between
//! libraries and machines.
//!
//! Matches Swift `MirumeDB/StyleFile.swift`:
//! `{"kind": "style", "name": "Warm Portrait", "recipe": {…}, "version": 1}`,
//! pretty-printed with recursively sorted keys and exact integer-valued float
//! canonicalisation.

use std::collections::HashSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::recipe::{EditRecipe, canonicalize_recipe_value, new_swift_uuid};

/// Whether a saved style represents a full look (`style`) or a single-tool `preset`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StyleKind {
    #[default]
    Style,
    Preset,
}

impl StyleKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Style => "style",
            Self::Preset => "preset",
        }
    }

    pub fn from_raw(raw: &str) -> Option<Self> {
        match raw {
            "style" => Some(Self::Style),
            "preset" => Some(Self::Preset),
            _ => None,
        }
    }
}

/// An edit style or preset (mirrors Swift `EditStyle`).
#[derive(Clone, Debug, PartialEq)]
pub struct EditStyle {
    pub id: String,
    pub name: String,
    pub kind: StyleKind,
    pub recipe: EditRecipe,
    pub sort_index: i32,
}

impl EditStyle {
    pub fn new(name: impl Into<String>, kind: StyleKind, recipe: EditRecipe) -> Self {
        Self {
            id: new_swift_uuid(),
            name: name.into(),
            kind,
            recipe,
            sort_index: 0,
        }
    }
}

/// Error returned when decoding a `.mirumestyle` file fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StyleFileError {
    /// Not JSON, or not an object with a `name` string and a `recipe` object.
    NotAStyle,
    /// The style's trimmed `name` is empty.
    EmptyName,
    /// Encoding failed unexpectedly.
    Encode(String),
}

impl fmt::Display for StyleFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAStyle => write!(f, "not a valid .mirumestyle document"),
            Self::EmptyName => write!(f, "style name is empty"),
            Self::Encode(msg) => write!(f, "failed to encode .mirumestyle: {msg}"),
        }
    }
}

impl std::error::Error for StyleFileError {}

#[derive(Serialize, Deserialize)]
struct StyleDocument {
    #[serde(default)]
    version: Option<u32>,
    #[serde(default)]
    kind: Option<String>,
    name: String,
    recipe: EditRecipe,
}

/// Codec and filename utilities for `.mirumestyle` files.
pub struct StyleFile;

impl StyleFile {
    pub const FILE_EXTENSION: &'static str = "mirumestyle";
    pub const CURRENT_VERSION: u32 = 1;

    /// Encodes `style` to canonical pretty-printed UTF-8 JSON with sorted keys.
    pub fn encode(style: &EditStyle) -> Result<Vec<u8>, StyleFileError> {
        let doc = StyleDocument {
            version: Some(Self::CURRENT_VERSION),
            kind: Some(style.kind.as_str().to_owned()),
            name: style.name.clone(),
            recipe: style.recipe.normalized(),
        };
        let val = serde_json::to_value(&doc).map_err(|e| StyleFileError::Encode(e.to_string()))?;
        let canon = canonicalize_recipe_value(&val);
        serde_json::to_vec_pretty(&canon).map_err(|e| StyleFileError::Encode(e.to_string()))
    }

    /// Decodes a `.mirumestyle` file leniently, minting a fresh uppercase UUID.
    ///
    /// Missing or unknown `kind` defaults to [`StyleKind::Style`]; unknown tools
    /// or extra document fields are tolerated; invalid JSON, missing `name`, or
    /// non-object `recipe` return [`StyleFileError::NotAStyle`].
    pub fn decode(bytes: &[u8]) -> Result<EditStyle, StyleFileError> {
        let doc: StyleDocument = serde_json::from_slice(bytes).map_err(|_| StyleFileError::NotAStyle)?;
        let name = doc.name.trim().to_owned();
        if name.is_empty() {
            return Err(StyleFileError::EmptyName);
        }
        let kind = doc.kind.as_deref().and_then(StyleKind::from_raw).unwrap_or(StyleKind::Style);
        Ok(EditStyle::new(name, kind, doc.recipe.normalized()))
    }

    /// Returns `name`, or `"<name> 2"`, `"<name> 3"`, … when `taken` already contains it.
    pub fn unique_name(name: &str, taken: &HashSet<String>) -> String {
        if !taken.contains(name) {
            return name.to_owned();
        }
        let mut number = 2u32;
        loop {
            let candidate = format!("{name} {number}");
            if !taken.contains(&candidate) {
                return candidate;
            }
            number += 1;
        }
    }

    /// Safe filename for a style (`/` `:` `\` replaced with `-`, `.mirumestyle` appended).
    pub fn file_name(style: &EditStyle) -> String {
        let cleaned: String = style
            .name
            .chars()
            .map(|ch| if matches!(ch, '/' | ':' | '\\') { '-' } else { ch })
            .collect();
        let trimmed = cleaned.trim();
        let stem = if trimmed.is_empty() { "Style" } else { trimmed };
        format!("{stem}.{}", Self::FILE_EXTENSION)
    }
}
