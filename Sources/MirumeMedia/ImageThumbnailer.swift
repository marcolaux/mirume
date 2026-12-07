import Foundation
import ImageIO
import CoreGraphics
import UniformTypeIdentifiers
import MirumeCore

/// Generates thumbnails for stills via Image I/O.
///
/// The strategy differs by kind, and getting this branch wrong is the single
/// most expensive mistake available in this app:
///
/// - **RAW** uses `kCGImageSourceCreateThumbnailFromImageIfAbsent`, which hands
///   back the large JPEG preview the camera already embedded. Forcing
///   `…FromImageAlways` on a RAW triggers a full demosaic — 100–1000× slower.
/// - **JPEG/HEIC/PNG/TIFF** uses `…FromImageAlways`, because the embedded EXIF
///   thumbnail is typically 160×120 and sometimes cropped to a different aspect
///   ratio. A full decode of a 12 MP JPEG is ~26 ms, which is entirely fine.
public struct ImageThumbnailer: Sendable {
    public init() {}

    public func thumbnail(
        for url: URL,
        kind: MediaKind,
        tier: ThumbnailTier
    ) throws -> ThumbnailImage {
        guard kind.isStill else { throw ThumbnailError.unsupportedKind(url) }

        let sourceOptions: [CFString: Any] = [kCGImageSourceShouldCache: false]
        guard let source = CGImageSourceCreateWithURL(url as CFURL, sourceOptions as CFDictionary) else {
            throw ThumbnailError.cannotOpenSource(url)
        }

        var image = try makeThumbnail(
            source: source,
            url: url,
            tier: tier,
            forceFullDecode: kind == .raw ? false : true
        )

        // A RAW whose embedded preview is much smaller than we asked for (older
        // bodies sometimes embed only a small JPEG) is worth one retry through
        // the slow path. Deliberately narrow: this is the expensive branch.
        if kind == .raw, image.width < tier.maxPixelSize / 2, image.height < tier.maxPixelSize / 2 {
            if let better = try? makeThumbnail(source: source, url: url, tier: tier, forceFullDecode: true) {
                image = better
            }
        }

        return try encode(image, url: url, tier: tier)
    }

    private func makeThumbnail(
        source: CGImageSource,
        url: URL,
        tier: ThumbnailTier,
        forceFullDecode: Bool
    ) throws -> CGImage {
        var options: [CFString: Any] = [
            kCGImageSourceThumbnailMaxPixelSize: tier.maxPixelSize,
            // Without this, EXIF-rotated frames come out sideways.
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceShouldCache: false,
        ]

        if forceFullDecode {
            options[kCGImageSourceCreateThumbnailFromImageAlways] = true
        } else {
            options[kCGImageSourceCreateThumbnailFromImageIfAbsent] = true
        }

        // HDR stills rendered at full headroom look blown out sitting next to
        // SDR neighbours in a grid, so tiles are decoded to SDR.
        if tier == .grid {
            options[kCGImageSourceDecodeRequest] = kCGImageSourceDecodeToSDR
        }

        let index = CGImageSourceGetPrimaryImageIndex(source)
        guard let image = CGImageSourceCreateThumbnailAtIndex(source, index, options as CFDictionary) else {
            throw ThumbnailError.thumbnailGenerationFailed(url)
        }
        return image
    }

    private func encode(_ image: CGImage, url: URL, tier: ThumbnailTier) throws -> ThumbnailImage {
        let data = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(
            data as CFMutableData,
            tier.format.utTypeIdentifier as CFString,
            1,
            nil
        ) else {
            throw ThumbnailError.encodingFailed(url)
        }

        var properties: [CFString: Any] = [
            kCGImageDestinationLossyCompressionQuality: tier.compressionQuality,
        ]
        // sRGB for grid tiles, where a wall of small images gains nothing from
        // a wide gamut. The loupe keeps the source's colour space: the Core
        // Image render it cross-fades into is Display P3, and a loupe squeezed
        // to sRGB visibly shifted saturated colours on the way to it.
        if tier == .grid {
            properties[kCGImageDestinationOptimizeColorForSharing] = true
        }
        CGImageDestinationAddImage(destination, image, properties as CFDictionary)

        guard CGImageDestinationFinalize(destination) else {
            throw ThumbnailError.encodingFailed(url)
        }

        return ThumbnailImage(
            data: data as Data,
            format: tier.format,
            pixelWidth: image.width,
            pixelHeight: image.height
        )
    }
}
