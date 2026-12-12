# scanbench-rs

Pass A (directory listing with the attributes the grid needs) measured in Rust
on macOS, for comparison with `Sources/scanbench` in the Swift app.

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --release
./run-readonly.sh <folder>            # 3 repeats, 1/8/16 threads, with and without the inode
./run-readonly.sh <folder> --keys baseline --concurrency 8 --repeat 5
./run-readonly.sh <folder> --keys probe --concurrency 8 --repeat 1   # one extra attribute at a time
```

## What it can and cannot do

- It opens directories read-only and lists them with `getattrlistbulk`. It never
  opens a file, so it reads no picture or video data.
- Our code calls only `open` (directories, read-only), `getattrlistbulk`,
  `close` and `statfs`. The built binary also links `mmap`, `write`, `writev`,
  `fcntl`, `opendir`, `readdir` and `closedir` through the Rust standard library
  (`nm -u`); `write` and `writev` are for its own output. There is no rename,
  delete, truncate or timestamp call in it.
- `run-readonly.sh` runs it under a sandbox profile that denies all file writes
  in the kernel.
- It prints counts and timings only: files, folders, total size, counts per kind
  (raw, photo, video, companion, other), errors, seconds. No file or folder name
  is printed or stored.
- Symlinks are counted, not followed. Hidden entries are skipped.
- A listing may update a folder's "last accessed" time on a server that tracks
  it. Modification dates and contents are not touched.

## Checked on a synthetic tree (2026-12-12)

100,000 empty files in 221 folders on local APFS: counts matched `find`, a
snapshot of every entry's size, mtime, ctime, mode and inode was identical
before and after, and a `touch` under the same sandbox profile was refused.
Median 0.048 s with 8 threads (about 2 million files per second, warm cache).

## NAS run (2026-12-12)

One folder on the NAS: NFS, 8,072 files in 118 folders, 106.1 GB, largest folder
1,214 entries, 1,947 hidden entries skipped, no errors. Counts and timings only.
Both tools ran under the same no-write sandbox.

| Walker | Threads | One listing pass |
|---|---|---|
| Rust, `getattrlistbulk`, baseline keys, first pass of the day | 8 | 0.449 s |
| Rust, same, repeat passes | 1 / 8 / 16 | 0.034 / 0.045 / 0.044 s |
| Swift `scanbench`, `baseline` key set, `--no-warmup --repeat 1` | 8 | 26.6 s (304 files/s) |

Both walkers counted the same 8,072 files. The Swift pass ran after about 13
minutes of the same walk, so it was not a cold-cache number either.

One extra attribute at a time (`--keys probe`, 8 threads, one pass each):

| Keys | Seconds | × baseline |
|---|---|---|
| baseline (name, type, size, modification and creation date) | 0.045 | 1 |
| + inode (`ATTR_CMN_FILEID`) | 0.039 | 0.9 |
| + document id and generation count | 0.036 | 0.8 |
| + BSD flags | 0.063 | 1.4 |
| + access control list | 0.061 | 1.4 |
| + Finder info | 13.7 | 303 |
| + user access rights | 11.5 | 255 |
| + total size (data and resource fork) | 14.2 | 315 |
| + resource fork length | 14.0 | 309 |

What this shows:

- On this NFS mount the listing itself is nearly free. Four attributes are not:
  Finder info, user access, total size and resource fork length each cost 250 to
  315 times the baseline. The directory listing cannot answer them, so the NFS
  client asks the server about every entry.
- While the Swift walker ran, the system NFS counters showed about 46 open, lock,
  unlock and close requests and 232 attribute requests per second, and no write,
  create, remove, rename or set-attribute request.
- Foundation's `contentsOfDirectory(at:includingPropertiesForKeys:)` spent about
  80% of its time inside `getattrlistbulk` and the rest in one `getattrlist` per
  entry (`sample`). Its 26.6 s is close to Finder info plus user access
  (13.7 + 11.5 s). Which attributes Foundation requests was not read from its
  source; that match is the evidence.
- The inode costs nothing here. On the SMB share in September it cost 10.8 times
  the baseline, so the answer depends on the protocol and must be measured per
  volume.
- More threads do not help a warm listing of this size.

Rules for the Rust ingest that follow:

1. List with `getattrlistbulk` and a fixed, minimal attribute set. Decide
   "hidden" from the name, not from Finder info.
2. Never request Finder info, access rights, total size or resource fork length
   during a scan of a network volume.
3. Probe each volume once for which identity attributes are cheap (the inode is
   free on NFS and expensive on SMB).

Not measured: a truly cold pass (it needs `sudo purge` or a remount), the SMB
share, and Windows or Linux clients.
