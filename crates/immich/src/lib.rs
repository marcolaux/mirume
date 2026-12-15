//! Immich server client, Keychain [`SecretStore`], 15-min library/album/bin
//! mirror, External Libraries path mapper (`"Find Mine"`), 1440px preview
//! resolver, and non-destructive `__edit` stack publisher.

pub mod client;
pub mod dto;
pub mod error;
pub mod layout;
pub mod mapper;
pub mod mirror;
pub mod preview;
pub mod publisher;
pub mod secret;

pub use client::{ImmichClient, ImmichClientConfig, MINIMUM_SUPPORTED_MAJOR};
pub use dto::{
    DeltaSyncRequest, DeltaSyncResponse, ImmichAbout, ImmichAlbumDto, ImmichAlbumRole, ImmichAlbumUserDto,
    ImmichAssetDto, ImmichAssetPage, ImmichAssetQuery, ImmichBulkAssetResultDto, ImmichExifDto, ImmichFaceDto,
    ImmichFaceMatcher, ImmichFacePersonDto, ImmichLibraryDto, ImmichPreviewInfo, ImmichServerFeatures,
    ImmichServerVersion, ImmichStackDto, ImmichTagDto, ImmichUserDto, NormalizedFaceBox, UpdateAssetRequest,
    decode_base64, format_iso8601_utc, parse_iso8601_unix_secs,
};
pub use error::{ImmichError, Result};
pub use layout::{CoverageState, ImmichLayout, ImmichPreviewLocator, ImmichSyncPlanner, MediaRoot, ScannedRootCoverage};
pub use mapper::{DiscoveredMapping, ExternalPathMapping, ImmichPathMapper, discover_local_mounts, normalize_local_path};
pub use mirror::{
    ALBUM_BULK_CHUNK_LIMIT, AlbumWriteOutcome, DEFAULT_SYNC_INTERVAL_SECS, DELTA_SYNC_OVERLAP_SECS, ImmichAlbumWriter,
    ImmichMirror, SyncPhase, SyncReport, album_record_from_dto, asset_record_from_dto, lookup_mirrored_metadata,
};
pub use preview::{ImmichPreviewResolver, PreviewDiscoveryCache, PreviewOrigin, ResolvedPreview};
pub use publisher::{
    ImmichEditPublisher, ImmichPublishGuard, PublishCandidate, PublishConfig, PublishFormat, PublishOutcome,
    RootProblem,
};
pub use secret::{KEYRING_SERVICE, KeyringSecretStore, MemorySecretStore, SecretStore};
