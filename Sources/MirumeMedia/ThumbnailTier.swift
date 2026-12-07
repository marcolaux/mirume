import Foundation

/// Encoded thumbnail bytes plus the dimensions actually produced.
///
/// Deliberately carries `Data` rather than a `CGImage`: `CGImage` is not
/// `Sendable`, and the cache stores bytes anyway, so encoding at the point of
/// generation avoids a hop and a conversion.
public struct ThumbnailImage: Sendable, Hashable {
    public let data: Data
    public let format: ThumbnailFormat
    public let pixelWidth: Int
    public let pixelHeight: Int

    public init(data: Data, format: ThumbnailFormat, pixelWidth: Int, pixelHeight: Int) {
        self.data = data
        self.format = format
        self.pixelWidth = pixelWidth
        self.pixelHeight = pixelHeight
    }

    public var maxDimension: Int { max(pixelWidth, pixelHeight) }
}

public enum ThumbnailFormat: String, Sendable, Hashable, Codable {
    case jpeg
    case heic

    public var utTypeIdentifier: String {
        switch self {
        case .jpeg: return "public.jpeg"
        case .heic: return "public.heic"
        }
    }
}

/// The two cache tiers. Deliberately only two: re-encoding per zoom step is
/// wasted work, so the grid scales the nearest tier and upgrades asynchronously.
public enum ThumbnailTier: String, Sendable, Hashable, Codable, CaseIterable {
    /// Grid tiles. Small enough to live as blobs in `thumbs.sqlite`, which beats
    /// 100k loose files on both APFS metadata and Time Machine.
    case grid
    /// Full-screen viewing, fast. Image I/O, and for RAW the JPEG the camera
    /// embedded — which is what makes it fast and also what caps its quality:
    /// a Sony body embeds 1616×1080, so this tier is often an upscale of a
    /// preview rather than 3200 px of detail. Individually cached files,
    /// generated lazily on view — never during a scan.
    case loupe
    /// Full-screen viewing, true. Core Image: a real demosaic for RAW, Lanczos
    /// and Core Image's colour management for everything else.
    ///
    /// A separate tier rather than a better `loupe` because it is *slow* —
    /// measured at 5.4 s for a 24 MP ARW over SMB against 68 ms for the
    /// embedded preview. The viewer shows `loupe` at once and cross-fades this
    /// in behind it, which is the three-stage progressive display PLAN.md asks
    /// for; replacing `loupe` outright would trade a blurry frame for five
    /// seconds of grid thumbnail.
    case full

    public var maxPixelSize: Int {
        switch self {
        case .grid: return 512
        case .loupe: return 3200
        // 4096, per PLAN.md's full-screen path. Above the loupe tier so the
        // upgrade is visibly an upgrade even where the preview was already 3200.
        case .full: return 4096
        }
    }

    /// JPEG for the small tier — HEIC's container overhead eats its advantage
    /// below ~256px and JPEG is marginally faster there. HEIC for the large
    /// tier, where it is roughly half the size at equal perceived quality and
    /// hardware-accelerated on Apple Silicon.
    public var format: ThumbnailFormat {
        switch self {
        case .grid: return .jpeg
        case .loupe, .full: return .heic
        }
    }

    public var compressionQuality: Double {
        switch self {
        case .grid: return 0.8
        case .loupe: return 0.75
        // Higher: this is the one someone inspects at 100%, and it is generated
        // once per frame rather than per scroll.
        case .full: return 0.85
        }
    }
}

public enum ThumbnailError: Error, Sendable, Equatable {
    case cannotOpenSource(URL)
    case noImageAtIndex(URL)
    case thumbnailGenerationFailed(URL)
    case encodingFailed(URL)
    case noVideoTrack(URL)
    case unsupportedKind(URL)
}
