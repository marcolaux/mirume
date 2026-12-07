import CoreImage
import Foundation
import ImageIO
import MirumeCore
import Testing
@testable import MirumeDevelop

/// Synthetic stills only: a gradient with a known size, and a JPEG carrying
/// known EXIF and GPS as the "original".
@Suite("Export renderer")
struct ExportRendererTests {
    static let width = 400, height = 300

    func source() -> DevelopSource {
        let gradient = CIFilter.linearGradient()
        gradient.point0 = .zero
        gradient.point1 = CGPoint(x: Self.width, y: 0)
        gradient.color0 = CIColor(red: 0.1, green: 0.2, blue: 0.7)
        gradient.color1 = CIColor(red: 0.9, green: 0.6, blue: 0.1)
        let image = gradient.outputImage!.cropped(to: CGRect(x: 0, y: 0, width: Self.width, height: Self.height))
        return DevelopSource(stillImage: image)
    }

    /// A JPEG with a lens, a make, GPS and a sideways orientation.
    func original() throws -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("export-original-\(UUID().uuidString).jpg")
        let context = CIContext()
        let image = CIImage(color: CIColor(red: 0.5, green: 0.5, blue: 0.5)).cropped(to: CGRect(x: 0, y: 0, width: 64, height: 48))
        let props: [String: Any] = [
            kCGImagePropertyOrientation as String: 6,
            kCGImagePropertyExifDictionary as String: [kCGImagePropertyExifLensModel as String: "TestLens 35mm"],
            kCGImagePropertyTIFFDictionary as String: [kCGImagePropertyTIFFMake as String: "Acme", kCGImagePropertyTIFFOrientation as String: 6],
            kCGImagePropertyGPSDictionary as String: [kCGImagePropertyGPSLatitude as String: 48.5, kCGImagePropertyGPSLatitudeRef as String: "N"],
        ]
        let data = try #require(context.jpegRepresentation(
            of: image.settingProperties(props), colorSpace: CGColorSpace(name: CGColorSpace.sRGB)!, options: [:]))
        try data.write(to: url)
        return url
    }

    func properties(_ data: Data) throws -> [String: Any] {
        let reader = try #require(CGImageSourceCreateWithData(data as CFData, nil))
        return try #require(CGImageSourceCopyPropertiesAtIndex(reader, 0, nil) as? [String: Any])
    }

    func pixelSize(_ props: [String: Any]) -> (Int, Int) {
        (props[kCGImagePropertyPixelWidth as String] as? Int ?? 0, props[kCGImagePropertyPixelHeight as String] as? Int ?? 0)
    }

    @Test("sizes: original, long edge, short edge, percent")
    func sizes() throws {
        let cases: [(ExportOptions.Size, Int, Int)] = [
            (.original, 400, 300), (.longEdge(200), 200, 150), (.shortEdge(150), 200, 150), (.percent(50), 200, 150),
        ]
        for (size, w, h) in cases {
            var options = ExportOptions()
            options.size = size
            let result = try ExportRenderer.render(source: source(), recipe: EditRecipe(), options: options)
            #expect(result.pixelWidth == w && result.pixelHeight == h)
            #expect(pixelSize(try properties(result.data)) == (w, h))
        }
    }

    @Test("size follows crop and quarter turns")
    func geometrySize() throws {
        var recipe = EditRecipe()
        var geometry = EditRecipe.Geometry()
        geometry.quarterTurns = 1
        recipe.geometry = geometry
        let result = try ExportRenderer.render(source: source(), recipe: recipe, options: ExportOptions())
        #expect(result.pixelWidth == 300 && result.pixelHeight == 400)
    }

    @Test("every format decodes, with its depth and type")
    func formats() throws {
        let cases: [(ExportOptions.Format, String, Int)] = [
            (.jpeg(quality: 0.8), "public.jpeg", 8), (.heif8(quality: 0.8), "public.heic", 8),
            (.heif10(quality: 0.8), "public.heic", 10), (.tiff8, "public.tiff", 8),
            (.tiff16, "public.tiff", 16), (.png, "public.png", 8),
            (.heif10HDR(quality: 0.8), "public.heic", 10),
        ]
        for (format, type, depth) in cases {
            var options = ExportOptions()
            options.format = format
            let result = try ExportRenderer.render(source: source(), recipe: EditRecipe(), options: options)
            let reader = try #require(CGImageSourceCreateWithData(result.data as CFData, nil))
            #expect(CGImageSourceGetType(reader) as String? == type, "\(format)")
            #expect(CGImageSourceCreateImageAtIndex(reader, 0, nil) != nil, "\(format) decodes")
            #expect(try properties(result.data)[kCGImagePropertyDepth as String] as? Int == depth, "\(format) depth")
        }
    }

    @Test("TIFF and PNG carry no alpha channel")
    func noAlpha() throws {
        for format in [ExportOptions.Format.tiff8, .tiff16, .png] {
            var options = ExportOptions()
            options.format = format
            let result = try ExportRenderer.render(source: source(), recipe: EditRecipe(), options: options)
            // ImageIO omits the key for a file with three samples per pixel.
            #expect(try properties(result.data)[kCGImagePropertyHasAlpha as String] as? Bool != true, "\(format)")
        }
    }

    @Test("the HDR format carries a gain map auxiliary image")
    func gainMap() throws {
        // A picture with range above SDR white to put in the gain map.
        let bright = CIImage(color: CIColor(red: 3, green: 2.5, blue: 2, colorSpace: CGColorSpace(name: CGColorSpace.extendedLinearSRGB)!)!)
            .cropped(to: CGRect(x: 0, y: 0, width: 128, height: 96))
        var options = ExportOptions()
        options.format = .heif10HDR(quality: 0.8)
        options.colorSpace = .displayP3
        let result = try ExportRenderer.render(source: DevelopSource(stillImage: bright), recipe: EditRecipe(), options: options)
        let reader = try #require(CGImageSourceCreateWithData(result.data as CFData, nil))
        // HEIC stores the ISO gain map; older writers used the Apple type.
        let iso = CGImageSourceCopyAuxiliaryDataInfoAtIndex(reader, 0, kCGImageAuxiliaryDataTypeISOGainMap)
        let apple = CGImageSourceCopyAuxiliaryDataInfoAtIndex(reader, 0, kCGImageAuxiliaryDataTypeHDRGainMap)
        #expect(iso != nil || apple != nil)
        // What a viewer sees: decoded with the gain map applied, the picture
        // has its range back. (macOS 27 moved the headroom out of the top-level
        // properties into the ISO gain map's own metadata.)
        let expanded = try #require(CIImage(data: result.data, options: [.expandToHDR: true]))
        #expect(expanded.contentHeadroom > 2.5, "\(expanded.contentHeadroom)")
    }

    @Test("an SDR picture through the HDR format is the plain 10-bit HEIF: no gain map, no darker base")
    func hdrFormatLeavesSDRAlone() throws {
        var hdrOptions = ExportOptions(format: .heif10HDR(quality: 0.9))
        hdrOptions.colorSpace = .displayP3
        var plainOptions = hdrOptions
        plainOptions.format = .heif10(quality: 0.9)
        let hdr = try ExportRenderer.render(source: source(), recipe: EditRecipe(), options: hdrOptions)
        let plain = try ExportRenderer.render(source: source(), recipe: EditRecipe(), options: plainOptions)
        let reader = try #require(CGImageSourceCreateWithData(hdr.data as CFData, nil))
        #expect(CGImageSourceCopyAuxiliaryDataInfoAtIndex(reader, 0, kCGImageAuxiliaryDataTypeISOGainMap) == nil)
        let hdrMean = try meanSample(hdr.data), plainMean = try meanSample(plain.data)
        #expect(abs(hdrMean - plainMean) < 0.01, "HDR-format base \(hdrMean) vs plain \(plainMean)")
    }

    @Test("the HDR peak is measured, not assumed")
    func hdrPeak() {
        let lin = CGColorSpace(name: CGColorSpace.extendedLinearSRGB)!
        let sdr = CIImage(color: CIColor(red: 0.9, green: 0.5, blue: 0.2, colorSpace: lin)!)
            .cropped(to: CGRect(x: 0, y: 0, width: 64, height: 64))
        #expect(ExportRenderer.hdrPeak(of: sdr) == 1)
        // One bright pixel in an SDR field is found at full size.
        let speck = CIImage(color: CIColor(red: 3, green: 1, blue: 1, colorSpace: lin)!)
            .cropped(to: CGRect(x: 40, y: 20, width: 1, height: 1))
        #expect(abs(ExportRenderer.hdrPeak(of: speck.composited(over: sdr)) - 3) < 0.05)
        let blinding = CIImage(color: CIColor(red: 100, green: 1, blue: 1, colorSpace: lin)!)
            .cropped(to: CGRect(x: 0, y: 0, width: 8, height: 8))
        #expect(ExportRenderer.hdrPeak(of: blinding) == ExportRenderer.maximumHDRHeadroom)
    }

    /// A flat field, resized by every path the renderer has: the still
    /// decoder's downscale, an odd fraction, and the renderer's own enlargement.
    @Test("resizing keeps the edge pixels: no dark frame", arguments: [
        ExportOptions.Size.percent(50), .percent(34.13), .percent(150), .longEdge(1365),
    ])
    func edgesSurviveResize(size: ExportOptions.Size) throws {
        let srgb = CGColorSpace(name: CGColorSpace.sRGB)!
        let flat = CIImage(color: CIColor(red: 0.8, green: 0.5, blue: 0.2, colorSpace: srgb)!)
            .cropped(to: CGRect(x: 0, y: 0, width: 2000, height: 1333))
        var options = ExportOptions(format: .png, size: size)
        options.dontEnlarge = false
        let result = try ExportRenderer.render(source: DevelopSource(stillImage: flat), recipe: EditRecipe(), options: options)
        let (pixels, width, height) = try rgba8(result.data)
        #expect(width == result.pixelWidth && height == result.pixelHeight)
        func red(_ x: Int, _ y: Int) -> Int { Int(pixels[(y * width + x) * 4]) }
        let centre = red(width / 2, height / 2)
        for (x, y) in [(0, height / 2), (width - 1, height / 2), (width / 2, 0), (width / 2, height - 1),
                       (0, 0), (width - 1, height - 1), (1, height / 2), (width / 2, 1)] {
            #expect(abs(red(x, y) - centre) <= 1, "\(size): (\(x), \(y)) is \(red(x, y)), centre \(centre)")
        }
    }

    func rgba8(_ data: Data) throws -> (pixels: [UInt8], width: Int, height: Int) {
        let reader = try #require(CGImageSourceCreateWithData(data as CFData, nil))
        let image = try #require(CGImageSourceCreateImageAtIndex(reader, 0, nil))
        let (w, h) = (image.width, image.height)
        var pixels = [UInt8](repeating: 0, count: w * h * 4)
        let ctx = try #require(CGContext(data: &pixels, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
                                         space: image.colorSpace ?? CGColorSpace(name: CGColorSpace.sRGB)!,
                                         bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
        ctx.draw(image, in: CGRect(x: 0, y: 0, width: w, height: h))
        return (pixels, w, h)
    }

    /// The decoded file's mean sample, 0…1, in its own colour space.
    func meanSample(_ data: Data) throws -> Double {
        let (pixels, w, h) = try rgba8(data)
        var sum = 0
        for i in stride(from: 0, to: pixels.count, by: 4) { sum += Int(pixels[i]) + Int(pixels[i + 1]) + Int(pixels[i + 2]) }
        return Double(sum) / Double(w * h * 3) / 255
    }

    @Test("colour space is embedded")
    func colorSpace() throws {
        var options = ExportOptions()
        options.colorSpace = .displayP3
        let result = try ExportRenderer.render(source: source(), recipe: EditRecipe(), options: options)
        #expect(try properties(result.data)[kCGImagePropertyProfileName as String] as? String == "Display P3")
    }

    @Test("metadata: all copies EXIF, TIFF and GPS, orientation is 1")
    func metadataAll() throws {
        let url = try original()
        defer { try? FileManager.default.removeItem(at: url) }
        var options = ExportOptions()
        options.metadata = .all
        let result = try ExportRenderer.render(source: source(), recipe: EditRecipe(), options: options, metadataFrom: url)
        let props = try properties(result.data)
        let exif = props[kCGImagePropertyExifDictionary as String] as? [String: Any]
        let tiff = props[kCGImagePropertyTIFFDictionary as String] as? [String: Any]
        let gps = props[kCGImagePropertyGPSDictionary as String] as? [String: Any]
        #expect(exif?[kCGImagePropertyExifLensModel as String] as? String == "TestLens 35mm")
        #expect(tiff?[kCGImagePropertyTIFFMake as String] as? String == "Acme")
        #expect(gps?[kCGImagePropertyGPSLatitude as String] as? Double == 48.5)
        #expect(props[kCGImagePropertyOrientation as String] as? Int == 1)
        #expect(tiff?[kCGImagePropertyTIFFOrientation as String] as? Int == 1)
    }

    @Test("metadata: noGPS drops only GPS")
    func metadataNoGPS() throws {
        let url = try original()
        defer { try? FileManager.default.removeItem(at: url) }
        var options = ExportOptions()
        options.metadata = .noGPS
        let result = try ExportRenderer.render(source: source(), recipe: EditRecipe(), options: options, metadataFrom: url)
        let props = try properties(result.data)
        #expect(props[kCGImagePropertyGPSDictionary as String] == nil)
        let exif = props[kCGImagePropertyExifDictionary as String] as? [String: Any]
        #expect(exif?[kCGImagePropertyExifLensModel as String] as? String == "TestLens 35mm")
    }

    @Test("metadata: none carries nothing of the original")
    func metadataNone() throws {
        let url = try original()
        defer { try? FileManager.default.removeItem(at: url) }
        var options = ExportOptions()
        options.metadata = .none
        let result = try ExportRenderer.render(source: source(), recipe: EditRecipe(), options: options, metadataFrom: url)
        let props = try properties(result.data)
        let exif = props[kCGImagePropertyExifDictionary as String] as? [String: Any]
        let tiff = props[kCGImagePropertyTIFFDictionary as String] as? [String: Any]
        #expect(props[kCGImagePropertyGPSDictionary as String] == nil)
        #expect(exif?[kCGImagePropertyExifLensModel as String] == nil)
        #expect(tiff?[kCGImagePropertyTIFFMake as String] == nil)
    }

    @Test("the original file is untouched")
    func originalUntouched() throws {
        let url = try original()
        defer { try? FileManager.default.removeItem(at: url) }
        let before = try Data(contentsOf: url)
        let mtime = try FileManager.default.attributesOfItem(atPath: url.path)[.modificationDate] as? Date
        _ = try ExportRenderer.render(source: source(), recipe: EditRecipe(), options: ExportOptions(), metadataFrom: url)
        #expect(try Data(contentsOf: url) == before)
        #expect(try FileManager.default.attributesOfItem(atPath: url.path)[.modificationDate] as? Date == mtime)
    }

    @Test("naming templates")
    func naming() {
        let date = Calendar(identifier: .gregorian).date(from: DateComponents(year: 2026, month: 10, day: 11, hour: 12))
        #expect(ExportOptions.expand(template: "{name}", name: "IMG_1", date: date, counter: 1) == "IMG_1")
        #expect(ExportOptions.expand(template: "{name}_edit", name: "IMG_1", date: date, counter: 1) == "IMG_1_edit")
        #expect(ExportOptions.expand(template: "{date}_{counter}", name: "IMG_1", date: date, counter: 7) == "2026-10-11_007")
        #expect(ExportOptions.expand(template: "a/b:c", name: "x", date: nil, counter: 1) == "a-b-c")
        #expect(ExportOptions.expand(template: "  ", name: "x", date: nil, counter: 1) == "x")
        #expect(ExportOptions.expand(template: "{date}", name: "x", date: nil, counter: 1) == "undated")
    }

    @Test("options survive a Codable round trip")
    func codable() throws {
        var options = ExportOptions(format: .heif10(quality: 0.7), size: .longEdge(2048), colorSpace: .adobeRGB1998,
                                    metadata: .noGPS, naming: "{name}_{counter}")
        options.size = .percent(33)
        let decoded = try JSONDecoder().decode(ExportOptions.self, from: JSONEncoder().encode(options))
        #expect(decoded == options)
    }

    /// A multi-preset export renders one source several times: Full 100%,
    /// Web, 720 from the same decode.
    @Test("One source renders at several sizes, each the same picture")
    func oneSourceManySizes() throws {
        let encoded = try #require(CIContext().pngRepresentation(
            of: source().developedForTest, format: .RGBA8, colorSpace: CGColorSpace(name: CGColorSpace.sRGB)!))
        let shared = try DevelopSource(stillData: encoded)
        var means: [Double] = []
        for (size, width) in [(ExportOptions.Size.original, 400), (.percent(50), 200), (.percent(25), 100), (.original, 400)] {
            let result = try ExportRenderer.render(source: shared, recipe: EditRecipe(),
                                                   options: ExportOptions(format: .png, size: size))
            #expect(result.pixelWidth == width)
            means.append(try meanSample(result.data))
        }
        #expect(means.allSatisfy { abs($0 - means[0]) < 0.01 }, "\(means)")
    }

    @Test("Metadata read from the original's bytes is the metadata read from its file")
    func metadataFromBytes() throws {
        let url = try original()
        defer { try? FileManager.default.removeItem(at: url) }
        let options = ExportOptions(format: .jpeg(quality: 0.8), metadata: .all)
        let fromFile = try ExportRenderer.render(source: source(), recipe: EditRecipe(), options: options, metadataFrom: url)
        let fromBytes = try ExportRenderer.render(source: source(), recipe: EditRecipe(), options: options,
                                                  metadata: ExportMetadata(data: Data(contentsOf: url)))
        let a = try properties(fromFile.data), b = try properties(fromBytes.data)
        #expect((a[kCGImagePropertyGPSDictionary as String] as? NSDictionary) == (b[kCGImagePropertyGPSDictionary as String] as? NSDictionary))
        #expect((b[kCGImagePropertyTIFFDictionary as String] as? [String: Any])?[kCGImagePropertyTIFFMake as String] as? String == "Acme")
    }
}

private extension DevelopSource {
    /// The source's picture as decoded, for re-encoding as a fixture.
    var developedForTest: CIImage { DevelopEngine().render(self, recipe: EditRecipe(), scale: 1).image }
}
