# Team sync — several people, one set of pictures

Decided with the user on 2026-12-12 (option 3 of three: one shared library file,
JSON sidecars per picture, or a per-device journal). Built in the same round; not
yet tried with two real Macs on the NAS.

## The problem

Several people work on the same pictures on a NAS: one culls a wedding while
another edits last week's shoot. Never the same review at the same time, but the
same library. Each person's ratings, labels, tags, notes and edits must reach
everyone else, on every machine, whatever the machine calls the share.

## Why not the other two

- **One `library.sqlite` on the NAS for everyone.** SQLite's WAL needs shared
  memory (`-shm`) that cannot work across hosts, and SMB byte-range locks are
  not trustworthy. Two writers corrupt the file. It would also put every grid
  query on the network, which kills the 500 ms reopen target, and half the
  library is per-Mac anyway: volume UUIDs, mount paths, thumbnail rows, the
  Immich mirror. `PLAN.md` already said *never place a DB on the NAS*.
- **A JSON sidecar beside every picture.** A second file type in the user's
  folders (invariant 1 lets only `.xmp` in, and only opt-in), a stat per file to
  notice a colleague's change (FSEvents does not report changes other machines
  make over SMB), whole-file last-writer-wins, no home for anything that is not
  one picture, and nothing may be written in Immich's media root or on a card.

## The design: one journal per device

Every Mac keeps its own `library.sqlite`, exactly as today. Beside the shared
pictures sits one folder that only Mirume writes:

```
<share>/.mirume-team/
  team.json                       written once, by the Mac that creates the team
  roots/<root-id>.json            one per shared folder ("Kunden", "Archiv 2025")
  devices/<device-id>.json        who this is, last seen (heartbeat)
  journal/<device-id>/<seq>.jsonl immutable segments; only that device writes here
  claims/<claim-id>.json          "Anna is reviewing Kunden/2026/Hochzeit Müller"
  editing/<device-id>.json        what that device has open in Develop right now
  luts/<digest>.cube              LUTs an edit names, so every Mac renders it the same
```

**No file is written by two devices.** A device writes only its own journal
directory, its own device and editing files and claims it holds; `team.json` and `roots/`
are create-once. No locks, nothing SMB can corrupt. A segment is written to a
temporary name and renamed into place, so a reader never sees half a segment,
and is never changed afterwards, so a reader only ever needs the numbers above
the last one it read.

**Reading the others is cheap.** One directory listing per device every few
seconds, not one stat per picture.

**Hidden from the scan.** The folder name starts with a dot, and Pass A skips
hidden entries (`DirectoryWalk.skipsHiddenFiles`, on by default), so a team
folder placed at the top of a library source never comes in as pictures.

### Write inventory

`.mirume-team/` is a new entry in PLAN.md's byte inventory, approved by the user
on 2026-12-12: only where the user creates or joins a team, never on a card,
never inside Immich's media root. Nothing in it is a picture or beside one.
Mirume deletes only its own claim files there; segments are never deleted
(compaction is not built).

## Paths across machines and platforms

A Mac calls the share `/Volumes/Media`, another `/Volumes/Media-1`, Windows
`\\nas\Media`, Linux `/mnt/nas`. **The journal never holds an absolute path.**

A file is named by a **team root** and a path relative to it:

```json
{"root": "r-7f3a…", "path": "2026/Hochzeit Müller/A7S_0412.ARW", "size": 25165824, "hash": "v2:9c1e…"}
```

Where a root lives is a fact about one device, kept in that device's library
(`team_root.local_path`), never in the shared folder. A root is mapped:

1. **Automatically by anchor.** `roots/<id>.json` carries the root's path
   *relative to the team folder* (`"anchor": "../Kunden"`) when the two are on
   the same share. Every device that reaches the team folder reaches the root
   the same way.
2. **Automatically for Immich's media root.** A root created from an Immich
   folder records the server prefix (`"immichServerPath": "/data"`); a device
   with an Immich path mapping for that prefix uses its local side.
3. **By asking**, once per root and device: "Where is *Archiv 2025* on this
   Mac?". The answer is checked against what the journal says lives there
   (parked operations for that root, found on disk), so a wrong folder is shown
   as wrong rather than silently matching nothing.

A mount whose name changes is a local relink of the mapping; the journal does
not change.

**Links.** Matching a file to a root compares path text, so a root's place
must be spelled the way the library spells the folder (`/Volumes/nas/Fotos`
and a link `/nas/Fotos` to it are the same folder but share no text). Every
place — by anchor, Immich or by hand — is resolved with `realpath(3)` and
compared with the library's folders resolved the same way; when it lies on,
in or above one, it is stored in the library's words (`LibrarySpelling` in
`TeamSync`). Each pass re-checks placed roots, so adding a library folder
later fixes a root placed before it. Anchors are computed between the real
places too, so a link on one Mac never ends up in what the others follow.
An NFS export mounted anywhere (`/Volumes/…`, `~/nas`, an autofs path) is
therefore fine, per device.

### Path canonical form (the wire format's, all platforms)

| Problem | Rule |
|---|---|
| Separators `\` and `/` | always `/`, no leading or trailing `/`, no `.` or `..` components |
| Unicode: macOS hands out decomposed names (NFD) on some volumes, Windows and Linux composed ones (NFC) | always **NFC**; compared as NFC |
| Case: macOS and Windows ignore it, the NAS's ext4/Btrfs does not | stored exactly as on disk; matched exactly first, then case-insensitively, the content hash deciding a tie |
| Characters Windows forbids (`" * : < > ? \ |`), which macOS and Samba carry over SMB as private-use characters U+F020…U+F027 (the "SFM" mapping), plus U+F001…U+F01F for control characters and U+F028/U+F029 for a trailing space or dot | mapped **back** to the plain character, so every client names the server's file the same |

To verify on the real NAS: which way the macOS SMB client presents a name
holding `:` (the mapping above is the documented Services-for-Macintosh table;
the tests pin it, the NAS has not been asked).

### Identity fallback

Root + path is the key. A renamed or moved file is found by the partial content
hash already used for identity: **v2 = SHA-256( UInt64LE(size) ‖ first 1 MiB ‖
last 256 KiB )**, or of the whole file below 1.25 MiB (`ContentKey`,
`ContentHasher.digestInputLayout`). It is written as `"v2:<hex>"`; another
implementation must produce the same bytes. Inode, volume UUID and document ID
never enter the journal.

## Operations

One line of a segment is one operation (UTF-8 JSON, `\n`-terminated): who set
which **field**, on which file — or on the library, for an album or a style —
to what **value**, and when:

```json
{"v":1,"t":"0001765540000123-0000-d-5b1e…","by":"Anna","file":{…},"field":"recipe:exposure","value":{"exposure":0.7}}
{"v":1,"t":"0001765540000124-0000-d-5b1e…","by":"Anna","field":"album:544D093C-…","value":{"name":"Hochzeit Meier","parent":"7A1F…","at":1765540000000}}
```

`value` is plain JSON; `null` means removed or cleared. Ids (albums, copies,
styles, snapshots) are the library's own UUIDs, upper-case — opaque strings to
a reader. Times inside values are integer milliseconds since 1970.

### Fields

On a file (`file` present):

| Field | Value |
|---|---|
| `rating` | `{"stars": 0–5 (absent = unrated), "rejected": bool}` |
| `label` | the XMP label name |
| `note` | the note's markdown |
| `tag:<lowercased trimmed name>` | the display spelling (user tags only; a sidecar's keywords every Mac reads for itself) |
| `recipe:<tool>` | one top-level key of the `EditRecipe` JSON (`exposure`, `whiteBalance`, `layers`, `luts`, …) |
| `bin` | when it went into Mirume's bin |
| `log` | the user's own per-clip answer: `{"profile": "sonySLog3"}`, `{}` for "not log" |
| `member:<album id>` | `true`: the picture is in that album |
| `snap:<snapshot id>` | `{"name", "recipe"?, "at", "copy"?}` |
| `copy:<copy id>` | a virtual copy exists: `{"n": number, "at"}` |
| `c:<copy id>:<field>` | one of the copy's own fields: `rating`, `label`, `note`, `bin`, `log`, `recipe:<tool>` |

On the library (no `file`):

| Field | Value |
|---|---|
| `group:<id>` | an album group: `{"name", "parent"?, "at"}` |
| `album:<id>` | an album: `{"name", "parent"? (group id), "at"}` |
| `smart:<id>` | a smart album: `{"name", "parent"?, "predicate", "at"}` |
| `style:<id>` | an edit style or preset: `{"name", "kind", "recipe", "sort", "at"}` |
| `cameraLog:<camera model>` | the per-camera log answer: `{"make"?, "profile"?}` |
| `export:<root id>:<case-folded path>` | an export folder no scan enters: `{"root", "path"}` |

Ratings and labels are separate fields although one row stores them: one person
labelling while another rates must keep both. **An edit merges per tool**: Anna
brightening while Ben warms the same picture keeps both; for the same tool the
later change wins. That is what keeps two people's Develop work conflict-free.

**Merging is last-writer-wins per field**, ordered by a hybrid logical clock
(`t`): wall-clock milliseconds, a counter, and the device id as the final
tie-break. Every device applies every operation in any order and ends in the
same state. The library remembers the stamp of each value it holds
(`team_field_clock` per file and field, `team_entity_clock` for the library's
own things); an older operation is ignored.

**How changes are found.** SQLite triggers on every table above mark what
changed (`team_dirty_file`, `team_dirty_entity`) in the same transaction as the
change, so no code path that edits a rating, a copy or an album has to know
about the team — including ones written later. Each pass, a converter
(`publishTeamChanges`) compares what is there now with what was last shared (a
digest per file field, the value itself for library things) and queues one
operation per field that differs. Two ratings between passes go out as the
last one. Applying a colleague's change marks the same tables; the converter
finds the value already known and sends nothing back. A change made here and
not converted yet is converted first when a colleague's change to the same
file arrives, so it is never overwritten unheard.

**Stamps carry the time of the change, not of the pass.** A value with its own
time (`updated_at`, `created_at`) is stamped with that time when it is later
than the stamp it replaces; otherwise (no time, or an older one, as from an
imported sidecar) with now. So joining stamps what is already here at the time
it was made: a rating made last month must not beat a colleague's from
yesterday just because its Mac joined today.

**Order.** A copy's fields only mean something once the copy exists, a
membership once the album does. A device sends a copy before its fields;
applying takes groups, then albums, then copies, then the rest. What still
arrives before its copy or album waits (parked) and is tried again after the
next pass that applied anything. An album naming a group that is not here yet
is filed under it when the group arrives.

**An operation for a file this library does not have yet is parked**
(`team_parked`, newest per file and field) and tried again when files have
entered the library since the last try (`fileKeyWatermark`) and on every
mapping change. A colleague's folder you never added costs a row, not an error.

**A folder removed from the library and added back** comes back without its
team state: its old rows (and their stamps) went with it, and the journals were
already read. Settings ▸ Team ▸ *Read Colleagues' Changes Again* resets the
cursors; nothing newer than what is held is overwritten.

**Big libraries.** Publishing a root's existing values, converting, applying
and retrying all run in transactions of 500–1000 files or operations, so a
first publish of a large library never holds the write lock long enough for a
star key to hit the busy timeout.

### What is shared, what is not

Shared: everything in the tables above — ratings, rejects, labels, notes, user
tags, edits (per tool), the LUTs an edit, snapshot or style names, virtual
copies with everything of their own, snapshots, Mirume's bin, albums and their
members, album groups, smart albums, styles and presets, per-clip and
per-camera log answers, export folders.

**One edit per picture, the same for everyone** (the user, 2026-12-12: "so
soll es sein"). There are no per-person edits and no private versions; a
variant is a virtual copy, and copies are shared too.

Albums, groups, smart albums and styles are shared whole, also ones holding
only pictures outside the shared folders (they arrive empty there).

Move to Trash from the bin stays a local command: the bin is shared, emptying
it is not an operation. It removes the file from the drive for everyone, so
the file goes missing in colleagues' libraries the same way as any file
deleted in the Finder.

Never shared: everything per-Mac — files, volumes, roots, metadata, thumbnails,
automatic log detection, the Immich mirror, project history.

**Sidecars.** The rating and keyword sidecar writers only run on a user's own
edit, so the Mac where the change was made writes them. The develop sidecar
writer observes the database and would run on every Mac; in a team it writes
only when this Mac made the newest change to that picture's edit
(`teamEditWrittenElsewhere`), so one Mac writes each `.xmp`. A Mac with
"Write Develop Settings" off writes nothing even when its change is the
newest — keep the setting the same on every Mac of a team.

### Editing at the same time

Two people may open the same picture in Develop. Each Mac writes what it has
open (`editing/<device>.json`, rewritten every pass while open, empty when
closed; older than 90 s counts as gone). A colleague opening the same picture
sees *"Anna is editing this photo too"* in the edit panel, with what happens:
different tools are combined, the same tool's later change wins. It is a hint,
not a lock — a lock held by a Mac that went to sleep on the NAS would shut
everyone out, and the per-tool merge means nobody's work is thrown away whole.

## Reviews: claims

Not two people on the same review. A **claim** is advisory: "Anna is reviewing
`Kunden/2026/Hochzeit Müller` since 14:02", with a heartbeat every sync. Start
Review on a folder writes it, End Review removes it; a claim not refreshed for
five minutes has lapsed (the Mac slept or crashed). A folder claimed by someone
else shows who has it, and Take Over is one explicit click. Nothing is locked:
the merge rules keep the data consistent anyway, the claim keeps people out of
each other's way.

## Where the code lives

| Piece | Target |
|---|---|
| Wire vocabulary: `TeamOperation`, `TeamValue`, `TeamField`, `TeamFileRef`, `TeamStamp`/`TeamClock`, `TeamPath` canonicalisation, `TeamClaim`, `TeamPresence` | `MirumeCore` (`Team/`) |
| The folder: layout, segments, roots, devices, claims, editing, LUT blobs | `MirumeTeam` (Core-only, no DB — the part a cross-platform client reimplements first) |
| Tables and triggers, the converter, applying per field, parking, seeding, the sidecar writer rule | `MirumeDB` (`LibraryDatabase+Team.swift`, migration `v22.team`) |
| The sync loop: convert, flush, read, apply, heartbeat, claims, editing, LUTs | `MirumeCoordinator` (`TeamSync`) |
| Settings ▸ Team, sidebar Start/End Review, the claim banner, the edit panel's notice | the app (`TeamService`, `TeamEditNotice`) |

## Cross-platform

A rewrite for Windows and Linux is planned. Everything in the folder is plain
JSON with `/` paths in NFC and a specified hash, so a second client reads and
writes the same team. The format carries `"v": 1` on every line and in
`team.json`; a client meeting a higher version reads nothing it does not
understand and says so.

## Where it is in the app

- **Settings ▸ Team**: create or join (the folder picker shows hidden folders),
  your name, the team folder and its status (synced, offline with N waiting,
  N waiting for pictures not here, skipped lines from a newer Mirume), shared
  folders with *Locate…*/*Change…* (checked against what the team names under
  them), people with last seen, reviews in progress, *Read Again*, *Leave Team…*.
- **Sidebar**, on a source or folder row inside a shared folder: *Start Review*,
  *End Review*, *Take Over Review from …*; a person badge on rows under review.
- **Above the grid**: a band when the folder shown is under a colleague's review.
- **Edit panel**: *"Anna is editing this photo too"* while a colleague has the
  same picture open in Develop (`TeamService.editingElsewhere`, fed by the
  window edit leases).
- A pass runs every 10 s (`TeamService.interval`). Colleagues' changes reach
  every grid through the database's own observation.

## Not built

Compaction of old segments, a members/activity view beyond Settings, conflict
display ("Anna changed this after you"), a per-Mac check that every member has
the same sidecar settings.
