import Foundation
import GRDB
import MirumeCore

/// One file in a set of identical ones.
public struct DuplicateFile: Sendable, Hashable, Identifiable {
    public var id: FileID
    public var url: URL
    public var filename: String
    public var size: Int64
    public var kind: MediaKind
    public var rating: Rating
    /// When the library first saw this copy. The tiebreak for which one to
    /// keep, when nothing better distinguishes them.
    public var firstSeenAt: Date
    public var rootID: RootID
    public var volumeID: VolumeID
    /// True when a hash has been computed for it.
    public var isHashed: Bool
}

/// Files the library believes are byte-for-byte the same.
///
/// **"The same" here means the sampled content key**, which is the file's
/// exact byte length together with a digest of its first mebibyte and last
/// 256 kibibytes — not a comparison of every byte. That is the identity this
/// whole app runs on, and over a network share reading two files end to end
/// to confirm what 1.25 MiB and an exact size already agree on would cost more
/// than the answer is worth. It is not a proof, and the UI should not claim it
/// is one.
public struct DuplicateGroup: Sendable, Hashable, Identifiable {
    public var id: String
    public var files: [DuplicateFile]

    /// Which copy to keep, absent an opinion from the user.
    ///
    /// A copy somebody has rated has work invested in it that the others do
    /// not; beyond that the one the library saw first is the likeliest
    /// original, the others being the copies made from it.
    public var suggestedKeep: FileID? {
        let rated = files.filter { $0.rating.stars != nil || $0.rating.isRejected }
        if rated.count == 1 { return rated[0].id }
        return (rated.isEmpty ? files : rated).min { $0.firstSeenAt < $1.firstSeenAt }?.id
    }

    /// What removing every copy but one would reclaim, if the user then
    /// deleted those files themselves.
    public var redundantBytes: Int64 {
        guard let first = files.first else { return 0 }
        return first.size * Int64(max(0, files.count - 1))
    }
}

extension LibraryDatabase {
    /// Only displayable media, and only what is actually there. A companion
    /// file duplicated across two cards is not something anybody wants a
    /// report about, and a missing file cannot be compared to anything.
    private static let duplicateKinds = "'photo', 'raw', 'video'"

    /// Files that share a byte length with at least one other and have no
    /// content hash yet.
    ///
    /// The size collision is what makes this affordable. Two different
    /// photographs essentially never come out the same number of bytes, so
    /// this narrows a library of tens of thousands to the handful that are
    /// either genuine copies or a coincidence — and only those get read. A
    /// hash over the whole library would be the same 1.25 MiB per file that
    /// makes a first NAS scan slow, spent for nothing on every file that has
    /// no twin.
    ///
    /// They exist unhashed because identity on a volume with working
    /// persistent identifiers never needs a hash: an unrecognised inode there
    /// really is a new file, and reading it to prove that would be waste. The
    /// consequence is that a library imported from a local disk has no hashes
    /// at all, which is exactly the library that then wants this feature.
    public func unhashedDuplicateCandidates() async throws -> [DuplicateFile] {
        try await pool.read { db in
            try Self.duplicateFiles(
                db,
                predicate: """
                    f.content_hash IS NULL
                    AND f.size IN (
                        SELECT size FROM file
                        WHERE missing_since IS NULL AND size > 0
                          AND kind IN (\(Self.duplicateKinds))
                        GROUP BY size HAVING COUNT(*) > 1
                    )
                    """,
                order: "f.size, f.first_seen_at"
            ).map(\.1)
        }
    }

    /// Every set of two or more files sharing a content key.
    public func duplicateGroups() async throws -> [DuplicateGroup] {
        let files = try await pool.read { db in
            try Self.duplicateFiles(
                db,
                predicate: """
                    f.content_hash IS NOT NULL
                    AND (f.hash_algo_version, f.content_hash) IN (
                        SELECT hash_algo_version, content_hash FROM file
                        WHERE missing_since IS NULL AND content_hash IS NOT NULL
                          AND kind IN (\(Self.duplicateKinds))
                        GROUP BY hash_algo_version, content_hash HAVING COUNT(*) > 1
                    )
                    """,
                order: "f.hash_algo_version, f.content_hash, f.first_seen_at",
                includeGroupKey: true
            )
        }

        var groups: [String: [DuplicateFile]] = [:]
        var order: [String] = []
        for (key, file) in files {
            if groups[key] == nil { order.append(key) }
            groups[key, default: []].append(file)
        }
        // A group of one is not a group: its twin may have been removed since
        // the hashes were written.
        return order.compactMap { key in
            guard let files = groups[key], files.count > 1 else { return nil }
            return DuplicateGroup(id: key, files: files)
        }
    }

    /// Records digests computed outside this module, for rows that had none.
    ///
    /// Only fills a gap, never overwrites: a row that already carries a hash
    /// was given it by identity matching, which knows more about when it is
    /// still valid than this does.
    public func storeContentKeys(_ keys: [FileID: ContentKey]) async throws {
        guard !keys.isEmpty else { return }
        try await pool.write { db in
            let statement = try db.cachedStatement(sql: """
                UPDATE file SET content_hash = ?, hash_algo_version = ?
                WHERE id = ? AND content_hash IS NULL
                """)
            for (id, key) in keys {
                try statement.execute(arguments: [key.digest, key.algorithm.rawValue, id])
            }
        }
    }

    private static func duplicateFiles(
        _ db: Database,
        predicate: String,
        order: String,
        includeGroupKey: Bool = false
    ) throws -> [(String, DuplicateFile)] {
        let rows = try Row.fetchAll(db, sql: """
            SELECT f.id AS id, rt.id AS root_id, f.volume_id AS volume_id,
                   f.relative_path AS relative_path, f.filename AS filename,
                   f.size AS size, f.kind AS kind, f.first_seen_at AS first_seen_at,
                   f.content_hash AS content_hash, f.hash_algo_version AS hash_algo_version,
                   rt.path AS root_path,
                   r.stars AS stars, r.is_rejected AS is_rejected, r.label AS label
            FROM file f
            JOIN root rt ON rt.key = f.root_key
            LEFT JOIN rating r ON r.file_key = f.key
            WHERE f.missing_since IS NULL AND f.size > 0
              AND f.kind IN (\(duplicateKinds))
              AND \(predicate)
            ORDER BY \(order)
            """)

        return rows.compactMap { row in
            guard let id: FileID = row["id"],
                  let rootID: RootID = row["root_id"],
                  let volumeID: VolumeID = row["volume_id"],
                  let relativePath: String = row["relative_path"],
                  let filename: String = row["filename"],
                  let rootPath: String = row["root_path"],
                  let kind: MediaKind = row["kind"]
            else { return nil }
            let digest: Data? = row["content_hash"]
            let file = DuplicateFile(
                id: id,
                url: URL(fileURLWithPath: rootPath).appending(path: relativePath),
                filename: filename,
                size: row["size"] ?? 0,
                kind: kind,
                rating: Rating(
                    stars: row["stars"],
                    isRejected: row["is_rejected"] ?? false,
                    label: row["label"]
                ),
                firstSeenAt: Date(timeIntervalSince1970: row["first_seen_at"] ?? 0),
                rootID: rootID,
                volumeID: volumeID,
                isHashed: digest != nil
            )
            guard includeGroupKey else { return ("", file) }
            let version: Int = row["hash_algo_version"] ?? 0
            let key = "\(version)-" + (digest?.map { String(format: "%02x", $0) }.joined() ?? "")
            return (key, file)
        }
    }
}
