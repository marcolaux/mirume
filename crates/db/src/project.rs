//! `.mirume` SQLite project documents (`ProjectDocument`), mirroring
//! `Sources/MirumeDB/Project/{ProjectSchema,ProjectTypes,ProjectDocument}.swift`.
//!
//! - Always opened in **`DELETE` rollback journal mode** (`PRAGMA journal_mode = DELETE`,
//!   `PRAGMA synchronous = FULL`) — NEVER WAL — so user `.mirume` documents are
//!   safe to live beside footage on a NAS or SMB share.
//! - Uses the `v4.workspace-layout` schema (`project_meta`, `project_root`,
//!   `membership`, `collection`, `collection_member`, `canvas_item`,
//!   `view_state`, `workspace`, `workspace_layout`, `access_lock`).
//! - Advisory lock with take, heartbeat (`refresh_lock`), release
//!   (`release_lock`), dead-PID takeover on the same host, live-token tracking
//!   within the current process, and stale-expiry (>60s).
//! - `save_as` gated strictly through [`WriteGate::check_project_document`].

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use mirume_fsio::write::WriteGate;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::{DbError, Result, new_id, now};

/// Default stale advisory lock expiry in seconds (`> 60s`).
pub const LOCK_STALE_SECS: f64 = 60.0;

static LIVE_TOKENS: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectLockHolder {
    pub host: String,
    pub process_id: i32,
    pub owner_token: String,
    pub taken_at: f64,
    pub heartbeat_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectRootRecord {
    pub id: String,
    pub path: String,
    pub display_name: Option<String>,
    pub bookmark: Option<Vec<u8>>,
    pub added_at: f64,
    pub sort_order: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectCollectionRecord {
    pub id: String,
    pub name: String,
    /// `'grid'` or `'canvas'`.
    pub view_mode: String,
    pub sort_order: i64,
    pub created_at: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CanvasItemRecord {
    pub scope_id: String,
    pub file_id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub z: i64,
    pub rotation: f64,
}

/// An open `.mirume` SQLite project document.
pub struct ProjectDocument {
    path: PathBuf,
    conn: Mutex<Connection>,
    owner_token: String,
    project_id: Option<String>,
    blocked_by: Option<ProjectLockHolder>,
    stale_after_secs: f64,
}

impl ProjectDocument {
    /// Opens an **existing** `.mirume` project document at `path`, validated
    /// through `gate` (`WriteGate::check_project_document`), in **`DELETE`
    /// rollback journal mode**.
    ///
    /// Returns an `Err` without creating any file on disk if `path` does not
    /// already exist (so clicking a moved/deleted recent project never creates
    /// an empty `.mirume` file). Use [`Self::create`] to create a new document.
    pub fn open(path: &Path, gate: &WriteGate) -> Result<Self> {
        Self::open_at(path, gate, now(), LOCK_STALE_SECS)
    }

    /// Opens an **existing** `.mirume` project document with explicit clock and
    /// stale-lock timeout (for deterministic stale-expiry testing).
    pub fn open_at(path: &Path, gate: &WriteGate, now_secs: f64, stale_after_secs: f64) -> Result<Self> {
        if !path.is_file() {
            return Err(DbError::Refused(format!("project document does not exist: {}", path.display())));
        }
        Self::open_or_create_at(path, gate, now_secs, stale_after_secs, false)
    }

    /// Creates (or initializes) a `.mirume` project document at `path`,
    /// validated through `gate` (`WriteGate::check_project_document`), in
    /// **`DELETE` rollback journal mode**.
    pub fn create(path: &Path, gate: &WriteGate) -> Result<Self> {
        Self::create_at(path, gate, now(), LOCK_STALE_SECS)
    }

    /// Creates (or initializes) a `.mirume` project document with explicit
    /// clock and stale-lock timeout.
    pub fn create_at(path: &Path, gate: &WriteGate, now_secs: f64, stale_after_secs: f64) -> Result<Self> {
        Self::open_or_create_at(path, gate, now_secs, stale_after_secs, true)
    }

    fn open_or_create_at(
        path: &Path,
        gate: &WriteGate,
        now_secs: f64,
        stale_after_secs: f64,
        allow_create: bool,
    ) -> Result<Self> {
        if !allow_create && !path.is_file() {
            return Err(DbError::Refused(format!("project document does not exist: {}", path.display())));
        }
        let checked = gate.check_project_document(path).map_err(|e| DbError::Refused(e.to_string()))?;
        if !allow_create && !checked.is_file() {
            return Err(DbError::Refused(format!("project document does not exist: {}", checked.display())));
        }
        let mut journal_os = checked.as_os_str().to_os_string();
        journal_os.push("-journal");
        gate.check_project_document(Path::new(&journal_os))
            .map_err(|e| DbError::Refused(e.to_string()))?;

        if allow_create
            && let Some(parent) = checked.parent()
            && !parent.exists()
        {
            std::fs::create_dir_all(parent).map_err(|e| DbError::Refused(e.to_string()))?;
        }

        let token = new_id();
        let flags = if allow_create {
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_URI
        } else {
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_URI
        };
        let mut writable = Connection::open_with_flags(&checked, flags)?;
        configure_project_conn(&writable, true)?;

        // Claim advisory lock BEFORE running schema migrations so an open
        // document on another host is never migrated underneath it.
        let holder = {
            let tx = writable.transaction()?;
            bootstrap_lock_table(&tx)?;
            let existing = claim_lock(&tx, &token, now_secs, stale_after_secs)?;
            tx.commit()?;
            existing
        };

        if let Some(holder) = holder {
            drop(writable);
            let reader = Connection::open_with_flags(
                &checked,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
            )?;
            configure_project_conn(&reader, false)?;
            let pid = read_project_id(&reader)?;
            return Ok(Self {
                path: checked,
                conn: Mutex::new(reader),
                owner_token: token,
                project_id: pid,
                blocked_by: Some(holder),
                stale_after_secs,
            });
        }

        LIVE_TOKENS.lock().unwrap_or_else(|e| e.into_inner()).insert(token.clone());
        migrate_project_schema(&mut writable)?;
        let project_id = {
            let tx = writable.transaction()?;
            tx.execute(
                "INSERT INTO project_meta (key, value) VALUES ('created_at', ?1) ON CONFLICT(key) DO NOTHING",
                [now_secs.to_string()],
            )?;
            tx.execute(
                "INSERT INTO project_meta (key, value) VALUES ('project_id', ?1) ON CONFLICT(key) DO NOTHING",
                [new_id()],
            )?;
            let pid = read_project_id(&tx)?;
            tx.commit()?;
            pid
        };

        Ok(Self {
            path: checked,
            conn: Mutex::new(writable),
            owner_token: token,
            project_id,
            blocked_by: None,
            stale_after_secs,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn project_id(&self) -> Option<&str> {
        self.project_id.as_deref()
    }

    pub fn is_read_only(&self) -> bool {
        self.blocked_by.is_some()
    }

    pub fn blocked_by(&self) -> Option<&ProjectLockHolder> {
        self.blocked_by.as_ref()
    }

    /// Queries the live SQLite `PRAGMA journal_mode` (must be `"delete"`).
    pub fn journal_mode(&self) -> Result<String> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mode: String = conn.pragma_query_value(None, "journal_mode", |r| r.get(0))?;
        Ok(mode)
    }

    /// Updates `access_lock.heartbeat_at` to keep the advisory lock alive.
    pub fn refresh_lock(&self) -> Result<()> {
        self.refresh_lock_at(now())
    }

    pub fn refresh_lock_at(&self, now_secs: f64) -> Result<()> {
        self.ensure_writable()?;
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "UPDATE access_lock SET heartbeat_at = ?1 WHERE id = 1 AND owner_token = ?2",
            params![now_secs, self.owner_token],
        )?;
        Ok(())
    }

    /// Releases the advisory lock cleanly on close.
    pub fn release_lock(&self) -> Result<()> {
        if self.blocked_by.is_some() {
            return Ok(());
        }
        LIVE_TOKENS.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.owner_token);
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute("DELETE FROM access_lock WHERE id = 1 AND owner_token = ?1", [&self.owner_token])?;
        Ok(())
    }

    /// Saves a consistent copy of this document to `destination` via `WriteGate`,
    /// clears `access_lock`, mints a fresh `project_id`, and returns the newly
    /// opened writable [`ProjectDocument`].
    pub fn save_as(&self, destination: &Path, gate: &WriteGate) -> Result<Self> {
        let checked_dest = gate.check_project_document(destination).map_err(|e| DbError::Refused(e.to_string()))?;
        if let Some(parent) = checked_dest.parent()
            && !parent.exists()
        {
            std::fs::create_dir_all(parent).map_err(|e| DbError::Refused(e.to_string()))?;
        }
        // Stage in a temporary sibling inside the destination's parent directory,
        // write consistent SQLite snapshot via `VACUUM INTO`, clear `access_lock`,
        // assign a new `project_id`, and atomically rename into place.
        let parent = checked_dest.parent().unwrap_or_else(|| Path::new("."));
        let staged = parent.join(format!(".save-as-{}.mirume", uuid::Uuid::new_v4().hyphenated()));
        let staged_str = staged
            .to_str()
            .ok_or_else(|| DbError::Refused("staged save_as path is not valid UTF-8".into()))?;
        {
            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute("VACUUM INTO ?1", [staged_str])?;
        }
        {
            let mut copy_conn = Connection::open(&staged)?;
            configure_project_conn(&copy_conn, true)?;
            let tx = copy_conn.transaction()?;
            tx.execute("DELETE FROM access_lock", [])?;
            tx.execute(
                "INSERT INTO project_meta (key, value) VALUES ('project_id', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [new_id()],
            )?;
            tx.commit()?;
        }
        if let Err(e) = std::fs::rename(&staged, &checked_dest) {
            let _ = std::fs::remove_file(&staged);
            return Err(DbError::Refused(format!("save_as rename failed: {e}")));
        }
        Self::open_at(&checked_dest, gate, now(), self.stale_after_secs)
    }

    // ---- Roots & Membership ----

    pub fn add_root(&self, root: &ProjectRootRecord) -> Result<()> {
        self.ensure_writable()?;
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let order: i64 = conn.query_row("SELECT COALESCE(MAX(sort_order), -1) + 1 FROM project_root", [], |r| r.get(0))?;
        conn.execute(
            "INSERT INTO project_root (id, path, display_name, bookmark, added_at, sort_order)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
                 path = excluded.path,
                 display_name = COALESCE(excluded.display_name, project_root.display_name),
                 bookmark = COALESCE(excluded.bookmark, project_root.bookmark)",
            params![root.id, root.path, root.display_name, root.bookmark, root.added_at, order],
        )?;
        Ok(())
    }

    /// Ensures `path` is present in `project_root` without duplicating rows for the same path.
    /// Returns `(record, was_inserted)`.
    pub fn upsert_root_by_path(&self, path: &str, display_name: Option<&str>) -> Result<(ProjectRootRecord, bool)> {
        self.ensure_writable()?;
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = conn
            .prepare_cached(
                "SELECT id, path, display_name, bookmark, added_at, sort_order FROM project_root WHERE path = ?1 LIMIT 1",
            )?
            .query_row([path], |r| {
                Ok(ProjectRootRecord {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    display_name: r.get(2)?,
                    bookmark: r.get(3)?,
                    added_at: r.get(4)?,
                    sort_order: r.get(5)?,
                })
            })
            .optional()?
        {
            return Ok((existing, false));
        }
        let order: i64 = conn.query_row("SELECT COALESCE(MAX(sort_order), -1) + 1 FROM project_root", [], |r| r.get(0))?;
        let id = new_id();
        let added_at = now();
        let dn = display_name.map(str::to_owned);
        conn.execute(
            "INSERT INTO project_root (id, path, display_name, bookmark, added_at, sort_order)
             VALUES (?1, ?2, ?3, NULL, ?4, ?5)",
            params![id, path, dn, added_at, order],
        )?;
        Ok((
            ProjectRootRecord {
                id,
                path: path.to_owned(),
                display_name: dn,
                bookmark: None,
                added_at,
                sort_order: order,
            },
            true,
        ))
    }

    pub fn roots(&self) -> Result<Vec<ProjectRootRecord>> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut st = conn.prepare_cached(
            "SELECT id, path, display_name, bookmark, added_at, sort_order FROM project_root ORDER BY sort_order",
        )?;
        let rows = st
            .query_map([], |r| {
                Ok(ProjectRootRecord {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    display_name: r.get(2)?,
                    bookmark: r.get(3)?,
                    added_at: r.get(4)?,
                    sort_order: r.get(5)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(rows)
    }

    pub fn add_membership(&self, file_ids: &[String]) -> Result<()> {
        self.ensure_writable()?;
        if file_ids.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let t = now();
        let tx = conn.transaction()?;
        let mut next: i64 = tx.query_row("SELECT COALESCE(MAX(position), -1) + 1 FROM membership", [], |r| r.get(0))?;
        {
            let mut ins = tx.prepare_cached(
                "INSERT INTO membership (file_id, position, added_at) VALUES (?1, ?2, ?3) ON CONFLICT(file_id) DO NOTHING",
            )?;
            for id in file_ids {
                if ins.execute(params![id, next, t])? > 0 {
                    next += 1;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn remove_membership(&self, file_ids: &[String]) -> Result<()> {
        self.ensure_writable()?;
        if file_ids.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tx = conn.transaction()?;
        {
            let mut del = tx.prepare_cached("DELETE FROM membership WHERE file_id = ?1")?;
            for id in file_ids {
                del.execute([id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn membership(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut st = conn.prepare_cached("SELECT file_id FROM membership ORDER BY position")?;
        let rows = st.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
        Ok(rows)
    }

    // ---- Collections & Canvas ----

    pub fn create_collection(&self, name: &str, view_mode: &str) -> Result<ProjectCollectionRecord> {
        self.ensure_writable()?;
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let id = new_id();
        let created_at = now();
        let sort_order: i64 =
            conn.query_row("SELECT COALESCE(MAX(sort_order), -1) + 1 FROM collection", [], |r| r.get(0))?;
        conn.execute(
            "INSERT INTO collection (id, name, view_mode, sort_order, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, name, view_mode, sort_order, created_at],
        )?;
        Ok(ProjectCollectionRecord {
            id,
            name: name.to_owned(),
            view_mode: view_mode.to_owned(),
            sort_order,
            created_at,
        })
    }

    pub fn add_to_collection(&self, collection_id: &str, file_id: &str, copy_id: &str) -> Result<()> {
        self.ensure_writable()?;
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let pos: i64 = conn.query_row(
            "SELECT COALESCE(MAX(position), -1) + 1 FROM collection_member WHERE collection_id = ?1",
            [collection_id],
            |r| r.get(0),
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO collection_member (collection_id, file_id, copy_id, position, added_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![collection_id, file_id, copy_id, pos, now()],
        )?;
        Ok(())
    }

    pub fn collection_members(&self, collection_id: &str) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut st = conn.prepare_cached(
            "SELECT file_id, copy_id FROM collection_member WHERE collection_id = ?1 ORDER BY position",
        )?;
        let rows = st
            .query_map([collection_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        Ok(rows)
    }

    pub fn upsert_canvas_item(&self, item: &CanvasItemRecord) -> Result<()> {
        self.ensure_writable()?;
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO canvas_item (scope_id, file_id, x, y, width, height, z, rotation)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(scope_id, file_id) DO UPDATE SET
                 x = excluded.x, y = excluded.y, width = excluded.width, height = excluded.height,
                 z = excluded.z, rotation = excluded.rotation",
            params![item.scope_id, item.file_id, item.x, item.y, item.width, item.height, item.z, item.rotation],
        )?;
        Ok(())
    }

    pub fn canvas_items(&self, scope_id: &str) -> Result<Vec<CanvasItemRecord>> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut st = conn.prepare_cached(
            "SELECT scope_id, file_id, x, y, width, height, z, rotation FROM canvas_item WHERE scope_id = ?1 ORDER BY z",
        )?;
        let rows = st
            .query_map([scope_id], |r| {
                Ok(CanvasItemRecord {
                    scope_id: r.get(0)?,
                    file_id: r.get(1)?,
                    x: r.get(2)?,
                    y: r.get(3)?,
                    width: r.get(4)?,
                    height: r.get(5)?,
                    z: r.get(6)?,
                    rotation: r.get(7)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(rows)
    }

    // ---- View State & Workspace Layout ----

    pub fn set_view_state_json(&self, json: &str) -> Result<()> {
        self.ensure_writable()?;
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO view_state (id, state_json, updated_at) VALUES (1, ?1, ?2)
             ON CONFLICT(id) DO UPDATE SET state_json = excluded.state_json, updated_at = excluded.updated_at",
            params![json, now()],
        )?;
        Ok(())
    }

    pub fn view_state_json(&self) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        Ok(conn.query_row("SELECT state_json FROM view_state WHERE id = 1", [], |r| r.get(0)).optional()?)
    }

    pub fn set_workspace_layout_json(&self, json: &str) -> Result<()> {
        self.ensure_writable()?;
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO workspace_layout (id, layout_json, updated_at) VALUES (1, ?1, ?2)
             ON CONFLICT(id) DO UPDATE SET layout_json = excluded.layout_json, updated_at = excluded.updated_at",
            params![json, now()],
        )?;
        Ok(())
    }

    pub fn workspace_layout_json(&self) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        Ok(conn.query_row("SELECT layout_json FROM workspace_layout WHERE id = 1", [], |r| r.get(0)).optional()?)
    }

    fn ensure_writable(&self) -> Result<()> {
        if let Some(holder) = &self.blocked_by {
            return Err(DbError::Refused(format!(
                "project is read-only (locked by {} pid {})",
                holder.host, holder.process_id
            )));
        }
        Ok(())
    }
}

fn configure_project_conn(conn: &Connection, writable: bool) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    if writable {
        // DELETE rollback journal (NEVER WAL) + FULL sync for NAS safety.
        conn.pragma_update(None, "journal_mode", "DELETE")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
    }
    Ok(())
}

fn bootstrap_lock_table(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS access_lock (
            id           INTEGER PRIMARY KEY CHECK (id = 1),
            host         TEXT    NOT NULL,
            process_id   INTEGER NOT NULL,
            owner_token  TEXT    NOT NULL,
            taken_at     DOUBLE  NOT NULL,
            heartbeat_at DOUBLE  NOT NULL
        );",
    )
}

fn current_hostname() -> String {
    mirume_fsio::hostname()
}

fn is_process_alive(pid: i32) -> bool {
    mirume_fsio::is_process_alive(pid)
}

fn is_lock_abandoned(holder: &ProjectLockHolder, now_secs: f64, stale_after_secs: f64) -> bool {
    let my_host = current_hostname();
    let my_pid = std::process::id() as i32;
    if holder.host == my_host {
        if holder.process_id == my_pid {
            let live = LIVE_TOKENS.lock().unwrap_or_else(|e| e.into_inner());
            return !live.contains(&holder.owner_token);
        }
        if !is_process_alive(holder.process_id) {
            return true;
        }
    }
    (now_secs - holder.heartbeat_at) > stale_after_secs
}

fn claim_lock(
    conn: &Connection,
    token: &str,
    now_secs: f64,
    stale_after_secs: f64,
) -> rusqlite::Result<Option<ProjectLockHolder>> {
    let existing = conn
        .query_row(
            "SELECT host, process_id, owner_token, taken_at, heartbeat_at FROM access_lock WHERE id = 1",
            [],
            |r| {
                Ok(ProjectLockHolder {
                    host: r.get(0)?,
                    process_id: r.get(1)?,
                    owner_token: r.get(2)?,
                    taken_at: r.get(3)?,
                    heartbeat_at: r.get(4)?,
                })
            },
        )
        .optional()?;

    if let Some(holder) = existing
        && !is_lock_abandoned(&holder, now_secs, stale_after_secs)
    {
        return Ok(Some(holder));
    }

    let host = current_hostname();
    let pid = std::process::id() as i32;
    conn.execute(
        "INSERT INTO access_lock (id, host, process_id, owner_token, taken_at, heartbeat_at)
         VALUES (1, ?1, ?2, ?3, ?4, ?4)
         ON CONFLICT(id) DO UPDATE SET
             host = excluded.host,
             process_id = excluded.process_id,
             owner_token = excluded.owner_token,
             taken_at = excluded.taken_at,
             heartbeat_at = excluded.heartbeat_at",
        params![host, pid, token, now_secs],
    )?;
    Ok(None)
}

fn read_project_id(conn: &Connection) -> rusqlite::Result<Option<String>> {
    let has_meta: bool = conn
        .query_row("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'project_meta'", [], |_| Ok(true))
        .optional()?
        .unwrap_or(false);
    if !has_meta {
        return Ok(None);
    }
    conn.query_row("SELECT value FROM project_meta WHERE key = 'project_id'", [], |r| r.get(0))
        .optional()
}

fn migrate_project_schema(conn: &mut Connection) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS grdb_migrations (identifier TEXT NOT NULL PRIMARY KEY);

        CREATE TABLE IF NOT EXISTS project_meta (
            key   TEXT PRIMARY KEY NOT NULL,
            value TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS project_root (
            id           TEXT    PRIMARY KEY NOT NULL,
            path         TEXT    NOT NULL,
            display_name TEXT,
            bookmark     BLOB,
            added_at     DOUBLE  NOT NULL,
            sort_order   INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS membership (
            file_id  TEXT    PRIMARY KEY NOT NULL,
            position INTEGER NOT NULL,
            added_at DOUBLE  NOT NULL
        );
        CREATE INDEX IF NOT EXISTS membership_on_position ON membership(position);

        CREATE TABLE IF NOT EXISTS collection (
            id         TEXT    PRIMARY KEY NOT NULL,
            name       TEXT    NOT NULL,
            view_mode  TEXT    NOT NULL,
            sort_order INTEGER NOT NULL,
            created_at DOUBLE  NOT NULL
        );

        CREATE TABLE IF NOT EXISTS collection_member (
            collection_id TEXT    NOT NULL REFERENCES collection(id) ON DELETE CASCADE,
            file_id       TEXT    NOT NULL REFERENCES membership(file_id) ON DELETE CASCADE,
            copy_id       TEXT    NOT NULL DEFAULT '',
            position      INTEGER NOT NULL,
            added_at      DOUBLE  NOT NULL,
            PRIMARY KEY (collection_id, file_id, copy_id)
        );

        CREATE TABLE IF NOT EXISTS canvas_item (
            scope_id TEXT    NOT NULL,
            file_id  TEXT    NOT NULL REFERENCES membership(file_id) ON DELETE CASCADE,
            x        DOUBLE  NOT NULL,
            y        DOUBLE  NOT NULL,
            width    DOUBLE  NOT NULL,
            height   DOUBLE  NOT NULL,
            z        INTEGER NOT NULL,
            rotation DOUBLE  NOT NULL DEFAULT 0,
            PRIMARY KEY (scope_id, file_id)
        );

        CREATE TABLE IF NOT EXISTS view_state (
            id         INTEGER PRIMARY KEY CHECK (id = 1),
            state_json TEXT    NOT NULL,
            updated_at DOUBLE  NOT NULL
        );

        CREATE TABLE IF NOT EXISTS workspace (
            id         INTEGER PRIMARY KEY CHECK (id = 1),
            tabs_json  TEXT    NOT NULL,
            active_tab INTEGER NOT NULL,
            updated_at DOUBLE  NOT NULL
        );

        CREATE TABLE IF NOT EXISTS workspace_layout (
            id          INTEGER PRIMARY KEY CHECK (id = 1),
            layout_json TEXT    NOT NULL,
            updated_at  DOUBLE  NOT NULL
        );
        ",
    )?;

    // Legacy v1/v2 `.mirume` and `.imagelancer` documents predate `v3.collection-versions`
    // and have `collection_member` without `copy_id`. Rebuild in place matching
    // `Sources/MirumeDB/Project/ProjectSchema.swift:120-146`.
    let has_copy_id = {
        let mut st = tx.prepare("PRAGMA table_info(collection_member)")?;
        let cols: Vec<String> = st.query_map([], |r| r.get(1))?.collect::<std::result::Result<_, _>>()?;
        cols.iter().any(|c| c == "copy_id")
    };
    if !has_copy_id {
        tx.execute_batch(
            "
            CREATE TABLE collection_member_v3 (
                collection_id TEXT    NOT NULL REFERENCES collection(id) ON DELETE CASCADE,
                file_id       TEXT    NOT NULL REFERENCES membership(file_id) ON DELETE CASCADE,
                copy_id       TEXT    NOT NULL DEFAULT '',
                position      INTEGER NOT NULL,
                added_at      DOUBLE  NOT NULL,
                PRIMARY KEY (collection_id, file_id, copy_id)
            );
            INSERT INTO collection_member_v3 (collection_id, file_id, copy_id, position, added_at)
            SELECT collection_id, file_id, '', position, added_at FROM collection_member;
            DROP TABLE collection_member;
            ALTER TABLE collection_member_v3 RENAME TO collection_member;
            ",
        )?;
    }

    tx.execute_batch(
        "
        INSERT OR IGNORE INTO grdb_migrations (identifier) VALUES ('v1.initial');
        INSERT OR IGNORE INTO grdb_migrations (identifier) VALUES ('v2.workspace');
        INSERT OR IGNORE INTO grdb_migrations (identifier) VALUES ('v3.collection-versions');
        INSERT OR IGNORE INTO grdb_migrations (identifier) VALUES ('v4.workspace-layout');
        ",
    )?;
    tx.commit()
}
