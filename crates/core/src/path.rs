//! Platform-neutral paths for shared formats (team journal, sidecars,
//! exports): `/` separators, Unicode NFC, no drive letters or bookmarks.

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

/// A relative path in the neutral form used by every shared format.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NeutralPath(String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NeutralPathError {
    Absolute,
    ParentComponent,
    Empty,
}

impl NeutralPath {
    /// Normalises separators to `/`, the text to NFC, and drops `.` and empty
    /// components. Refuses absolute paths and `..`.
    pub fn new(raw: &str) -> Result<Self, NeutralPathError> {
        let unified = raw.replace('\\', "/");
        if unified.starts_with('/') || unified.as_bytes().get(1) == Some(&b':') {
            return Err(NeutralPathError::Absolute);
        }
        let mut parts = Vec::new();
        for part in unified.split('/') {
            match part {
                "" | "." => {}
                ".." => return Err(NeutralPathError::ParentComponent),
                p => parts.push(p.nfc().collect::<String>()),
            }
        }
        if parts.is_empty() {
            return Err(NeutralPathError::Empty);
        }
        Ok(Self(parts.join("/")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for NeutralPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises() {
        // "Ä" decomposed (as macOS file systems may hand it over) becomes composed.
        let nfd = "Fotos/A\u{0308}pfel\\./x.jpg";
        assert_eq!(NeutralPath::new(nfd).unwrap().as_str(), "Fotos/\u{00C4}pfel/x.jpg");
        assert_eq!(NeutralPath::new("/abs"), Err(NeutralPathError::Absolute));
        assert_eq!(NeutralPath::new("C:\\x"), Err(NeutralPathError::Absolute));
        assert_eq!(NeutralPath::new("a/../b"), Err(NeutralPathError::ParentComponent));
        assert_eq!(NeutralPath::new("./"), Err(NeutralPathError::Empty));
    }
}
