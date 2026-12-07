import Foundation
import GRDB
import MirumeCore

/// Whether a volume is currently mounted.
///
/// Answered by the caller, not by this module: deciding it requires touching
/// the filesystem, and nothing here does. Making it an explicit parameter is
/// the point — the check cannot be forgotten if it cannot be omitted.
public enum VolumeState: Sendable, Hashable {
    case mounted
    case unmounted
}

/// What a scan of one root actually saw.
public struct RootScanOutcome: Sendable, Hashable {
    public var rootID: RootID
    public var volumeID: VolumeID
    /// Every file identity the scan observed.
    public var observed: Set<FileID>
    /// Whether the scan enumerated the entire root without being cancelled or
    /// hitting an error it could not recover from.
    ///
    /// Load-bearing. Absence is only evidence when the search was exhaustive:
    /// treating a cancelled scan as authoritative would mark every file it had
    /// not reached yet as missing, which for a scan cancelled two seconds in is
    /// most of the library.
    public var isComplete: Bool

    public init(rootID: RootID, volumeID: VolumeID, observed: Set<FileID>, isComplete: Bool) {
        self.rootID = rootID
        self.volumeID = volumeID
        self.observed = observed
        self.isComplete = isComplete
    }
}

public struct ReconciliationReport: Sendable, Hashable {
    public var rootID: RootID
    public var markedMissing: [FileID]
    /// Non-nil when nothing was marked, and why.
    public var skipped: SkipReason?

    public enum SkipReason: Sendable, Hashable {
        /// The volume is not mounted. Its files are offline, not missing.
        case volumeUnmounted
        /// The scan did not finish, so what it did not see proves nothing.
        case scanIncomplete
    }
}

extension LibraryDatabase {
    /// Reconciles a root against what a scan saw, marking files it did not find.
    ///
    /// The two guards are the whole point of this method existing rather than
    /// callers doing the diff themselves.
    ///
    /// **An unmounted volume is not a set of missing files.** This is the
    /// classic Lightroom failure: a disconnected NAS produces thousands of false
    /// missing-file alarms and a destructive-feeling relink prompt for a user
    /// who has done nothing wrong. Their files are fine; the drive is asleep.
    ///
    /// **An incomplete scan is not evidence of absence either.** A scan the user
    /// cancelled, or one that stopped on an I/O error, has not looked
    /// everywhere — and marking everything it failed to reach would be the same
    /// panic from a different cause.
    ///
    /// Rows are marked, never deleted. Membership survives, ratings survive, and
    /// the file reappears intact when it comes back.
    @discardableResult
    public func reconcile(
        _ outcome: RootScanOutcome,
        volumeState: VolumeState
    ) async throws -> ReconciliationReport {
        guard volumeState == .mounted else {
            return ReconciliationReport(rootID: outcome.rootID, markedMissing: [], skipped: .volumeUnmounted)
        }
        guard outcome.isComplete else {
            return ReconciliationReport(rootID: outcome.rootID, markedMissing: [], skipped: .scanIncomplete)
        }

        let timestamp = clock().timeIntervalSince1970
        let vanished = try await pool.write { db -> [FileID] in
            // Both guards above have passed, which is precisely the event
            // `last_scanned_at` records: the whole of this root, seen on a
            // mounted volume. Stamped before the early return below, because a
            // scan that found nothing missing is still a scan.
            try db.execute(
                sql: "UPDATE root SET last_scanned_at = ? WHERE id = ?",
                arguments: [timestamp, outcome.rootID]
            )

            let present = try FileID.fetchAll(
                db,
                sql: "SELECT id FROM file WHERE root_key = (SELECT key FROM root WHERE id = ?) AND missing_since IS NULL",
                arguments: [outcome.rootID]
            )
            let vanished = present.filter { !outcome.observed.contains($0) }
            guard !vanished.isEmpty else { return [] }
            try db.execute(
                sql: """
                    UPDATE file SET missing_since = ?
                    WHERE id IN (\(databaseQuestionMarks(count: vanished.count)))
                    """,
                arguments: StatementArguments([timestamp.databaseValue] + vanished.map { $0.databaseValue })
            )
            return vanished
        }

        return ReconciliationReport(rootID: outcome.rootID, markedMissing: vanished, skipped: nil)
    }

    /// Marks specific files gone — for a filesystem event naming a deletion,
    /// rather than a full scan.
    ///
    /// Files on a volume not listed in `volumesConfirmedMounted` are ignored and
    /// returned as skipped, for the same reason `reconcile` refuses: a delete
    /// event cannot be trusted about a volume that has gone away underneath us.
    @discardableResult
    public func markFilesDeleted(
        _ ids: [FileID],
        volumesConfirmedMounted: Set<VolumeID>
    ) async throws -> (marked: [FileID], skipped: [FileID]) {
        guard !ids.isEmpty else { return ([], []) }
        let timestamp = clock().timeIntervalSince1970
        return try await pool.write { db in
            var marked: [FileID] = []
            var skipped: [FileID] = []
            for id in ids {
                let volume = try VolumeID.fetchOne(
                    db,
                    sql: "SELECT volume_id FROM file WHERE id = ?",
                    arguments: [id]
                )
                guard let volume, volumesConfirmedMounted.contains(volume) else {
                    skipped.append(id)
                    continue
                }
                marked.append(id)
            }
            if !marked.isEmpty {
                try db.execute(
                    sql: """
                        UPDATE file SET missing_since = ?
                        WHERE id IN (\(databaseQuestionMarks(count: marked.count))) AND missing_since IS NULL
                        """,
                    arguments: StatementArguments([timestamp.databaseValue] + marked.map { $0.databaseValue })
                )
            }
            return (marked, skipped)
        }
    }
}
