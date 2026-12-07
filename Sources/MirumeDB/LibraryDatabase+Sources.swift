import Foundation
import GRDB
import MirumeCore

// The sidebar's Sources section: which folders this library holds, independent
// of any scan. Read from the local database, so the list survives relaunch and
// is complete with every volume unplugged.

/// One row of the Sources section: a folder the user dropped in, the volume it
/// lives on, and what the library holds for it.
///
/// Note what is absent, for the same reason the `volume` table has no
/// `is_mounted` column: **no mount state**. Mount state is live, and a copy of
/// it goes stale the instant the NAS is unplugged — so this row carries the
/// volume's identity and mount point and leaves the question to the caller,
/// who can answer it from the filesystem. `isOffline(mountedVolumes:)` is the
/// intended join.
public struct LibrarySource: Sendable, Hashable, Identifiable {
    public var id: RootID
    /// The folder itself, as of the last successful resolve — `root.path`,
    /// which a relink rewrites.
    public var url: URL
    /// Never empty: the stored display name, falling back to the folder's last
    /// path component.
    public var displayName: String
    public var volume: SourceVolume
    /// When the user added this folder. Survives rescans and relinks; it is
    /// theirs, not a scan artefact.
    public var addedAt: Date
    /// When a *complete* scan of this root last finished — nil until one has,
    /// which includes every root added before the app started recording it.
    /// Stamped by `reconcile(_:volumeState:)` and `markRootScanned(_:at:)`,
    /// never by a cancelled or partial scan.
    public var lastScannedAt: Date?
    /// Media files the library holds beneath this root: photos, RAW and video,
    /// never companions (`.xmp`, `.lrv`, `.thm`), and including files currently
    /// marked missing.
    ///
    /// This is the root's *total*, which is what a Sources row shows before any
    /// filtering. The filter-aware number — the one that has to agree with the
    /// grid when a rating or type filter is on — is `counts(for:).byRoot`.
    public var fileCount: Int
    /// Files observed gone while the volume was mounted.
    ///
    /// **Meaningless while the volume is unmounted**, where it is simply the
    /// last thing we knew. An offline source badges `offline` and shows no
    /// missing count: absence is only evidence when we could actually look.
    public var missingCount: Int

    /// The `offline` badge, decided against mount state the caller has just
    /// established — from `VolumeProbe`, a volume registry, or a stat of
    /// `volume.mountPoint`.
    public func isOffline(mountedVolumes: Set<VolumeID>) -> Bool {
        !mountedVolumes.contains(volume.id)
    }
}

/// The volume a source lives on, as last seen.
///
/// `mountPoint` and `isLocal` come along so a caller deciding mount state does
/// not need a second query to find out what to check.
public struct SourceVolume: Sendable, Hashable, Identifiable {
    public var id: VolumeID
    /// Where the volume was mounted when we last saw it. Where to look to find
    /// out whether it is mounted now — not proof that it is.
    public var mountPoint: URL
    public var name: String?
    /// False for network volumes, which is what makes a source worth badging
    /// offline rather than treating as data loss.
    public var isLocal: Bool
    /// A camera card. Stored, unlike mount state, because it has to hold while
    /// the card is ejected.
    public var isCard: Bool = false
}

extension LibraryDatabase {
    /// Every source in the library, oldest first.
    ///
    /// Roots with no files yet are included — a folder mid-scan is a source the
    /// moment it is dropped, and a sidebar that waits for the first batch would
    /// flicker its rows in.
    public func sources() async throws -> [LibrarySource] {
        try await pool.read { db in try Self.fetchSources(in: db) }
    }

    /// A live view of the same list. Emits immediately, then again as roots are
    /// added and as their counts change during a scan — which is what keeps the
    /// section correct without the sidebar having to listen to scan events.
    public func observeSources() -> AsyncValueObservation<[LibrarySource]> {
        ValueObservation
            // Constant region: fetched on a reader and coalesced, rather than
            // a GROUP BY over the whole file table inside the writer's queue
            // after every scan commit. See `observeItems`.
            .trackingConstantRegion { db in try Self.fetchSources(in: db) }
            .values(in: pool)
    }

    /// Records that a complete scan of this root finished.
    ///
    /// Separate from `reconcile`, which stamps it too: a caller that scans
    /// without reconciling still has an honest answer to "when did we last see
    /// all of this?". Only ever call it for a scan that enumerated the whole
    /// root — the field's only use is telling the user how current the library
    /// is, and a partial scan would overstate that.
    public func markRootScanned(_ rootID: RootID, at date: Date? = nil) async throws {
        let timestamp = (date ?? clock()).timeIntervalSince1970
        try await pool.write { db in
            try db.execute(
                sql: "UPDATE root SET last_scanned_at = ? WHERE id = ?",
                arguments: [timestamp, rootID]
            )
        }
    }

    /// The join is inner on `volume` because `root.volume_id` is a NOT NULL
    /// foreign key — a root without its volume is a corrupt database, not a row
    /// worth rendering — and left on `file` so an empty root still appears.
    private static func fetchSources(in db: Database) throws -> [LibrarySource] {
        try Row.fetchAll(
            db,
            sql: """
                SELECT r.id AS id, r.path AS path, r.display_name AS display_name,
                       r.added_at AS added_at, r.last_scanned_at AS last_scanned_at,
                       v.id AS volume_id, v.mount_point AS mount_point,
                       v.name AS volume_name, v.is_local AS is_local, v.is_card AS is_card,
                       COUNT(f.key) AS file_count,
                       COALESCE(SUM(CASE WHEN f.missing_since IS NOT NULL THEN 1 ELSE 0 END), 0)
                           AS missing_count
                FROM root r
                JOIN volume v ON v.id = r.volume_id
                LEFT JOIN file f ON f.root_key = r.key AND f.kind IN ('photo', 'raw', 'video')
                GROUP BY r.key
                ORDER BY r.added_at, r.id
                """
        ).compactMap(source(from:))
    }

    private static func source(from row: Row) -> LibrarySource? {
        guard
            let id: RootID = row["id"],
            let path: String = row["path"],
            let volumeID: VolumeID = row["volume_id"],
            let mountPoint: String = row["mount_point"],
            let addedAt: Double = row["added_at"]
        else { return nil }

        let url = URL(filePath: path, directoryHint: .isDirectory)
        let storedName: String? = row["display_name"]
        return LibrarySource(
            id: id,
            url: url,
            displayName: storedName.flatMap { $0.isEmpty ? nil : $0 } ?? url.lastPathComponent,
            volume: SourceVolume(
                id: volumeID,
                mountPoint: URL(filePath: mountPoint, directoryHint: .isDirectory),
                name: row["volume_name"],
                isLocal: row["is_local"] ?? false,
                isCard: row["is_card"] ?? false
            ),
            addedAt: Date(timeIntervalSince1970: addedAt),
            lastScannedAt: (row["last_scanned_at"] as Double?).map(Date.init(timeIntervalSince1970:)),
            fileCount: row["file_count"] ?? 0,
            missingCount: row["missing_count"] ?? 0
        )
    }
}
