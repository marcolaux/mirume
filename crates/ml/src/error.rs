//! Error types for `mirume-ml`.

use std::fmt;
use std::path::PathBuf;

/// Errors produced by vision inference backends and the SQLite AI mask cache.
#[derive(Debug)]
pub enum MlError {
    /// Input image dimensions or byte buffer length are invalid.
    InvalidImage(String),
    /// Native vision runtime error (e.g. macOS Vision / CoreGraphics / CoreVideo).
    Vision(String),
    /// The requested capability is not supported by the active backend.
    Unsupported(String),
    /// SQLite or cache codec error.
    Cache(String),
    /// `WriteGate` refused to open or create the cache file at this path.
    WriteRefused(String),
    /// SQLite cache path lies on a network volume where WAL locking is unsafe.
    NetworkVolume(PathBuf),
}

impl fmt::Display for MlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidImage(msg) => write!(f, "invalid image: {msg}"),
            Self::Vision(msg) => write!(f, "vision backend error: {msg}"),
            Self::Unsupported(msg) => write!(f, "unsupported vision operation: {msg}"),
            Self::Cache(msg) => write!(f, "AI mask cache error: {msg}"),
            Self::WriteRefused(msg) => write!(f, "write refused: {msg}"),
            Self::NetworkVolume(path) => write!(
                f,
                "{} is on a network volume; the AI mask cache must be on a local disk",
                path.display()
            ),
        }
    }
}

impl std::error::Error for MlError {}

impl From<rusqlite::Error> for MlError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Cache(err.to_string())
    }
}

impl From<serde_json::Error> for MlError {
    fn from(err: serde_json::Error) -> Self {
        Self::Cache(err.to_string())
    }
}

/// Convenience result alias for `mirume-ml`.
pub type MlResult<T> = Result<T, MlError>;
