import Foundation

/// When a frame was shot, plus how confident we are about that.
///
/// The grid sorts on this from the first moment of a scan, long before EXIF has
/// been read, so the fallback ordering has to be trustworthy on its own.
public struct CaptureDate: Sendable, Hashable, Codable {
    public enum Source: Int, Sendable, Codable, Comparable {
        /// Filesystem modification date. Cameras write mtime at capture and
        /// Finder/rsync copies preserve it, so this is a close proxy — which is
        /// the entire reason the grid can be correctly ordered seconds after a
        /// drop instead of minutes.
        case filesystemModification = 0
        /// QuickTime/MP4 container creation date.
        case containerMetadata = 1
        /// EXIF `DateTimeOriginal`. Authoritative.
        case exifOriginal = 2

        public static func < (a: Source, b: Source) -> Bool { a.rawValue < b.rawValue }
    }

    public var date: Date
    public var source: Source
    /// Offset from UTC when the file recorded one (EXIF `OffsetTimeOriginal`).
    /// Without it, merging two cameras set to different zones drifts by hours,
    /// so this is captured whenever available rather than normalised away.
    public var utcOffsetSeconds: Int?

    public init(date: Date, source: Source, utcOffsetSeconds: Int? = nil) {
        self.date = date
        self.source = source
        self.utcOffsetSeconds = utcOffsetSeconds
    }

    /// True when this can still be improved by reading the file's metadata.
    public var isProvisional: Bool { source < .exifOriginal }
}
