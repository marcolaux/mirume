//! Synchronous `ureq 3.6` Immich HTTP API client.
//!
//! - Zero `tokio` / async runtime overhead.
//! - Normalizes `server_url` to always end with `/api`.
//! - Authenticates with `x-api-key`.
//! - Supports `POST /sync/delta-sync` + `POST /sync/ack` with automatic legacy
//!   `POST /search/metadata` fallback (both filter-body and legacy flat-body).
//! - **HARD INVARIANT (Soft-Trash ONLY)**: `trash_assets` sends `DELETE /assets`
//!   with `{"force": false, "ids": [...]}` hardcoded; no permanent-delete API
//!   exists anywhere in this client.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use crate::dto::{
    DeltaSyncRequest, DeltaSyncResponse, ImmichAbout, ImmichAlbumDto, ImmichAssetDto, ImmichAssetPage,
    ImmichAssetQuery, ImmichBulkAssetResultDto, ImmichFaceDto, ImmichLibraryDto, ImmichPreviewInfo,
    ImmichServerFeatures, ImmichServerVersion, ImmichStackDto, ImmichTagDto, ImmichUserDto, UpdateAssetRequest,
    format_iso8601_utc,
};
use crate::error::{ImmichError, Result};

/// Minimum Immich server major version accepted by [`ImmichClient::server_about`].
pub const MINIMUM_SUPPORTED_MAJOR: u32 = 2;

/// Connection and request timeout configuration for [`ImmichClient`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImmichClientConfig {
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
}

/// Maximum single HTTP response body accepted from an Immich server (64 MiB).
/// Large 1,000-asset `/search/metadata` responses with EXIF can exceed `ureq`'s 10 MiB default.
const MAX_IMMICH_RESPONSE_BYTES: u64 = 64 * 1024 * 1024;

impl Default for ImmichClientConfig {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(15),
            request_timeout: Duration::from_secs(90),
        }
    }
}

/// Synchronous HTTP client for an Immich server.
#[derive(Debug)]
pub struct ImmichClient {
    base_url: String,
    api_key: String,
    agent: Agent,
    uses_legacy_search: AtomicBool,
    legacy_probed: AtomicBool,
}

impl ImmichClient {
    /// Creates a client for `server_url` (bare host, trailing slash, or ending in `/api`)
    /// authenticated with `api_key`.
    pub fn new(server_url: &str, api_key: impl Into<String>) -> Result<Self> {
        Self::with_config(server_url, api_key, ImmichClientConfig::default())
    }

    pub fn with_config(server_url: &str, api_key: impl Into<String>, config: ImmichClientConfig) -> Result<Self> {
        let base_url = normalize_base_url(server_url)?;
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::PlatformVerifier)
            .build();
        let agent_cfg = Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            .timeout_connect(Some(config.connect_timeout))
            .timeout_global(Some(config.request_timeout))
            .build();
        Ok(Self {
            base_url,
            api_key: api_key.into(),
            agent: agent_cfg.into(),
            uses_legacy_search: AtomicBool::new(false),
            legacy_probed: AtomicBool::new(false),
        })
    }

    /// Normalized `/api` base URL.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Whether this client switched to Immich's deprecated flat `/search/metadata` body.
    pub fn uses_legacy_search(&self) -> bool {
        self.uses_legacy_search.load(Ordering::Relaxed)
    }

    // ---- Server & Connection Validation ----

    /// `GET /server/ping` — returns `true` when the server responds `"pong"`.
    pub fn ping(&self) -> Result<bool> {
        #[derive(Deserialize)]
        struct Ping {
            res: String,
        }
        let body = self.send_no_body("GET", "/server/ping", &[], false)?;
        let parsed: Ping = decode_json(&body)?;
        Ok(parsed.res.eq_ignore_ascii_case("pong"))
    }

    /// `GET /server/version` — public endpoint (no API key sent).
    pub fn server_version(&self) -> Result<ImmichServerVersion> {
        let body = self.send_no_body("GET", "/server/version", &[], false)?;
        decode_json(&body)
    }

    /// Queries `/server/version`, `/server/about` (403 tolerated), and `/libraries`
    /// (to detect admin keys). Refuses servers older than [`MINIMUM_SUPPORTED_MAJOR`].
    pub fn server_about(&self) -> Result<ImmichAbout> {
        let version = self.server_version()?;
        if version.major < MINIMUM_SUPPORTED_MAJOR {
            return Err(ImmichError::UnsupportedVersion(version));
        }

        #[derive(Deserialize)]
        struct AboutResp {
            version: Option<String>,
        }
        let version_string = match self.send_no_body("GET", "/server/about", &[], true) {
            Ok(data) => decode_json::<AboutResp>(&data)?.version,
            Err(ImmichError::Forbidden) => None,
            Err(e) => return Err(e),
        };

        let is_admin = match self.send_no_body("GET", "/libraries", &[], true) {
            Ok(_) => true,
            Err(ImmichError::Forbidden) => false,
            Err(e) => return Err(e),
        };

        Ok(ImmichAbout { version, version_string, is_admin })
    }

    /// `GET /users/me` — the authenticated user for this API key.
    pub fn current_user(&self) -> Result<ImmichUserDto> {
        let body = self.send_no_body("GET", "/users/me", &[], true)?;
        decode_json(&body)
    }

    /// Validates connectivity, minimum server version, API key, and admin status.
    pub fn validate_connection(&self) -> Result<(ImmichAbout, ImmichUserDto)> {
        let about = self.server_about()?;
        let user = self.current_user()?;
        Ok((about, user))
    }

    /// `GET /server/features` — reads feature flags (notably `trash`).
    pub fn server_features(&self) -> Result<ImmichServerFeatures> {
        let body = self.send_no_body("GET", "/server/features", &[], true)?;
        decode_json(&body)
    }

    // ---- Assets & Sync ----

    /// `POST /search/metadata` — one page of assets, with automatic filter-body
    /// to legacy flat-body fallback matching `ImmichClient.swift`.
    pub fn search_metadata(&self, query: &ImmichAssetQuery) -> Result<ImmichAssetPage> {
        if self.uses_legacy_search.load(Ordering::Relaxed) {
            return self.legacy_search(query, query.cursor.as_deref());
        }

        let page = match self.filter_search(query) {
            Ok(p) => p,
            Err(ImmichError::Server { status, .. }) if (400..500).contains(&status) => {
                let legacy = self.legacy_search(query, query.cursor.as_deref())?;
                self.uses_legacy_search.store(true, Ordering::Relaxed);
                return Ok(legacy);
            }
            Err(e) => return Err(e),
        };

        let missing_exif = query.with_exif && !page.items.is_empty() && page.items.iter().all(|a| a.exif_info.is_none());
        if missing_exif && !self.legacy_probed.swap(true, Ordering::Relaxed) {
            let size = clamp_page_size(query.size);
            let offset: usize = query.cursor.as_deref().and_then(|c| c.parse().ok()).unwrap_or(0);
            let page_num = (offset / size + 1).to_string();
            let legacy = self.legacy_search(query, Some(&page_num))?;
            if legacy.items.iter().any(|a| a.exif_info.is_some()) {
                self.uses_legacy_search.store(true, Ordering::Relaxed);
                return Ok(legacy);
            }
        }
        Ok(page)
    }

    /// Paginates through every page of [`Self::search_metadata`] matching `initial_query`.
    pub fn sync_full(&self, initial_query: &ImmichAssetQuery) -> Result<Vec<ImmichAssetDto>> {
        let mut query = initial_query.clone();
        let mut all = Vec::new();
        loop {
            let page = self.search_metadata(&query)?;
            let empty = page.items.is_empty();
            all.extend(page.items);
            match page.next_cursor {
                Some(next) if !empty && Some(next.as_str()) != query.cursor.as_deref() => {
                    query.cursor = Some(next);
                }
                _ => break,
            }
        }
        Ok(all)
    }

    /// `POST /sync/delta-sync` — fetches assets updated/deleted since `updated_after`.
    /// Older Immich servers that lack this endpoint return `ImmichError::NotFound`.
    pub fn sync_delta(&self, req: &DeltaSyncRequest) -> Result<DeltaSyncResponse> {
        let body = self.send_json("POST", "/sync/delta-sync", &[], req, true)?;
        decode_json(&body)
    }

    /// `POST /sync/ack` — acknowledges processed sync stream event IDs.
    pub fn sync_ack(&self, ack_ids: &[String]) -> Result<()> {
        if ack_ids.is_empty() {
            return Ok(());
        }
        let payload = json!({ "acks": ack_ids });
        let _ = self.send_json("POST", "/sync/ack", &[], &payload, true)?;
        Ok(())
    }

    /// `GET /assets/{id}` — fetches a single asset.
    pub fn get_asset(&self, asset_id: &str) -> Result<ImmichAssetDto> {
        let path = format!("/assets/{}", escape_segment(asset_id)?);
        let body = self.send_no_body("GET", &path, &[], true)?;
        decode_json(&body)
    }

    /// `PUT /assets/{id}` — updates asset favorite, rating, and/or description.
    pub fn update_asset(&self, asset_id: &str, update: &UpdateAssetRequest) -> Result<ImmichAssetDto> {
        let path = format!("/assets/{}", escape_segment(asset_id)?);
        let body = self.send_json("PUT", &path, &[], update, true)?;
        decode_json(&body)
    }

    // ---- Albums & Shared Albums ----

    /// `GET /albums` — lists owned and/or shared albums.
    pub fn list_albums(&self, owned: Option<bool>, shared: Option<bool>) -> Result<Vec<ImmichAlbumDto>> {
        let mut query = Vec::new();
        if let Some(o) = owned {
            query.push(("isOwned", if o { "true" } else { "false" }));
        }
        if let Some(s) = shared {
            query.push(("isShared", if s { "true" } else { "false" }));
        }
        let body = self.send_no_body("GET", "/albums", &query, true)?;
        decode_json(&body)
    }

    /// `GET /albums/{id}` — fetches album details.
    pub fn get_album(&self, album_id: &str) -> Result<ImmichAlbumDto> {
        let path = format!("/albums/{}", escape_segment(album_id)?);
        let body = self.send_no_body("GET", &path, &[], true)?;
        decode_json(&body)
    }

    /// `POST /albums` — creates a new album.
    pub fn create_album(&self, name: &str, description: Option<&str>) -> Result<ImmichAlbumDto> {
        let mut obj = Map::new();
        obj.insert("albumName".into(), Value::String(name.to_owned()));
        if let Some(desc) = description {
            obj.insert("description".into(), Value::String(desc.to_owned()));
        }
        let body = self.send_json("POST", "/albums", &[], &Value::Object(obj), true)?;
        decode_json(&body)
    }

    /// `PATCH /albums/{id}` — renames an album.
    pub fn rename_album(&self, album_id: &str, new_name: &str) -> Result<ImmichAlbumDto> {
        let path = format!("/albums/{}", escape_segment(album_id)?);
        let payload = json!({ "albumName": new_name });
        let body = self.send_json("PATCH", &path, &[], &payload, true)?;
        decode_json(&body)
    }

    /// `DELETE /albums/{id}` — deletes an album (never touches its photos).
    pub fn delete_album(&self, album_id: &str) -> Result<()> {
        let path = format!("/albums/{}", escape_segment(album_id)?);
        let _ = self.send_no_body("DELETE", &path, &[], true)?;
        Ok(())
    }

    /// `PUT /albums/{id}/assets` — adds asset IDs to an album (`{"ids": [...]}`).
    pub fn add_assets_to_album(&self, album_id: &str, asset_ids: &[String]) -> Result<Vec<ImmichBulkAssetResultDto>> {
        let path = format!("/albums/{}/assets", escape_segment(album_id)?);
        let payload = json!({ "ids": asset_ids });
        let body = self.send_json("PUT", &path, &[], &payload, true)?;
        decode_json(&body)
    }

    /// `DELETE /albums/{id}/assets` — removes asset IDs from an album (`{"ids": [...]}`).
    pub fn remove_assets_from_album(&self, album_id: &str, asset_ids: &[String]) -> Result<Vec<ImmichBulkAssetResultDto>> {
        let path = format!("/albums/{}/assets", escape_segment(album_id)?);
        let payload = json!({ "ids": asset_ids });
        let body = self.send_json("DELETE", &path, &[], &payload, true)?;
        decode_json(&body)
    }

    /// Pages through all assets in an album via `POST /search/metadata`.
    pub fn album_assets(&self, album_id: &str, with_exif: bool) -> Result<Vec<ImmichAssetDto>> {
        let query = ImmichAssetQuery {
            album_id: Some(album_id.to_owned()),
            include_trashed: false,
            with_exif,
            size: 1000,
            ..Default::default()
        };
        self.sync_full(&query)
    }

    /// Pages through all asset IDs in an album without EXIF overhead.
    pub fn album_asset_ids(&self, album_id: &str) -> Result<Vec<String>> {
        Ok(self.album_assets(album_id, false)?.into_iter().map(|a| a.id).collect())
    }

    // ---- Immich Bin (Soft-Trash ONLY!) ----

    /// `DELETE /assets` — soft-trash ONLY!
    ///
    /// **HARD INVARIANT**: `"force": false` is hardcoded on the wire and there
    /// is NO permanent-delete parameter or endpoint anywhere in `mirume-immich`.
    pub fn trash_assets(&self, asset_ids: &[String]) -> Result<()> {
        if asset_ids.is_empty() {
            return Ok(());
        }
        let payload = json!({
            "ids": asset_ids,
            "force": false,
        });
        let _ = self.send_json("DELETE", "/assets", &[], &payload, true)?;
        Ok(())
    }

    /// Like [`Self::trash_assets`], first verifying `server_features()?.trash_enabled == Some(true)`
    /// so a server with trash disabled can never perform a permanent delete.
    pub fn trash_assets_checked(&self, asset_ids: &[String]) -> Result<()> {
        let features = self.server_features()?;
        if features.trash_enabled != Some(true) {
            return Err(ImmichError::TrashDisabledOnServer);
        }
        self.trash_assets(asset_ids)
    }

    /// `POST /trash/restore/assets` — restores soft-trashed assets from the Immich Bin.
    pub fn restore_assets(&self, asset_ids: &[String]) -> Result<usize> {
        if asset_ids.is_empty() {
            return Ok(0);
        }
        #[derive(Deserialize)]
        struct RestoreResp {
            #[serde(default)]
            count: usize,
        }
        let payload = json!({ "ids": asset_ids });
        let body = self.send_json("POST", "/trash/restore/assets", &[], &payload, true)?;
        let parsed: RestoreResp = decode_json(&body)?;
        Ok(parsed.count)
    }

    // ---- Previews, Faces, Libraries, Stacks, Tags ----

    /// `GET /assets/{id}/thumbnail?size={size}` (e.g. `size = "preview"` for 1440px WebP/JPEG).
    pub fn fetch_asset_thumbnail(&self, asset_id: &str, size: &str) -> Result<ImmichPreviewInfo> {
        let path = format!("/assets/{}/thumbnail", escape_segment(asset_id)?);
        let size_param = if size.is_empty() { "preview" } else { size };
        let (bytes, content_type) = self.send_raw("GET", &path, &[("size", size_param)], None, true)?;
        Ok(ImmichPreviewInfo { content_type, bytes })
    }

    /// `GET /faces?id=<asset_id>` — faces detected in an asset.
    pub fn faces(&self, asset_id: &str) -> Result<Vec<ImmichFaceDto>> {
        let body = self.send_no_body("GET", "/faces", &[("id", asset_id)], true)?;
        decode_json(&body)
    }

    /// `GET /libraries` — lists external libraries (admin keys only).
    pub fn libraries(&self) -> Result<Vec<ImmichLibraryDto>> {
        let body = self.send_no_body("GET", "/libraries", &[], true)?;
        decode_json(&body)
    }

    /// `POST /libraries/{id}/scan` — triggers an external library scan (admin keys only).
    pub fn scan_library(&self, library_id: &str) -> Result<()> {
        let path = format!("/libraries/{}/scan", escape_segment(library_id)?);
        let _ = self.send_json("POST", &path, &[], &json!({}), true)?;
        Ok(())
    }

    /// `POST /stacks` — creates a stack where `asset_ids[0]` is the primary cover asset.
    pub fn create_stack(&self, asset_ids: &[String]) -> Result<ImmichStackDto> {
        let payload = json!({ "assetIds": asset_ids });
        let body = self.send_json("POST", "/stacks", &[], &payload, true)?;
        decode_json(&body)
    }

    /// `GET /stacks/{id}`.
    pub fn get_stack(&self, stack_id: &str) -> Result<ImmichStackDto> {
        let path = format!("/stacks/{}", escape_segment(stack_id)?);
        let body = self.send_no_body("GET", &path, &[], true)?;
        decode_json(&body)
    }

    /// `PUT /stacks/{id}` — makes `primary_asset_id` the cover asset shown on the timeline.
    pub fn update_stack(&self, stack_id: &str, primary_asset_id: &str) -> Result<ImmichStackDto> {
        let path = format!("/stacks/{}", escape_segment(stack_id)?);
        let payload = json!({ "primaryAssetId": primary_asset_id });
        let body = self.send_json("PUT", &path, &[], &payload, true)?;
        decode_json(&body)
    }

    /// `GET /tags`.
    pub fn tags(&self) -> Result<Vec<ImmichTagDto>> {
        let body = self.send_no_body("GET", "/tags", &[], true)?;
        decode_json(&body)
    }

    // ---- Internal Search Helpers ----

    fn filter_search(&self, query: &ImmichAssetQuery) -> Result<ImmichAssetPage> {
        let mut filter = Map::new();
        if let Some(updated) = query.updated_at_gte {
            filter.insert("updatedAt".into(), json!({ "gte": format_iso8601_utc(updated) }));
        }
        if let Some((lo, hi)) = query.taken_at {
            filter.insert(
                "takenAt".into(),
                json!({ "gte": format_iso8601_utc(lo), "lte": format_iso8601_utc(hi) }),
            );
        }
        if let Some(album) = &query.album_id {
            filter.insert("albumIds".into(), json!({ "any": [album] }));
        }
        if !query.include_trashed {
            filter.insert("trashedAt".into(), json!({ "eq": Value::Null }));
        }

        let mut body = Map::new();
        body.insert("filter".into(), Value::Object(filter));
        body.insert("orderBy".into(), json!({ "field": "fileCreatedAt", "direction": "desc" }));
        body.insert("size".into(), json!(clamp_page_size(query.size)));
        body.insert("withExif".into(), Value::Bool(query.with_exif));
        if let Some(cursor) = &query.cursor {
            body.insert("cursor".into(), Value::String(cursor.clone()));
        }
        self.post_search(&Value::Object(body))
    }

    fn legacy_search(&self, query: &ImmichAssetQuery, page: Option<&str>) -> Result<ImmichAssetPage> {
        let mut body = Map::new();
        body.insert("size".into(), json!(clamp_page_size(query.size)));
        body.insert("withExif".into(), Value::Bool(query.with_exif));
        body.insert("withDeleted".into(), Value::Bool(query.include_trashed));
        body.insert("order".into(), Value::String("desc".into()));
        if let Some(updated) = query.updated_at_gte {
            body.insert("updatedAfter".into(), Value::String(format_iso8601_utc(updated)));
        }
        if let Some((lo, hi)) = query.taken_at {
            body.insert("takenAfter".into(), Value::String(format_iso8601_utc(lo)));
            body.insert("takenBefore".into(), Value::String(format_iso8601_utc(hi)));
        }
        if let Some(album) = &query.album_id {
            body.insert("albumIds".into(), json!([album]));
        }
        if let Some(p) = page
            && let Ok(num) = p.parse::<u64>()
        {
            body.insert("page".into(), json!(num));
        }
        self.post_search(&Value::Object(body))
    }

    fn post_search(&self, payload: &Value) -> Result<ImmichAssetPage> {
        let data = self.send_json("POST", "/search/metadata", &[], payload, true)?;
        let raw: Value = decode_json(&data)?;
        let container = raw.get("assets").unwrap_or(&raw);
        let items_val = container
            .get("items")
            .ok_or_else(|| ImmichError::Decoding("search response missing 'items'".into()))?;
        let items: Vec<ImmichAssetDto> = serde_json::from_value(items_val.clone())
            .map_err(|e| ImmichError::Decoding(e.to_string()))?;
        let next_cursor = extract_cursor(container.get("nextCursor"))
            .or_else(|| extract_cursor(container.get("nextPage")));
        Ok(ImmichAssetPage { items, next_cursor })
    }

    // ---- Low-level HTTP Transport ----

    fn send_no_body(&self, method: &str, path: &str, query: &[(&str, &str)], auth: bool) -> Result<Vec<u8>> {
        Ok(self.send_raw(method, path, query, None, auth)?.0)
    }

    fn send_json<T: Serialize>(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, &str)],
        payload: &T,
        auth: bool,
    ) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec(payload).map_err(|e| ImmichError::Decoding(e.to_string()))?;
        Ok(self.send_raw(method, path, query, Some(&bytes), auth)?.0)
    }

    fn send_raw(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, &str)],
        json_body: Option<&[u8]>,
        auth: bool,
    ) -> Result<(Vec<u8>, Option<String>)> {
        let url = format!("{}{}", self.base_url, path);
        let response = match (method, json_body) {
            ("GET", None) => {
                let mut req = self.agent.get(&url).header("Accept", "application/json");
                if auth {
                    req = req.header("x-api-key", &self.api_key);
                }
                for &(k, v) in query {
                    req = req.query(k, v);
                }
                req.call()
            }
            ("DELETE", None) => {
                let mut req = self.agent.delete(&url).header("Accept", "application/json");
                if auth {
                    req = req.header("x-api-key", &self.api_key);
                }
                for &(k, v) in query {
                    req = req.query(k, v);
                }
                req.call()
            }
            ("DELETE", Some(bytes)) => {
                let mut req = self
                    .agent
                    .delete(&url)
                    .force_send_body()
                    .header("Accept", "application/json")
                    .content_type("application/json");
                if auth {
                    req = req.header("x-api-key", &self.api_key);
                }
                for &(k, v) in query {
                    req = req.query(k, v);
                }
                req.send(bytes)
            }
            ("POST", body) => {
                let mut req = self
                    .agent
                    .post(&url)
                    .header("Accept", "application/json")
                    .content_type("application/json");
                if auth {
                    req = req.header("x-api-key", &self.api_key);
                }
                for &(k, v) in query {
                    req = req.query(k, v);
                }
                match body {
                    Some(b) => req.send(b),
                    None => req.send_empty(),
                }
            }
            ("PUT", body) => {
                let mut req = self
                    .agent
                    .put(&url)
                    .header("Accept", "application/json")
                    .content_type("application/json");
                if auth {
                    req = req.header("x-api-key", &self.api_key);
                }
                for &(k, v) in query {
                    req = req.query(k, v);
                }
                match body {
                    Some(b) => req.send(b),
                    None => req.send_empty(),
                }
            }
            ("PATCH", body) => {
                let mut req = self
                    .agent
                    .patch(&url)
                    .header("Accept", "application/json")
                    .content_type("application/json");
                if auth {
                    req = req.header("x-api-key", &self.api_key);
                }
                for &(k, v) in query {
                    req = req.query(k, v);
                }
                match body {
                    Some(b) => req.send(b),
                    None => req.send_empty(),
                }
            }
            _ => {
                return Err(ImmichError::InvalidArgument(format!("unsupported HTTP method: {method}")));
            }
        }
        .map_err(|e| ImmichError::Transport(e.to_string()))?;

        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let bytes = response
            .into_body()
            .with_config()
            .limit(MAX_IMMICH_RESPONSE_BYTES)
            .read_to_vec()
            .map_err(|e| ImmichError::Transport(e.to_string()))?;

        match status {
            200..=299 => Ok((bytes, content_type)),
            401 => Err(ImmichError::Unauthorized),
            403 => Err(ImmichError::Forbidden),
            404 => Err(ImmichError::NotFound),
            _ => {
                let preview_len = bytes.len().min(512);
                let snippet = String::from_utf8_lossy(&bytes[..preview_len]).into_owned();
                Err(ImmichError::Server { status, body: snippet })
            }
        }
    }
}

fn normalize_base_url(server_url: &str) -> Result<String> {
    let mut s = server_url.trim().to_owned();
    if s.is_empty() || (!s.starts_with("http://") && !s.starts_with("https://")) {
        return Err(ImmichError::InvalidArgument(format!(
            "Immich server URL must start with http:// or https://, got '{server_url}'"
        )));
    }
    while s.ends_with('/') {
        s.pop();
    }
    if !s.ends_with("/api") {
        s.push_str("/api");
    }
    Ok(s)
}

fn clamp_page_size(size: usize) -> usize {
    size.clamp(1, 1000)
}

fn extract_cursor(val: Option<&Value>) -> Option<String> {
    match val? {
        Value::Null => None,
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn decode_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    serde_json::from_slice(bytes).map_err(|e| ImmichError::Decoding(e.to_string()))
}

fn escape_segment(seg: &str) -> Result<String> {
    if seg.is_empty() {
        return Err(ImmichError::InvalidArgument("empty URL path segment".into()));
    }
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{b:02X}");
        }
    }
    Ok(out)
}
