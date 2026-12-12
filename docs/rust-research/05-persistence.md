# 05 - Persistence (Rust rewrite research)

Researched 2026-12-12. Versions and dates below were read from the crates.io API or GitHub on that day unless marked "from memory, unverified".

## 1. Requirements (what GRDB does for the Swift app today)

Read from `Sources/MirumeDB/` and PLAN.md:

- **Two SQLite files.** `library.sqlite` (user data and metadata, about 40 tables, 21 migrations) and `thumbs.sqlite` (derived, regenerable tile blobs). A `.mirume` project document is a third small SQLite file.
- **`DatabasePool` in WAL mode.** One writer plus up to 8 readers. `synchronous=NORMAL`, `busy_timeout=5000`, `cache_size` -20000 KiB per connection, `mmap_size` 1 GiB on the library (measured at 300k files: count pass 1.1-1.8 s to 0.55-0.94 s), `foreign_keys=ON`. Refuses network volumes.
- **`ValueObservation`** (about 10 call sites: grid, sidebar, notes, albums, history). A query re-runs when the tables it reads change, and the result drives the UI.
- **Migrations registry**: `grdb_migrations(identifier TEXT PRIMARY KEY)`, deferred foreign-key checks, `hasBeenSuperseded` to refuse a library written by a newer build. `v13.integer-keys` rebuilds every table, so a pre-v13 library goes through a backup (`VACUUM INTO`), `quick_check`, a verification pass and a post-check.
- **Prepared-statement cache and index-based row decoding.** The grid fetch decodes 28 columns by position.
- **Current weakness.** The grid statement materialises the whole scope, `UNION ALL` of originals and virtual copies, about 1.3 s at 300k files. The rewrite should stop doing that. See section 3.
- **Data conventions to keep readable.** Dates are `DOUBLE` epoch seconds. IDs are TEXT UUIDs next to integer `key` primary keys. Booleans are 0/1. `edit_recipe` is canonical JSON (sorted keys) in a BLOB. `recipe_hash` is SHA-256 of that JSON and is the cache key for edited tiles.
- **Thumbnail store.** Tiers 128-1024 px as inline blobs (about 25 KB). Loupe tiers 2048/3200 as sharded files. Unique key `(file_id, tier, color_interp_id)`. Validity key is size plus mtime plus generation id. Access times are buffered in memory and flushed in batches. Tiles are evicted by age (180 days), previews by an 8 GB LRU, plus a free-space floor.
- **Search.** Filename search is `instr(filename_lower, ?)` (full scan). Smart albums are predicates compiled to SQL (`tag, rating, filename, camera, lens, ISO, anyText ...`).

## 2. Candidates

### 2.1 SQLite access

| Option | Version / date seen | Licence | Gives you | Misses | Verdict |
|---|---|---|---|---|---|
| **rusqlite** | 0.44.0, 2026-12-10 (0.43 on 11-15, 0.42 on 11-11: fast cadence, breaking minors) | MIT | Bundled SQLite 3.55.0. Features: `hooks` (commit/rollback/update/wal hooks, authorizer), `preupdate_hook`, `session`, `blob` (incremental blob I/O), `backup`, `serialize`, `load_extension`, `functions`, `window`, `cache` (prepared-statement cache, default). Bundled build always compiles FTS5, JSON, RTree, STAT4, column metadata, `SQLITE_DEFAULT_FOREIGN_KEYS=1`. | No pool, no observation, no migrations (add-ons). Sync only. | **Primary** |
| sqlx | 0.9.1, 2026-11-18 | MIT/Apache | Async, pool, `sqlx migrate`, compile-time checked queries | Async over a worker thread per connection buys nothing for a local file. Hooks only through the raw handle (from memory, unverified). No `blob`/`session`. | No |
| diesel | 2.4.1, 2026-12-04 | MIT/Apache | Typed DSL, sync, migrations | No hooks. Hand-tuned SQL (partial indexes, `UNION ALL`, json_each lists) fights the DSL. | No |
| sea-orm | 2.0.4, 2026-09-27 | MIT/Apache | Async ORM over sqlx | Heavy; same objections as sqlx | No |
| turso (Rust rewrite of SQLite) | 0.8.4 stable 2026-11-20; 0.9.0-pre.9 2026-12-07 | MIT | Pure Rust, async I/O, reads existing SQLite files | See below | **No for now** |
| libsql | 0.10.0, 2026-10-13 | MIT | C fork of SQLite; extended `ALTER TABLE` | Repo says new features go to Turso; libSQL is "actively maintained" only | No |
| `sqlite` (stainless-steel) | 0.37.4, 2026-10-07 | Apache/MIT | Thin FFI wrapper | Less feature coverage than rusqlite | No |

**Turso Database status (read 2026-12-12).** The turso.tech FAQ says "production ready, many companies run it". The GitHub README says "not yet 1.0" and lists as experimental: FTS (tantivy based), encryption, DBSP incremental views and the multi-process WAL sidecar. The libSQL README still says Turso is "in beta". Its own COMPAT.md lists these as **not supported**: `update_hook`, `preupdate_hook`, `commit_hook`, `rollback_hook`, authorizer hook, FTS5, loading SQLite extensions, `wal2`, rollback-journal modes. In-place `VACUUM` is experimental. It targets SQLite 3.50.4, and mixed SQLite/Turso multi-process access is not supported. The hook gap alone removes the change-notification design below, and FTS5 is missing too. The announcement that Turso "is now part of Supabase" appeared on turso.tech without a date. Revisit in 12 months.

**Mapping GRDB features to Rust:**

| GRDB feature | Rust answer |
|---|---|
| Writer plus WAL reader pool | One dedicated writer thread owning one `rusqlite::Connection`, plus N reader connections. Use `r2d2_sqlite` 0.38.0 (2026-11-30, MIT) or `deadpool-sqlite` 0.15.0 (2026-12-02), or about 60 hand-written lines with `crossbeam` channels. All three work with `rusqlite`'s `Send`-not-`Sync` connection. |
| Statement cache | `Connection::prepare_cached` (feature `cache`, on by default) |
| Snapshots | A reader connection holding an open `BEGIN` read transaction. `sqlite3_snapshot` is not exposed. |
| `DatabaseRegionObservation` | Build it: `update_hook` collects `(table, op, rowid)` into a buffer on the writer connection. After the writer's `COMMIT` returns `Ok`, drain the buffer and publish a `ChangeBatch` to subscribers. |
| `ValueObservation` | Build it as a subscription: `{declared table set, query fn, last value hash}`. On a matching batch, re-run on a reader and push only if the result changed. For the 300k grid, do not re-run. Apply row deltas instead (section 3). |
| Record structs | Hand-written `from_row(&Row)` using column indexes; `FromSql`/`ToSql` newtypes for IDs, enums and `Option<f64>` dates |
| Migrations | Hand-rolled (section 2.2) |

Details of the hook design:

- **Fire timing.** SQLite docs: the update hook can fire before or after the change, and "do not rely on the order". Do not re-query from inside the hook. A PowerSync issue found the same stale-read trap.
- **Do not add hook callbacks that touch the connection.** Per the docs, `prepare`/`step` inside the callback is forbidden.
- **Cases where the hook is silent.** `WITHOUT ROWID` tables, `sqlite_sequence`, conflict-replace deletes, and `DELETE FROM t` with no `WHERE` (the truncate optimisation). Rule: no `WITHOUT ROWID` tables, and write `DELETE ... WHERE 1`. Cascading deletes do fire.
- **Single process only.** The hook sees only this connection's writes. GRDB has the same limit.
- **`preupdate_hook`.** It gives old and new column values, but costs more and needs `SQLITE_ENABLE_PREUPDATE_HOOK` (set by the rusqlite feature). Not needed if deltas are re-fetched by rowid.
- **`sqlite-watcher` 0.7.0 (2026-02-09) is AGPL-3.0, table-level only, and trigger-based.** Do not use.

**Threading.** A UI app does not need `tokio` for the database. Plain threads with channels (writer actor, reader pool, results marshalled to the UI loop) give deterministic latency and no `spawn_blocking` pool contention. `tokio-rusqlite` 0.10.0 (2026-11-20, MIT) is the wrapper if a tokio-centred code base wants one. Keep `tokio` at the network edge (Immich, NAS).

### 2.2 Migrations

| Option | Version / date | Mechanism | Fit |
|---|---|---|---|
| `rusqlite_migration` | 2.9.0, 2026-11-23, Apache-2.0 | `PRAGMA user_version` index into an ordered list | Good for new DBs the Rust app creates (thumbs, projects). Cannot see GRDB's string identifiers. |
| `refinery` | 0.10.0, 2026-10-02, MIT | `refinery_schema_history` table, versioned files | Not compatible with `grdb_migrations` either |
| `sqlx migrate` | with sqlx 0.9.1 | `_sqlx_migrations` with checksums | Pulls in sqlx |
| `diesel_migrations` | 2.4.0, 2026-11-13 | `__diesel_schema_migrations` | Pulls in diesel |
| **Hand-rolled GRDB-style** | about 150 LOC | `(identifier, fn(&Transaction))` list plus an applied-set table | Required for the Swift-era library |

### 2.3 Thumbnail store

Workload: thousands of reads per second from one pipeline, tiles of 10-40 KB, write once, evict by age or size. Real demand while scrolling is only about 200 visible cells per frame, so every option clears the speed bar by 30 times. The differences are operations, size behaviour and portability.

| Option | Version / date | Licence | Notes |
|---|---|---|---|
| **SQLite blobs** (rusqlite) | 0.44.0 | MIT | SQLite's own measurements: 10 KB blobs read about 35% faster than separate files (up to 5x on Windows 10, 2x on macOS/Android with mmap + `blob_read`); about 20% less disk; internal beats external below about 100 KB. A 16 KiB page size is best for 10 KB blobs. Eviction is `DELETE`, then reuse of free pages. Shrink needs `auto_vacuum=INCREMENTAL` plus `incremental_vacuum`. WAL files, one engine already linked, builds on every target. |
| redb | 5.0.1, 2026-12-02 | MIT/Apache | Pure Rust, ACID, MVCC, 1.18M random reads/s in its own README table (SQLite 370K, LMDB 1.59M, fjall 360K, RocksDB 423K). Uncompacted file 4.00 GiB versus 650 MiB compacted in its benchmark, so it needs `compact()`. New major 5.0 on 2026-11-18 broke `Option` encodings, and its changelog has no format-stability statement past 1.0. |
| fjall | 3.1.13, 2026-10-25 | MIT/Apache | Pure Rust LSM, optional key-value separation for big values, LZ4. Compaction write amplification on 25 KB values. README says nothing about platforms or v3 format. Single-process only. |
| heed (LMDB) | 0.23.1, 2026-10-26 | MIT plus OpenLDAP for LMDB | Fastest reads, mmap, file never shrinks, fixed `map_size`. iOS/Android behaviour from memory, unverified. |
| rocksdb | 0.25.0, 2026-08-16 | Apache-2.0 | Needs a C++ toolchain, heavy build, poor on mobile. No. |
| sled | 1.0.0-alpha.124, 2024-10-11 | MIT/Apache | Two years stale. No. |
| Sharded files | n/a | n/a | Right for loupe tiers (over 100 KB). For 300k tiles it costs one open per read (worst on Windows with Defender) and APFS/NTFS metadata, and ignores backup exclusion at scale. |

### 2.4 Row mapping and serialisation

| Option | Version / date | Fit |
|---|---|---|
| Hand-written mappers plus `FromSql`/`ToSql` | n/a | Hot grid path. Index-based decode like the Swift code. |
| `serde_rusqlite` | 0.45.0, 2026-11-17, MIT/Apache | Fine for cold tables (settings, albums). It matches columns by name, so it is slow on the grid. |
| **`serde_json`** | 1.0.157, 2026-12-07 | Edit recipes, smart-album predicates, workspace layout: already JSON in the Swift app, so both sides read the same bytes. Add `#[serde(default)]` and unknown-key preservation for evolution. |
| `postcard` | 1.2.0 stable (2.0.0-rc.2 on 2026-11-29), MIT/Apache | Compact, but no self-description. Internal caches only. |
| `bincode` | 3.0.0, 2025-12-16 | crates.io shows the 3.0.0 release as about one line of code and no features, so it looks like a placeholder. From memory, upstream stopped maintaining it. Avoid. |
| `rkyv` | 0.8.18, 2026-08-05 | Zero-copy, but weak schema evolution. Only useful for an in-process snapshot of the grid index, never for user data. |
| `ciborium` | 0.2.2, 2024-01-24 | Stale. No. |

### 2.5 Search

`rusqlite` bundles FTS5 by default. FTS5 `trigram` tokenizer gives indexed `LIKE '%x%'` substring search (queries under 3 characters fall back to a scan, `remove_diacritics` disables the LIKE speed-up). Use external-content tables kept in sync by triggers, or `contentless_delete=1` (SQLite 3.43+).

### 2.6 In-memory grid model

| Option | Version / date | Licence | Notes |
|---|---|---|---|
| **Sorted `Vec` plus batched merge, published through `arc-swap`** | arc-swap 1.9.5, 2026-11-09 | MIT/Apache | A 300k-row compact record (key u32, effective date f64, flags) is about 7 MB. Merging a sorted delta batch is a linear pass of a few ms. Readers hold an `Arc` snapshot with no locks. |
| `imbl` | 7.0.2, 2026-09-09 | MPL-2.0+ | Persistent vector, O(log n) structural-sharing edits. File-level copyleft, fine as a dependency. Only if the merge cost measures too high. |
| `indexmap` | 2.15.0, 2026-12-12 | Apache/MIT | Insertion-ordered maps for small sets (albums, tags, selection). |

## 3. Recommendation

| Sub-area | Primary | Fallback | Why |
|---|---|---|---|
| SQLite access | `rusqlite` 0.44 (bundled, features `hooks`, `blob`, `backup`, `session`, `functions`, `cache`) with a writer thread plus reader pool | `sqlx` only if the team insists on async | Same engine and file format as GRDB, so the Swift library opens as-is, and hooks and FTS5 exist. |
| Change notification | Home-built layer: hook buffer drained after a successful commit, row-delta feed for the grid, table-set invalidation for small views | `preupdate_hook` if deltas must carry old values | There is no Rust equivalent of `ValueObservation`. |
| Migrations | Hand-rolled GRDB-compatible runner | `rusqlite_migration` for Rust-only DBs | The Swift identifiers must stay readable. |
| Thumbnails | Separate `thumbs` SQLite file (rusqlite, 16 KiB pages, `auto_vacuum=INCREMENTAL`, mmap), split into a small metadata table and a blob table. Loupe tiers as sharded files. | redb 5 (or fjall 3) if spike 4 shows SQLite eviction or WAL growth hurting | One engine, portable to all targets, proven by SQLite's own benchmark. |
| Serialisation | `serde_json` for recipes, predicates and layouts. Hand mappers on hot paths. | `postcard` for private caches | Readable by the Swift build during transition. |
| Search | Filename substring search in memory over the grid's name column (a 300k-string scan takes a few ms). FTS5 trigram for notes, tags, camera and lens text. | FTS5 for filenames if RAM matters | A `LIKE` full scan is gone, no extra I/O at reopen. |
| Grid model | Sorted compact `Vec` plus `arc-swap` | `imbl` | See below. |

**How this serves "reopen under 500 ms".**

1. Denormalise the sort key. Add `file.effective_date` (`COALESCE(capture_date, modification_date)`), maintained in the same transaction as Pass B, with an index `(effective_date, filename_lower, id)`. Grid order then becomes one index scan with no join.
2. Persist a small grid snapshot per scope (compact key array, 7 MB at 300k), validated by `PRAGMA data_version` plus a library write counter. On launch, map the snapshot, paint the first screen by hydrating only visible rows by integer key (one seek each), then verify in the background.
3. Fetch metadata by key for the visible window and a prefetch margin, never for the whole scope. This removes the 1.3 s materialisation measured in Swift.
4. Keep the keyset style (`WHERE (effective_date, name, id) > (?, ?, ?)`) for paging; avoid `OFFSET`.

**How this serves "writes never stall scrolling".** WAL with one writer, 5k-row Pass B batches, `busy_timeout`, and no reader-side long transactions (long reads block checkpoints). Thumbnail churn stays in its own file, so scrolling never contends with `library.sqlite`.

**How this serves "clean".** Only our own files are opened writable. Open source media never; the library lives on a local volume (reject network mounts, as `DatabaseLocation` does).

## 4. Opening existing Swift-era libraries

Feasible, because the container is plain SQLite and rusqlite links a newer engine than GRDB's.

1. **Locate** `~/Library/Application Support/Mirume/library.sqlite` (macOS). Open read-only first. Check `PRAGMA quick_check` and that `grdb_migrations` contains an identifier set the Rust build knows.
2. **Floor.** Support libraries that already contain `v13.integer-keys`, ideally the final Swift release's last identifier (`v21.smart-albums-and-groups` today). The Swift auto-updater (Sparkle) brings users to that floor first. Older ones get a "open once in the latest Mirume 0.x" message. Re-implementing the v1-v12 TEXT-key rebuild is not worth it.
3. **Backup** before the first write: checkpoint, then `VACUUM INTO library-pre-rust.sqlite` (needs about 4x free space per the Swift measurement) or copy db+wal.
4. **Additive migrations only**, tracked in a Rust table (`mirume_migrations`) so Swift builds keep opening the file. New columns (`effective_date`) are nullable caches.
5. **Cutover guard.** When the user commits to the Rust build, insert a sentinel row `zz.rust-owned` into `grdb_migrations`. The Swift code calls `refuseIfSuperseded` (via `isNeeded`) at open, and `hasBeenSuperseded` is true for unknown identifiers, so Swift throws `libraryIsNewer` instead of running with a half-compatible schema. GRDB observation is in-process only, so two apps writing at once would not see each other.
6. **Data quirks to handle:**
   - Dates are epoch-second doubles, which is fine.
   - IDs are uppercase UUID text (`UUID().uuidString`). Rust must generate the same case, or lookups diverge. Keep stored strings verbatim.
   - `relative_path` and `filename_lower` use NFC plus Foundation lowercase. Rust's `str::to_lowercase` and path bytes from `readdir` can differ for decomposed names, so normalise with NFC before keying (spike 5).
   - `recipe_hash` is a SHA-256 of Swift `JSONEncoder` output. Rust `serde_json` will not reproduce it byte for byte (float formatting, escapes). Treat stored hashes as opaque, keep reading them, and compute new ones with an explicit canonical form and a version prefix. Edited tiles re-render once.
   - The old `thumbs.sqlite` holds HEIC tiles keyed by TEXT `file_id`. Do not migrate it. Start a new cache file and offer to remove the old one.
   - Paths with non-UTF-8 bytes (Linux) cannot round-trip through TEXT columns. Decide on lossy vs BLOB before the ingest layer is written.

## 5. Constraints on other areas

- **Ingest and identity.** Emit facts, not SQL. File identity fields (`inode`, `document_id`, `generation_id`) are macOS-only today. Define a cross-platform evidence set (Windows file index plus volume serial, Linux inode via `statx`, size, mtime, content hash). Paths in the DB use `/` and are relative to the root on every OS.
- **Grid/UI.** Must consume deltas and windows, never a full `Vec<Item>` per change. Row identity is the integer `file.key`.
- **Media.** Tile format must decode on all targets (do not store HEIC as the only tile format). Tiles are keyed by `(file_key, tier, interp_id)` with a validity triple; avoid storing anything the library needs inside `thumbs`.
- **Schema.** No `WITHOUT ROWID` tables, no `DELETE` without `WHERE`, additive migrations only until cutover.
- **Project files.** Stay SQLite with JSON blobs for layouts (compatible with `v4.workspace-layout`).
- **Mobile.** `rusqlite` bundled builds for iOS and Android. mmap and WAL behave under app suspension and file protection classes in ways that need a device test (from memory, unverified). Prefer `fjall`/`redb` over LMDB there if tiles ever move out of SQLite.
- **Licences.** `imbl` is MPL-2.0+, `heed` brings OpenLDAP, `sqlite-watcher` is AGPL (avoid).

## 6. Spikes

1. **Reopen at 300k.** Generate a 300k-file library with the Swift schema plus `effective_date` and its index. Cold start, then time (a) snapshot map, (b) first-screen hydrate of 200 rows by key, (c) full verify in the background. **Pass:** (a)+(b) under 150 ms p95 on an M-series Mac and a mid-range Windows laptop (leaves 350 ms for everything else).
2. **Write while scrolling.** One writer commits 5k-row Pass B batches every 100 ms for 60 s; four readers run keyset window queries. **Pass:** reader p99 under 8 ms, no surfaced `SQLITE_BUSY`, WAL under 200 MB without manual checkpoints.
3. **Change feed correctness and merge cost.** Test inserts, updates, deletes, `INSERT OR REPLACE`, cascades and a no-`WHERE` delete against the hook buffer, with events published only after commit success. Then merge 5k deltas into a 300k sorted `Vec`. **Pass:** 100% of changed rowids reported (the no-`WHERE` case documented), commit-to-event under 5 ms, merge under 5 ms; otherwise trial `imbl`.
4. **Thumbnail store bake-off.** 100k tiles of 25 KB (2.5 GB): SQLite (4/16/32 KiB pages, mmap on/off, `SELECT` vs `blob_open`), redb 5, fjall 3, sharded files, on APFS and on NTFS with Defender on. 8 reader threads, concurrent 1k tiles/s writes. **Pass:** at least 20k tiles/s warm and 3k/s cold with p99 under 2 ms; evicting 1 GB finishes under 2 s without stalling reads; file shrinks to within 15% of live data after maintenance. Pick the simplest option that passes all.
5. **Swift-library compatibility.** On a real 300k Swift library: open read-only, run the Swift grid SQL verbatim and compare order and count with the Swift output; run an additive Rust migration on a copy and reopen it in the Swift build; insert the sentinel and confirm Swift refuses. Add NFC/NFD path cases and 1,000 recipes through `serde_json` against Swift hashes. **Pass:** identical grid output, Swift opens pre-sentinel and refuses post-sentinel, and a documented rule for recipe hashes.

## 7. Sources

- crates.io API (read 2026-12-12): rusqlite, libsqlite3-sys, sqlx, diesel, diesel_migrations, sea-orm, turso, libsql, sqlite, rusqlite_migration, refinery, r2d2_sqlite, deadpool-sqlite, tokio-rusqlite, serde_rusqlite, redb, fjall, heed, rocksdb, sled, postcard, bincode, rkyv, serde_json, ciborium, imbl, indexmap, arc-swap, sqlite-watcher (all under `https://crates.io/api/v1/crates/<name>`)
- https://github.com/rusqlite/rusqlite/releases
- https://raw.githubusercontent.com/rusqlite/rusqlite/master/libsqlite3-sys/build.rs
- https://docs.rs/rusqlite/latest/rusqlite/hooks/index.html
- https://www.sqlite.org/c3ref/update_hook.html
- https://www.sqlite.org/fts5.html
- https://www.sqlite.org/intern-v-extern-blob.html
- https://www.sqlite.org/fasterthanfs.html
- https://github.com/tursodatabase/turso and https://github.com/tursodatabase/turso/blob/main/COMPAT.md
- https://turso.tech/what-is-turso
- https://github.com/tursodatabase/libsql
- https://github.com/cberner/redb and its CHANGELOG.md
- https://github.com/fjall-rs/fjall
- https://github.com/meilisearch/heed
- https://docs.rs/sqlite-watcher/latest/sqlite_watcher/
- https://raw.githubusercontent.com/groue/GRDB.swift/master/GRDB/Migration/DatabaseMigrator.swift and `Migration.swift`

**Not verified:** sqlx raw-handle hooks, heed/LMDB behaviour on iOS/Android, SQLite behaviour under iOS file protection, whether the PowerSync stale-read issue applies identically here (read via a search summary), and every performance figure in section 6, which are targets, not measurements. The redb benchmark numbers are from its own README (vendor figures).
