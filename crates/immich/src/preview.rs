//! 1440px preview resolver (`ImmichPreviewResolver`).
//!
//! Resolves fast preview bytes in three tiers:
//! 1. Local `thumbs.sqlite` cache ([`ThumbnailStore`]) if already cached for `file_key`.
//! 2. Mounted NAS `thumbs_root` (`<mediaRoot>/thumbs/<owner>/<id[0..2]>/<id[2..4]>/<id>_preview.{jpeg,webp}`)
//!    read strictly via [`SourceFs`] (read-only).
//! 3. HTTP fallback via [`ImmichClient::fetch_asset_thumbnail`] (`size=preview`, 1440px WebP/JPEG).
//!
//! Freshly resolved previews from tiers 2 or 3 are persisted into `thumbs.sqlite`
//! when a [`ThumbnailStore`] and `file_key` are supplied.

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use mirume_db::Library;
use mirume_fsio::SourceFs;
use mirume_media::{ThumbnailRecord, ThumbnailStore};

use crate::client::ImmichClient;
use crate::error::{ImmichError, Result};
use crate::layout::ImmichPreviewLocator;
use crate::mapper::normalize_local_path;

/// Where a resolved preview came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewOrigin {
    /// Hit in local `thumbs.sqlite` cache.
    ThumbCache,
    /// Read directly from a mounted NAS `thumbs_root` via [`SourceFs`].
    MountedNas(PathBuf),
    /// Fetched over HTTP from `GET /assets/{id}/thumbnail?size=preview`.
    ServerHttp,
}

/// Preview payload returned by [`ImmichPreviewResolver::resolve_preview`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPreview {
    pub bytes: Vec<u8>,
    pub content_type: String,
    pub origin: PreviewOrigin,
}

#[derive(Clone, Debug)]
struct DiscoveredNasRoot {
    media_root_local: String,
    extension: String,
}

/// Thread-safe shared cache of discovered per-account NAS `thumbs_root` paths
/// and preview extensions, so short-lived [`ImmichPreviewResolver`] instances
/// across worker threads avoid repeated SQLite and SMB extension probes.
#[derive(Debug, Default)]
pub struct PreviewDiscoveryCache {
    discovered: RwLock<HashMap<String, DiscoveredNasRoot>>,
}

impl PreviewDiscoveryCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&self) {
        self.discovered.write().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// Resolves 1440px Immich previews from `thumbs.sqlite`, mounted NAS `thumbs_root`,
/// or HTTP fallback.
pub struct ImmichPreviewResolver<'a> {
    library: &'a Library,
    fs: &'a dyn SourceFs,
    cache: Arc<PreviewDiscoveryCache>,
}

impl<'a> ImmichPreviewResolver<'a> {
    pub fn new(library: &'a Library, fs: &'a dyn SourceFs) -> Self {
        Self::with_shared_cache(library, fs, Arc::new(PreviewDiscoveryCache::new()))
    }

    pub fn with_shared_cache(
        library: &'a Library,
        fs: &'a dyn SourceFs,
        cache: Arc<PreviewDiscoveryCache>,
    ) -> Self {
        Self { library, fs, cache }
    }

    /// Clears cached per-account NAS root/extension hints (e.g. after remount).
    pub fn reset(&self) {
        self.cache.clear();
    }

    /// Resolves preview bytes for `asset_id`.
    ///
    /// - Checks `thumb_store` first if both `thumb_store` and `file_key` are provided.
    /// - Tries mounted NAS `thumbs_root` (`kind == "mediaRoot"` path mapping) via [`SourceFs`].
    /// - Falls back to `client.fetch_asset_thumbnail(asset_id, "preview")` when `client` is `Some`.
    /// - Stores newly resolved bytes into `thumb_store` when `file_key` is `Some`.
    pub fn resolve_preview(
        &self,
        asset_id: &str,
        client: Option<&ImmichClient>,
        thumb_store: Option<&ThumbnailStore>,
        file_key: Option<i64>,
    ) -> Result<ResolvedPreview> {
        // 1. Local `thumbs.sqlite` cache hit.
        if let (Some(store), Some(fk)) = (thumb_store, file_key)
            && let Ok(Some(cached)) = store.get(fk)
            && !cached.is_empty()
        {
            return Ok(ResolvedPreview {
                content_type: sniff_image_mime(&cached).to_owned(),
                bytes: cached,
                origin: PreviewOrigin::ThumbCache,
            });
        }

        // 2. Mounted NAS `thumbs_root` via `SourceFs` (read-only).
        let asset = self.library.immich_asset(asset_id)?;
        if let Some(asset_rec) = &asset
            && let Some((path, bytes)) = self.try_read_nas_preview(
                &asset_rec.account_id,
                &asset_rec.owner_id,
                &asset_rec.asset_id,
            )
        {
            let content_type = mime_for_path(&path, &bytes).to_owned();
            if let (Some(store), Some(fk)) = (thumb_store, file_key) {
                cache_preview(store, fk, &bytes, asset_rec.width, asset_rec.height);
            }
            return Ok(ResolvedPreview {
                bytes,
                content_type,
                origin: PreviewOrigin::MountedNas(path),
            });
        }

        // 3. HTTP fallback (`GET /assets/{id}/thumbnail?size=preview`).
        let Some(http_client) = client else {
            return Err(ImmichError::NotFound);
        };
        let fetched = http_client.fetch_asset_thumbnail(asset_id, "preview")?;
        let content_type = fetched
            .content_type
            .unwrap_or_else(|| sniff_image_mime(&fetched.bytes).to_owned());
        if let (Some(store), Some(fk)) = (thumb_store, file_key) {
            let (w, h) = asset.as_ref().map_or((None, None), |a| (a.width, a.height));
            cache_preview(store, fk, &fetched.bytes, w, h);
        }
        Ok(ResolvedPreview {
            bytes: fetched.bytes,
            content_type,
            origin: PreviewOrigin::ServerHttp,
        })
    }

    fn try_read_nas_preview(
        &self,
        account_id: &str,
        owner_id: &str,
        asset_id: &str,
    ) -> Option<(PathBuf, Vec<u8>)> {
        if asset_id.len() < 4 || !asset_id.is_ascii() || owner_id.is_empty() {
            return None;
        }
        // Fast path: reuse previously discovered media root & extension for this account.
        if let Some(hint) = self.cache.discovered.read().unwrap_or_else(|e| e.into_inner()).get(account_id).cloned() {
            let path = PathBuf::from(&hint.media_root_local)
                .join("thumbs")
                .join(owner_id)
                .join(&asset_id[0..2])
                .join(&asset_id[2..4])
                .join(format!("{asset_id}_preview.{}", hint.extension));
            if let Some(bytes) = read_source_file(self.fs, &path) {
                return Some((path, bytes));
            }
        }

        // Probe account's `mediaRoot` path mapping.
        let mappings = self.library.immich_path_mappings(account_id).ok()?;
        let media_mapping = mappings.into_iter().find(|m| m.kind == "mediaRoot")?;
        let root = normalize_local_path(&media_mapping.local_prefix);
        for candidate in ImmichPreviewLocator::candidates(&root, owner_id, asset_id) {
            if let Some(bytes) = read_source_file(self.fs, &candidate) {
                if let Some(ext) = candidate.extension().and_then(|e| e.to_str()) {
                    self.cache.discovered.write().unwrap_or_else(|e| e.into_inner()).insert(
                        account_id.to_owned(),
                        DiscoveredNasRoot {
                            media_root_local: root.clone(),
                            extension: ext.to_owned(),
                        },
                    );
                }
                return Some((candidate, bytes));
            }
        }
        None
    }
}

fn read_source_file(fs: &dyn SourceFs, path: &std::path::Path) -> Option<Vec<u8>> {
    let mut file = fs.open(path).ok()?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    (!buf.is_empty()).then_some(buf)
}

fn cache_preview(store: &ThumbnailStore, file_key: i64, bytes: &[u8], width: Option<i64>, height: Option<i64>) {
    let rec = ThumbnailRecord {
        file_id: file_key,
        data: bytes.to_vec(),
        width: width.and_then(|v| u32::try_from(v).ok()).unwrap_or(0),
        height: height.and_then(|v| u32::try_from(v).ok()).unwrap_or(0),
        source_size: bytes.len() as u64,
        source_modified: None,
    };
    let _ = store.put_batch(&[rec]);
}

fn mime_for_path(path: &std::path::Path, bytes: &[u8]) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("webp") => "image/webp",
        Some("jpg" | "jpeg") => "image/jpeg",
        _ => sniff_image_mime(bytes),
    }
}

fn sniff_image_mime(bytes: &[u8]) -> &'static str {
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        "image/jpeg"
    } else if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        "image/png"
    } else {
        "application/octet-stream"
    }
}
