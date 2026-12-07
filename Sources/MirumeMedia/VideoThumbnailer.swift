import Foundation
import AVFoundation
import CoreGraphics
import ImageIO
import MirumeCore

/// Generates poster frames for video via `AVAssetImageGenerator`.
public struct VideoThumbnailer: Sendable {
    public init() {}

    /// Where to grab the poster frame. Never t=0: most cameras start on black,
    /// a slate, or a lens cap.
    public static func posterTime(forDuration duration: CMTime) -> CMTime {
        let seconds = duration.isNumeric ? CMTimeGetSeconds(duration) : 0
        guard seconds.isFinite, seconds > 0 else {
            return CMTime(seconds: 1, preferredTimescale: 600)
        }
        // 10% in, clamped to [0.5s, 3s] — far enough past the head to be
        // representative, close enough that a network read stays cheap.
        let target = min(max(seconds * 0.1, 0.5), 3.0)
        return CMTime(seconds: min(target, seconds - 0.05), preferredTimescale: 600)
    }

    public func thumbnail(
        for url: URL,
        tier: ThumbnailTier,
        videoComposition: AVVideoComposition? = nil
    ) async throws -> ThumbnailImage {
        // Precise timing forces AVFoundation to build a complete sample table,
        // which on a long ProRes clip over SMB means reading a very large moov.
        let asset = AVURLAsset(
            url: url,
            options: [AVURLAssetPreferPreciseDurationAndTimingKey: false]
        )
        return try await thumbnail(for: asset, url: url, tier: tier, videoComposition: videoComposition)
    }

    /// The same, on an asset the caller already opened — the one detection
    /// just read the format description from, and the composition was built
    /// on. One `moov` parse per tile instead of three.
    public func thumbnail(
        for asset: AVURLAsset,
        url: URL,
        tier: ThumbnailTier,
        videoComposition: AVVideoComposition? = nil
    ) async throws -> ThumbnailImage {
        let tracks = try await asset.loadTracks(withMediaType: .video)
        guard !tracks.isEmpty else { throw ThumbnailError.noVideoTrack(url) }

        let generator = AVAssetImageGenerator(asset: asset)
        generator.appliesPreferredTrackTransform = true
        generator.maximumSize = CGSize(width: tier.maxPixelSize, height: tier.maxPixelSize)

        // Infinite tolerance lets the generator take the nearest sync frame
        // instead of decoding forward to an exact time — often an order of
        // magnitude faster, and irrelevant for a poster frame.
        generator.requestedTimeToleranceBefore = .positiveInfinity
        generator.requestedTimeToleranceAfter = .positiveInfinity

        // Tone-map HDR (PQ/HLG) down rather than producing a washed-out tile.
        // Note this does nothing for Log footage — that needs the composition.
        generator.dynamicRangePolicy = .forceSDR

        // The same composition that drives playback, so a corrected clip looks
        // identical in the grid, the canvas and the player.
        if let videoComposition {
            generator.videoComposition = videoComposition
        }

        let duration = try await asset.load(.duration)
        let time = Self.posterTime(forDuration: duration)

        let (image, _) = try await generator.image(at: time)
        return try encode(image, url: url, tier: tier)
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

        let properties: [CFString: Any] = [
            kCGImageDestinationLossyCompressionQuality: tier.compressionQuality,
            kCGImageDestinationOptimizeColorForSharing: true,
        ]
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
