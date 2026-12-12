# 06 — Filesystem, ingest, concurrency, OS integration

Researched 2026-12-12. Crate versions and dates are from the crates.io API on that day (date = release of the listed version). Claims marked **(unverified)** come from memory or could not be checked against a primary source.

## 1. Requirements (what the Swift ingest does today)

- **Pass A**: one bulk directory read per directory (`FileManager` → `getattrlistbulk`), keys name/type/size/mtime/ctime, extension-based classification, hidden files skipped, directory symlinks not followed, package bundles not entered, depth limit, `errorHandler` never aborts. Roots are walked round-robin; roots nested in other roots are dropped; excluded folders (export folders, Immich edits root, `.mirume-team`) are never entered. Results are emitted in batches (256) and coalesced to the UI every ~100 ms.
- **Per-volume key set**: measured on SMB (2026-09-01), `fileIdentifier` is **not** in the bulk answer: baseline 0.072 s vs 0.783 s with it on 8,789 files (10.8x), 4.1x on 698 files. Local APFS: free. SMB has no volume UUID, `volumeSupportsPersistentIDs=false`, but `generationIdentifier` is present.
- **Identity**: inode only within a session on local disks; the cross-session identity is the partial content hash, v2 = SHA-256(UInt64LE(size) ‖ first 1 MiB ‖ last 256 KiB) (whole file below 1.25 MiB). Team journal reuses it, so any Rust client must reproduce it byte-for-byte.
- **Scheduler**: one queue per volume, two gates (latency-bound 8–24 in flight on network, bandwidth-bound 2–4; core count on local), priority buckets (viewer 200 … opportunistic 0), O(1) re-prioritisation by tombstone, one-in-one-out admission, cancellation that frees the slot and closes the handle.
- **Pass B** (256 KiB prefix reads), **Pass C** (thumbnails) are consumers of that scheduler.
- **Cards**: detect mounted volume with `DCIM`/`PRIVATE/M4ROOT`/`AVCHD` that is local and removable/ejectable; read-only browse; eject.
- **Import/Move copy**: hidden temp file in the destination folder (`O_EXCL`), 4 MiB chunks with inline SHA-256, `F_NOCACHE`, `F_FULLFSYNC`, mtime copied, full read-back compare, exclusive no-replace rename (`renamex_np RENAME_EXCL`, falling back to `link`, then check-and-move on exFAT), resume after interruption.
- **Bins**: `trashItem` with the resulting URL kept for undo; refuses cards, Immich roots, other disks, and disks without a Trash (many SMB shares) — **never falls back to deleting**.
- **FSEvents does not work on SMB**: poll or refresh manually.

## 2. Candidates

### 2.1 Crate register (all versions seen 2026-12-12)

| Crate | Version / date | Licence | State |
|---|---|---|---|
| libc | 0.2.191 / 2026-10-16 | MIT/Apache | active; has `getattrlistbulk`, `attrlist`, `ATTR_CMN_*`, `renamex_np`, `clonefile` |
| rustix | 1.1.6 / 2026-10-27 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | active; `Dir` (getdents64), `statx`, `renameat_with(NOREPLACE)` on Linux |
| nix | 0.32.0 / 2026-11-14 | MIT | active |
| windows (windows-rs) | 0.101.0 / 2026-11-30 | MIT OR Apache-2.0 | active, Microsoft |
| walkdir | 3.1.1 / 2026-12-12 | Unlicense OR MIT | active |
| jwalk | 0.9.0 / 2026-08-05 | MIT | active, slower cadence |
| ignore | 0.4.35 / 2026-11-22 | Unlicense OR MIT | active |
| getattrlistbulk | 0.1.0 / 2026-01-18 | MIT OR Apache-2.0 | 1 author, 5 stars, ~1k downloads: reference only |
| file-id | 0.2.3 / 2025-08-03 | MIT OR Apache-2.0 | maintained with notify; docs note "IDs may be re-used" |
| same-file | 1.0.6 / 2020-01-11 | Unlicense/MIT | frozen, stable |
| sysinfo | 0.40.5 / 2026-11-30 | MIT | active; MSRV 1.95; `Disk` has `is_removable`, `kind`, `file_system`, `id`; **no network flag, no UUID** |
| objc2-disk-arbitration | 0.3.2 / 2025-10-04 | Zlib OR Apache-2.0 OR MIT | usable; low usage (~72k recent downloads); C-style fns marked deprecated in favour of methods |
| objc2-foundation | 0.3.2 / 2025-10-04 | same | active |
| zbus | 6.6.0 / 2026-11-30 | MIT | active |
| udisks2 | 0.4.0 / 2026-10-20 | **LGPL-2.0-or-later** | active, but licence is a problem for static linking |
| notify | 9.0.0 / 2026-11-21 | CC0-1.0 | active; MSRV 1.91; no network-FS notes in changelog |
| notify-debouncer-full | 0.8.0 / 2026-11-21 | MIT OR Apache-2.0 | active |
| trash | 5.4.0 / 2026-11-17 | MIT | active (maintainer Byron); see 2.5 for hazards |
| opener | 0.9.0 / 2026-09-29 | MIT OR Apache-2.0 | `open`, `reveal` (feature); no app listing |
| open | 5.4.5 / 2026-10-22 | MIT | active |
| reflink-copy | 0.1.34 / 2026-12-05 | MIT/Apache | active |
| sha2 | 0.11.3 / 2026-11-30 | MIT OR Apache-2.0 | active |
| blake3 | 1.8.9 / 2026-12-01 | CC0-1.0 OR Apache-2.0 | active |
| xxhash-rust | 0.8.21 / 2026-11-15 | BSL-1.0 | active; non-crypto, not needed |
| filetime | 0.2.30 / 2026-11-16 | MIT/Apache | active; std `File::set_times` covers most uses |
| fs4 | 1.1.1 / 2026-12-02 | MIT OR Apache-2.0 | active (fs2 is dead since 2018); advisory locks, not needed |
| camino | 1.2.6 / 2026-09-15 | MIT OR Apache-2.0 | active; UTF-8 only |
| dunce / normpath | 1.0.5 / 2024-08-04; 1.5.2 / 2026-09-19 | permissive | stable |
| unicode-normalization | 0.1.26 / 2026-10-16 | (MIT OR Apache-2.0) AND Unicode-3.0 | active |
| tokio | 1.54.2 / 2026-12-11 | MIT | active |
| smol / async-executor | 2.0.2 / 2024-09-07; 1.14.1 / 2026-11-02 | Apache-2.0 OR MIT | executor active, `smol` umbrella quiet |
| rayon | 1.12.0 / 2026-04-14 | MIT OR Apache-2.0 | active |
| crossbeam-channel | 0.5.17 / 2026-09-05 | MIT OR Apache-2.0 | active |
| flume | 0.12.0 / 2025-12-08 | Apache-2.0/MIT | maintained, sync+async |
| kanal | 0.1.1 / 2025-03-23 | MIT | young, pre-1.0 |
| io-uring / compio / monoio / glommio | 0.7.17 / 2026-11-30; 0.19.2 / 2026-08-18; 0.2.4 / 2024-08-20; 0.9.0 / 2024-03-25 | MIT-ish | io-uring and compio active; monoio, glommio stale |
| serde_json | 1.0.157 / 2026-12-07 | MIT OR Apache-2.0 | active |
| simd-json / sonic-rs | 0.19.0 / 2026-10-27; 0.5.12 / 2026-11-19 | Apache-2.0 (OR MIT) | active |
| smb (smb-rs) | 0.13.0 (listed updated 2026-12-06) | MIT | pure-Rust SMB2/3 client (NTLM/Kerberos, signing, encryption, QUIC); pre-1.0 |

### 2.2 Directory enumeration: what each layer costs per entry

| Layer | macOS | Linux | Windows |
|---|---|---|---|
| `std::fs::read_dir` | `readdir`; name + `d_type` + `ino` free; `DirEntry::metadata()` = one `fstatat` **per entry** (std source, `unix.rs`) | same (`readdir64`; `metadata` goes through `statx`) | `FindFirstFileExW(FindExInfoBasic, flags=0)`; `DirEntry::metadata()` is **free** (from `WIN32_FIND_DATAW`); std comments it skips `FIND_FIRST_EX_LARGE_FETCH` to be conservative; no file ID |
| walkdir 3.1.1 | `metadata()` = `lstat` per entry | same | free (cached) |
| jwalk / ignore | parallel directories on rayon / own pool; same per-entry stat on Unix | same | same |
| Own bulk call | `getattrlistbulk` (libc has the bindings; the parser is ~200 lines) returns name/type/size/times/id/gen-count in one call | `getdents64` gives only name/type/ino; sizes and times need `statx` per file | `FindFirstFileExW` + `FIND_FIRST_EX_LARGE_FETCH`, or `GetFileInformationByHandleEx(FileIdExtdDirectoryInfo / FileIdBothDirectoryInfo)` which adds the file ID in the same listing |

**Over the network.** On Linux cifs the client fills inode attributes from the SMB `FileIdFullDirectoryInformation` readdir record and uses the server file ID as the inode number (kernel `fs/smb/client/readdir.c`), so `getdents64` + a `statx` right after is served from the attribute cache (default `actimeo` 1 s, **unverified**) — std-style code is acceptable there if stats follow immediately and per directory. NFS: the client picks READDIRPLUS vs READDIR by heuristic (`rdirplus`, nfs(5)); attribute cache defaults 3–60 s files, 30–60 s directories. On macOS the Swift measurement shows `fileIdentifier` falls out of the fast path on smbfs, so `ATTR_CMN_FILEID` must be a per-volume switch. Windows `FindFirstFile*` maps to one SMB2 QUERY_DIRECTORY stream; file ID via `FileIdBothDirectoryInfo` is a standard QUERY_DIRECTORY class (`FileIdExtd*` over SMB: **unverified**).

**macOS hazard.** An Apple DTS thread (FB15497909, macOS 15, unfixed as of Dec 2024) reports `getattrlistbulk` on SMB restarting a directory from offset ("smbfs_fetch_new_entries: Restart enum offset") so a scan never ends; Apple's workaround is to **never nest enumerations** (finish and close one directory before opening the next) and use a 32 KB buffer. The Swift "parallelDirectories" mode keeps many enumerations open at once, which is the pattern the thread suspects. Our walker must be breadth-first with read-to-completion and detect loops (duplicate names, count exceeding a shallow count).

### 2.3 File identity

`file-id` 0.2.3 (inode+device on Unix; volume serial + 64/128-bit ID on Windows) and `same-file` do exactly one `fstat`/`GetFileInformationByHandle` per file — a per-file round trip on SMB, so neither belongs on the scan path. Raw sources are better: `d_ino` from readdir (Linux), `ATTR_CMN_FILEID` (macOS, local only), the `FileId` field of the directory-information classes (Windows). Stability over SMB is weak: macOS reports volumes as non-persistent, Samba file IDs depend on the server filesystem mapping, and IDs can be reused. **Rule: a file ID carries a `persistent` flag and is trusted across sessions only on volumes proven persistent (local APFS/NTFS/ext4/btrfs, volume UUID present); on network volumes identity = (root, relative path, size, mtime) with the partial SHA-256 as the cross-session key.**

### 2.4 Volumes, cards, eject

| OS | List / classify | Volume ID | Arrival | Eject |
|---|---|---|---|---|
| macOS | `getfsstat`/`statfs` (`f_fstypename`, `MNT_LOCAL`, `f_mntfromname` `//user@host/share`), NSURL keys (`volumeIsLocal/Removable/Ejectable`) via objc2-foundation | `volumeUUID`; none on SMB → normalised `host/share` from `f_mntfromname`, user stripped | `NSWorkspaceDidMountNotification` or DiskArbitration appeared callback | `NSWorkspace.unmountAndEjectDevice`, or `DADiskUnmount`+`DADiskEject` (dissenter reason) |
| Windows | `GetLogicalDriveStringsW`, `GetDriveTypeW` (`DRIVE_REMOVABLE/FIXED/REMOTE`), `GetVolumeInformationW`, volume GUID path | volume GUID / serial; UNC for shares | `WM_DEVICECHANGE` (needs a window) or `CM_Register_Notification` (no window) **(unverified)** | `CM_Request_Device_Eject` **(unverified)** |
| Linux | `/proc/self/mountinfo` + `statfs.f_type` (cifs `0xFF534D42`, nfs `0x6969`, fuse) | `blkid` UUID / FAT serial; `//host/share` source for cifs | udisks2 `InterfacesAdded` over D-Bus | udisks2 `Filesystem.Unmount` + `Drive.Eject` |

`sysinfo` lists disks cheaply but has no network flag and no UUID, so it is at best a fallback. Hand-written zbus proxies are preferred to the LGPL `udisks2` crate.

### 2.5 Trash, reveal, open-with — `trash` 5.4.0 hazards (read from source and PRs)

- **macOS**: default method is **Finder via `osascript`** (Automation permission prompt, sound, slow); `NsFileManager` method exists but the crate **discards `resultingItemURL`**, so no undo path.
- **Windows**: since 5.2.9 (PR #150) trashing a file on a network share/UNC path **permanently deletes it** and returns `Ok(())`, because the shell has no Recycle Bin there; oversize files raise a modal prompt (blocks forever without a desktop). PR #168 (fail instead) is still open. This breaks the "never a permanent delete" promise outright.
- **Linux (freedesktop)**: when a per-volume trash cannot be created, the crate falls back to the home trash with **cross-device copy + delete**. For a NAS original that is a network copy followed by deletion of the source.
- Undo/list/restore: `trash::os_limited` exists only on Windows and freedesktop; none on macOS.

Reveal: `opener::reveal` (feature) covers all three at the call level; native is more controllable: macOS `NSWorkspace.activateFileViewerSelecting`, Windows `SHOpenFolderAndSelectItems`, Linux D-Bus `org.freedesktop.FileManager1.ShowItems` (zbus) with `xdg-open` of the parent as fallback **(unverified details)**. Open-with listing is not offered by any crate: macOS `NSWorkspace.URLsForApplicationsToOpenURL`, Windows `SHAssocEnumHandlers`, Linux MIME database + `.desktop` entries (`mimeapps.list`).

### 2.6 Change detection

`notify` 9.0.0 uses FSEvents/ReadDirectoryChangesW/inotify; its `PollWatcher` stats every file, which is exactly the per-file cost to avoid on a NAS. Network behaviour: FSEvents and inotify only see changes made through the local client (per PLAN.md for SMB; inotify on cifs/NFS **unverified**); ReadDirectoryChangesW over SMB uses SMB2 CHANGE_NOTIFY and can see other clients' changes **(unverified)**. Cheapest honest strategy: `notify` on local volumes; on network volumes **no watcher** — a directory-only `stat` (mtime change on entry add/remove) of folders currently shown every 15–30 s with jitter, a full one-round-trip re-list of the tree on app activation and on manual refresh, and the team journal's per-device listing every ~5 s.

### 2.7 Copy and verification

`reflink-copy` (clonefile on APFS, FICLONE on btrfs/XFS, ReFS) helps only same-volume local copies; card (exFAT/FAT) to NAS never clones. `std::fs::copy` cannot hash inline, cancel, report progress or use no-cache flags, so a manual 4 MiB loop stays. Hash: the content key is SHA-256 by contract, so `sha2` serves both content key and verification (hardware-accelerated; network or card bandwidth is the limit, **speed unverified**); `blake3` only if profiling shows verify CPU-bound locally. Std already does the right thing on Apple: `File::sync_all` calls `fcntl(F_FULLFSYNC)` (std source). mtime: `File::set_times`. Atomic no-replace placement is per OS: macOS `renamex_np(RENAME_EXCL)`; Linux `renameat2(RENAME_NOREPLACE)` (fails EINVAL on cifs/NFS/FAT → hard link → check-then-rename); Windows `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING`, because `std::fs::rename` replaces **(unverified)**. Read-back that bypasses the cache: `F_NOCACHE` (macOS), `FILE_FLAG_NO_BUFFERING` (Windows), `O_DIRECT` with alignment (Linux). On SMB a leased client cache can still answer, so verification proves what the client sees from a fresh handle, not platter state.

### 2.8 Paths and names

`camino` rejects non-UTF-8, which real shares contain (Linux bytes, Windows lone surrogates). Use `OsString`/`PathBuf` for every I/O call; Rust std adds `\\?\` automatically for long Windows paths (`maybe_verbatim` in std); strip it for display with `dunce`. `OsStr::as_encoded_bytes` is not portable across platforms, so persisted paths are UTF-8 text plus a raw-bytes flag for the rare invalid name; invalid names are excluded from team sync and reported. **Open files with exactly the bytes the server returned**; normalise to NFC (`unicode-normalization`) only for keys and comparisons (APFS is normalisation-insensitive/preserving **(unverified)**; Samba on ext4 is sensitive). Case: match exact first, then case-insensitively, hash breaking ties (TEAM-SYNC rules); SFM private-use mapping (U+F020…) is applied on read.

### 2.9 Concurrency

| Model | Fit |
|---|---|
| **Threads + custom per-volume priority scheduler + channels** | Filesystem calls block on every OS; 8–24 blocked threads per NAS is trivial; priorities, re-prioritisation, per-volume gates and slot-freeing cancellation are ours either way |
| tokio (`spawn_blocking`, `tokio::fs`) | `tokio::fs` is a thread pool underneath; no priorities, one global 512-thread blocking pool, no per-volume budgets. Needed anyway for HTTP (Immich) |
| smol / async-executor | same blocking-I/O problem, smaller ecosystem |
| io_uring (`io-uring`, `compio`) | Linux only, local only; cifs/NFS ops still block in the kernel; macOS/Windows absent. Skip |
| rayon | CPU-bound work only; blocking I/O inside rayon starves it; no priorities |

Channels: `crossbeam-channel` for thread-to-thread, `flume` if a receiver must be async (GUI bridge). `kanal` is faster but young.

### 2.10 Team journal on a share and JSON

Design is already conflict-free by construction (one writer per directory, immutable segments, temp + rename). Needs from the OS: create-new (`create_new`) and rename within one directory, one directory listing per device. No append, no byte-range locks, no `flock` (SMB locks unreliable per TEAM-SYNC). The risk is **visibility latency**: macOS smbfs caches directory contents up to one minute after browsing stops (Apple support article), Windows has configurable directory/file-info caches (default 10 s, **unverified**), Linux cifs 1 s `actimeo` **(unverified)**. Parser: `serde_json` streaming over bytes is enough (one small line per operation); `simd-json` needs mutable buffers and `sonic-rs` adds nothing at this scale until measured.

### 2.11 Mobile

- **iOS**: no volume list; user picks a folder (`UIDocumentPicker`), the app keeps a security-scoped bookmark and wraps access in `startAccessingSecurityScopedResource`; local/external-disk URLs then work with POSIX. SMB, iCloud and other providers come through File Provider extensions with `NSFileCoordinator`, possibly dataless placeholders: the "one directory round trip" promise does not carry over **(unverified, from memory)**.
- **Android**: Storage Access Framework (`ACTION_OPEN_DOCUMENT_TREE`, `takePersistableUriPermission`); content URIs, no paths, no inode; Android docs warn that iterating large trees through SAF is slow. Listing is one `ContentResolver` query per directory (bulk-like). No OS SMB client: the pure-Rust `smb` crate (0.13.0, MIT, pre-1.0) would be the only way to reach a NAS, and would also give desktops direct QUERY_DIRECTORY control.

## 3. Recommendation

| Sub-area | Primary | Fallback |
|---|---|---|
| Enumeration | One `Fs`-trait backend per OS, own code: `getattrlistbulk` (libc), `FindFirstFileExW`+LARGE_FETCH or `FileIdExtdDirectoryInfo` (windows-rs), `getdents64`+`statx` (rustix). Per-volume attribute ladder as in Swift. Breadth-first, no nested open dirs | `std::fs::read_dir` + per-entry `metadata` (portable, needs the NAS stat cost measured) |
| Identity | Flagged `(volume_id, file_id, persistent)` from the listing; SHA-256 v2 content key (`sha2`) | `same-file`/`file-id` only for one-off lookups, never in bulk |
| Volumes | Own per-OS module: statfs/NSURL + DiskArbitration/NSWorkspace; Win32 + `CM_Register_Notification`; mountinfo + zbus-to-udisks2 | `sysinfo` for plain listing |
| Change detection | `notify` 9 on local volumes; directory-mtime poll + refresh-on-activate on network volumes | manual refresh only |
| Trash | **Own gate and own macOS implementation** (`NSFileManager.trashItem`, keep resulting URL); Windows `IFileOperation`/`ITransferSource::RecycleItem` on `DRIVE_FIXED` only; Linux freedesktop only when a same-filesystem trash exists. `trash` crate used only behind the gate | refuse and leave file in the Bin (as Swift today) |
| Reveal / open-with | Native calls per OS; `opener` 0.9 for plain open | `open` 5.4.5 |
| Copy / verify | Own 4 MiB loop, inline SHA-256, no-cache read-back, per-OS no-replace rename, `reflink-copy` for same-volume local | `std::fs::copy` + second-pass hash for local-only imports |
| Paths | `OsString` everywhere; NFC only for keys; `dunce` for display; no `camino` | — |
| Concurrency | **Plain threads: one scheduler per volume (port of `VolumeWorkQueue`), cancel tokens checked per chunk, `rayon` pool for CPU work, `crossbeam-channel` to the UI; tokio only in an isolated runtime for HTTP** | tokio multi-thread + semaphore-per-volume wrapper |
| Team journal | `serde_json`, temp+rename, listing-based polling | `sonic-rs` if measured necessary |
| Mobile | `Fs` trait gets SAF and security-scoped backends; evaluate `smb` | — |

Reasoning: speed depends on keeping Pass A to one round trip per directory and on never letting a convenience crate stat per file; clean depends on the trash and rename paths being ours, because the off-the-shelf `trash` crate can destroy NAS files today.

## 4. Per-platform code we must write

- macOS: `getattrlistbulk` reader (buffer 32 KB, `FSOPT_PACK_INVAL_ATTRS`, returned-attrs parsing, error entries); `renamex_np` placement; `F_NOCACHE`; `trashItem` with resulting URL; mount events/eject; fstype/SMB-source parsing.
- Windows: `FindFirstFileExW`/`FileIdExtdDirectoryInfo` reader with `\\?\` handling; no-replace `MoveFileExW`; recycle-bin gate and `RecycleItem` wrapper; drive-type and volume GUID probing; device arrival and eject; `longPathAware` manifest.
- Linux: `getdents64`/`statx` reader; mountinfo parser with fs-type classification; zbus udisks2 client (arrival, unmount, eject); `renameat2` with fallbacks; same-filesystem trash gate; D-Bus reveal.
- All: the `Fs` read-only trait (no write method on source media — the invariant becomes a type boundary, writers live in a separate crate with an allowed-roots check), the volume scheduler, loop detection, SFM/NFC name canonicalisation, SHA-256 v2 key, import copier, journal reader/writer.

## 5. Constraints on other areas

- **Media/decode**: all source reads go through ranged `Read+Seek` on the `Fs` trait (256 KiB prefixes, RAW preview ranges); **no `mmap` of NAS files** (page faults become hidden round trips; disconnect gives SIGBUS). Decoders must accept a reader.
- **DB**: store `(root_id, relative path)` as UTF-8 plus raw-bytes flag; `volume_id` with `persistent` flag; file ID nullable; mtime in nanoseconds plus volume mtime granularity; content-key algorithm id.
- **GUI**: needs a thread-safe wake-up from worker threads; Windows device events need a window handle (or the no-window API); file drops must arrive as `OsString` paths, not lossy `String`.
- **Packaging**: sandboxed formats (Flatpak without `--filesystem=host`) break raw NAS paths and udisks; macOS non-sandboxed as today.
- **Network/Immich**: owns the tokio runtime; must not reuse it for file work.

## 6. Spikes

1. **scanbench port.** Rust CLI with strategies std/walkdir/jwalk/own-bulk and key ladders (baseline, +fileID, +gen) on macOS, Windows, Linux against the real NAS trees (8,789 and 698 files). Pass: own-bulk baseline ≤ 0.10 s warm on the large tree, ≥ 5x std read_dir+stat on macOS SMB, SMB requests ≤ 1.2 per directory in a capture, and the 10x fileID penalty reproduced or refuted per OS. Sub-test: 1/4/8/16 directories in flight, 32 KB buffer, 1,000 enumerations against Windows and Synology/Samba servers; pass = zero restarts or duplicates at the chosen concurrency.
2. **Trash gate matrix.** APFS, exFAT card, SMB (macOS); NTFS fixed, USB NTFS, mapped and UNC SMB (Windows); ext4, USB ext4, cifs, NFS (Linux). Pass: no file ever neither at origin nor in the OS trash; every network or trash-less volume yields "refused"; macOS undo restores from the stored resulting URL.
3. **Copy and verify, card to NAS.** 2 GB of 40 MB files. Pass: ≥ 90 % of the Swift importer's MB/s, mtime preserved (2 s tolerance on FAT), kill -9 mid-copy leaves no final-name partial, no-replace placement returns "exists" on all three OS including SMB.
4. **Journal visibility across OSes.** One writer, two readers on one share, 10k segments. Pass: no torn reads, one listing per device per poll, visibility p95 ≤ 15 s and max ≤ 60 s, 100k-line parse < 100 ms with `serde_json`.
5. **Scheduler.** 20k queued background jobs, then a viewport job and 5k cancels. Pass: viewport job admitted within one operation latency, cancelled jobs free slots within one operation, zero leaked handles.

## 7. Sources

- crates.io API (`https://crates.io/api/v1/crates/<name>`) for every crate above, queried 2026-12-12
- Rust std source: https://github.com/rust-lang/rust/blob/master/library/std/src/sys/fs/windows.rs and https://github.com/rust-lang/rust/blob/master/library/std/src/sys/fs/unix.rs
- walkdir `dent.rs`: https://github.com/BurntSushi/walkdir/blob/master/src/dent.rs
- libc Apple bindings: https://github.com/rust-lang/libc/blob/main/src/unix/bsd/apple/mod.rs
- FindFirstFileExW: https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-findfirstfileexw
- FILE_INFO_BY_HANDLE_CLASS: https://learn.microsoft.com/en-us/windows/win32/api/minwinbase/ne-minwinbase-file_info_by_handle_class
- Linux cifs readdir: https://sources.debian.org/src/linux/6.19.8-1/fs/smb/client/readdir.c
- nfs(5): https://man7.org/linux/man-pages/man5/nfs.5.html
- getattrlistbulk SMB loop thread: https://developer.apple.com/forums/thread/766035
- Apple SMB directory caching: https://support.apple.com/en-ie/101520
- notify changelog: https://github.com/notify-rs/notify/blob/main/notify/CHANGELOG.md
- trash-rs: macOS source https://github.com/Byron/trash-rs/blob/main/src/macos/mod.rs, freedesktop source https://github.com/Byron/trash-rs/blob/main/src/freedesktop.rs, PRs https://github.com/Byron/trash-rs/pull/150 and https://github.com/Byron/trash-rs/pull/168, docs https://docs.rs/trash/latest/trash/
- sysinfo `Disk`: https://docs.rs/sysinfo/latest/sysinfo/struct.Disk.html
- file-id: https://docs.rs/file-id/latest/file_id/
- objc2-disk-arbitration: https://docs.rs/objc2-disk-arbitration/latest/objc2_disk_arbitration/
- opener: https://docs.rs/opener/latest/opener/
- smb-rs: https://github.com/afiffon/smb-rs ; getattrlistbulk crate: https://github.com/quivent/getattrlistbulk-rs
- Android SAF: https://developer.android.com/training/data-storage/shared/documents-files

Not verified: Windows SMB client cache defaults, `FileIdExtd*` over SMB, `CM_*` device notification and eject, Linux cifs `actimeo`, FSEvents/inotify/ReadDirectoryChangesW behaviour on network shares, `std::fs::rename` replace semantics on Windows, SHA-256 throughput, APFS normalisation, iOS File Provider behaviour, exact Android `DocumentsContract` call names, reveal/open-with API details.
