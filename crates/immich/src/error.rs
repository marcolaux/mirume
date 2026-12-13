//! Typed errors for `mirume-immich`.

use std::fmt;
use std::io;

use mirume_db::DbError;
use mirume_fsio::write::WriteError;

use crate::dto::ImmichServerVersion;

/// Typed errors returned by Immich client, mirror, preview resolver, and edit publisher.
#[derive(Debug)]
pub enum ImmichError {
    /// HTTP 401 — missing, revoked, or invalid API key.
    Unauthorized,
    /// HTTP 403 — valid API key, insufficient permissions (e.g. non-admin key).
    Forbidden,
    /// HTTP 404 — unknown asset/album or unsupported endpoint on this server.
    NotFound,
    /// Any other non-2xx HTTP status with a bounded body preview.
    Server { status: u16, body: String },
    /// Failed to decode a 2xx response payload.
    Decoding(String),
    /// Network / TLS / timeout transport error.
    Transport(String),
    /// Server version is older than the minimum supported major version (`2.x`).
    UnsupportedVersion(ImmichServerVersion),
    /// Refused to mutate a shared album where the user only has `viewer` role
    /// (or attempted to delete an album not owned by the current user).
    ViewerRoleMutationRefused { album_id: String, role: String },
    /// Server has trash disabled (`trash != true`); soft-trash is refused to
    /// prevent accidental permanent deletion.
    TrashDisabledOnServer,
    /// Secret store (Keychain / memory) error.
    Secret(String),
    /// Publish guard refused the edits root or target path.
    PublishGuard(String),
    /// Invalid caller input or configuration.
    InvalidArgument(String),
    /// Database error from `mirume-db`.
    Db(DbError),
    /// Write-gate refusal or file write error from `mirume-fsio`.
    Write(WriteError),
    /// I/O error.
    Io(io::Error),
    /// Render / encode error while publishing an `__edit` render.
    Develop(String),
}

impl fmt::Display for ImmichError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unauthorized => write!(f, "Immich rejected the API key (401 Unauthorized)"),
            Self::Forbidden => write!(f, "Immich API key lacks permission for this action (403 Forbidden)"),
            Self::NotFound => write!(f, "Immich resource or endpoint not found (404 Not Found)"),
            Self::Server { status, body } => write!(f, "Immich server error HTTP {status}: {body}"),
            Self::Decoding(msg) => write!(f, "Immich response decoding failed: {msg}"),
            Self::Transport(msg) => write!(f, "Immich transport error: {msg}"),
            Self::UnsupportedVersion(v) => {
                write!(f, "Immich server version {}.{}.{} is unsupported (requires >= 2.0.0)", v.major, v.minor, v.patch)
            }
            Self::ViewerRoleMutationRefused { album_id, role } => {
                write!(f, "refused album mutation on {album_id}: current user has role '{role}'")
            }
            Self::TrashDisabledOnServer => {
                write!(f, "refused to trash assets: Immich server has trash disabled (would permanently delete)")
            }
            Self::Secret(msg) => write!(f, "secret store error: {msg}"),
            Self::PublishGuard(msg) => write!(f, "Immich publish guard refused operation: {msg}"),
            Self::InvalidArgument(msg) => write!(f, "invalid Immich argument: {msg}"),
            Self::Db(e) => write!(f, "Immich mirror DB error: {e}"),
            Self::Write(e) => write!(f, "Immich write-gate error: {e}"),
            Self::Io(e) => write!(f, "Immich I/O error: {e}"),
            Self::Develop(msg) => write!(f, "Immich render/encode error: {msg}"),
        }
    }
}

impl std::error::Error for ImmichError {}

impl From<DbError> for ImmichError {
    fn from(e: DbError) -> Self {
        Self::Db(e)
    }
}

impl From<WriteError> for ImmichError {
    fn from(e: WriteError) -> Self {
        Self::Write(e)
    }
}

impl From<io::Error> for ImmichError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, ImmichError>;
