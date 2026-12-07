import CoreImage
import CoreGraphics
import Foundation
import ImageIO
import MirumeCore
import UniformTypeIdentifiers

/// What Core Image can do with one RAW file.
public struct RAWSupport: Sendable, Hashable {
    /// False when Core Image has no decoder for this body at all. The honest
    /// response is to keep showing the embedded preview and say so, rather than
    /// failing silently — PLAN.md is explicit about that.
    public let isSupported: Bool
    /// As Core Image reports them, which is **oldest first**: a Sony ARW on
    /// macOS 27 answers `["7", "8", "9"]`.
    public let decoderVersions: [String]
    /// The one we would use.
    public let preferredVersion: String?

    public static let unsupported = RAWSupport(
        isSupported: false, decoderVersions: [], preferredVersion: nil
    )
}

/// Full-view rendering, through Core Image, for every kind of still.
///
/// The split is deliberate and is the whole performance story of this app:
///
/// - **Grid tiles stay on Image I/O** and, for RAW, on the JPEG the camera
///   embedded. Demosaicing ten thousand frames nobody has opened is the single
///   most expensive mistake available here.
/// - **The full view renders through Core Image**, for RAW *and* for
///   JPEG/HEIC/TIFF alike. For RAW that means a real demosaic through
///   `CIRAWFilter` — Apple's decoder, with the highlight recovery, lens
///   correction, noise reduction and local tone mapping the embedded preview
///   never had. For everything else it means Core Image's resampling and colour
///   management rather than Image I/O's.
///
/// It is generated once per frame, on view, and cached as a loupe-tier file, so
/// the cost is paid the first time someone actually looks at a frame.
public struct CoreImageStillRenderer: Sendable {

    /// One context for the process. Creating a `CIContext` allocates GPU
    /// resources and compiles kernels; making one per render would cost more
    /// than the render.
    ///
    /// Tuned as an *export* context, which is what this is: it renders a frame
    /// once, encodes it, and caches the bytes. WWDC26-305 splits the two cases
    /// — interactive editing wants `cacheIntermediates: true` and a Metal view;
    /// a one-shot render to HEIF wants the opposite and a raised memory target,
    /// because the default 256 MB makes Core Image tile a large RAW into more
    /// passes than it needs.
    private static let context: CIContext = {
        CIContext(options: [
            .cacheIntermediates: false,
            // `kCIContextMemoryLimit`, in megabytes. Spelled `.memoryTarget` in
            // this SDK's Swift interface, not `.memoryLimit`.
            .memoryTarget: 512,
            .name: "mirume.still",
        ])
    }()

    /// Display P3 rather than sRGB. A demosaiced RAW routinely holds colours
    /// outside sRGB, and rendering into it would clip them permanently — on a
    /// display that can show them.
    private static let outputColorSpace = CGColorSpace(name: CGColorSpace.displayP3)
        ?? CGColorSpaceCreateDeviceRGB()

    public init() {}

    /// What Core Image makes of this RAW, without rendering it.
    ///
    /// Cheap — it opens the file and reads its header. Used to decide between a
    /// real render and an honest "embedded preview only" state.
    public static func rawSupport(for url: URL) -> RAWSupport {
        guard let filter = CIRAWFilter(imageURL: url) else { return .unsupported }
        let versions = filter.supportedDecoderVersions.map(\.rawValue)
        return RAWSupport(
            isSupported: !versions.isEmpty,
            decoderVersions: versions,
            preferredVersion: preferredDecoder(for: filter)?.rawValue
        )
    }

    /// The decoder to render with: version 9 wherever the file supports it.
    ///
    /// Version 9 is **opt-in**. Core Image's own default for a Sony ARW on
    /// macOS 27 is version 8 — measured — so a render that does not ask for 9
    /// silently gets last year's decoder, which is the entire reason this
    /// method exists.
    ///
    /// Asked for by name, and checked with `contains` rather than by position:
    /// `supportedDecoderVersions` is ordered **oldest first** (that same ARW
    /// answers `["7", "8", "9"]`), so anything positional is a coin flip that
    /// reads as deliberate. DNG carries its own line of decoder versions, hence
    /// the second check.
    ///
    /// The fallback matters as much as the preference: a body that only ever
    /// got a version 6 decoder has to keep rendering, so it takes the newest
    /// that file actually offers.
    static func preferredDecoder(for filter: CIRAWFilter) -> CIRAWDecoderVersion? {
        preferredDecoder(from: filter.supportedDecoderVersions)
    }

    /// DNG's own v9 (`9.dng`) is never chosen: this renderer decodes at a
    /// reduced `scaleFactor`, and with that decoder two Ricoh GR IV
    /// Monochrome DNGs came back at the scaled extent but showing a magnified
    /// top-left crop of the frame (Spearman 0.27 against the camera's JPEG;
    /// 6/7/8.dng 0.987 at every scale). The newest other version is taken.
    static func preferredDecoder(from supported: [CIRAWDecoderVersion]) -> CIRAWDecoderVersion? {
        if supported.contains(.version9) { return .version9 }
        return supported.last { $0 != .version9DNG }
    }

    /// Renders `url` to at most `tier.maxPixelSize` on its long edge.
    ///
    /// - Parameter draft: `CIRAWFilter`'s draft mode — materially faster,
    ///   materially softer. For the loupe tier, which is what someone judges
    ///   focus on, it is off.
    public func render(
        url: URL,
        kind: MediaKind,
        tier: ThumbnailTier,
        draft: Bool = false
    ) throws -> ThumbnailImage {
        let image = kind == .raw
            ? try rawImage(url: url, tier: tier, draft: draft)
            : try ordinaryImage(url: url, tier: tier)

        let extent = image.extent
        guard extent.width >= 1, extent.height >= 1 else {
            throw ThumbnailError.thumbnailGenerationFailed(url)
        }

        // Straight to encoded bytes. Going via `createCGImage` materialises the
        // whole frame twice — once as a `CGImage`, once inside
        // `CGImageDestination` — and the cache wants bytes anyway.
        let options: [CIImageRepresentationOption: Any] = [
            CIImageRepresentationOption(rawValue: kCGImageDestinationLossyCompressionQuality as String):
                tier.compressionQuality,
        ]
        let data: Data? = switch tier.format {
        case .heic:
            Self.context.heifRepresentation(
                of: image, format: .RGBA8, colorSpace: Self.outputColorSpace, options: options
            )
        case .jpeg:
            Self.context.jpegRepresentation(
                of: image, colorSpace: Self.outputColorSpace, options: options
            )
        }
        guard let data else { throw ThumbnailError.encodingFailed(url) }

        return ThumbnailImage(
            data: data,
            format: tier.format,
            pixelWidth: Int(extent.width.rounded()),
            pixelHeight: Int(extent.height.rounded())
        )
    }

    // MARK: - RAW

    private func rawImage(url: URL, tier: ThumbnailTier, draft: Bool) throws -> CIImage {
        guard let filter = CIRAWFilter(imageURL: url) else {
            throw ThumbnailError.cannotOpenSource(url)
        }
        if let decoder = Self.preferredDecoder(for: filter) {
            filter.decoderVersion = decoder
        }
        filter.isDraftModeEnabled = draft

        // Scaled during the demosaic rather than after it. Asking Core Image
        // for a smaller image lets it skip work; demosaicing 60 megapixels and
        // then throwing away three quarters of them does not.
        let native = filter.nativeSize
        if native.width > 0, native.height > 0 {
            let target = CGFloat(tier.maxPixelSize)
            let scale = min(target / max(native.width, native.height), 1)
            filter.scaleFactor = Float(scale)
        }

        // Each of these is a thing the embedded JPEG cannot give back, and each
        // is asked for only where the file supports it — the properties are
        // per-body, and setting an amount on a filter that reports no support
        // is a silent no-op that reads like a bug later.
        //
        // (WWDC26-305 adds a general `filter.isSupported(property:)` for this;
        // it is not in the 26.5 SDK installed here, so the per-property flags
        // stay. Worth revisiting on a newer Xcode.)
        if filter.isHighlightRecoverySupported { filter.isHighlightRecoveryEnabled = true }
        if filter.isLensCorrectionSupported { filter.isLensCorrectionEnabled = true }
        // Apple's defaults for noise reduction and sharpening are per-body and
        // tuned; they are deliberately left alone. Overriding them globally is
        // how a viewer ends up looking worse than the camera on half the
        // cameras it supports.
        //
        // This also keeps us clear of what version 9 changed: colour noise
        // reduction is automatic there and the property has no effect, and
        // `detailAmount` and `moireReductionAmount` are gone entirely. Code
        // that had tuned any of them would now be silently doing nothing.

        guard let output = filter.outputImage else {
            throw ThumbnailError.thumbnailGenerationFailed(url)
        }
        return output
    }

    // MARK: - Everything else

    private func ordinaryImage(url: URL, tier: ThumbnailTier) throws -> CIImage {
        guard let image = CIImage(
            contentsOf: url,
            // Without this an EXIF-rotated frame renders sideways — the same
            // trap `kCGImageSourceCreateThumbnailWithTransform` covers on the
            // Image I/O path.
            options: [.applyOrientationProperty: true]
        ) else {
            throw ThumbnailError.cannotOpenSource(url)
        }

        let extent = image.extent
        guard extent.width > 0, extent.height > 0 else {
            throw ThumbnailError.thumbnailGenerationFailed(url)
        }
        let scale = min(CGFloat(tier.maxPixelSize) / max(extent.width, extent.height), 1)
        guard scale < 1 else { return image }

        // Lanczos rather than an affine transform: this is the resample someone
        // looks at full screen, and a plain scale shows aliasing on fine detail
        // exactly where a photographer checks it.
        return image.applyingFilter("CILanczosScaleTransform", parameters: [
            kCIInputScaleKey: scale,
            kCIInputAspectRatioKey: 1.0,
        ])
    }

}
