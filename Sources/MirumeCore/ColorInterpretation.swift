import Foundation

/// Identifies the colour treatment a cached thumbnail was rendered under.
///
/// Part of the thumbnail cache key. Changing a clip's or a camera's log profile
/// must invalidate its cached thumbnails, otherwise the grid shows a flat grey
/// tile beside a corrected player — or worse, a corrected tile beside a clip the
/// user has since told us is *not* log.
///
/// **Encodes only what changes pixels.** Detection origin is deliberately absent:
/// a user confirming an auto-detected S-Log3 clip as S-Log3 produces byte-identical
/// output, so including the origin would regenerate thousands of thumbnails for
/// no visible change. Conversely the LUT's own identity *is* included, because two
/// different `.cube` files are two different images.
///
/// Changes to the conversion *maths* are handled separately by the thumbnail
/// schema version, so this token stays a statement of intent rather than of
/// implementation.
public struct ColorInterpretationID: Sendable, Hashable, Codable, RawRepresentable {
    public let rawValue: String

    public init(rawValue: String) { self.rawValue = rawValue }

    /// No correction applied — every still, and any clip we do not believe is log.
    ///
    /// A literal token rather than the empty string: a cache row reading
    /// `none` is self-explanatory when someone is staring at the database at
    /// two in the morning, and it leaves the empty string free to mean "unset".
    public static let none = ColorInterpretationID(rawValue: "none")

    /// Analytic log → Rec.709 conversion for a known profile.
    public static func log(_ profile: LogProfile) -> ColorInterpretationID {
        ColorInterpretationID(rawValue: "log:\(profile.rawValue)")
    }

    /// A user-supplied `.cube`, identified by a digest of the file so that
    /// swapping one LUT for another under the same filename still invalidates.
    public static func lut(digestHex: String) -> ColorInterpretationID {
        ColorInterpretationID(rawValue: "lut:\(digestHex.prefix(16))")
    }

    public var isCorrected: Bool { self != .none }
}
