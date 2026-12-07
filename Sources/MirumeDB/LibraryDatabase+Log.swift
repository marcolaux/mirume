import Foundation
import GRDB
import MirumeCore

// What we know about a clip's gamma, and what the user has told us about a
// camera body. Both are stored once and read back forever — detection costs a
// sidecar read or a poster-frame decode, which on a NAS is a network round trip
// per clip.

/// What we concluded about one clip, **including the conclusion that it is not
/// log**.
///
/// That second case is why this exists rather than a bare `LogDetection?`.
/// "Ordinary Rec.709 footage" and "nobody has looked yet" are different states
/// that a nil detection cannot tell apart, and conflating them means every
/// launch re-examines every ordinary clip in the library, forever.
///
/// A third state — "looked, could not tell" — is deliberately *not* storable.
/// An inconclusive answer is not worth freezing: the poster frame may not have
/// decoded because the volume was away, and a later tier or a later build
/// deserves the chance to answer properly. Store what you concluded, re-run
/// what you could not.
public enum LogAssessment: Sendable, Hashable {
    case log(LogDetection)
    /// Looked, and it is not log. The origin records *how* we established that,
    /// which is what lets `userPerClip` outrank a later automatic pass.
    case notLog(origin: LogProfileOrigin, confidence: LogConfidence)

    /// The profile to correct with, or nil when there is nothing to correct.
    public var profile: LogProfile? {
        if case let .log(detection) = self { return detection.profile }
        return nil
    }

    public var detection: LogDetection? {
        if case let .log(detection) = self { return detection }
        return nil
    }

    public var origin: LogProfileOrigin {
        switch self {
        case let .log(detection): return detection.origin
        case let .notLog(origin, _): return origin
        }
    }

    public var confidence: LogConfidence {
        switch self {
        case let .log(detection): return detection.confidence
        case let .notLog(_, confidence): return confidence
        }
    }

    /// A choice the user made by hand, which no automatic pass may overwrite.
    public var isUserSpecified: Bool {
        origin == .userPerClip || origin == .userPerCameraModel
    }
}

/// What the user has declared about one camera body, globally.
public struct CameraLogOverride: Sendable, Hashable {
    public var cameraModel: String
    public var cameraMake: String?
    /// Nil means the user declared this body **not** log — an answer, not an
    /// absence. No row at all is the absence.
    public var profile: LogProfile?
    public var updatedAt: Date
}

// MARK: - Per clip

extension LibraryDatabase {
    /// Records what automatic detection concluded about a clip.
    ///
    /// **Never overwrites a choice the user made by hand**, per clip or per
    /// camera model. Pass B, a later tier, and a re-scan can all call this
    /// freely; the user's answer survives all of them.
    public func recordLogAssessment(_ assessment: LogAssessment, for fileID: FileID) async throws {
        try await recordLogAssessments([(fileID, assessment)])
    }

    /// Several automatic conclusions in one transaction — the scan's form,
    /// for the same reason `storeMetadata` has a batch form.
    public func recordLogAssessments(_ batch: [(fileID: FileID, assessment: LogAssessment)]) async throws {
        guard !batch.isEmpty else { return }
        let timestamp = clock()
        try await pool.write { db in
            for (fileID, assessment) in batch {
                try Self.storeAssessment(assessment, for: fileID, at: timestamp, overridingUser: false, in: db)
            }
        }
    }

    /// Records the user's own choice for one clip. Always wins, and survives
    /// Pass B running again.
    public func setLogAssessment(_ assessment: LogAssessment, for fileID: FileID) async throws {
        let timestamp = clock()
        try await pool.write { db in
            try Self.storeAssessment(assessment, for: fileID, at: timestamp, overridingUser: true, in: db)
        }
    }

    /// What we have concluded about these clips.
    ///
    /// The bulk read for a grid page. **An absent key means nobody has looked**;
    /// a `.notLog` value means somebody has. Read it before detecting, and
    /// ordinary footage is examined once in the life of the library.
    ///
    /// Unlike `metadata(for:)` this does not require a valid Pass B row: a
    /// gamma conclusion survives the file's metadata going stale, because it
    /// describes the clip's encoding rather than the metadata we cached.
    public func logAssessments(for ids: [FileID]) async throws -> [FileID: LogAssessment] {
        guard !ids.isEmpty else { return [:] }
        return try await pool.read { db in
            let rows = try Row.fetchAll(
                db,
                sql: """
                    SELECT f.id AS file_uuid, l.* FROM file f JOIN log_detection l ON l.file_key = f.key
                    WHERE f.id IN (\(databaseQuestionMarks(count: ids.count)))
                    """,
                arguments: StatementArguments(ids.map { $0.databaseValue })
            )
            var result: [FileID: LogAssessment] = [:]
            for row in rows {
                guard let id: FileID = row["file_uuid"], result[id] == nil else { continue }
                result[id] = try LogDetectionRecord(row: row).assessment
            }
            return result
        }
    }

    public func logAssessment(for fileID: FileID) async throws -> LogAssessment? {
        try await logAssessments(for: [fileID])[fileID]
    }

    /// Removes what we hold about one clip, returning it to the layer below:
    /// the camera override if the body has one, automatic detection otherwise.
    ///
    /// The twin of `clearCameraLogOverride`, and needed for the same reason.
    /// A clip carrying its own `userPerClip` answer is immune to a later
    /// camera-wide choice — correctly, since the clip is the more specific
    /// statement — but invisibly so, and the way out cannot be an overwrite.
    /// Writing a non-user assessment only returns the clip to automatic if
    /// detection has something storable to say; when it comes back inconclusive
    /// the stale user row survives and the clip stays immune, which is the
    /// thing being fixed. Setting a value asserts an answer; removing the row
    /// declines to.
    ///
    /// The next thumbnail miss re-detects, unless a camera override answers
    /// first — which, for the "use the camera's setting instead" menu item this
    /// exists for, it does by definition.
    public func clearLogAssessment(for fileID: FileID) async throws {
        try await pool.write { db in
            try db.execute(
                sql: "DELETE FROM log_detection WHERE file_key = (SELECT key FROM file WHERE id = ?)",
                arguments: [fileID]
            )
        }
    }

    /// - Parameter overridingUser: false for automatic detection, which must
    ///   never clobber a choice the user made by hand; true when the user is the
    ///   one making the change.
    static func storeAssessment(
        _ assessment: LogAssessment,
        for fileID: FileID,
        at timestamp: Date,
        overridingUser: Bool,
        in db: Database
    ) throws {
        let fileKey = try requireFileKey(fileID, in: db)
        let guardClause = overridingUser
            ? ""
            : "WHERE log_detection.origin NOT IN ('userPerClip', 'userPerCameraModel')"
        try db.execute(
            sql: """
                INSERT INTO log_detection (file_key, profile, confidence, origin, detected_at)
                VALUES (?, ?, ?, ?, ?)
                ON CONFLICT(file_key) DO UPDATE SET
                    profile = excluded.profile,
                    confidence = excluded.confidence,
                    origin = excluded.origin,
                    detected_at = excluded.detected_at
                \(guardClause)
                """,
            arguments: [
                fileKey, assessment.profile, assessment.confidence, assessment.origin,
                timestamp.timeIntervalSince1970,
            ]
        )
    }
}

// MARK: - Per camera model

extension LibraryDatabase {
    /// Remembers "every clip from this body is (or is not) this profile".
    ///
    /// A nil `profile` means the user said the body is *not* log — a real
    /// answer, distinct from having no row at all. Fixing one clip this way
    /// fixes the other four hundred from that camera, in every project,
    /// permanently.
    public func setCameraLogOverride(
        profile: LogProfile?,
        cameraModel: String,
        cameraMake: String? = nil
    ) async throws {
        let timestamp = clock().timeIntervalSince1970
        try await pool.write { db in
            try db.execute(
                sql: """
                    INSERT INTO camera_log_override (camera_model, camera_make, profile, updated_at)
                    VALUES (?, ?, ?, ?)
                    ON CONFLICT(camera_model) DO UPDATE SET
                        camera_make = COALESCE(excluded.camera_make, camera_log_override.camera_make),
                        profile = excluded.profile,
                        updated_at = excluded.updated_at
                    """,
                arguments: [cameraModel, cameraMake, profile, timestamp]
            )
        }
    }

    /// Every override, keyed by model. The value is nil for a body the user has
    /// declared not to be log.
    ///
    /// This is the one to call on the display path: there are tens of camera
    /// bodies and thousands of clips, so the whole map costs less than one
    /// lookup per visible cell.
    public func cameraLogOverrides() async throws -> [String: LogProfile?] {
        try await pool.read { db in
            let rows = try CameraLogOverrideRecord.fetchAll(db, sql: "SELECT * FROM camera_log_override")
            return Dictionary(rows.map { ($0.cameraModel, $0.profile) }, uniquingKeysWith: { first, _ in first })
        }
    }

    /// One body's override, for the inspector that is editing exactly one.
    /// Nil means nobody has said anything; a row with a nil `profile` means the
    /// user said this body is not log.
    public func cameraLogOverride(forCameraModel model: String) async throws -> CameraLogOverride? {
        try await pool.read { db in
            try CameraLogOverrideRecord
                .fetchOne(db, sql: "SELECT * FROM camera_log_override WHERE camera_model = ?", arguments: [model])
                .map {
                    CameraLogOverride(
                        cameraModel: $0.cameraModel,
                        cameraMake: $0.cameraMake,
                        profile: $0.profile,
                        updatedAt: $0.updatedAt
                    )
                }
        }
    }

    /// Removes an override entirely, returning the body to automatic detection.
    /// Distinct from setting a nil profile, which asserts "this body is not log".
    public func clearCameraLogOverride(forCameraModel model: String) async throws {
        try await pool.write { db in
            try db.execute(sql: "DELETE FROM camera_log_override WHERE camera_model = ?", arguments: [model])
        }
    }
}
