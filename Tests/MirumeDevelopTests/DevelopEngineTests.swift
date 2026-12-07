import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

/// Every case runs the real kernels on the GPU against synthetic patches with
/// known values, never a photo.
@Suite("Develop engine")
struct DevelopEngineTests {
    static let linear = CGColorSpace(name: CGColorSpace.extendedLinearSRGB)
    static let context = CIContext(options: [.workingColorSpace: linear as Any, .cacheIntermediates: false])
    // Resolving the test cubes: inert for every recipe without a LUT digest,
    // and what lets the LUT join the stale-frame matrices.
    let engine = DevelopEngine(luts: TestLUTs.standard)

    /// A flat patch whose working-space values are exactly `rgb`.
    func patch(_ r: Float, _ g: Float, _ b: Float, size: Int = 8) -> CIImage {
        let pixels = [Float](repeating: 0, count: size * size * 4).enumerated().map { i, _ in
            [r, g, b, 1][i % 4]
        }
        let data = pixels.withUnsafeBufferPointer { Data(buffer: $0) }
        return CIImage(bitmapData: data, bytesPerRow: size * 16,
                       size: CGSize(width: size, height: size), format: .RGBAf, colorSpace: Self.linear)
    }

    /// The centre pixel's working-space value.
    func sample(_ image: CIImage) -> SIMD3<Float> {
        var out = [Float](repeating: 0, count: 4)
        let x = image.extent.midX.rounded(.down), y = image.extent.midY.rounded(.down)
        out.withUnsafeMutableBytes { buffer in
            Self.context.render(image, toBitmap: buffer.baseAddress!, rowBytes: 16,
                                bounds: CGRect(x: x, y: y, width: 1, height: 1),
                                format: .RGBAf, colorSpace: Self.linear)
        }
        return SIMD3(out[0], out[1], out[2])
    }

    func develop(_ image: CIImage, _ edit: (inout EditRecipe) -> Void) -> CIImage {
        var recipe = EditRecipe()
        edit(&recipe)
        return engine.render(DevelopSource(stillImage: image), recipe: recipe, scale: 1).image
    }

    func encode(_ x: Double) -> Double { x <= 0.0031308 ? x * 12.92 : 1.055 * pow(x, 1 / 2.4) - 0.055 }
    func decode(_ x: Double) -> Double { x <= 0.04045 ? x / 12.92 : pow((x + 0.055) / 1.055, 2.4) }

    @Test("Kernels compile")
    func kernelsCompile() throws {
        _ = try KernelLibrary()
    }

    @Test("An empty recipe leaves every value alone")
    func identity() {
        let out = sample(develop(patch(0.18, 0.4, 0.02)) { _ in })
        #expect(abs(out.x - 0.18) < 1e-3 && abs(out.y - 0.4) < 1e-3 && abs(out.z - 0.02) < 1e-3)
    }

    @Test("+1 EV on a still doubles linear light")
    func exposureDoubles() {
        let out = sample(develop(patch(0.1, 0.2, 0.05)) { $0.exposure = .init(); $0.exposure?.exposure = 1 })
        #expect(abs(out.x - 0.2) < 2e-3 && abs(out.y - 0.4) < 2e-3 && abs(out.z - 0.1) < 2e-3, "got \(out)")
    }

    @Test("Saturation −100 makes grey of the same luminance")
    func desaturate() {
        let out = sample(develop(patch(0.4, 0.1, 0.05)) { $0.exposure = .init(); $0.exposure?.saturation = -100 })
        let luminance: Float = 0.2126 * 0.4 + 0.7152 * 0.1 + 0.0722 * 0.05
        #expect(abs(out.x - out.y) < 1e-3 && abs(out.y - out.z) < 1e-3)
        #expect(abs(out.x - luminance) < 2e-3)
    }

    @Test("Contrast pins mid-grey, black and white")
    func contrastPins() {
        let mid = Float(decode(0.5))
        for value in [Float(0), mid, 1] {
            let out = sample(develop(patch(value, value, value)) { $0.exposure = .init(); $0.exposure?.contrast = 80 })
            #expect(abs(out.x - value) < 2e-3, "contrast moved \(value) to \(out.x)")
        }
        let shadow = Float(decode(0.25))
        let out = sample(develop(patch(shadow, shadow, shadow)) { $0.exposure = .init(); $0.exposure?.contrast = 80 })
        #expect(out.x < shadow, "positive contrast should darken a quarter tone")
    }

    @Test("An RGB curve point moves display values onto it")
    func curvePoint() {
        let mid = Float(decode(0.5))
        let out = sample(develop(patch(mid, mid, mid)) {
            $0.curves = .init()
            $0.curves?.rgb = [.init(0, 0), .init(0.5, 0.7), .init(1, 1)]
        })
        #expect(abs(encode(Double(out.x)) - 0.7) < 3e-3)
    }

    @Test("Levels: white point at 0.5 maps display 0.5 to white")
    func levelsWhitePoint() {
        let mid = Float(decode(0.5))
        let out = sample(develop(patch(mid, mid, mid)) {
            $0.levels = .init()
            $0.levels?.rgb.inputWhite = 0.5
        })
        #expect(abs(out.x - 1) < 3e-3)
    }

    @Test("Shadows lift a dark patch and leave a bright one")
    func shadowsLift() {
        let dark = sample(develop(patch(0.01, 0.01, 0.01, size: 64)) { $0.highDynamicRange = .init(); $0.highDynamicRange?.shadows = 60 })
        let bright = sample(develop(patch(0.6, 0.6, 0.6, size: 64)) { $0.highDynamicRange = .init(); $0.highDynamicRange?.shadows = 60 })
        #expect(dark.x > 0.015)
        #expect(abs(bright.x - 0.6) < 0.02)
    }

    @Test("Highlights pull a bright patch down and leave a dark one")
    func highlightsRecover() {
        let bright = sample(develop(patch(0.9, 0.9, 0.9, size: 64)) { $0.highDynamicRange = .init(); $0.highDynamicRange?.highlights = 60 })
        let dark = sample(develop(patch(0.01, 0.01, 0.01, size: 64)) { $0.highDynamicRange = .init(); $0.highDynamicRange?.highlights = 60 })
        #expect(bright.x < 0.8)
        #expect(abs(dark.x - 0.01) < 0.002)
    }

    @Test("A quarter turn swaps width and height; a crop sets the size")
    func geometrySizes() {
        let source = patch(0.2, 0.2, 0.2).cropped(to: CGRect(x: 0, y: 0, width: 8, height: 4))
        let turned = develop(source) { $0.geometry = .init(); $0.geometry?.quarterTurns = 1 }
        #expect(turned.extent.size == CGSize(width: 4, height: 8))
        #expect(turned.extent.origin == .zero)

        let cropped = develop(patch(0.2, 0.2, 0.2, size: 100)) {
            $0.geometry = .init()
            $0.geometry?.crop = NormalizedRect(x: 0.1, y: 0.2, width: 0.5, height: 0.25)
        }
        #expect(cropped.extent.size == CGSize(width: 50, height: 25))
    }

    @Test("Straightening without a crop leaves no empty corner")
    func straightenInscribes() {
        let rect = GeometryMath.inscribed(angle: 10, size: CGSize(width: 300, height: 200))
        #expect(rect.width < 1 && rect.width == rect.height)
        let out = develop(patch(0.3, 0.3, 0.3, size: 200)) { $0.geometry = .init(); $0.geometry?.angle = 10 }
        // A corner pixel would be transparent black if the rotation left a gap.
        var corner = [Float](repeating: 0, count: 4)
        corner.withUnsafeMutableBytes { buffer in
            Self.context.render(out, toBitmap: buffer.baseAddress!, rowBytes: 16,
                                bounds: CGRect(x: 0, y: 0, width: 1, height: 1), format: .RGBAf, colorSpace: Self.linear)
        }
        #expect(corner[3] > 0.99 && abs(corner[0] - 0.3) < 1e-2)
    }

    @Test("A monotone curve never overshoots its points")
    func monotone() {
        let curve = MonotoneCurve([.init(0, 0), .init(0.3, 0.6), .init(0.35, 0.62), .init(1, 1)])
        var previous = -1.0
        for i in 0...1000 {
            let y = curve.value(at: Double(i) / 1000)
            #expect(y >= previous - 1e-12)
            #expect(y <= 1 + 1e-12)
            previous = y
        }
    }

    @Test("The histogram of a flat patch is one bin")
    func histogramFlat() throws {
        let mid = Float(decode(0.5))
        let probe = HistogramProbe(context: Self.context)
        let histogram = try #require(probe.measure(patch(mid, mid, mid, size: 32)))
        let peak = histogram.green.enumerated().max(by: { $0.element < $1.element })?.offset ?? -1
        #expect(abs(peak - 128) <= 1)
        #expect(abs(histogram.green.reduce(0, +) - 1) < 1e-2)
    }

    @Test("A tile render is a JPEG no larger than asked, in the crop's shape")
    func tileRender() throws {
        let source = DevelopSource(stillImage: patch(0.2, 0.3, 0.4, size: 400))
        var recipe = EditRecipe()
        recipe.geometry = .init()
        recipe.geometry?.crop = NormalizedRect(x: 0, y: 0, width: 1, height: 0.5)
        let rendered = try #require(engine.renderJPEG(source, recipe: recipe, longEdge: 128))
        #expect(rendered.pixelWidth == 128 && rendered.pixelHeight == 64)
        #expect(rendered.data.starts(with: [0xFF, 0xD8]), "JPEG magic")
    }
}
