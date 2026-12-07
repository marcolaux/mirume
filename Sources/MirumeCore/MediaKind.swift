import Foundation

/// What a file is, decided purely from its extension.
///
/// Classification is deliberately extension-based. Asking the filesystem for
/// `.contentTypeKey` costs a Launch Services lookup per item, which is fine for
/// ten files and ruinous for ten thousand on a network volume.
public enum MediaKind: String, Sendable, Hashable, Codable, CaseIterable {
    case photo
    case raw
    case video
    /// Camera-generated companions to a real clip: DJI/GoPro `.LRV` proxies,
    /// `.THM` poster frames, Sony/Canon XML metadata. Never shown as items of
    /// their own — a DJI card is otherwise half proxy files.
    case companion
    case unsupported

    public var isDisplayable: Bool {
        switch self {
        case .photo, .raw, .video: return true
        case .companion, .unsupported: return false
        }
    }

    public var isStill: Bool { self == .photo || self == .raw }
}

public enum MediaClassifier {
    /// RAW containers Image I/O can generally open. Actual decodability is
    /// per camera model, not per extension — check `CIRAWFilter.supportedCameraModels`
    /// at render time and fall back to the embedded preview.
    public static let rawExtensions: Set<String> = [
        "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "raf", "orf",
        "rw2", "pef", "dng", "rwl", "3fr", "fff", "iiq", "x3f", "erf", "mrw",
        "mos", "kdc", "dcr", "srw", "gpr", "raw",
    ]

    public static let photoExtensions: Set<String> = [
        "jpg", "jpeg", "jpe", "png", "heic", "heif", "avci", "tif", "tiff",
        "gif", "bmp", "webp", "avif", "jxl", "psd", "psb",
    ]

    public static let videoExtensions: Set<String> = [
        "mov", "qt", "mp4", "m4v", "avi", "mts", "m2ts", "mxf", "mpg", "mpeg",
        "3gp", "3g2", "insv", "webm", "mkv", "wmv", "flv", "braw", "r3d", "crm",
    ]

    /// Sidecars, camera-generated proxies, and editor session files. `.xmp` is
    /// included so it is never shown as an item; the ingest layer still reads it
    /// for ratings.
    ///
    /// The Capture One extensions matter more than they look: a single measured
    /// shoot folder held 1062 of them (`.cos` ×380, `.cot` ×249, `.cof` ×212,
    /// `.cop` ×212). Without them they would surface as a thousand "unsupported"
    /// files the moment anything counts unclassified items.
    public static let companionExtensions: Set<String> = [
        // Metadata sidecars and camera companions.
        "xmp", "thm", "lrv", "aae", "xml", "cpi", "bdm", "modd", "moff", "sec",
        // Capture One session and adjustment files.
        "cos", "cot", "cof", "cop", "comask", "cosessiondb",
        // Lightroom / darktable / RawTherapee companions.
        "lrcat", "lrprev", "dop", "pp3",
    ]

    /// Extensions whose presence beside a media file indicates it has already
    /// been developed in an external editor — a candidate signal for an
    /// "edited elsewhere" badge. Not used for classification.
    public static let editedElsewhereMarkers: Set<String> = ["cos", "dop", "pp3", "xmp"]

    public static func kind(forExtension ext: String) -> MediaKind {
        let e = ext.lowercased()
        if rawExtensions.contains(e) { return .raw }
        if photoExtensions.contains(e) { return .photo }
        if videoExtensions.contains(e) { return .video }
        if companionExtensions.contains(e) { return .companion }
        return .unsupported
    }

    public static func kind(for url: URL) -> MediaKind {
        kind(forExtension: url.pathExtension)
    }

    /// Containers AVFoundation cannot demux at all. These are still listed as
    /// video (the user shot them) but must be badged rather than played, and
    /// must never be handed to `AVPlayer` expecting success.
    public static let unplayableVideoExtensions: Set<String> = [
        "mkv", "webm", "wmv", "flv", "braw", "r3d", "crm",
    ]

    public static func isLikelyPlayable(_ url: URL) -> Bool {
        kind(for: url) == .video && !unplayableVideoExtensions.contains(url.pathExtension.lowercased())
    }
}
