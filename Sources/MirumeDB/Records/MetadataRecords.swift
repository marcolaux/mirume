import Foundation
import GRDB
import MirumeCore

/// A row of `file_metadata`: everything Pass B read out of a file's header.
///
/// Entirely derived, and therefore disposable. The `source*` columns record the
/// state of the file this row was extracted from; a row whose source no longer
/// matches the current `file` row is stale and is filtered out at read time, so
/// a changed file needs no cache-busting delete — its metadata simply reads as
/// absent and Pass B runs again.
///
/// Log detection is deliberately *not* stored here even though it appears on
/// `FileMetadata`. It lives in `log_detection`, because a user's per-clip or
/// per-camera override changes it without re-reading the file — and if it
/// shared this row, re-running Pass B would silently overwrite the user's
/// explicit choice. The read path joins the two back together.
struct FileMetadataRecord: LibraryRecord, Hashable {
    static let databaseTableName = "file_metadata"

    var fileKey: Int64

    var captureDate: Date?
    var captureDateSource: CaptureDate.Source?
    var utcOffsetSeconds: Int?

    var cameraMake: String?
    var cameraModel: String?
    var lensModel: String?

    var pixelWidth: Int?
    var pixelHeight: Int?
    var orientation: Int?

    var iso: Int?
    var exposureTimeSeconds: Double?
    var fNumber: Double?
    var focalLengthMM: Double?

    var durationSeconds: Double?
    var frameRate: Double?
    var codecFourCC: String?
    var bitsPerComponent: Int?
    var isPlayable: Bool?

    var externalRating: Int?
    var externalLabel: String?

    var sourceSize: Int64
    var sourceModificationDate: Date?
    var sourceGenerationID: Data?
    var extractedAt: Date
    /// Who produced this row. See `MetadataOrigin`.
    var origin: MetadataOrigin

    enum CodingKeys: String, CodingKey {
        case fileKey = "file_key"
        case captureDate = "capture_date"
        case captureDateSource = "capture_date_source"
        case utcOffsetSeconds = "utc_offset_seconds"
        case cameraMake = "camera_make"
        case cameraModel = "camera_model"
        case lensModel = "lens_model"
        case pixelWidth = "pixel_width"
        case pixelHeight = "pixel_height"
        case orientation
        case iso
        case exposureTimeSeconds = "exposure_time_seconds"
        case fNumber = "f_number"
        case focalLengthMM = "focal_length_mm"
        case durationSeconds = "duration_seconds"
        case frameRate = "frame_rate"
        case codecFourCC = "codec_four_cc"
        case bitsPerComponent = "bits_per_component"
        case isPlayable = "is_playable"
        case externalRating = "external_rating"
        case externalLabel = "external_label"
        case sourceSize = "source_size"
        case sourceModificationDate = "source_modification_date"
        case sourceGenerationID = "source_generation_id"
        case extractedAt = "extracted_at"
        case origin
    }

    init(
        fileKey: Int64,
        metadata: FileMetadata,
        source: FileRecord,
        extractedAt: Date,
        origin: MetadataOrigin = .scanned
    ) {
        self.fileKey = fileKey
        self.captureDate = metadata.captureDate?.date
        self.captureDateSource = metadata.captureDate?.source
        self.utcOffsetSeconds = metadata.captureDate?.utcOffsetSeconds
        self.cameraMake = metadata.cameraMake
        self.cameraModel = metadata.cameraModel
        self.lensModel = metadata.lensModel
        self.pixelWidth = metadata.pixelWidth
        self.pixelHeight = metadata.pixelHeight
        self.orientation = metadata.orientation
        self.iso = metadata.iso
        self.exposureTimeSeconds = metadata.exposureTimeSeconds
        self.fNumber = metadata.fNumber
        self.focalLengthMM = metadata.focalLengthMM
        self.durationSeconds = metadata.durationSeconds
        self.frameRate = metadata.frameRate
        self.codecFourCC = metadata.codecFourCC
        self.bitsPerComponent = metadata.bitsPerComponent
        self.isPlayable = metadata.isPlayable
        self.externalRating = metadata.externalRating
        self.externalLabel = metadata.externalLabel
        self.sourceSize = source.size
        self.sourceModificationDate = source.modificationDate
        self.sourceGenerationID = source.generationID
        self.extractedAt = extractedAt
        self.origin = origin
    }

    /// Rebuilds the Core value. Gamma is not part of it — `log_detection` is a
    /// separate table with a separate writer, read through
    /// `logAssessments(for:)`.
    var metadata: FileMetadata {
        var result = FileMetadata()
        if let captureDate, let captureDateSource {
            result.captureDate = CaptureDate(
                date: captureDate,
                source: captureDateSource,
                utcOffsetSeconds: utcOffsetSeconds
            )
        }
        result.cameraMake = cameraMake
        result.cameraModel = cameraModel
        result.lensModel = lensModel
        result.pixelWidth = pixelWidth
        result.pixelHeight = pixelHeight
        result.orientation = orientation
        result.iso = iso
        result.exposureTimeSeconds = exposureTimeSeconds
        result.fNumber = fNumber
        result.focalLengthMM = focalLengthMM
        result.durationSeconds = durationSeconds
        result.frameRate = frameRate
        result.codecFourCC = codecFourCC
        result.bitsPerComponent = bitsPerComponent
        result.isPlayable = isPlayable
        result.externalRating = externalRating
        result.externalLabel = externalLabel
        return result
    }
}

/// A row of `rating`. The one table here holding data the user authored rather
/// than data we derived, which is why nothing ever deletes from it implicitly.
struct RatingRecord: LibraryRecord, Hashable {
    static let databaseTableName = "rating"

    var fileKey: Int64
    /// Nil means unrated, which is a different state from zero stars.
    var stars: Int?
    /// Stored as a flag rather than as XMP's `-1`, so that rejecting a
    /// three-star shot and un-rejecting it gets the three stars back.
    var isRejected: Bool
    var label: String?
    var updatedAt: Date
    /// The sidecar's modification date as we last read or wrote it. A later
    /// mtime on disk means someone else changed it, which is what raises the
    /// non-modal "external metadata changed" badge instead of silently picking
    /// a winner.
    var sidecarModificationDate: Date?
    var sidecarWrittenAt: Date?

    enum CodingKeys: String, CodingKey {
        case fileKey = "file_key"
        case stars
        case isRejected = "is_rejected"
        case label
        case updatedAt = "updated_at"
        case sidecarModificationDate = "sidecar_modification_date"
        case sidecarWrittenAt = "sidecar_written_at"
    }

    init(
        fileKey: Int64,
        rating: Rating,
        updatedAt: Date,
        sidecarModificationDate: Date? = nil,
        sidecarWrittenAt: Date? = nil
    ) {
        self.fileKey = fileKey
        self.stars = rating.stars
        self.isRejected = rating.isRejected
        self.label = rating.label
        self.updatedAt = updatedAt
        self.sidecarModificationDate = sidecarModificationDate
        self.sidecarWrittenAt = sidecarWrittenAt
    }

    var rating: Rating {
        Rating(stars: stars, isRejected: isRejected, label: label)
    }
}
