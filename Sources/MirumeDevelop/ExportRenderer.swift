import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import ImageIO
import MirumeCore
import Metal
import UniformTypeIdentifiers

// Phase 4a: a developed still, encoded for a file the user asked for.
//
// Read-only on the source: the original's metadata is read through a
// CGImageSource and its pixels come from the `DevelopSource` already open.
// Nothing here writes a file; the caller owns the destination.

/// What an export produces. `Codable` so the app can remember the last choice.
public struct ExportOptions: Sendable, Hashable, Codable {
    public enum Format: Sendable, Hashable, Codable {
        case jpeg(quality: Double)
        case heif8(quality: Double)
        case heif10(quality: Double)
        /// 10-bit HEIC with an HDR gain map: an SDR base picture any viewer
        /// shows, and the extended range for those that understand it.
        case heif10HDR(quality: Double)
        case tiff8
        case tiff16
        case png

        public var fileExtension: String {
            switch self {
            case .jpeg: "jpg"
            case .heif8, .heif10, .heif10HDR: "heic"
            case .tiff8, .tiff16: "tif"
            case .png: "png"
            }
        }
    }

    public enum Size: Sendable, Hashable, Codable {
        case original
        /// Pixels on the long edge. Never enlarges past `ExportRenderer.maximumPixels`.
        case longEdge(Int)
        case shortEdge(Int)
        /// Of the developed picture, 1…400.
        case percent(Double)
        /// As large as fits inside `width` × `height`, as written (not turned
        /// to the picture's orientation): Instagram's 1080 × 1350 gives a
        /// landscape 1080 wide and a 4:5 portrait 1350 tall.
        case fit(width: Int, height: Int)
    }

    public enum ColorSpace: String, Sendable, Hashable, Codable, CaseIterable {
        case sRGB, displayP3, adobeRGB1998

        var cgColorSpace: CGColorSpace {
            let name: CFString = switch self {
            case .sRGB: CGColorSpace.sRGB
            case .displayP3: CGColorSpace.displayP3
            case .adobeRGB1998: CGColorSpace.adobeRGB1998
            }
            return CGColorSpace(name: name) ?? CGColorSpaceCreateDeviceRGB()
        }
    }

    public enum Metadata: String, Sendable, Hashable, Codable, CaseIterable {
        /// EXIF, TIFF, GPS and IPTC of the original.
        case all
        /// The same without the GPS block.
        case noGPS
        /// Only what the encoder itself needs (colour profile, orientation).
        case none
    }

    /// A plain frame around the exported picture: a mount, not a border
    /// effect. Added outside the picture after it has been sized, so a
    /// "long edge 2048" export with a frame is 2048 plus the frame.
    public struct Frame: Sendable, Hashable, Codable {
        public enum Shade: String, Sendable, Hashable, Codable, CaseIterable {
            case white, black
        }
        /// Each side's width, as a percentage of the picture's long edge.
        public var width: Double = 4
        public var shade: Shade = .white

        public init(width: Double = 4, shade: Shade = .white) {
            self.width = width
            self.shade = shade
        }

        public static let widthRange: ClosedRange<Double> = 0.5...25

        /// The frame's width in pixels for a picture of `size`; never less
        /// than one.
        public func pixels(for size: CGSize) -> CGFloat {
            let share = min(max(width, Self.widthRange.lowerBound), Self.widthRange.upperBound) / 100
            return max(1, (max(size.width, size.height) * share).rounded())
        }
    }

    public var format: Format = .jpeg(quality: 0.9)
    public var size: Size = .original
    /// A size that would make the picture larger than it is leaves it at
    /// its own size instead: a "Web" preset never blows up a small crop.
    public var dontEnlarge = true
    public var colorSpace: ColorSpace = .sRGB
    public var metadata: Metadata = .all
    /// `{name}` (the original's name without extension), `{date}`
    /// (yyyy-MM-dd of capture), `{counter}` (position in the batch, from 1).
    public var naming: String = "{name}"
    /// Nil is no frame. Stills only; a clip export ignores it.
    public var frame: Frame?

    public init() {}

    public init(format: Format, size: Size = .original, colorSpace: ColorSpace = .sRGB,
                metadata: Metadata = .all, naming: String = "{name}") {
        self.format = format
        self.size = size
        self.colorSpace = colorSpace
        self.metadata = metadata
        self.naming = naming
    }

    private enum CodingKeys: String, CodingKey {
        case format, size, dontEnlarge, colorSpace, metadata, naming, frame
    }

    /// Every key optional: settings saved by an older version (no
    /// `dontEnlarge`) or a newer one keep what they have, and a field that
    /// can't be read takes its default instead of costing the rest.
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let defaults = ExportOptions()
        format = (try? c.decodeIfPresent(Format.self, forKey: .format)) ?? defaults.format
        size = (try? c.decodeIfPresent(Size.self, forKey: .size)) ?? defaults.size
        // Settings from before the flag enlarged; they keep doing so.
        dontEnlarge = (try? c.decodeIfPresent(Bool.self, forKey: .dontEnlarge)) ?? false
        colorSpace = (try? c.decodeIfPresent(ColorSpace.self, forKey: .colorSpace)) ?? defaults.colorSpace
        metadata = (try? c.decodeIfPresent(Metadata.self, forKey: .metadata)) ?? defaults.metadata
        naming = (try? c.decodeIfPresent(String.self, forKey: .naming)) ?? defaults.naming
        frame = (try? c.decodeIfPresent(Frame.self, forKey: .frame)) ?? nil
    }

}

extension ExportOptions.Size {
    public enum Kind: String, Sendable, Hashable, CaseIterable {
        case original, longEdge, shortEdge, fit, percent
    }

    public var kind: Kind {
        switch self {
        case .original: .original
        case .longEdge: .longEdge
        case .shortEdge: .shortEdge
        case .fit: .fit
        case .percent: .percent
        }
    }

    /// This size as another kind, for the editor's picker. Pixels carry over
    /// between pixel kinds; a percentage never becomes pixels or the other
    /// way round (50 % turned into "50 pixels" once): it takes the kind's
    /// default instead.
    public func converted(to kind: Kind) -> Self {
        guard kind != self.kind else { return self }
        let pixels: (long: Int, short: Int)? = switch self {
        case .longEdge(let px): (px, px)
        case .shortEdge(let px): (px, px)
        case .fit(let width, let height): (max(width, height), min(width, height))
        case .original, .percent: nil
        }
        switch kind {
        case .original: return .original
        case .percent: return .percent(50)
        case .longEdge: return .longEdge(pixels?.long ?? 2048)
        case .shortEdge: return .shortEdge(pixels?.short ?? 1080)
        case .fit:
            guard let pixels else { return .fit(width: 1920, height: 1080) }
            return .fit(width: pixels.long, height: pixels.long)
        }
    }
}

/// An original's metadata — EXIF, TIFF, IPTC and GPS — read once, for every
/// preset an export renders it with.
///
/// `@unchecked`: ImageIO's property dictionary holds only property-list
/// values (strings, numbers, arrays, dictionaries), and nothing here mutates
/// it after reading.
public struct ExportMetadata: @unchecked Sendable {
    let properties: [String: Any]

    /// From the original's bytes, already in memory for decoding.
    public init?(data: Data) {
        guard let reader = CGImageSourceCreateWithData(data as CFData, [kCGImageSourceShouldCache: false] as CFDictionary)
        else { return nil }
        self.init(reader)
    }

    /// From the original file, read-only.
    public init?(contentsOf url: URL) {
        guard let reader = CGImageSourceCreateWithURL(url as CFURL, [kCGImageSourceShouldCache: false] as CFDictionary)
        else { return nil }
        self.init(reader)
    }

    private init?(_ reader: CGImageSource) {
        guard let found = CGImageSourceCopyPropertiesAtIndex(reader, 0, nil) as? [String: Any] else { return nil }
        properties = found
    }
}

public struct ExportedImage: Sendable {
    public let data: Data
    public let pixelWidth: Int
    public let pixelHeight: Int
}

/// A photo developed and materialised once at a chosen scale (≤ 1), ready to be
/// resampled, framed and encoded for one or more export presets without
/// re-running the develop graph.
public struct DevelopedExport: Sendable {
    let image: CIImage
    /// The oriented, geometry-cropped output size at scale 1.
    public let outputSize: CGSize
    /// Pixels of `image` per pixel of `outputSize` (≤ 1).
    public let developedScale: Double
    public var pixelWidth: Int { Int(image.extent.width) }
    public var pixelHeight: Int { Int(image.extent.height) }
}

public enum ExportError: Error, Sendable, Equatable {
    case emptyPicture
    /// The render would need more than `ExportRenderer.memoryLimit`.
    case tooLarge(estimatedBytes: Int)
    case encodeFailed
}

public enum ExportRenderer {
    /// A render the planner says needs more than this is refused.
    public static let memoryLimit = 4 << 30
    /// An upscaled export may not exceed this many pixels.
    public static let maximumPixels = 200_000_000

    /// Not the live canvas's or the tiles' context: nothing cached between
    /// renders, and a bounded working set for a 60 MP picture.
    public static let context = CIContext(options: [
        .cacheIntermediates: false,
        .memoryTarget: 1024,
        .name: "mirume.develop.export",
    ])

    /// The pixel size an export of `source` with `recipe` would have.
    public static func outputSize(source: DevelopSource, recipe: EditRecipe, options: ExportOptions) -> CGSize {
        let output = GeometryMath.outputSize(recipe.normalized.geometry, input: source.orientedSize)
        let scale = scale(for: output, options.size, dontEnlarge: options.dontEnlarge)
        let picture = CGSize(width: max(1, (output.width * scale).rounded()),
                             height: max(1, (output.height * scale).rounded()))
        return framed(picture, options.frame)
    }

    /// `picture` with the frame's width added on every side.
    static func framed(_ picture: CGSize, _ frame: ExportOptions.Frame?) -> CGSize {
        guard let frame else { return picture }
        let pad = frame.pixels(for: picture)
        return CGSize(width: picture.width + 2 * pad, height: picture.height + 2 * pad)
    }

    /// The factor `size` applies to a picture of `output` pixels: never
    /// above 1 with `dontEnlarge`, never past `maximumPixels`. Public so a
    /// clip export sizes its frames by the same rule.
    public static func scale(for output: CGSize, _ size: ExportOptions.Size, dontEnlarge: Bool) -> Double {
        let long = max(output.width, output.height), short = min(output.width, output.height)
        guard long > 0, short > 0 else { return 1 }
        var scale: Double
        switch size {
        case .original: scale = 1
        case .longEdge(let px): scale = Double(max(px, 1)) / long
        case .shortEdge(let px): scale = Double(max(px, 1)) / short
        case .percent(let p): scale = min(max(p, 1), 400) / 100
        case .fit(let width, let height):
            scale = min(Double(max(width, 1)) / output.width, Double(max(height, 1)) / output.height)
        }
        if dontEnlarge { scale = min(scale, 1) }
        let pixels = output.width * output.height * scale * scale
        if pixels > Double(maximumPixels) { scale *= (Double(maximumPixels) / pixels).squareRoot() }
        return scale
    }

    /// The largest develop scale (≤ 1) needed across `optionsList` for `source`
    /// and `recipe`. Pass this to `developForExport` so every preset in a batch
    /// can resample down from one shared develop pass.
    public static func maxDevelopScale(source: DevelopSource, recipe: EditRecipe,
                                       for optionsList: [ExportOptions]) -> Double {
        let output = GeometryMath.outputSize(recipe.normalized.geometry, input: source.orientedSize)
        guard output.width > 0, output.height > 0 else { return 1 }
        let peak = optionsList.map { scale(for: output, $0.size, dontEnlarge: $0.dontEnlarge) }.max() ?? 1
        return min(max(peak, 1.0 / 64), 1)
    }

    /// Develops and materialises `source` with `recipe` once into an extended
    /// linear half-float bitmap at `maxScale` (clamped to `1`), so multiple
    /// presets can call `encode(_:options:metadata:)` or
    /// `encode(_:options:metadata:to:)` without re-running the develop graph.
    public static func developForExport(source: DevelopSource, recipe: EditRecipe,
                                        maxScale: Double = 1,
                                        engine: DevelopEngine = .init()) throws -> DevelopedExport {
        let output = GeometryMath.outputSize(recipe.normalized.geometry, input: source.orientedSize)
        guard output.width > 0, output.height > 0 else { throw ExportError.emptyPicture }
        let wanted = min(max(maxScale, 1.0 / 64), 1)
        let target = CGSize(width: max(1, (output.width * wanted).rounded()),
                            height: max(1, (output.height * wanted).rounded()))
        let developed = engine.render(source, recipe: recipe, scale: wanted, cacheIntermediates: false)
        var image = developed.image
        if image.extent.origin != .zero {
            image = image.transformed(by: .init(translationX: -image.extent.minX, y: -image.extent.minY))
        }
        let remainder = wanted / developed.scale
        if abs(remainder - 1) > 0.001 {
            image = image.lanczosResampled(by: remainder, to: target)
        }
        image = image.clampedToExtent().cropped(to: CGRect(origin: .zero, size: target))
        image = image.settingAlphaOne(in: image.extent)
        try checkMemory(of: image)
        guard let materialized = materialize(image) else { throw ExportError.encodeFailed }
        return DevelopedExport(image: materialized, outputSize: output, developedScale: wanted)
    }

    /// Resamples, frames and encodes a previously developed export into bytes.
    public static func encode(_ developed: DevelopedExport, options: ExportOptions,
                              metadata: ExportMetadata? = nil) throws -> ExportedImage {
        let prepared = try prepareForEncode(developed.image, developedScale: developed.developedScale,
                                            output: developed.outputSize, options: options,
                                            alreadyMaterialized: true)
        return try encodePrepared(prepared.image, size: prepared.size, isMaterialized: prepared.isMaterialized,
                                  options: options, metadata: metadata)
    }

    /// Resamples, frames and writes a previously developed export directly to
    /// `url`, streaming TIFF and PNG through ImageIO so large files do not
    /// hold an encoded copy in memory alongside the bitmap.
    @discardableResult
    public static func encode(_ developed: DevelopedExport, options: ExportOptions,
                              metadata: ExportMetadata? = nil,
                              to url: URL) throws -> (pixelWidth: Int, pixelHeight: Int) {
        let prepared = try prepareForEncode(developed.image, developedScale: developed.developedScale,
                                            output: developed.outputSize, options: options,
                                            alreadyMaterialized: true)
        try writePrepared(prepared.image, size: prepared.size, isMaterialized: prepared.isMaterialized,
                          options: options, metadata: metadata, to: url)
        return (Int(prepared.size.width), Int(prepared.size.height))
    }

    /// Develops and encodes. Blocking: call off the main actor.
    ///
    /// - Parameter metadataFrom: the original file, read-only, for EXIF, TIFF,
    ///   GPS and IPTC. Nil writes none.
    public static func render(source: DevelopSource, recipe: EditRecipe, options: ExportOptions,
                              metadataFrom original: URL?,
                              engine: DevelopEngine = .init()) throws -> ExportedImage {
        try render(source: source, recipe: recipe, options: options,
                   metadata: original.flatMap(ExportMetadata.init(contentsOf:)), engine: engine)
    }

    /// Develops and encodes. Blocking: call off the main actor.
    ///
    /// - Parameter metadata: the original's, read once for every preset an
    ///   export renders it with. Nil writes none.
    public static func render(source: DevelopSource, recipe: EditRecipe, options: ExportOptions,
                              metadata: ExportMetadata? = nil,
                              engine: DevelopEngine = .init()) throws -> ExportedImage {
        let output = GeometryMath.outputSize(recipe.normalized.geometry, input: source.orientedSize)
        guard output.width > 0, output.height > 0 else { throw ExportError.emptyPicture }
        let scale = scale(for: output, options.size, dontEnlarge: options.dontEnlarge)
        // Decode at most at full size; any further enlargement is a resample.
        let developed = engine.render(source, recipe: recipe, scale: min(scale, 1), cacheIntermediates: false)
        let prepared = try prepareForEncode(developed.image, developedScale: developed.scale,
                                            output: output, options: options,
                                            alreadyMaterialized: false)
        return try encodePrepared(prepared.image, size: prepared.size, isMaterialized: prepared.isMaterialized,
                                  options: options, metadata: metadata)
    }

    /// Develops and writes directly to `url`, streaming TIFF and PNG through
    /// ImageIO so writing a file never holds an encoded copy in memory
    /// alongside the raw bitmap.
    @discardableResult
    public static func render(source: DevelopSource, recipe: EditRecipe, options: ExportOptions,
                              metadata: ExportMetadata? = nil, to url: URL,
                              engine: DevelopEngine = .init()) throws -> (pixelWidth: Int, pixelHeight: Int) {
        let output = GeometryMath.outputSize(recipe.normalized.geometry, input: source.orientedSize)
        guard output.width > 0, output.height > 0 else { throw ExportError.emptyPicture }
        let scale = scale(for: output, options.size, dontEnlarge: options.dontEnlarge)
        let developed = engine.render(source, recipe: recipe, scale: min(scale, 1), cacheIntermediates: false)
        let prepared = try prepareForEncode(developed.image, developedScale: developed.scale,
                                            output: output, options: options,
                                            alreadyMaterialized: false)
        try writePrepared(prepared.image, size: prepared.size, isMaterialized: prepared.isMaterialized,
                          options: options, metadata: metadata, to: url)
        return (Int(prepared.size.width), Int(prepared.size.height))
    }

    private static func prepareForEncode(
        _ developedImage: CIImage,
        developedScale: Double,
        output: CGSize,
        options: ExportOptions,
        alreadyMaterialized: Bool
    ) throws -> (image: CIImage, size: CGSize, isMaterialized: Bool) {
        let scale = scale(for: output, options.size, dontEnlarge: options.dontEnlarge)
        let target = CGSize(width: max(1, (output.width * scale).rounded()),
                            height: max(1, (output.height * scale).rounded()))
        var image = developedImage
        var isMaterialized = alreadyMaterialized
        if image.extent.origin != .zero {
            image = image.transformed(by: .init(translationX: -image.extent.minX, y: -image.extent.minY))
            isMaterialized = false
        }
        let remainder = scale / developedScale
        if abs(remainder - 1) > 0.001 {
            image = image.lanczosResampled(by: remainder, to: target)
            isMaterialized = false
        }
        let targetRect = CGRect(origin: .zero, size: target)
        if image.extent != targetRect {
            // Exactly the target size, from the origin. Clamped first: a decoder
            // bucket can come back a fraction of a pixel short of the rounded
            // target, and that last row must repeat the edge, not be transparent.
            image = image.clampedToExtent().cropped(to: targetRect)
            isMaterialized = false
        }
        // The frame: the picture laid on a sheet of white or black that is
        // wider by the frame on every side. Before the alpha is set: after
        // it, everything outside the picture counts as opaque black.
        var sized = target
        if let frame = options.frame {
            let pad = frame.pixels(for: target)
            let sheet = framed(target, frame)
            let shade: CIColor = frame.shade == .white ? .white : .black
            image = image.cropped(to: targetRect)
                .transformed(by: .init(translationX: pad, y: pad))
                .composited(over: CIImage(color: shade).cropped(to: CGRect(origin: .zero, size: sheet)))
                .cropped(to: CGRect(origin: .zero, size: sheet))
            sized = sheet
            isMaterialized = false
        }
        // Opaque: a still has no transparency to keep, and a TIFF or PNG
        // should not grow an alpha channel's worth of surprise.
        if !isMaterialized {
            image = image.settingAlphaOne(in: image.extent)
            try checkMemory(of: image)
        }
        return (image, sized, isMaterialized)
    }

    private static func encodePrepared(_ image: CIImage, size sized: CGSize, isMaterialized: Bool,
                                       options: ExportOptions, metadata: ExportMetadata?) throws -> ExportedImage {
        let space = options.colorSpace.cgColorSpace
        let properties = properties(for: options, metadata: metadata, size: sized)
        let tagged = image.settingProperties(properties)
        let data: Data?
        switch options.format {
        case .jpeg(let quality):
            data = context.jpegRepresentation(of: tagged, colorSpace: space, options: lossy(quality))
        case .heif8(let quality):
            data = context.heifRepresentation(of: tagged, format: .RGBA8, colorSpace: space, options: lossy(quality))
        case .heif10(let quality):
            data = try? context.heif10Representation(of: tagged, colorSpace: space, options: lossy(quality))
        case .heif10HDR(let quality):
            // Materialise once into extended-linear half-float so hdrPeak,
            // CIToneMapHeadroom and the gain-map encoder read pixels instead
            // of re-running the full-resolution develop graph 2–3×.
            let materialized = isMaterialized ? image : (materialize(image) ?? image)
            let peak = hdrPeak(of: materialized)
            if peak <= 1 + hdrPeakTolerance {
                data = try? context.heif10Representation(
                    of: materialized.settingProperties(properties), colorSpace: space, options: lossy(quality))
            } else {
                let hdr = materialized.settingContentHeadroom(peak)
                let base = CIFilter.toneMapHeadroom()
                base.inputImage = hdr
                base.sourceHeadroom = peak
                base.targetHeadroom = 1
                var repOptions = lossy(quality)
                repOptions[CIImageRepresentationOption.hdrImage] = hdr
                let sdr = (base.outputImage ?? materialized).settingProperties(properties)
                data = try? context.heif10Representation(of: sdr, colorSpace: space, options: repOptions)
            }
        case .tiff8:
            data = encodeOpaque(tagged, bits: 8, type: .tiff, space: space, properties: properties)
        case .tiff16:
            data = encodeOpaque(tagged, bits: 16, type: .tiff, space: space, properties: properties)
        case .png:
            data = encodeOpaque(tagged, bits: 8, type: .png, space: space, properties: properties)
        }
        guard let data else { throw ExportError.encodeFailed }
        return ExportedImage(data: data, pixelWidth: Int(sized.width), pixelHeight: Int(sized.height))
    }

    private static func writePrepared(_ image: CIImage, size sized: CGSize, isMaterialized: Bool,
                                      options: ExportOptions, metadata: ExportMetadata?, to url: URL) throws {
        let space = options.colorSpace.cgColorSpace
        let properties = properties(for: options, metadata: metadata, size: sized)
        let tagged = image.settingProperties(properties)
        do {
            switch options.format {
            case .jpeg(let quality):
                try context.writeJPEGRepresentation(of: tagged, to: url, colorSpace: space, options: lossy(quality))
            case .heif8(let quality):
                try context.writeHEIFRepresentation(of: tagged, to: url, format: .RGBA8, colorSpace: space,
                                                    options: lossy(quality))
            case .heif10(let quality):
                try context.writeHEIF10Representation(of: tagged, to: url, colorSpace: space, options: lossy(quality))
            case .heif10HDR(let quality):
                let materialized = isMaterialized ? image : (materialize(image) ?? image)
                let peak = hdrPeak(of: materialized)
                if peak <= 1 + hdrPeakTolerance {
                    try context.writeHEIF10Representation(
                        of: materialized.settingProperties(properties), to: url, colorSpace: space,
                        options: lossy(quality))
                } else {
                    let hdr = materialized.settingContentHeadroom(peak)
                    let base = CIFilter.toneMapHeadroom()
                    base.inputImage = hdr
                    base.sourceHeadroom = peak
                    base.targetHeadroom = 1
                    var repOptions = lossy(quality)
                    repOptions[CIImageRepresentationOption.hdrImage] = hdr
                    let sdr = (base.outputImage ?? materialized).settingProperties(properties)
                    try context.writeHEIF10Representation(of: sdr, to: url, colorSpace: space, options: repOptions)
                }
            case .tiff8:
                guard writeOpaque(tagged, bits: 8, type: .tiff, space: space, properties: properties, to: url)
                else { throw ExportError.encodeFailed }
            case .tiff16:
                guard writeOpaque(tagged, bits: 16, type: .tiff, space: space, properties: properties, to: url)
                else { throw ExportError.encodeFailed }
            case .png:
                guard writeOpaque(tagged, bits: 8, type: .png, space: space, properties: properties, to: url)
                else { throw ExportError.encodeFailed }
            }
        } catch let error as ExportError {
            throw error
        } catch {
            throw ExportError.encodeFailed
        }
    }

    /// Renders `image` once into an extended-linear half-float `CGImage`,
    /// preserving HDR headroom and wide-gamut values.
    private static func materialize(_ image: CIImage) -> CIImage? {
        guard let linear = CGColorSpace(name: CGColorSpace.extendedLinearSRGB),
              let cg = context.createCGImage(image, from: image.extent, format: .RGBAh, colorSpace: linear)
        else { return nil }
        return CIImage(cgImage: cg, options: [.colorSpace: linear])
    }

    /// Renders `image` into an RGB bitmap (no alpha) as a `CGImage` ready for
    /// ImageIO TIFF/PNG encoding.
    private static func renderOpaqueCGImage(_ image: CIImage, bits: Int, space: CGColorSpace) -> CGImage? {
        let width = Int(image.extent.width), height = Int(image.extent.height)
        let bytesPerPixel = bits == 16 ? 8 : 4
        let rowBytes = width * bytesPerPixel
        let size = rowBytes * height
        let buffer = UnsafeMutableRawPointer.allocate(byteCount: size, alignment: 16)
        context.render(image, toBitmap: buffer, rowBytes: rowBytes, bounds: image.extent,
                       format: bits == 16 ? .RGBA16 : .RGBA8, colorSpace: space)
        guard let provider = CGDataProvider(dataInfo: nil, data: buffer, size: size,
                                            releaseData: { _, pointer, _ in
                                                UnsafeMutableRawPointer(mutating: pointer).deallocate()
                                            })
        else {
            buffer.deallocate()
            return nil
        }
        var info = CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue)
        if bits == 16 { info.formUnion(.byteOrder16Little) }
        return CGImage(width: width, height: height, bitsPerComponent: bits, bitsPerPixel: bytesPerPixel * 8,
                       bytesPerRow: rowBytes, space: space, bitmapInfo: info, provider: provider,
                       decode: nil, shouldInterpolate: false, intent: .defaultIntent)
    }

    /// TIFF and PNG without an alpha channel. Core Image's writers always
    /// add one, so the picture is rendered once into a bitmap and handed to
    /// ImageIO as RGB with a skipped byte, which it writes as three samples.
    private static func encodeOpaque(_ image: CIImage, bits: Int, type: UTType, space: CGColorSpace,
                                     properties: [String: Any]) -> Data? {
        guard let cg = renderOpaqueCGImage(image, bits: bits, space: space) else { return nil }
        let output = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(output, type.identifier as CFString, 1, nil)
        else { return nil }
        CGImageDestinationAddImage(destination, cg, properties as CFDictionary)
        guard CGImageDestinationFinalize(destination) else { return nil }
        return output as Data
    }

    /// Streams TIFF or PNG directly to `url` through ImageIO without holding
    /// an `NSMutableData` copy in memory alongside the bitmap.
    private static func writeOpaque(_ image: CIImage, bits: Int, type: UTType, space: CGColorSpace,
                                    properties: [String: Any], to url: URL) -> Bool {
        guard let cg = renderOpaqueCGImage(image, bits: bits, space: space),
              let destination = CGImageDestinationCreateWithURL(url as CFURL, type.identifier as CFString, 1, nil)
        else { return false }
        CGImageDestinationAddImage(destination, cg, properties as CFDictionary)
        return CGImageDestinationFinalize(destination)
    }

    /// The most headroom the HDR format is given, as a linear multiple of SDR
    /// white (Core Image's unit: 1 is SDR, 4 is two stops above it).
    static let maximumHDRHeadroom: Float = 16
    /// A peak this close to white is SDR: rounding in a develop graph leaves
    /// a white a hair over 1, and that is no reason for a gain map.
    static let hdrPeakTolerance: Float = 0.01

    /// The brightest component of the picture in linear light, relative to
    /// SDR white, clamped to 1…`maximumHDRHeadroom`. One extra pass of the
    /// graph over the whole picture, for the HDR format only: a reduced copy
    /// would average away exactly the highlights the gain map is for.
    static func hdrPeak(of image: CIImage) -> Float {
        guard let linear = CGColorSpace(name: CGColorSpace.extendedLinearSRGB) else { return 1 }
        let maximum = CIFilter.areaMaximum()
        maximum.inputImage = image
        maximum.extent = image.extent
        guard let output = maximum.outputImage else { return 1 }
        var pixel = [Float](repeating: 0, count: 4)
        pixel.withUnsafeMutableBytes { raw in
            if let base = raw.baseAddress {
                context.render(output, toBitmap: base, rowBytes: 16, bounds: CGRect(x: 0, y: 0, width: 1, height: 1),
                               format: .RGBAf, colorSpace: linear)
            }
        }
        let peak = max(pixel[0], pixel[1], pixel[2])
        guard peak.isFinite else { return 1 }
        return min(max(peak, 1), maximumHDRHeadroom)
    }

    private static func lossy(_ quality: Double) -> [CIImageRepresentationOption: Any] {
        [CIImageRepresentationOption(rawValue: kCGImageDestinationLossyCompressionQuality as String):
            min(max(quality, 0), 1)]
    }

    /// Core Image's own plan for the render: refuses one that would not fit.
    private static func checkMemory(of image: CIImage) throws {
        let extent = image.extent
        let destination = CIRenderDestination(width: Int(extent.width), height: Int(extent.height),
                                              pixelFormat: .rgba16Float, commandBuffer: nil, mtlTextureProvider: nil)
        guard let task = try? context.estimateRender(image, from: extent, to: destination, at: .zero)
        else { return }
        let peak = task.plannedPeakMemory
        if peak > memoryLimit { throw ExportError.tooLarge(estimatedBytes: peak) }
    }

    // MARK: - Metadata

    /// The properties a written file carries. Orientation is always 1: the
    /// render is already upright, and the original's value would turn it again.
    static func properties(for options: ExportOptions, metadata: ExportMetadata?, size: CGSize) -> [String: Any] {
        var result: [String: Any] = [kCGImagePropertyOrientation as String: 1]
        guard options.metadata != .none, let found = metadata?.properties else { return result }

        var keys = [kCGImagePropertyExifDictionary, kCGImagePropertyTIFFDictionary, kCGImagePropertyIPTCDictionary]
        if options.metadata == .all { keys.append(kCGImagePropertyGPSDictionary) }
        for key in keys {
            if let block = found[key as String] { result[key as String] = block }
        }

        // What the render changed.
        var tiff = result[kCGImagePropertyTIFFDictionary as String] as? [String: Any] ?? [:]
        tiff[kCGImagePropertyTIFFOrientation as String] = 1
        result[kCGImagePropertyTIFFDictionary as String] = tiff
        var exif = result[kCGImagePropertyExifDictionary as String] as? [String: Any] ?? [:]
        exif[kCGImagePropertyExifPixelXDimension as String] = Int(size.width)
        exif[kCGImagePropertyExifPixelYDimension as String] = Int(size.height)
        // 1 = sRGB; anything else is "uncalibrated" and the ICC profile speaks.
        exif[kCGImagePropertyExifColorSpace as String] = options.colorSpace == .sRGB ? 1 : 65535
        result[kCGImagePropertyExifDictionary as String] = exif
        return result
    }
}
