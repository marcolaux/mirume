import Foundation
import GRDB
import MirumeCore

/// A row of `log_detection`: what we concluded about one clip's log gamma.
///
/// Separate from `file_metadata` on purpose — see the note there. Detection is
/// computed once ever per file, and a user override replaces it in place
/// without invalidating anything Pass B produced.
struct LogDetectionRecord: LibraryRecord, Hashable {
    static let databaseTableName = "log_detection"

    var fileKey: Int64
    /// Nullable, and the null is load-bearing: it records "we looked and it is
    /// not log", which is the answer that stops ordinary footage being
    /// re-examined on every launch. See `LogAssessment`.
    var profile: LogProfile?
    var confidence: LogConfidence
    var origin: LogProfileOrigin
    var detectedAt: Date

    enum CodingKeys: String, CodingKey {
        case fileKey = "file_key"
        case profile
        case confidence
        case origin
        case detectedAt = "detected_at"
    }

    init(fileKey: Int64, assessment: LogAssessment, detectedAt: Date) {
        self.fileKey = fileKey
        self.profile = assessment.profile
        self.confidence = assessment.confidence
        self.origin = assessment.origin
        self.detectedAt = detectedAt
    }

    var assessment: LogAssessment {
        guard let profile else { return .notLog(origin: origin, confidence: confidence) }
        return .log(LogDetection(profile: profile, confidence: confidence, origin: origin))
    }

    /// The positive detection only. Nil for a stored "not log".
    var detection: LogDetection? { assessment.detection }
}

/// A row of `camera_log_override`: "every clip from this body is (or is not)
/// this profile."
///
/// Keyed on camera model because that is the choice the user actually makes.
/// Correcting one clip corrects the other four hundred from that camera, in
/// every project, permanently.
struct CameraLogOverrideRecord: LibraryRecord, Hashable {
    static let databaseTableName = "camera_log_override"

    var cameraModel: String
    var cameraMake: String?
    /// A nil profile is a real answer, not a missing one: it records "this body
    /// is not log, stop guessing" — the correction a user makes after a Rec.709
    /// clip was auto-detected. An absent row means nobody has said anything.
    var profile: LogProfile?
    var updatedAt: Date

    enum CodingKeys: String, CodingKey {
        case cameraModel = "camera_model"
        case cameraMake = "camera_make"
        case profile
        case updatedAt = "updated_at"
    }
}
