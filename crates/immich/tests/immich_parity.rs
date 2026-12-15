//! End-to-end parity tests for `mirume-immich` using a local ephemeral
//! `TcpListener` mock Immich HTTP server and `MemorySecretStore`.
//!
//! Never touches macOS Keychain or external networks.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use mirume_core::{MediaKind, ObservedFile};
use mirume_db::{ImmichAccountRecord, ImmichAlbumRecord, ImmichPathMappingRecord, Library};
use mirume_develop::{EditRecipe, Exposure, TileImage};
use mirume_fsio::write::WriteGate;
use mirume_fsio::{LocalFs, Volume};
use mirume_immich::{
    CoverageState, DEFAULT_SYNC_INTERVAL_SECS, ExternalPathMapping, ImmichAlbumRole, ImmichAlbumWriter, ImmichClient,
    ImmichEditPublisher, ImmichError, ImmichLayout, ImmichMirror, ImmichPathMapper, ImmichPreviewLocator,
    ImmichPreviewResolver, ImmichPublishGuard, ImmichSyncPlanner, KEYRING_SERVICE, KeyringSecretStore,
    MemorySecretStore, PreviewOrigin, PublishCandidate, PublishConfig, PublishFormat, RootProblem,
    ScannedRootCoverage, SecretStore, UpdateAssetRequest, discover_local_mounts,
};
use mirume_media::ThumbnailStore;
use serde_json::{Value, json};

#[derive(Default)]
struct MockState {
    api_key: String,
    server_major: u32,
    is_admin: bool,
    trash_enabled: bool,
    support_delta_sync: bool,
    reject_filter_search: bool,
    delta_acks: Vec<String>,
    trashed_payloads: Vec<Value>,
    restored_ids: Vec<String>,
    scanned_libraries: Vec<String>,
    created_stacks: Vec<Vec<String>>,
    updated_stacks: Vec<(String, String)>,
    albums: HashMap<String, Value>,
    album_members: HashMap<String, Vec<String>>,
    assets: Vec<Value>,
    preview_bytes: Vec<u8>,
}

struct MockServer {
    base_url: String,
    state: Arc<Mutex<MockState>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockServer {
    fn start(state: MockState) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let state = Arc::new(Mutex::new(state));
        let stop = Arc::new(AtomicBool::new(false));
        let s_clone = Arc::clone(&state);
        let stop_clone = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !stop_clone.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        handle_connection(stream, &s_clone);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            state,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn handle_connection(mut stream: TcpStream, state: &Arc<Mutex<MockState>>) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        let n = match stream.read(&mut tmp) {
            Ok(0) => return,
            Ok(n) => n,
            Err(_) => return,
        };
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }
    let header_str = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = header_str.lines();
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_owned();
    let full_path = parts.next().unwrap_or("/").to_owned();

    let mut content_len: usize = 0;
    let mut req_api_key: Option<String> = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let vl = v.trim();
            if kl == "content-length" {
                content_len = vl.parse().unwrap_or(0);
            } else if kl == "x-api-key" {
                req_api_key = Some(vl.to_owned());
            }
        }
    }
    while buf.len() < header_end + content_len {
        let n = match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = &buf[header_end..(header_end + content_len).min(buf.len())];
    let (path, query) = full_path.split_once('?').unwrap_or((&full_path, ""));

    let (status, content_type, resp_bytes) = route(&method, path, query, req_api_key.as_deref(), body, state);
    let reason = match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        resp_bytes.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&resp_bytes);
    let _ = stream.flush();
}

fn route(
    method: &str,
    path: &str,
    _query: &str,
    api_key: Option<&str>,
    body: &[u8],
    state: &Arc<Mutex<MockState>>,
) -> (u16, &'static str, Vec<u8>) {
    let mut st = state.lock().expect("lock mock state");

    // Public endpoints.
    if method == "GET" && path == "/api/server/ping" {
        return (200, "application/json", br#"{"res":"pong"}"#.to_vec());
    }
    if method == "GET" && path == "/api/server/version" {
        let payload = json!({ "major": st.server_major, "minor": 4, "patch": 0 });
        return (200, "application/json", serde_json::to_vec(&payload).expect("json"));
    }

    // Auth check for everything else.
    if api_key != Some(st.api_key.as_str()) {
        return (401, "application/json", br#"{"message":"unauthorized"}"#.to_vec());
    }

    match (method, path) {
        ("GET", "/api/server/about") => {
            let payload = json!({ "version": format!("v{}.4.0", st.server_major) });
            (200, "application/json", serde_json::to_vec(&payload).expect("json"))
        }
        ("GET", "/api/users/me") => {
            let payload = json!({ "id": "user-1", "name": "Marco", "email": "marco@example.com" });
            (200, "application/json", serde_json::to_vec(&payload).expect("json"))
        }
        ("GET", "/api/server/features") => {
            let payload = json!({ "trash": st.trash_enabled });
            (200, "application/json", serde_json::to_vec(&payload).expect("json"))
        }
        ("GET", "/api/libraries") => {
            if !st.is_admin {
                return (403, "application/json", br#"{"message":"forbidden"}"#.to_vec());
            }
            let payload = json!([{
                "id": "lib-ext-1",
                "ownerId": "user-1",
                "name": "NAS Photos",
                "importPaths": ["/mnt/media"],
                "exclusionPatterns": []
            }]);
            (200, "application/json", serde_json::to_vec(&payload).expect("json"))
        }
        ("POST", p) if p.starts_with("/api/libraries/") && p.ends_with("/scan") => {
            let lib_id = p
                .trim_start_matches("/api/libraries/")
                .trim_end_matches("/scan")
                .to_owned();
            st.scanned_libraries.push(lib_id);
            (204, "application/json", Vec::new())
        }
        ("POST", "/api/sync/delta-sync") => {
            if !st.support_delta_sync {
                return (404, "application/json", br#"{"message":"not found"}"#.to_vec());
            }
            let payload = json!({
                "upserted": st.assets,
                "deleted": [],
                "needsFullSync": false,
                "ackIds": ["ack-1", "ack-2"]
            });
            (200, "application/json", serde_json::to_vec(&payload).expect("json"))
        }
        ("POST", "/api/sync/ack") => {
            let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            if let Some(arr) = v.get("acks").and_then(|a| a.as_array()) {
                for id in arr {
                    if let Some(s) = id.as_str() {
                        st.delta_acks.push(s.to_owned());
                    }
                }
            }
            (204, "application/json", Vec::new())
        }
        ("POST", "/api/search/metadata") => {
            let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            if st.reject_filter_search && v.get("filter").is_some() {
                return (400, "application/json", br#"{"message":"filter unsupported"}"#.to_vec());
            }
            // Check album filter if present.
            let album_filter = v
                .pointer("/filter/albumIds/any/0")
                .or_else(|| v.pointer("/albumIds/0"))
                .and_then(|x| x.as_str())
                .map(str::to_owned);
            let items: Vec<Value> = if let Some(aid) = album_filter {
                let ids = st.album_members.get(&aid).cloned().unwrap_or_default();
                st.assets
                    .iter()
                    .filter(|a| a.get("id").and_then(|x| x.as_str()).is_some_and(|id| ids.iter().any(|m| m == id)))
                    .cloned()
                    .collect()
            } else {
                st.assets.clone()
            };
            let payload = json!({ "assets": { "items": items, "nextCursor": Value::Null } });
            (200, "application/json", serde_json::to_vec(&payload).expect("json"))
        }
        ("GET", "/api/albums") => {
            let list: Vec<Value> = st.albums.values().cloned().collect();
            (200, "application/json", serde_json::to_vec(&list).expect("json"))
        }
        ("POST", "/api/albums") => {
            let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            let name = v.get("albumName").and_then(|s| s.as_str()).unwrap_or("Untitled").to_owned();
            let id = format!("alb-{}", st.albums.len() + 1);
            let album = json!({
                "id": id,
                "albumName": name,
                "ownerId": "user-1",
                "owner": { "id": "user-1", "name": "Marco" },
                "albumUsers": [],
                "assetCount": 0,
                "updatedAt": "2026-06-15T12:00:00.000Z",
                "shared": false
            });
            st.albums.insert(id.clone(), album.clone());
            st.album_members.entry(id).or_default();
            (201, "application/json", serde_json::to_vec(&album).expect("json"))
        }
        ("GET", p) if p.starts_with("/api/albums/") && !p.ends_with("/assets") => {
            let id = p.trim_start_matches("/api/albums/");
            match st.albums.get(id) {
                Some(a) => (200, "application/json", serde_json::to_vec(a).expect("json")),
                None => (404, "application/json", br#"{"message":"not found"}"#.to_vec()),
            }
        }
        ("PATCH", p) if p.starts_with("/api/albums/") => {
            let id = p.trim_start_matches("/api/albums/");
            let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            let new_name = v.get("albumName").and_then(|s| s.as_str()).unwrap_or("").to_owned();
            if let Some(a) = st.albums.get_mut(id) {
                a["albumName"] = Value::String(new_name);
                return (200, "application/json", serde_json::to_vec(a).expect("json"));
            }
            (404, "application/json", br#"{"message":"not found"}"#.to_vec())
        }
        ("DELETE", p) if p.starts_with("/api/albums/") && !p.ends_with("/assets") => {
            let id = p.trim_start_matches("/api/albums/");
            st.albums.remove(id);
            st.album_members.remove(id);
            (204, "application/json", Vec::new())
        }
        ("PUT", p) if p.starts_with("/api/albums/") && p.ends_with("/assets") => {
            let id = p
                .trim_start_matches("/api/albums/")
                .trim_end_matches("/assets")
                .to_owned();
            let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            let mut results = Vec::new();
            let members = st.album_members.entry(id.clone()).or_default();
            if let Some(ids) = v.get("ids").and_then(|a| a.as_array()) {
                for item in ids {
                    if let Some(aid) = item.as_str() {
                        if members.iter().any(|m| m == aid) {
                            results.push(json!({ "id": aid, "success": false, "error": "duplicate" }));
                        } else {
                            members.push(aid.to_owned());
                            results.push(json!({ "id": aid, "success": true }));
                        }
                    }
                }
            }
            let count = members.len();
            if let Some(a) = st.albums.get_mut(&id) {
                a["assetCount"] = json!(count);
            }
            (200, "application/json", serde_json::to_vec(&results).expect("json"))
        }
        ("DELETE", p) if p.starts_with("/api/albums/") && p.ends_with("/assets") => {
            let id = p
                .trim_start_matches("/api/albums/")
                .trim_end_matches("/assets")
                .to_owned();
            let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            let mut results = Vec::new();
            let members = st.album_members.entry(id.clone()).or_default();
            if let Some(ids) = v.get("ids").and_then(|a| a.as_array()) {
                for item in ids {
                    if let Some(aid) = item.as_str() {
                        if let Some(pos) = members.iter().position(|m| m == aid) {
                            members.remove(pos);
                            results.push(json!({ "id": aid, "success": true }));
                        } else {
                            results.push(json!({ "id": aid, "success": false, "error": "not_found" }));
                        }
                    }
                }
            }
            let count = members.len();
            if let Some(a) = st.albums.get_mut(&id) {
                a["assetCount"] = json!(count);
            }
            (200, "application/json", serde_json::to_vec(&results).expect("json"))
        }
        ("PUT", p) if p.starts_with("/api/assets/") => {
            let id = p.trim_start_matches("/api/assets/");
            let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            if let Some(asset) = st.assets.iter_mut().find(|a| a.get("id").and_then(|x| x.as_str()) == Some(id)) {
                if let Some(fav) = v.get("isFavorite") {
                    asset["isFavorite"] = fav.clone();
                }
                if let Some(rating) = v.get("rating") {
                    asset["exifInfo"]["rating"] = rating.clone();
                }
                if let Some(desc) = v.get("description") {
                    asset["exifInfo"]["description"] = desc.clone();
                }
                return (200, "application/json", serde_json::to_vec(asset).expect("json"));
            }
            (404, "application/json", br#"{"message":"not found"}"#.to_vec())
        }
        ("DELETE", "/api/assets") => {
            let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            st.trashed_payloads.push(v);
            (204, "application/json", Vec::new())
        }
        ("POST", "/api/trash/restore/assets") => {
            let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            let mut count = 0usize;
            if let Some(arr) = v.get("ids").and_then(|a| a.as_array()) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        st.restored_ids.push(s.to_owned());
                        count += 1;
                    }
                }
            }
            let payload = json!({ "count": count });
            (200, "application/json", serde_json::to_vec(&payload).expect("json"))
        }
        ("GET", p) if p.starts_with("/api/assets/") && p.ends_with("/thumbnail") => {
            (200, "image/webp", st.preview_bytes.clone())
        }
        ("POST", "/api/stacks") => {
            let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            let ids: Vec<String> = v
                .get("assetIds")
                .and_then(|a| a.as_array())
                .map(|arr| arr.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect())
                .unwrap_or_default();
            let primary = ids.first().cloned().unwrap_or_default();
            let members: Vec<Value> = ids.iter().map(|id| json!({ "id": id })).collect();
            st.created_stacks.push(ids);
            let payload = json!({ "id": "stack-1", "primaryAssetId": primary, "assets": members });
            (201, "application/json", serde_json::to_vec(&payload).expect("json"))
        }
        ("PUT", p) if p.starts_with("/api/stacks/") => {
            let sid = p.trim_start_matches("/api/stacks/").to_owned();
            let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            let primary = v.get("primaryAssetId").and_then(|s| s.as_str()).unwrap_or("").to_owned();
            st.updated_stacks.push((sid.clone(), primary.clone()));
            let payload = json!({ "id": sid, "primaryAssetId": primary, "assets": [{ "id": primary }] });
            (200, "application/json", serde_json::to_vec(&payload).expect("json"))
        }
        _ => (404, "application/json", br#"{"message":"not found"}"#.to_vec()),
    }
}

fn sample_asset_json(id: &str, path: &str, updated_at: &str) -> Value {
    json!({
        "id": id,
        "ownerId": "user-1",
        "libraryId": "lib-ext-1",
        "type": "IMAGE",
        "originalPath": path,
        "originalFileName": "DSC0001.ARW",
        "checksum": "SGVsbG8=",
        "fileCreatedAt": "2026-06-10T10:00:00.000Z",
        "fileModifiedAt": "2026-06-10T10:00:00.000Z",
        "updatedAt": updated_at,
        "isTrashed": false,
        "isFavorite": false,
        "visibility": "timeline",
        "width": 6000,
        "height": 4000,
        "exifInfo": {
            "make": "SONY",
            "model": "ILCE-7M4",
            "lensModel": "FE 35mm F1.4 GM",
            "iso": 200,
            "fNumber": 2.0,
            "exposureTime": "1/500",
            "focalLength": 35.0,
            "rating": 4,
            "description": "Golden hour",
            "exifImageWidth": 6000,
            "exifImageHeight": 4000,
            "dateTimeOriginal": "2026-06-10T10:00:00.000Z",
            "timeZone": "UTC+2"
        }
    })
}

#[test]
fn secret_store_memory_and_keyring_service_name() {
    assert_eq!(KEYRING_SERVICE, "wtf.laux.mirume.immich");
    let _kr = KeyringSecretStore::new(); // never calls Keychain APIs in test

    let store = MemorySecretStore::new();
    assert_eq!(store.get_api_key("srv-1").expect("get empty"), None);
    store.set_api_key("srv-1", "secret-token-123").expect("set");
    assert_eq!(store.get_api_key("srv-1").expect("get"), Some("secret-token-123".into()));
    store.delete_api_key("srv-1").expect("delete");
    assert_eq!(store.get_api_key("srv-1").expect("get after delete"), None);
}

#[test]
fn client_connection_sync_delta_legacy_albums_roles_and_soft_trash_invariant() {
    let dir = tempfile::tempdir().expect("tempdir");
    let local_media = dir.path().join("nas_media");
    std::fs::create_dir_all(local_media.join("2026")).expect("mkdir");
    std::fs::write(local_media.join("2026/DSC0001.ARW"), b"raw-bytes").expect("write raw");

    let mut albums = HashMap::new();
    albums.insert(
        "alb-viewer".into(),
        json!({
            "id": "alb-viewer",
            "albumName": "Shared Readonly",
            "ownerId": "other-user",
            "owner": { "id": "other-user", "name": "Alice" },
            "albumUsers": [{ "user": { "id": "user-1", "name": "Marco" }, "role": "viewer" }],
            "assetCount": 1,
            "updatedAt": "2026-06-15T12:00:00.000Z",
            "shared": true
        }),
    );
    let mut album_members = HashMap::new();
    album_members.insert("alb-viewer".into(), vec!["asset-abcd-1".into()]);

    let mock = MockServer::start(MockState {
        api_key: "valid-key".into(),
        server_major: 2,
        is_admin: true,
        trash_enabled: true,
        support_delta_sync: false, // First run exercises legacy /search/metadata fallback
        reject_filter_search: true, // Also exercises filter -> flat legacy search fallback!
        albums,
        album_members,
        assets: vec![sample_asset_json(
            "asset-abcd-1",
            "/mnt/media/2026/DSC0001.ARW",
            "2026-06-15T12:00:00.000Z",
        )],
        preview_bytes: b"RIFF\x10\0\0\0WEBPVP8 mock-1440px".to_vec(),
        ..Default::default()
    });

    // Base URL normalization & unauthorized check.
    let bad_client = ImmichClient::new(&format!("{}/", mock.base_url), "wrong-key").expect("client");
    assert!(bad_client.base_url().ends_with("/api"));
    assert!(bad_client.ping().expect("public ping"));
    assert!(matches!(bad_client.validate_connection(), Err(ImmichError::Unauthorized)));

    // Valid connection validation.
    let client = ImmichClient::new(&mock.base_url, "valid-key").expect("client");
    let (about, user) = client.validate_connection().expect("validate");
    assert_eq!(about.version.major, 2);
    assert!(about.is_admin);
    assert_eq!(user.id, "user-1");

    // Seed Library DB with scanned local file + Immich account + path mapping.
    let lib = Library::open_in_memory().expect("db");
    let vol = Volume {
        id: "vol-local".into(),
        mount_point: dir.path().to_path_buf(),
        is_local: true,
        fs_type: "apfs".into(),
    };
    let root = lib.add_root(&local_media.to_string_lossy(), &vol).expect("add root");
    let inserted = lib
        .apply_listing(
            root.key,
            &vol.id,
            &[ObservedFile {
                rel: "2026/DSC0001.ARW".into(),
                kind: MediaKind::Raw,
                size: 9,
                modified: Some(1_700_000_000.0),
            }],
            &[],
        )
        .expect("apply listing");
    assert_eq!(inserted.len(), 1);

    lib.upsert_immich_account(&ImmichAccountRecord {
        id: "acc-1".into(),
        server_url: mock.base_url.clone(),
        user_id: user.id.clone(),
        display_name: user.name.clone(),
        is_admin: about.is_admin,
        last_sync_at: None,
        last_asset_updated_at: None,
    })
    .expect("upsert account");
    lib.upsert_immich_path_mapping(&ImmichPathMappingRecord {
        account_id: "acc-1".into(),
        server_prefix: "/mnt/media".into(),
        local_prefix: local_media.to_string_lossy().into_owned(),
        library_id: Some("lib-ext-1".into()),
        kind: "external".into(),
    })
    .expect("upsert mapping");

    // Initial sync: 15-min interval check, legacy flat search fallback, local file linking!
    let mirror = ImmichMirror::new(&lib, &client, "acc-1");
    assert_eq!(mirror.sync_interval_secs(), DEFAULT_SYNC_INTERVAL_SECS);
    assert_eq!(DEFAULT_SYNC_INTERVAL_SECS, 900);
    assert!(mirror.is_sync_due(1_700_000_000.0).expect("due initially"));

    let rep1 = mirror.sync().expect("initial sync");
    assert!(rep1.was_initial_sync);
    assert!(rep1.used_legacy_search);
    assert!(!rep1.used_delta_sync);
    assert_eq!(rep1.assets_seen, 1);
    assert_eq!(rep1.libraries_seen, 1);
    assert_eq!(rep1.albums, 1);
    assert_eq!(rep1.files_linked, 1);

    let mirrored = lib.immich_asset("asset-abcd-1").expect("query").expect("asset row");
    assert_eq!(mirrored.file_key, Some(inserted[0]));
    assert_eq!(mirrored.model.as_deref(), Some("ILCE-7M4"));
    assert_eq!(mirrored.rating, Some(4));

    // Immediately after sync, 15-min timer says not due yet; +901s later it is due.
    let last_sync = lib.immich_accounts().expect("accs")[0].last_sync_at.expect("last_sync_at");
    assert!(!mirror.is_sync_due(last_sync + 300.0).expect("not due"));
    assert!(mirror.is_sync_due(last_sync + 901.0).expect("due after 15m"));

    // Enable `/sync/delta-sync` and run delta sync + verify acks sent.
    mock.state.lock().expect("lock").support_delta_sync = true;
    let rep2 = mirror.sync().expect("delta sync");
    assert!(!rep2.was_initial_sync);
    assert!(rep2.used_delta_sync);
    assert_eq!(mock.state.lock().expect("lock").delta_acks, vec!["ack-1", "ack-2"]);

    // Album CRUD & viewer role refusal!
    let writer = ImmichAlbumWriter::new(&lib, &client, "acc-1", "user-1");
    let viewer_album = ImmichAlbumRecord {
        id: "alb-viewer".into(),
        account_id: "acc-1".into(),
        name: "Shared Readonly".into(),
        owner_user_id: "other-user".into(),
        owner_name: "Alice".into(),
        role: ImmichAlbumRole::Viewer.as_str().into(),
        is_shared: true,
        asset_count: 1,
        updated_at: 0.0,
        last_modified_asset_at: None,
    };
    assert!(matches!(
        writer.rename_album(&viewer_album, "Hacked"),
        Err(ImmichError::ViewerRoleMutationRefused { .. })
    ));
    assert!(matches!(
        writer.add_assets(&viewer_album, &["asset-abcd-1".into()]),
        Err(ImmichError::ViewerRoleMutationRefused { .. })
    ));
    assert!(matches!(
        writer.remove_assets(&viewer_album, &["asset-abcd-1".into()]),
        Err(ImmichError::ViewerRoleMutationRefused { .. })
    ));
    assert!(matches!(
        writer.delete_album(&viewer_album),
        Err(ImmichError::ViewerRoleMutationRefused { .. })
    ));

    // Owner album CRUD succeeds.
    let created = writer.create_album("Trip 2026", &["asset-abcd-1".into()]).expect("create");
    let created_id = created.album_id.clone().expect("album id");
    assert_eq!(created.succeeded, 2); // 1 album + 1 asset added
    let owned_rec = ImmichAlbumRecord {
        id: created_id.clone(),
        account_id: "acc-1".into(),
        name: "Trip 2026".into(),
        owner_user_id: "user-1".into(),
        owner_name: "Marco".into(),
        role: "owner".into(),
        is_shared: false,
        asset_count: 1,
        updated_at: 0.0,
        last_modified_asset_at: None,
    };
    let renamed = writer.rename_album(&owned_rec, "Japan 2026").expect("rename");
    assert_eq!(renamed.album_name.as_deref(), Some("Japan 2026"));
    let removed = writer.remove_assets(&owned_rec, &["asset-abcd-1".into()]).expect("remove");
    assert_eq!(removed.succeeded, 1);
    writer.delete_album(&owned_rec).expect("delete");

    // Metadata update (`PUT /assets/{id}`).
    let updated_asset = client
        .update_asset(
            "asset-abcd-1",
            &UpdateAssetRequest {
                is_favorite: Some(true),
                rating: Some(5),
                description: Some("Updated caption".into()),
            },
        )
        .expect("update asset");
    assert!(updated_asset.is_favorite);
    assert_eq!(updated_asset.exif_info.as_ref().and_then(|e| e.rating), Some(5));

    // Immich Bin (Soft-Trash ONLY!): verify `force: false` on wire!
    client.trash_assets_checked(&["asset-abcd-1".into()]).expect("soft trash");
    {
        let st = mock.state.lock().expect("lock");
        assert_eq!(st.trashed_payloads.len(), 1);
        assert_eq!(st.trashed_payloads[0]["force"], json!(false), "HARD INVARIANT: force MUST be false");
        assert_eq!(st.trashed_payloads[0]["ids"], json!(["asset-abcd-1"]));
    }

    // When server disables trash, trash_assets_checked MUST refuse!
    mock.state.lock().expect("lock").trash_enabled = false;
    assert!(matches!(
        client.trash_assets_checked(&["asset-abcd-1".into()]),
        Err(ImmichError::TrashDisabledOnServer)
    ));

    // Restore from Immich Bin.
    let restored = client.restore_assets(&["asset-abcd-1".into()]).expect("restore");
    assert_eq!(restored, 1);
    assert_eq!(mock.state.lock().expect("lock").restored_ids, vec!["asset-abcd-1"]);

    // Unsupported server version (< 2.x) rejected.
    mock.state.lock().expect("lock").server_major = 1;
    assert!(matches!(client.server_about(), Err(ImmichError::UnsupportedVersion(_))));
}

#[test]
fn find_mine_nfc_nfd_path_mapping_layout_and_coverage() {
    let dir = tempfile::tempdir().expect("tempdir");
    let nas_mount = dir.path().join("Volumes_Photos");
    // Write NFD decomposed folder & filename as macOS/SMB does: "Cafe\u{0301}/A\u{0308}pfel.ARW"
    let nfd_dir = nas_mount.join("Cafe\u{0301}");
    std::fs::create_dir_all(&nfd_dir).expect("mkdir");
    std::fs::write(nfd_dir.join("A\u{0308}pfel.ARW"), b"raw").expect("write nfd");
    std::fs::write(nfd_dir.join("DSC0002.ARW"), b"raw").expect("write second");

    // Server reports NFC Linux paths under container mount `/mnt/media/...`.
    let samples = vec![
        "/mnt/media/Caf\u{00E9}/\u{00C4}pfel.ARW".to_owned(),
        "/mnt/media/Caf\u{00E9}/DSC0002.ARW".to_owned(),
    ];

    let found = discover_local_mounts(std::slice::from_ref(&nas_mount), &samples, &LocalFs);
    assert_eq!(found.len(), 1, "should discover exact mount mapping across NFC/NFD");
    assert_eq!(found[0].mapping.server_prefix, "/mnt/media");
    assert_eq!(found[0].matched_samples, 2);

    // Path mapper: forward + inverse + longest prefix wins + whole component guard.
    let mapper = ImmichPathMapper::new(&[
        ExternalPathMapping::external("/mnt/media", "/Volumes/NAS", None),
        ExternalPathMapping::external("/mnt/media/Caf\u{00E9}", "/Volumes/CafeSpecial", None),
    ]);
    // NFD server path matches NFC mapping rule.
    assert_eq!(
        mapper.local_path_for_server_path("/mnt/media/Cafe\u{0301}/img.jpg").as_deref(),
        Some("/Volumes/CafeSpecial/img.jpg")
    );
    // Whole-component boundary: `/mnt/media2/x` must NOT match `/mnt/media`.
    assert_eq!(mapper.local_path_for_server_path("/mnt/media2/x.jpg"), None);
    // Inverse lookup.
    assert_eq!(
        mapper.server_path_for_local_path("/Volumes/CafeSpecial/sub/a.jpg").as_deref(),
        Some("/mnt/media/Caf\u{00E9}/sub/a.jpg")
    );

    // Layout & ScannedRootCoverage & SyncPlanner.
    let mr = ImmichLayout::media_root_from_original_path("/data/upload/user-1/ab/cd/x.jpg", "user-1")
        .expect("media root");
    assert_eq!(mr.root, "/data");
    assert_eq!(mr.own_folder, "upload/user-1");

    let cands = ImmichPreviewLocator::candidates("/Volumes/Immich", "user-1", "abcd1234");
    assert_eq!(cands.len(), 2);
    assert!(cands[0].ends_with("thumbs/user-1/ab/cd/abcd1234_preview.jpeg"));

    assert_eq!(
        ScannedRootCoverage::state("/Volumes/NAS/2026", &["/Volumes/NAS".into()]),
        CoverageState::Covered
    );
    assert_eq!(
        ScannedRootCoverage::state("/Volumes/NAS", &["/Volumes/NAS/2026".into()]),
        CoverageState::Partially
    );
    assert_eq!(
        ScannedRootCoverage::state("/Volumes/Other", &["/Volumes/NAS".into()]),
        CoverageState::NotCovered
    );

    // 3 UTC calendar months (Jan..Mar 2026), newest first.
    let jan = mirume_immich::parse_iso8601_unix_secs("2026-01-15T00:00:00Z").expect("jan");
    let mar = mirume_immich::parse_iso8601_unix_secs("2026-03-10T00:00:00Z").expect("mar");
    let windows = ImmichSyncPlanner::initial_windows(mar, jan);
    assert_eq!(windows.len(), 3);
    assert!(windows[0].0 > windows[1].0 && windows[1].0 > windows[2].0);
}

#[test]
fn preview_resolver_nas_first_then_http_fallback_and_thumb_cache() {
    let dir = tempfile::tempdir().expect("tempdir");
    let media_root = dir.path().join("immich_media_root");
    let nas_preview_dir = media_root.join("thumbs/user-1/aa/bb");
    std::fs::create_dir_all(&nas_preview_dir).expect("mkdir");
    let nas_jpeg = b"\xFF\xD8\xFF\xE0nas-1440px-preview".to_vec();
    std::fs::write(nas_preview_dir.join("aabb1111_preview.jpeg"), &nas_jpeg).expect("write nas preview");

    let http_webp = b"RIFF\x18\0\0\0WEBPVP8 http-1440px-preview".to_vec();
    let mock = MockServer::start(MockState {
        api_key: "k".into(),
        server_major: 2,
        preview_bytes: http_webp.clone(),
        ..Default::default()
    });
    let client = ImmichClient::new(&mock.base_url, "k").expect("client");

    let lib = Library::open_in_memory().expect("db");
    lib.upsert_immich_account(&ImmichAccountRecord {
        id: "acc-1".into(),
        server_url: mock.base_url.clone(),
        user_id: "user-1".into(),
        display_name: "Marco".into(),
        is_admin: true,
        last_sync_at: None,
        last_asset_updated_at: None,
    })
    .expect("acc");
    lib.upsert_immich_path_mapping(&ImmichPathMappingRecord {
        account_id: "acc-1".into(),
        server_prefix: "/data".into(),
        local_prefix: media_root.to_string_lossy().into_owned(),
        library_id: None,
        kind: "mediaRoot".into(),
    })
    .expect("mediaRoot mapping");

    let mapper = ImmichPathMapper::default();
    let rec_nas = mirume_immich::asset_record_from_dto(
        &serde_json::from_value(sample_asset_json("aabb1111", "/data/upload/user-1/aa/bb/a.jpg", "2026-06-15T12:00:00.000Z")).expect("dto"),
        "acc-1",
        &mapper,
    );
    let rec_http = mirume_immich::asset_record_from_dto(
        &serde_json::from_value(sample_asset_json("ccdd2222", "/data/upload/user-1/cc/dd/b.jpg", "2026-06-15T12:00:00.000Z")).expect("dto"),
        "acc-1",
        &mapper,
    );
    lib.upsert_immich_assets(&[rec_nas, rec_http]).expect("upsert assets");

    let thumb_store = ThumbnailStore::open_in_memory().expect("thumb store");
    let resolver = ImmichPreviewResolver::new(&lib, &LocalFs);

    // 1. Asset with mounted NAS preview resolves from NAS and populates thumbs.sqlite.
    let res_nas = resolver
        .resolve_preview("aabb1111", Some(&client), Some(&thumb_store), Some(101))
        .expect("resolve nas");
    assert!(matches!(res_nas.origin, PreviewOrigin::MountedNas(_)));
    assert_eq!(res_nas.bytes, nas_jpeg);
    assert_eq!(res_nas.content_type, "image/jpeg");

    // Second call hits thumbs.sqlite cache without touching NAS or HTTP!
    let res_cached = resolver
        .resolve_preview("aabb1111", None, Some(&thumb_store), Some(101))
        .expect("resolve cached");
    assert_eq!(res_cached.origin, PreviewOrigin::ThumbCache);
    assert_eq!(res_cached.bytes, nas_jpeg);

    // 2. Asset missing on NAS falls back to HTTP `/assets/{id}/thumbnail?size=preview` & caches.
    let res_http = resolver
        .resolve_preview("ccdd2222", Some(&client), Some(&thumb_store), Some(102))
        .expect("resolve http");
    assert_eq!(res_http.origin, PreviewOrigin::ServerHttp);
    assert_eq!(res_http.bytes, http_webp);
    assert_eq!(thumb_store.get(102).expect("cached"), Some(http_webp));
}

#[test]
fn edit_publisher_guard_write_gate_stacking_and_reset_removal() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source_root = dir.path().join("Photos");
    let edits_root = dir.path().join("ImmichEdits");
    std::fs::create_dir_all(source_root.join("2026")).expect("mkdir src");
    std::fs::create_dir_all(&edits_root).expect("mkdir edits");
    let orig_path = source_root.join("2026/DSC0001.ARW");
    std::fs::write(&orig_path, b"ORIGINAL-RAW-DATA").expect("write original");

    // Guard checks: edits_root cannot overlap source_root or app_data.
    assert!(matches!(
        ImmichPublishGuard::validate(&source_root, std::slice::from_ref(&source_root), &[]),
        Some(RootProblem::InsideSourceRoot(_))
    ));
    assert!(matches!(
        ImmichPublishGuard::validate(dir.path(), std::slice::from_ref(&source_root), &[]),
        Some(RootProblem::ContainsSourceRoot(_))
    ));
    assert_eq!(ImmichPublishGuard::validate(&edits_root, std::slice::from_ref(&source_root), &[]), None);

    // WriteGate: protect source_root, register edits_root.
    let gate = WriteGate::new();
    gate.protect(&source_root).expect("protect source");
    gate.allow_immich_edits_root(&edits_root).expect("allow edits root");

    let mock = MockServer::start(MockState {
        api_key: "pub-key".into(),
        server_major: 2,
        is_admin: true,
        ..Default::default()
    });
    let client = ImmichClient::new(&mock.base_url, "pub-key").expect("client");
    let lib = Library::open_in_memory().expect("db");

    let publisher = ImmichEditPublisher::new(
        &lib,
        Some(&client),
        "acc-1",
        PublishConfig {
            edits_root: edits_root.clone(),
            enabled: true,
            paused: false,
            format: PublishFormat::Jpeg,
            rest_seconds: 0.0,
            library_id: Some("lib-edits".into()),
        },
        vec![source_root.clone()],
        vec![],
    );

    let recipe = EditRecipe {
        exposure: Some(Exposure { exposure: 0.5, ..Default::default() }),
        ..Default::default()
    };
    let recipe_hash = PublishCandidate::hash_recipe(&recipe);
    let candidate = PublishCandidate {
        file_id: "file-uuid-1".into(),
        copy_id: String::new(),
        copy_number: 0,
        root_path: source_root.clone(),
        relative_path: "2026/DSC0001.ARW".into(),
        original_immich_asset_id: Some("orig-asset-1".into()),
        recipe,
        recipe_hash: recipe_hash.clone(),
    };

    let src_tiles = TileImage::filled(32, 24, [0.25, 0.4, 0.6, 1.0]);
    let outcome = publisher
        .publish_tile_image(&candidate, &src_tiles, &gate, Some("render-asset-99"))
        .expect("publish __edit.jpg");

    assert!(outcome.render_path.ends_with("Photos/2026/DSC0001__edit.jpg"));
    assert!(outcome.render_path.exists());
    assert!(outcome.bytes_written > 100);
    assert!(outcome.scan_triggered);
    assert_eq!(outcome.stack_id.as_deref(), Some("stack-1"));
    assert_eq!(outcome.stack_state, "stacked");

    // Verify wire calls: library scan triggered & stack created with render as primary cover!
    {
        let st = mock.state.lock().expect("lock");
        assert_eq!(st.scanned_libraries, vec!["lib-edits"]);
        assert_eq!(st.created_stacks, vec![vec!["render-asset-99".to_owned(), "orig-asset-1".to_owned()]]);
    }

    // Verify ledger row persisted with recipe_hash.
    let ledger = lib.published_renders_for_file("file-uuid-1").expect("ledger");
    assert_eq!(ledger.len(), 1);
    assert_eq!(ledger[0].recipe_hash, recipe_hash);
    assert_eq!(ledger[0].stack_state, "stacked");

    // Reset to original -> removes __edit via WriteGate::remove_immich_edit and clears ledger.
    let removed = publisher.remove_published_edit("file-uuid-1", "", &gate).expect("remove");
    assert!(removed);
    assert!(!outcome.render_path.exists());
    assert!(lib.published_renders_for_file("file-uuid-1").expect("ledger after").is_empty());

    // Original RAW is 100% untouched.
    assert_eq!(std::fs::read(&orig_path).expect("read original"), b"ORIGINAL-RAW-DATA");
}

#[test]
fn https_client_attempts_tls_instead_of_unsecured_transport_error() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let srv = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.write_all(b"not-tls-handshake\r\n");
            let _ = stream.flush();
        }
    });

    let client = ImmichClient::new(&format!("https://127.0.0.1:{}", addr.port()), "test-key").expect("https client");
    let err = client.ping().expect_err("non-TLS server must fail TLS handshake");
    let msg = err.to_string();
    assert!(
        !msg.contains("TLS required, but transport is unsecured"),
        "ureq must have rustls TLS transport enabled, got: {msg}"
    );
    let _ = srv.join();
}
