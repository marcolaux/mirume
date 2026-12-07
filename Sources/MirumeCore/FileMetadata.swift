import Foundation

/// What Pass B extracts from a file's header. One bounded prefix read per file,
/// never a full decode.
public struct FileMetadata: Sendable, Hashable, Codable {
    public var captureDate: CaptureDate?

    public var cameraMake: String?
    /// Users think in bodies, not brands — this is what the Cameras sidebar
    /// section groups on, and what per-camera log overrides key on.
    public var cameraModel: String?
    public var lensModel: String?

    public var pixelWidth: Int?
    public var pixelHeight: Int?
    /// EXIF orientation (1–8). Thumbnail generation must apply this.
    public var orientation: Int?

    // Shooting parameters, for the info overlay and grid badges.
    public var iso: Int?
    public var exposureTimeSeconds: Double?
    public var fNumber: Double?
    public var focalLengthMM: Double?

    // Video only.
    public var durationSeconds: Double?
    public var frameRate: Double?
    public var codecFourCC: String?
    public var bitsPerComponent: Int?
    public var isPlayable: Bool?

    // No gamma here, deliberately. A `LogDetection?` cannot express "we looked
    // and it is not log", so nil collapsed "nobody examined this" into "examined
    // and ordinary" — and the obvious way to fill it, reading the transfer-
    // function tag, produces a *wrong* negative: Sony, Panasonic and Canon all
    // tag log footage as Rec.709. Pass B carries `ClipColorEvidence` instead,
    // and `LogDetector.evaluate` is the one place a conclusion is drawn from it.

    /// Ratings read from an existing `.xmp` sidecar or embedded XMP, so a folder
    /// Lightroom has already touched arrives with its stars intact.
    public var externalRating: Int?
    public var externalLabel: String?

    public init() {}

    public var pixelSize: (width: Int, height: Int)? {
        guard let w = pixelWidth, let h = pixelHeight else { return nil }
        return (w, h)
    }
}

/// A rating in Mirume. Stored in the global DB; written to `.xmp`
/// sidecars only when the user enables it, and **never** embedded into an
/// original file (invariant 3).
public struct Rating: Sendable, Hashable, Codable {
    /// 0–5 stars. `nil` means unrated, which is distinct from zero.
    public var stars: Int?
    /// XMP represents a reject as `xmp:Rating = -1`.
    public var isRejected: Bool
    public var label: String?

    public init(stars: Int? = nil, isRejected: Bool = false, label: String? = nil) {
        self.stars = stars
        self.isRejected = isRejected
        self.label = label
    }

    public var xmpRatingValue: Int? {
        if isRejected { return -1 }
        return stars
    }

    public init(xmpRatingValue: Int?) {
        switch xmpRatingValue {
        case .none: self.init()
        case .some(-1): self.init(stars: nil, isRejected: true)
        case .some(let v): self.init(stars: max(0, min(5, v)))
        }
    }
}
