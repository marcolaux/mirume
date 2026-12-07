import Foundation
import GRDB
import MirumeCore

/// How strongly a candidate file is believed to be a missing file.
public enum RelinkEvidence: Int, Sendable, Hashable, Comparable, Codable {
    /// Same name, different size — or a size we could not compare. Offer it;
    /// never apply it without the user looking.
    case filenameOnly = 0
    /// Same name and same byte count, somewhere under the chosen folder.
    /// Strong enough to apply in bulk: a coincidence needs both to collide.
    case filenameAndSize = 1
    /// Same path *relative to the root* and same size. This is what a moved or
    /// renamed folder looks like, and it is as close to certain as relinking gets.
    case relativePathAndSize = 2

    public static func < (a: RelinkEvidence, b: RelinkEvidence) -> Bool { a.rawValue < b.rawValue }
}

public struct RelinkMatch: Sendable, Hashable {
    public var fileID: FileID
    public var previousRelativePath: String
    /// Where the file now sits, relative to the chosen folder.
    public var newRelativePath: String
    public var evidence: RelinkEvidence
    /// The observation this match came from, so applying it can refresh the
    /// identity columns as well as the location. Its `rootID` is whatever the
    /// scan of the candidate folder used and is ignored on apply.
    public var candidate: ObservedFile
}

/// What relinking a root to a chosen folder would do, before doing any of it.
public struct RelinkAssessment: Sendable {
    public var rootID: RootID
    public var candidatePath: String
    public var candidateVolumeID: VolumeID
    public var matches: [RelinkMatch]
    public var unmatched: [FileID]
    public var totalMissing: Int

    /// Fraction of the root's missing files this folder accounts for.
    ///
    /// The UI's decision, not this module's: high coverage is the "you found
    /// it" case and can be applied with a single confirmation, while low
    /// coverage usually means the user picked the wrong folder and deserves to
    /// be told so rather than half-relinked.
    public var coverage: Double {
        totalMissing == 0 ? 0 : Double(matches.count) / Double(totalMissing)
    }
}

public struct RelinkReport: Sendable, Hashable {
    public var rootID: RootID
    public var relinked: [FileID]
    public var stillMissing: [FileID]
    /// Matches skipped because another file already occupies the target
    /// location. Rare, and better surfaced than silently dropped.
    public var blockedByCollision: [FileID]
}

extension LibraryDatabase {
    /// Works out what a chosen folder would relink, without changing anything.
    ///
    /// This is the "locate folder" flow, and it does the whole subtree at once
    /// rather than one file at a time. Because files store
    /// `(rootID, relativePath)` rather than absolute paths, a folder that moved
    /// wholesale is a single root row rewrite and every file under it follows —
    /// which is why this can be better than Lightroom's, where the user
    /// re-points files by hand.
    ///
    /// - Parameter candidates: the contents of the folder the user chose, as
    ///   observed by a scan, with paths relative to that folder.
    public func assessRelink(
        root rootID: RootID,
        candidatePath: String,
        candidateVolumeID: VolumeID,
        candidates: [ObservedFile]
    ) async throws -> RelinkAssessment {
        struct Pending {
            var fileID: FileID
            var relativePath: String
            var filenameLower: String
            var size: Int64
        }
        // Built inside the closure: `Row` is not `Sendable` and cannot cross
        // the await.
        let pending: [Pending] = try await pool.read { db in
            try Row.fetchAll(
                db,
                sql: """
                    SELECT id, relative_path, filename_lower, size FROM file
                    WHERE root_key = (SELECT key FROM root WHERE id = ?) AND missing_since IS NOT NULL
                    """,
                arguments: [rootID]
            ).compactMap { row in
                guard
                    let id: FileID = row["id"],
                    let path: String = row["relative_path"],
                    let name: String = row["filename_lower"]
                else { return nil }
                return Pending(fileID: id, relativePath: path, filenameLower: name, size: row["size"] ?? 0)
            }
        }

        var byPath: [String: [Int]] = [:]
        var byNameAndSize: [String: [Int]] = [:]
        var byName: [String: [Int]] = [:]
        for (index, candidate) in candidates.enumerated() {
            byPath[candidate.relativePath, default: []].append(index)
            let name = candidate.filename.lowercased()
            byNameAndSize["\(name)|\(candidate.size)", default: []].append(index)
            byName[name, default: []].append(index)
        }

        // Strongest evidence first, consuming candidates as it goes. Without the
        // consumption step two missing files that share a name and size would
        // both claim the same candidate, and one of them would be "relinked" to
        // the other's file.
        var consumed = Set<Int>()
        var matches: [FileID: RelinkMatch] = [:]

        func claim(_ index: Int, for item: Pending, evidence: RelinkEvidence) {
            consumed.insert(index)
            matches[item.fileID] = RelinkMatch(
                fileID: item.fileID,
                previousRelativePath: item.relativePath,
                newRelativePath: candidates[index].relativePath,
                evidence: evidence,
                candidate: candidates[index]
            )
        }

        for item in pending {
            guard let index = byPath[item.relativePath]?.first(where: {
                !consumed.contains($0) && candidates[$0].size == item.size
            }) else { continue }
            claim(index, for: item, evidence: .relativePathAndSize)
        }

        for item in pending where matches[item.fileID] == nil {
            guard let index = byNameAndSize["\(item.filenameLower)|\(item.size)"]?
                .first(where: { !consumed.contains($0) }) else { continue }
            claim(index, for: item, evidence: .filenameAndSize)
        }

        for item in pending where matches[item.fileID] == nil {
            guard let index = byName[item.filenameLower]?.first(where: { !consumed.contains($0) }) else { continue }
            claim(index, for: item, evidence: .filenameOnly)
        }

        return RelinkAssessment(
            rootID: rootID,
            candidatePath: candidatePath,
            candidateVolumeID: candidateVolumeID,
            matches: pending.compactMap { matches[$0.fileID] },
            unmatched: pending.filter { matches[$0.fileID] == nil }.map(\.fileID),
            totalMissing: pending.count
        )
    }

    /// Applies an assessment: repoints the root, moves the matched files back to
    /// present, and leaves everything else missing.
    ///
    /// - Parameter minimumEvidence: matches weaker than this are ignored.
    ///   Defaults to name-and-size, so a bulk relink never acts on name alone —
    ///   `IMG_0001.CR3` is the least distinctive filename in photography and two
    ///   cameras will happily produce a hundred of them.
    @discardableResult
    public func applyRelink(
        _ assessment: RelinkAssessment,
        minimumEvidence: RelinkEvidence = .filenameAndSize
    ) async throws -> RelinkReport {
        let applicable = assessment.matches.filter { $0.evidence >= minimumEvidence }
        let rejected = assessment.matches.filter { $0.evidence < minimumEvidence }.map(\.fileID)
        let normalizedPath = Self.normalizedRootPath(assessment.candidatePath)
        let timestamp = clock()

        return try await pool.write { db in
            // The root itself moves. This is the step that makes a wholesale
            // folder move nearly free: every file whose relative path is
            // unchanged is already correct once this row is.
            try db.execute(
                sql: "UPDATE root SET path = ?, volume_id = ? WHERE id = ?",
                arguments: [normalizedPath, assessment.candidateVolumeID, assessment.rootID]
            )
            let rootKey = try Self.requireRootKey(assessment.rootID, in: db)

            var relinked: [FileID] = []
            var blocked: [FileID] = []

            for match in applicable {
                // (root_key, relative_path) is unique. A collision means a file
                // that is *not* missing already sits where this one would land,
                // so relinking would be claiming someone else's location.
                let occupant = try FileID.fetchOne(
                    db,
                    sql: "SELECT id FROM file WHERE root_key = ? AND relative_path = ?",
                    arguments: [rootKey, match.newRelativePath]
                )
                if let occupant, occupant != match.fileID {
                    blocked.append(match.fileID)
                    continue
                }

                // By `id`, spelled out: `key: match.fileID` would bind the UUID
                // against the integer primary key, find nothing, and skip silently.
                guard var record = try FileRecord.fetchOne(db, key: ["id": match.fileID]) else { continue }
                var observed = match.candidate
                observed.rootID = assessment.rootID
                record.apply(observed, rootKey: rootKey, now: timestamp)
                try record.update(db)
                relinked.append(match.fileID)
            }

            let stillMissing = assessment.unmatched + rejected + blocked
            return RelinkReport(
                rootID: assessment.rootID,
                relinked: relinked,
                stillMissing: stillMissing,
                blockedByCollision: blocked
            )
        }
    }

    /// Every root that currently has missing files, for driving the relink UI.
    public func rootsWithMissingFiles() async throws -> [RootID: Int] {
        try await pool.read { db in
            var result: [RootID: Int] = [:]
            for row in try Row.fetchAll(
                db,
                sql: """
                    SELECT r.id AS root_id, COUNT(*) AS n FROM file f
                    JOIN root r ON r.key = f.root_key
                    WHERE f.missing_since IS NOT NULL GROUP BY f.root_key
                    """
            ) {
                if let rootID: RootID = row["root_id"] { result[rootID] = row["n"] ?? 0 }
            }
            return result
        }
    }
}
