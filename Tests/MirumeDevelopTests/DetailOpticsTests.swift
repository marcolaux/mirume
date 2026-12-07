import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

/// Phase 3 on synthetic pictures: identity, direction, stale frames, scale.
@Suite("Detail and optics")
struct DetailOpticsTests {
    static let linear = CGColorSpace(name: CGColorSpace.extendedLinearSRGB)
    // Resolving the test cubes: inert for every recipe without a LUT digest,
    // and what lets the look stage join `pairwise` and `staleAll`.
    let engine = DevelopEngine(luts: TestLUTs.standard)

    // MARK: Helpers

    /// A layer over `shape` with a tone, local-stage or smoothing adjustment.
    static func layer(_ shape: EditRecipe.MaskShape, tone: Double = 0, local: Bool = false,
                      smoothing: Double = 0) -> EditRecipe.Layer {
        var adjustments = EditRecipe()
        if tone != 0 { adjustments.exposure = .init(); adjustments.exposure?.exposure = tone }
        if local {
            adjustments.highDynamicRange = .init(); adjustments.highDynamicRange?.shadows = 60
            adjustments.dehaze = .init(); adjustments.dehaze?.amount = 40
            adjustments.clarity = .init(); adjustments.clarity?.clarity = 50
        }
        if smoothing != 0 { adjustments.smoothing = .init(amount: smoothing, texture: 20) }
        return .init(name: "layer", mask: .init(components: [.init(shape)]), adjustments: adjustments)
    }

    /// A picture from a function of (x, y) with y counted from the top.
    func make(_ width: Int, _ height: Int, _ f: (Int, Int) -> SIMD3<Float>) -> CIImage {
        var pixels = [Float](repeating: 1, count: width * height * 4)
        for y in 0..<height {
            for x in 0..<width {
                let c = f(x, y)
                let i = (y * width + x) * 4
                pixels[i] = c.x; pixels[i + 1] = c.y; pixels[i + 2] = c.z
            }
        }
        let data = pixels.withUnsafeBufferPointer { Data(buffer: $0) }
        return CIImage(bitmapData: data, bytesPerRow: width * 16, size: CGSize(width: width, height: height),
                       format: .RGBAf, colorSpace: Self.linear)
    }

    struct Pixels {
        var width: Int
        var height: Int
        var data: [Float]
        subscript(x: Int, y: Int) -> SIMD3<Float> {
            let i = (y * width + x) * 4
            return SIMD3(data[i], data[i + 1], data[i + 2])
        }
        func luma(_ x: Int, _ y: Int) -> Float {
            let c = self[x, y]
            return 0.2126 * c.x + 0.7152 * c.y + 0.0722 * c.z
        }
    }

    func read(_ image: CIImage, context: CIContext = DevelopEngineTests.context) -> Pixels {
        let rect = image.extent.integral
        let w = Int(rect.width), h = Int(rect.height)
        var data = [Float](repeating: 0, count: w * h * 4)
        data.withUnsafeMutableBytes { buffer in
            if let base = buffer.baseAddress {
                context.render(image, toBitmap: base, rowBytes: w * 16, bounds: rect,
                               format: .RGBAf, colorSpace: Self.linear)
            }
        }
        return Pixels(width: w, height: h, data: data)
    }

    func render(_ image: CIImage, scale: Double = 1, context: CIContext = DevelopEngineTests.context,
                _ edit: (inout EditRecipe) -> Void) -> Pixels {
        var recipe = EditRecipe()
        edit(&recipe)
        let developed = engine.render(DevelopSource(stillImage: image), recipe: recipe, scale: scale).image
        return read(developed, context: context)
    }

    /// Two passes in Double: E[x²] − mean² in Float cancelled to noise of
    /// the order of the variances being compared.
    func variance(_ p: Pixels, x: Range<Int>, y: Range<Int>, channel: (Pixels, Int, Int) -> Float) -> Float {
        var values: [Double] = []
        values.reserveCapacity(x.count * y.count)
        for j in y { for i in x { values.append(Double(channel(p, i, j))) } }
        let mean = values.reduce(0, +) / Double(max(values.count, 1))
        let sum = values.reduce(0) { $0 + ($1 - mean) * ($1 - mean) }
        return Float(sum / Double(max(values.count, 1)))
    }

    /// A picture with structure at several scales and some colour, so an
    /// operator that does something shows it.
    func scene(_ w: Int = 400, _ h: Int = 300) -> CIImage {
        make(w, h) { x, y in
            let u = Float(x) / Float(w), v = Float(y) / Float(h)
            let base = 0.15 + 0.5 * u * (1 - v) + 0.1 * sin(u * 25) * cos(v * 18)
            let edge: Float = x > w / 2 ? 0.25 : 0
            return SIMD3(base + edge, base * 0.8 + edge * 0.5, base * 0.6 + 0.05)
        }
    }

    func maxDifference(_ a: Pixels, _ b: Pixels) -> Float {
        zip(a.data, b.data).map { abs($0 - $1) }.max() ?? 0
    }

    func meanDifference(_ a: Pixels, _ b: Pixels) -> Float {
        let sum = zip(a.data, b.data).reduce(Float(0)) { $0 + abs($1.0 - $1.1) }
        return sum / Float(max(a.data.count, 1))
    }

    // MARK: Identity

    @Test("An empty or zero-amount group changes nothing")
    func identity() {
        let image = scene()
        let reference = render(image) { _ in }
        let edits: [(String, (inout EditRecipe) -> Void)] = [
            ("clarity", { var c = EditRecipe.Clarity(); c.method = .punch; $0.clarity = c }),
            ("dehaze", { $0.dehaze = .init() }),
            ("vignette", { var v = EditRecipe.Vignette(); v.feather = 10; v.midpoint = 20; $0.vignette = v }),
            ("sharpening", { var s = EditRecipe.Sharpening(); s.radius = 2; $0.sharpening = s }),
            ("noise reduction", { $0.noiseReduction = .init(luminance: 0, color: 0, detail: 30) }),
            ("grain", { var g = EditRecipe.Grain(); g.granularity = 90; g.kind = .harsh; $0.grain = g }),
            ("purple fringe", { $0.purpleFringe = .init() }),
            ("moire", { $0.moire = .init() }),
            ("lens", { $0.lens = .init() }),
            ("keystone", { var k = EditRecipe.Keystone(); k.aspect = 40; $0.keystone = k }),
        ]
        for (name, edit) in edits {
            let out = render(image, edit)
            #expect(maxDifference(out, reference) < 1e-4, "\(name) changed an untouched picture")
        }
    }

    // MARK: Direction

    @Test("A vignette darkens the corners and not the centre")
    func vignetteDirection() {
        let image = make(400, 300) { _, _ in SIMD3(0.4, 0.4, 0.4) }
        let out = render(image) { var v = EditRecipe.Vignette(); v.amount = -80; $0.vignette = v }
        #expect(abs(out.luma(200, 150) - 0.4) < 0.01, "centre \(out.luma(200, 150))")
        #expect(out.luma(2, 2) < 0.4 * 0.6, "corner \(out.luma(2, 2))")
        let light = render(image) { var v = EditRecipe.Vignette(); v.amount = 80; $0.vignette = v }
        #expect(light.luma(2, 2) > 0.4 * 1.5)
    }

    @Test("Roundness: the frame's ellipse darkens a wide frame's top edge more than a circle does")
    func vignetteRoundness() {
        let image = make(600, 200) { _, _ in SIMD3(0.4, 0.4, 0.4) }
        func shaded(_ roundness: Double) -> Pixels {
            render(image) {
                var v = EditRecipe.Vignette(); v.amount = -100; v.roundness = roundness; v.feather = 30; $0.vignette = v
            }
        }
        let ellipse = shaded(-100), circle = shaded(100)
        // The ellipse follows the frame: the top edge's middle is as far out
        // as the left edge's. The circle is sized by the half-diagonal, so
        // the top edge is near its centre and the left edge nearer its rim.
        #expect(ellipse.luma(300, 2) < circle.luma(300, 2), "top: \(ellipse.luma(300, 2)) vs \(circle.luma(300, 2))")
        #expect(ellipse.luma(4, 100) > circle.luma(4, 100), "left: \(ellipse.luma(4, 100)) vs \(circle.luma(4, 100))")
    }

    @Test("Sharpening raises edge contrast, and a threshold spares a faint edge")
    func sharpeningDirection() {
        let image = make(200, 100) { x, _ in x < 100 ? SIMD3(0.2, 0.2, 0.2) : SIMD3(0.5, 0.5, 0.5) }
        let plain = render(image) { _ in }
        let sharp = render(image) { var s = EditRecipe.Sharpening(); s.amount = 200; s.threshold = 0; $0.sharpening = s }
        #expect(sharp.luma(98, 50) < plain.luma(98, 50) - 0.01, "dark side undershoots")
        #expect(sharp.luma(101, 50) > plain.luma(101, 50) + 0.01, "bright side overshoots")
        #expect(abs(sharp.luma(20, 50) - 0.2) < 1e-3, "flat areas are untouched")

        let faint = make(200, 100) { x, _ in x < 100 ? SIMD3(0.2, 0.2, 0.2) : SIMD3(0.205, 0.205, 0.205) }
        let gated = render(faint) { var s = EditRecipe.Sharpening(); s.amount = 300; s.threshold = 10; $0.sharpening = s }
        let open = render(faint) { var s = EditRecipe.Sharpening(); s.amount = 300; s.threshold = 0; $0.sharpening = s }
        let gatedStep = abs(gated.luma(101, 50) - gated.luma(98, 50))
        let openStep = abs(open.luma(101, 50) - open.luma(98, 50))
        #expect(gatedStep < openStep, "threshold \(gatedStep) vs open \(openStep)")
    }

    @Test("Halo suppression limits the overshoot")
    func haloSuppression() {
        let image = make(200, 100) { x, _ in x < 100 ? SIMD3(0.05, 0.05, 0.05) : SIMD3(0.6, 0.6, 0.6) }
        func overshoot(_ halo: Double) -> Float {
            let out = render(image) {
                var s = EditRecipe.Sharpening(); s.amount = 400; s.threshold = 0; s.haloSuppression = halo; $0.sharpening = s
            }
            return out.luma(102, 50) - 0.6
        }
        #expect(overshoot(100) < overshoot(0))
    }

    @Test("Clarity raises local contrast on a soft pattern; negative lowers it")
    func clarityDirection() {
        let image = make(800, 500) { x, y in
            let v = 0.18 + 0.05 * sin(Float(x) / 40) * cos(Float(y) / 40)
            return SIMD3(v, v, v)
        }
        func spread(_ clarity: Double) -> Float {
            let out = render(image) { var c = EditRecipe.Clarity(); c.clarity = clarity; $0.clarity = c }
            return variance(out, x: 100..<700, y: 100..<400) { $0.luma($1, $2) }
        }
        let flat = spread(0), more = spread(80), less = spread(-80)
        #expect(more > flat * 1.2, "\(more) vs \(flat)")
        #expect(less < flat * 0.9, "\(less) vs \(flat)")
    }

    @Test("Structure raises fine contrast")
    func structureDirection() {
        let image = make(400, 300) { x, y in
            let v = 0.18 + 0.03 * sin(Float(x) / 3) * cos(Float(y) / 3)
            return SIMD3(v, v, v)
        }
        func spread(_ structure: Double) -> Float {
            let out = render(image) { var c = EditRecipe.Clarity(); c.structure = structure; $0.clarity = c }
            return variance(out, x: 50..<350, y: 50..<250) { $0.luma($1, $2) }
        }
        #expect(spread(80) > spread(0) * 1.3)
    }

    @Test("Clarity keeps hue: natural scales channels together")
    func clarityKeepsChroma() {
        let image = make(400, 300) { x, y in
            let v = 0.18 + 0.06 * sin(Float(x) / 30)
            return SIMD3(v * 1.4, v, v * 0.6)
        }
        let out = render(image) { var c = EditRecipe.Clarity(); c.clarity = 90; $0.clarity = c }
        for x in stride(from: 40, to: 360, by: 37) {
            let p = out[x, 150]
            #expect(abs(p.x / p.y - 1.4) < 0.03 && abs(p.z / p.y - 0.6) < 0.03, "at \(x): \(p)")
        }
    }

    @Test("Dehaze lifts contrast under a grey veil, and a negative amount lowers it")
    func dehazeDirection() {
        // A scene of dark and mid areas under a bright veil.
        let image = make(600, 400) { x, y in
            let scene: Float = ((x / 60) + (y / 60)) % 2 == 0 ? 0.04 : 0.16
            let veil: Float = 0.45
            let v = scene * 0.45 + veil * 0.55
            return SIMD3(v, v, v * 1.02)
        }
        func spread(_ amount: Double) -> Float {
            let out = render(image) { $0.dehaze = .init(); $0.dehaze?.amount = amount }
            return variance(out, x: 20..<580, y: 20..<380) { $0.luma($1, $2) }
        }
        let before = spread(0)
        #expect(spread(70) > before * 1.5, "\(spread(70)) vs \(before)")
        let hazier = spread(-70)
        #expect(hazier < before * 0.8, "\(hazier) vs \(before)")
    }

    @Test("Distortion moves an off-centre point radially, and the corner stays full")
    func distortionDirection() {
        let w = 600, h = 400
        let dot = make(w, h) { x, y in
            let d = hypot(Float(x - 450), Float(y - 100))
            let v: Float = d < 4 ? 1 : 0.05
            return SIMD3(v, v, v)
        }
        func centroid(_ p: Pixels) -> (Double, Double) {
            var sx = 0.0, sy = 0.0, s = 0.0
            for y in 0..<p.height { for x in 0..<p.width {
                let v = Double(max(p.luma(x, y) - 0.2, 0))
                sx += v * Double(x); sy += v * Double(y); s += v
            } }
            return (sx / max(s, 1e-9), sy / max(s, 1e-9))
        }
        func radius(_ distortion: Double) -> Double {
            let out = render(dot) { $0.lens = .init(); $0.lens?.distortion = distortion }
            let (cx, cy) = centroid(out)
            return hypot(cx - Double(w) / 2, cy - Double(h) / 2)
        }
        let neutral = radius(0)
        #expect(abs(neutral - hypot(450.0 - 300, 100.0 - 200)) < 1)
        #expect(radius(60) > neutral + 3, "positive moves it outward")
        #expect(radius(-60) < neutral - 3, "negative moves it inward")

        let flat = make(w, h) { _, _ in SIMD3(0.5, 0.5, 0.5) }
        let out = render(flat) { $0.lens = .init(); $0.lens?.distortion = -100 }
        #expect(abs(out.luma(0, 0) - 0.5) < 1e-3, "no empty corner after a pincushion correction")
    }

    @Test("Chromatic aberration shifts red against green, radially")
    func chromaticAberration() {
        let w = 600, h = 400
        let white = make(w, h) { x, y in
            let d = hypot(Float(x - 500), Float(y - 200))
            let v: Float = d < 3 ? 1 : 0
            return SIMD3(v, v, v)
        }
        func channelCentroidX(_ p: Pixels, _ c: Int) -> Double {
            var sx = 0.0, s = 0.0
            for y in 0..<p.height { for x in 0..<p.width {
                let v = Double(p[x, y][c])
                sx += v * Double(x); s += v
            } }
            return sx / max(s, 1e-9)
        }
        let out = render(white) { $0.lens = .init(); $0.lens?.redCyan = 100 }
        let red = channelCentroidX(out, 0), green = channelCentroidX(out, 1)
        // Red samples 0.2% farther out, so its copy sits ~0.2% of 200 px nearer.
        #expect(red < green - 0.2, "red \(red), green \(green)")
        #expect(abs(channelCentroidX(out, 2) - green) < 0.1, "blue untouched")
    }

    @Test("Light falloff brightens the corners, not the centre")
    func lightFalloff() {
        let flat = make(400, 300) { _, _ in SIMD3(0.2, 0.2, 0.2) }
        let out = render(flat) { $0.lens = .init(); $0.lens?.lightFalloff = 100 }
        #expect(abs(out.luma(200, 150) - 0.2) < 1e-3)
        #expect(out.luma(1, 1) > 0.2 * 1.8, "corner \(out.luma(1, 1))")
    }

    @Test("Keystone: the quad's corners map to the frame's corners and back")
    func keystoneMath() {
        var k = EditRecipe.Keystone()
        k.vertical = 60
        k.horizontal = -35
        k.aspect = 60
        let quad = GeometryMath.keystoneQuad(k)
        let unit = [CGPoint(x: 0, y: 0), CGPoint(x: 1, y: 0), CGPoint(x: 1, y: 1), CGPoint(x: 0, y: 1)]
        for (corner, target) in zip(quad, unit) {
            let mapped = GeometryMath.keystoneMap(corner, keystone: k)
            #expect(abs(mapped.x - target.x) < 1e-9 && abs(mapped.y - target.y) < 1e-9, "\(corner) → \(mapped)")
        }
        let p = CGPoint(x: 0.3, y: 0.7)
        let there = GeometryMath.keystoneMap(p, keystone: k)
        let back = GeometryMath.keystoneUnmap(there, keystone: k)
        #expect(abs(back.x - p.x) < 1e-9 && abs(back.y - p.y) < 1e-9)
        #expect(GeometryMath.keystoneMap(p, keystone: .init()) == p)
    }

    @Test("Keystone: positive vertical pulls the top's corners in, negative the bottom's")
    func keystoneSigns() {
        var k = EditRecipe.Keystone()
        k.vertical = 50
        let up = GeometryMath.keystoneQuad(k)
        #expect(up[0].x > 0.05 && up[1].x < 0.95, "top corners in")
        #expect(up[3].x == 0 && up[2].x == 1, "bottom untouched")
        k.vertical = -50
        let down = GeometryMath.keystoneQuad(k)
        #expect(down[3].x > 0.05 && down[2].x < 0.95, "bottom corners in")
    }

    @Test("Keystone renders the quad's corner marker at the frame's corner, size unchanged")
    func keystoneRender() {
        let w = 400, h = 300
        var k = EditRecipe.Keystone()
        k.vertical = 50
        k.aspect = 0
        let quad = GeometryMath.keystoneQuad(k)
        // Mark a patch at the quad's top-left corner in the uncorrected picture.
        let cx = quad[0].x * Double(w), cy = quad[0].y * Double(h)
        let marked = make(w, h) { x, y in
            abs(Double(x) - cx) < 6 && abs(Double(y) - cy) < 6 ? SIMD3(1, 1, 1) : SIMD3(0.1, 0.1, 0.1)
        }
        let out = render(marked) { $0.keystone = k }
        #expect(out.width == w && out.height == h)
        #expect(out.luma(3, 3) > 0.4, "marker at the corner: \(out.luma(3, 3))")
        #expect(out.luma(200, 150) < 0.2)
        // The picture is geometry-neutral for the crop: size comes from `outputSize`.
        #expect(GeometryMath.outputSize(nil, input: CGSize(width: w, height: h)) == CGSize(width: w, height: h))
    }

    // MARK: Noise

    func noisy(_ w: Int = 200, _ h: Int = 200, chroma: Bool = false) -> CIImage {
        var seed: UInt32 = 12345
        func rand() -> Float {
            seed = seed &* 1664525 &+ 1013904223
            return Float(seed >> 8) / Float(1 << 24) - 0.5
        }
        return make(w, h) { _, _ in
            let n = rand() * 0.1
            if chroma {
                let m = rand() * 0.1
                return SIMD3(0.3 + m, 0.3, 0.3 - m)
            }
            return SIMD3(0.3 + n, 0.3 + n, 0.3 + n)
        }
    }

    @Test("Luminance noise reduction of a still lowers the variance of noise")
    func luminanceNoise() {
        let image = noisy()
        let before = variance(render(image) { _ in }, x: 20..<180, y: 20..<180) { $0.luma($1, $2) }
        let after = variance(render(image) { $0.noiseReduction = .init(luminance: 70) },
                             x: 20..<180, y: 20..<180) { $0.luma($1, $2) }
        #expect(after < before * 0.6, "\(after) vs \(before)")
    }

    @Test("Colour noise reduction lowers chroma noise and keeps luminance")
    func colourNoise() {
        let image = noisy(chroma: true)
        func chromaVariance(_ p: Pixels) -> Float {
            variance(p, x: 20..<180, y: 20..<180) { $0[$1, $2].x - $0[$1, $2].z }
        }
        let before = render(image) { _ in }
        let after = render(image) { $0.noiseReduction = .init(color: 80) }
        #expect(chromaVariance(after) < chromaVariance(before) * 0.5)
        let lumaShift = abs(after.luma(100, 100) - before.luma(100, 100))
        #expect(lumaShift < 0.05)
    }

    @Test("Grain adds variance to a flat patch, in midtones more than in highlights, and is stable")
    func grain() {
        let mid = make(300, 200) { _, _ in SIMD3(0.2, 0.2, 0.2) }
        let bright = make(300, 200) { _, _ in SIMD3(0.95, 0.95, 0.95) }
        func spread(_ image: CIImage) -> Float {
            let out = render(image) { var g = EditRecipe.Grain(); g.amount = 80; $0.grain = g }
            return variance(out, x: 20..<280, y: 20..<180) { $0.luma($1, $2) }
        }
        #expect(spread(mid) > 1e-5)
        #expect(spread(mid) > spread(bright))
        let a = render(mid) { var g = EditRecipe.Grain(); g.amount = 80; $0.grain = g }
        let b = render(mid) { var g = EditRecipe.Grain(); g.amount = 80; $0.grain = g }
        #expect(maxDifference(a, b) == 0, "same coordinate, same grain")
    }

    @Test("A grain seed gives each frame its own grain, the same every time, and 0 is a still's")
    func grainSeed() {
        let flat = make(300, 200) { _, _ in SIMD3(0.2, 0.2, 0.2) }
        var recipe = EditRecipe()
        recipe.grain = .init(); recipe.grain?.amount = 80
        func frame(_ seed: Double) -> Pixels {
            read(engine.render(DevelopSource(stillImage: flat), recipe: recipe, scale: 1, grainSeed: seed).image)
        }
        let still = render(flat) { $0.grain = .init(); $0.grain?.amount = 80 }
        #expect(maxDifference(frame(0), still) == 0, "seed 0 is the still's grain")
        #expect(maxDifference(frame(1), frame(1)) == 0, "the same frame, the same grain")
        #expect(maxDifference(frame(1), frame(2)) > 0.01, "another frame, other grain")
        #expect(maxDifference(frame(1), frame(0)) > 0.01)
        // Same strength: seeding moves the noise, it does not change it.
        func sd(_ p: Pixels) -> Float { variance(p, x: 20..<280, y: 20..<180) { $0.luma($1, $2) }.squareRoot() }
        #expect(abs(sd(frame(7)) - sd(frame(0))) < sd(frame(0)) * 0.2)
    }

    @Test("Purple fringe desaturates magenta at an edge, leaves green and flat purple")
    func purpleFringe() {
        func tint(_ colour: SIMD3<Float>, edge: Bool) -> Float {
            let image = make(200, 100) { x, _ in
                guard edge else { return colour }
                return x < 100 ? SIMD3(0.02, 0.02, 0.02) : colour
            }
            let out = render(image) { $0.purpleFringe = .init(); $0.purpleFringe?.amount = 100 }
            // A pixel or two off the edge: where a fringe is.
            let p = out[101, 50]
            return max(p.x, p.y, p.z) - min(p.x, p.y, p.z)
        }
        let purple = SIMD3<Float>(0.5, 0.1, 0.5)
        let green = SIMD3<Float>(0.1, 0.5, 0.1)
        #expect(tint(purple, edge: true) < 0.1, "edge purple")
        #expect(tint(green, edge: true) > 0.35, "edge green")
        #expect(tint(purple, edge: false) > 0.35, "flat purple")
    }

    // MARK: Stale frames

    /// One context, A B A B: each result must equal that edit rendered alone
    /// on a fresh context. (Core Image returned the previous output for the
    /// second sampler kernel once; these are colour and warp kernels, and
    /// this is the check that keeps it so.)
    func alternate(_ name: String, _ a: @escaping (inout EditRecipe) -> Void,
                   _ b: @escaping (inout EditRecipe) -> Void, sourceCount: Int = 2) {
        let options: [CIContextOption: Any] = [.workingColorSpace: Self.linear as Any, .cacheIntermediates: true]
        let fresh = { CIContext(options: options) }
        let images = (0..<sourceCount).map { i in scene(220 + i * 8, 160) }
        func one(_ edit: (inout EditRecipe) -> Void, _ image: CIImage, _ context: CIContext) -> Pixels {
            render(image, context: context, edit)
        }
        let shared = fresh()
        for round in 0..<2 {
            for (index, image) in images.enumerated() {
                for (label, edit) in [("A", a), ("B", b)] {
                    let alone = one(edit, image, fresh())
                    let together = one(edit, image, shared)
                    #expect(maxDifference(alone, together) < 1e-3,
                            "\(name) \(label) round \(round) image \(index) differed")
                }
            }
        }
        // And A really differs from B, so the check can fail.
        let image = images[0]
        #expect(maxDifference(one(a, image, shared), one(b, image, shared)) > 1e-3, "\(name): A equals B")
    }

    @Test("Lens warp, channel merge and falloff never return a stale frame")
    func staleLens() {
        alternate("distortion", { $0.lens = .init(); $0.lens?.distortion = 40 },
                  { $0.lens = .init(); $0.lens?.distortion = -40 })
        alternate("aberration", { $0.lens = .init(); $0.lens?.redCyan = 80 },
                  { $0.lens = .init(); $0.lens?.blueYellow = -80; $0.lens?.distortion = 20 })
        alternate("falloff", { $0.lens = .init(); $0.lens?.lightFalloff = 60 },
                  { $0.lens = .init(); $0.lens?.lightFalloff = -60 })
    }

    @Test("Noise, dehaze and local contrast never return a stale frame")
    func staleLocal() {
        alternate("chroma denoise", { $0.noiseReduction = .init(color: 90) },
                  { $0.noiseReduction = .init(luminance: 60) })
        alternate("dehaze", { $0.dehaze = .init(); $0.dehaze?.amount = 60 },
                  { $0.dehaze = .init(); $0.dehaze?.amount = -60 })
        alternate("clarity", { $0.clarity = .init(); $0.clarity?.clarity = 70 },
                  { $0.clarity = .init(); $0.clarity?.structure = -70; $0.clarity?.method = .punch })
    }

    @Test("Sharpening, fringe and finish never return a stale frame")
    func staleDetail() {
        alternate("sharpen", { $0.sharpening = .init(); $0.sharpening?.amount = 300 },
                  { $0.sharpening = .init(); $0.sharpening?.amount = 100; $0.sharpening?.haloSuppression = 80 })
        alternate("fringe", { $0.purpleFringe = .init(); $0.purpleFringe?.amount = 100 },
                  { $0.purpleFringe = .init(); $0.purpleFringe?.amount = 100; $0.colorBalance = .init()
                      $0.colorBalance?.master = .init(hue: 300, amount: 80) })
        alternate("finish", { $0.vignette = .init(); $0.vignette?.amount = -70 },
                  { $0.grain = .init(); $0.grain?.amount = 70 })
        alternate("keystone", { $0.keystone = .init(); $0.keystone?.vertical = 40 },
                  { $0.keystone = .init(); $0.keystone?.horizontal = -40 })
    }

    @Test("Everything together, alternating with nothing, stays consistent")
    func staleAll() {
        let all: (inout EditRecipe) -> Void = {
            $0.clarity = .init(); $0.clarity?.clarity = 40; $0.clarity?.structure = 30
            $0.dehaze = .init(); $0.dehaze?.amount = 30
            $0.highDynamicRange = .init(); $0.highDynamicRange?.shadows = 30
            $0.sharpening = .init(); $0.sharpening?.amount = 150
            $0.purpleFringe = .init(); $0.purpleFringe?.amount = 50
            $0.vignette = .init(); $0.vignette?.amount = -40
            $0.grain = .init(); $0.grain?.amount = 30
            $0.lens = .init(); $0.lens?.distortion = 10; $0.lens?.redCyan = 20; $0.lens?.lightFalloff = 20
            $0.keystone = .init(); $0.keystone?.vertical = 20
            $0.noiseReduction = .init(luminance: 30, color: 30)
            $0.luts = [.init(digest: "constant")]
        }
        alternate("all", all, { _ in })
    }

    typealias Edit = (inout EditRecipe) -> Void

    /// Every ordered pair of operations on one context, the first rendering
    /// the same picture the second then does: the second must come out as it
    /// does on a fresh context. This is the pattern that returned stale
    /// frames while all kernels shared one Metal library, colour kernels
    /// included (docs/DEVELOP.md, "Kernel cache hazard"): a render with one
    /// tool, then one with another, from the same source.
    @Test("Any tool after any other tool, on one context, gives its own frame",
          arguments: [true])
    func pairwise(cacheIntermediates: Bool) {
        let edits: [(String, Edit)] = [
            ("falloff", { $0.lens = .init(); $0.lens?.lightFalloff = 100 }),
            ("distortion", { $0.lens = .init(); $0.lens?.distortion = 60 }),
            ("aberration", { $0.lens = .init(); $0.lens?.redCyan = 100 }),
            ("vignette", { $0.vignette = .init(); $0.vignette?.amount = -100 }),
            ("grain", { $0.grain = .init(); $0.grain?.amount = 100 }),
            ("sharpen", { $0.sharpening = .init(); $0.sharpening?.amount = 300 }),
            ("fringe", { $0.purpleFringe = .init(); $0.purpleFringe?.amount = 100 }),
            ("sharpen + fringe", { $0.sharpening = .init(); $0.sharpening?.amount = 200
                $0.purpleFringe = .init(); $0.purpleFringe?.amount = 80 }),
            ("dehaze", { $0.dehaze = .init(); $0.dehaze?.amount = 80 }),
            ("clarity", { $0.clarity = .init(); $0.clarity?.clarity = 80 }),
            ("colour noise", { $0.noiseReduction = .init(color: 80) }),
            ("luminance noise", { $0.noiseReduction = .init(luminance: 80) }),
            ("tone", { $0.exposure = .init(); $0.exposure?.contrast = 50 }),
            ("colour", { $0.colorBalance = .init(); $0.colorBalance?.master = .init(hue: 200, amount: 60) }),
            ("hdr", { $0.highDynamicRange = .init(); $0.highDynamicRange?.shadows = 60 }),
            ("keystone", { $0.keystone = .init(); $0.keystone?.vertical = 50 }),
            // Layers: the `develop` kernel a second time in one graph, the
            // range, smoothing and blend kernels, a layer's local stages.
            ("layer exposure", { $0.layers = [Self.layer(.full, tone: 1)] }),
            ("layer under a base tone", {
                $0.exposure = .init(); $0.exposure?.contrast = 30
                $0.layers = [Self.layer(.linear(.init(start: .init(x: 0.2, y: 0.5), end: .init(x: 0.8, y: 0.5))), tone: -1)]
            }),
            ("layer local", { $0.layers = [Self.layer(.full, local: true)] }),
            ("layer smoothing", { $0.layers = [Self.layer(.full, smoothing: 80)] }),
            ("layer colour range", { $0.layers = [Self.layer(.colorRange(.init(hue: 29, width: 80, smoothness: 50)), tone: -1)] }),
            ("layer luminance range", { $0.layers = [Self.layer(.luminanceRange(.init(low: 0.2, high: 0.5, softness: 0.1)), tone: 1)] }),
            ("layer clone", {
                var l = Self.layer(.radial(.init(center: .init(x: 0.6, y: 0.5), radiusX: 0.15, radiusY: 0.15)))
                l.retouch = .init(mode: .clone, offset: .init(x: -0.3, y: 0.1))
                $0.layers = [l]
            }),
            ("layer heal", {
                var l = Self.layer(.radial(.init(center: .init(x: 0.6, y: 0.5), radiusX: 0.15, radiusY: 0.15)), tone: 0.5)
                l.retouch = .init(mode: .heal, offset: .init(x: -0.3, y: 0.1))
                $0.layers = [l]
            }),
            ("two layers", {
                $0.layers = [Self.layer(.full, tone: 0.5),
                             Self.layer(.radial(.init(center: .init(x: 0.5, y: 0.5), radiusX: 0.3, radiusY: 0.2)), tone: -1)]
            }),
            // The look stage: `CIColorCube` at full intensity and, with the
            // blend below it, `CIDissolveTransition` too.
            ("lut", { $0.luts = [.init(digest: "constant")] }),
            ("lut half", { $0.luts = [.init(digest: "identity", intensity: 40)] }),
            // The monochrome toolset's kernels: structure's three (luminance,
            // the edge-avoiding pass at both edge limits, the apply) and toning.
            ("zone structure", { $0.monochrome = .init(); $0.monochrome?.structureMidtones = 80 }),
            ("structure", { $0.monochrome = .init(); $0.monochrome?.structure = -60 }),
            ("fine structure", { $0.monochrome = .init(); $0.monochrome?.fineStructure = 100 }),
            ("layer structure", {
                var l = Self.layer(.radial(.init(center: .init(x: 0.5, y: 0.5), radiusX: 0.3, radiusY: 0.3)))
                l.adjustments.monochrome = .init(); l.adjustments.monochrome?.structure = 80
                $0.layers = [l]
            }),
            ("toning", { $0.monochrome = .init(); $0.monochrome?.toning = EditRecipe.Toning.Preset.sepia.toning }),
            ("film grain", { var g = EditRecipe.Grain(); g.kind = .film; g.amount = 70; g.hardness = 40; $0.grain = g }),
            // Adaptive tone: both blur widths and the texture-free tone.
            ("adaptive tone", { $0.adaptiveTone = .init(); $0.adaptiveTone?.dynamicBrightness = 80 }),
            ("soft contrast", { $0.adaptiveTone = .init(); $0.adaptiveTone?.softContrast = -70 }),
            ("layer adaptive tone", {
                var l = Self.layer(.radial(.init(center: .init(x: 0.5, y: 0.5), radiusX: 0.3, radiusY: 0.3)))
                l.adjustments.adaptiveTone = .init(); l.adjustments.adaptiveTone?.amplifyWhites = 80
                $0.layers = [l]
            }),
            // A control point and a control line: the bell, the similarity
            // kernel and the 1 × 1 reference under the point.
            ("control point", {
                $0.layers = [Self.layer(.radial(.init(center: .init(x: 0.4, y: 0.5), radiusX: 0.2, radiusY: 0.2, feather: 100,
                                                      falloff: .bell, tone: 60, color: 40)), tone: 1)]
            }),
            ("control line", {
                $0.layers = [Self.layer(.linear(.init(start: .init(x: 0.3, y: 0.5), end: .init(x: 0.8, y: 0.5), tone: 80)), tone: -1)]
            }),
            ("burn edges", { $0.burnEdges = .init(); $0.burnEdges?.left = .init(strength: 80); $0.burnEdges?.top = .init(strength: 40, size: 30) }),
            ("vignette centre", { $0.vignette = .init(); $0.vignette?.amount = -60; $0.vignette?.centerX = 50 }),
            ("protection", {
                $0.exposure = .init(); $0.exposure?.exposure = 1.5
                $0.protection = .init(shadows: 40, highlights: 80)
            }),
        ]
        let options: [CIContextOption: Any] = [
            .workingColorSpace: Self.linear as Any, .cacheIntermediates: cacheIntermediates,
        ]
        let image = noisy(300, 200)
        let source = DevelopSource(stillImage: image)
        func go(_ edit: Edit, _ context: CIContext) -> Pixels {
            var recipe = EditRecipe()
            edit(&recipe)
            return read(engine.render(source, recipe: recipe, scale: 1).image, context: context)
        }
        var references: [String: Pixels] = [:]
        for (name, edit) in edits { references[name] = go(edit, CIContext(options: options)) }
        var stale: [String] = []
        for (first, a) in edits {
            // One context per first tool, then every other tool after it (and
            // after each other): any tool after any other.
            let context = CIContext(options: options)
            _ = go(a, context)
            for (second, b) in edits where first != second {
                if let reference = references[second], maxDifference(reference, go(b, context)) > 1e-3 {
                    stale.append("\(first) → \(second)")
                }
            }
        }
        #expect(stale.isEmpty, "stale frames: \(stale.joined(separator: ", "))")
    }

    @Test("A flat field stays flat to its border under the local tools, at an odd size too")
    func flatToTheBorder() {
        // Rendered at 100%, so the bases come from the half-scale reference:
        // 3001 × 2001 gave +19 to +23 levels in one corner before `reduced`.
        let edits: [(String, (inout EditRecipe) -> Void)] = [
            ("shadows", { $0.highDynamicRange = .init(); $0.highDynamicRange?.shadows = 60 }),
            ("highlights", { $0.highDynamicRange = .init(); $0.highDynamicRange?.highlights = 60 }),
            ("clarity", { $0.clarity = .init(); $0.clarity?.clarity = 60 }),
            ("dehaze", { $0.dehaze = .init(); $0.dehaze?.amount = 60 }),
        ]
        for (w, h) in [(3001, 2001), (3000, 2000)] {
            let image = make(w, h) { _, _ in SIMD3(0.5, 0.5, 0.5) }
            for (name, edit) in edits {
                let p = render(image, edit)
                let centre = p.luma(w / 2, h / 2)
                for (x, y) in [(0, 0), (5, 5), (40, 40), (0, h / 2), (w - 1, h - 1), (w - 6, 5), (w / 2, h - 1)] {
                    #expect(abs(p.luma(x, y) / centre - 1) < 0.004, "\(name) \(w)×\(h) at \(x),\(y)")
                }
            }
        }
    }

    @Test("Sharpening and fringe in one pass match the two passes in turn")
    func fusedDetail() {
        let image = make(300, 200) { x, y in
            let edge: Float = x > 150 ? 0.45 : 0.04
            let purple: Float = (y / 25) % 2 == 0 ? 0.3 : 0
            return SIMD3(edge + purple, edge * 0.5, edge + purple * 1.2)
        }
        func sharpen(_ r: inout EditRecipe) { r.sharpening = .init(); r.sharpening?.amount = 250; r.sharpening?.threshold = 0 }
        func fringe(_ r: inout EditRecipe) { r.purpleFringe = .init(); r.purpleFringe?.amount = 80 }
        let fused = render(image) { sharpen(&$0); fringe(&$0) }
        // The two in turn: the first render's output is the second's source.
        var first = EditRecipe()
        sharpen(&first)
        let sharpened = engine.render(DevelopSource(stillImage: image), recipe: first, scale: 1).image
        let turn = render(sharpened) { fringe(&$0) }
        #expect(maxDifference(fused, turn) < 0.06, "fused vs sequential: \(maxDifference(fused, turn))")
        #expect(meanDifference(fused, turn) < 0.004)
    }

    @Test("At 100% the local bases from the half-scale reference match the full-frame ones")
    func referenceBases() {
        let image = make(1200, 800) { x, y in
            let u = Float(x) / 1200, v = Float(y) / 800
            // A veil, a gradient and some structure: dehaze, clarity and the
            // shadow lift all have something to do.
            let g = 0.1 + 0.25 * u * (1 - v) + 0.04 * sin(u * 30) * cos(v * 22) + 0.2 * (x > 600 ? 1 : 0)
            return SIMD3(g, g * 0.9, g * 0.8)
        }
        var recipe = EditRecipe()
        recipe.clarity = .init(); recipe.clarity?.clarity = 60
        recipe.dehaze = .init(); recipe.dehaze?.amount = 40
        recipe.highDynamicRange = .init(); recipe.highDynamicRange?.shadows = 50
        recipe.lens = .init(); recipe.lens?.distortion = 20
        let source = DevelopSource(stillImage: image)
        let viaReference = read(engine.render(source, recipe: recipe, scale: 1).image)
        // The same graph with the bases taken from the frame itself.
        let direct = read(engine.graph(source.image(scale: 1, recipe: recipe).image,
                                       recipe: recipe, source: source, scale: 1))
        let none = read(engine.render(source, recipe: EditRecipe(), scale: 1).image)
        let effect = meanDifference(direct, none)
        #expect(effect > 0.02, "the edit does something: \(effect)")
        #expect(meanDifference(viaReference, direct) < effect * 0.1,
                "reference bases drift \(meanDifference(viaReference, direct)) against an effect of \(effect)")
    }

    // MARK: Extended range

    /// A value of 2 (twice display white) must come out above 1 through
    /// every stage, or HDR export and an EDR canvas would clip silently.
    @Test("Values above display white survive every stage")
    func extendedRange() {
        let bright = make(300, 200) { _, _ in SIMD3(2.0, 1.6, 1.2) }
        let edits: [(String, (inout EditRecipe) -> Void)] = [
            ("identity", { _ in }),
            ("contrast", { $0.exposure = .init(); $0.exposure?.contrast = 40 }),
            ("brightness", { $0.exposure = .init(); $0.exposure?.brightness = 30 }),
            ("saturation", { $0.exposure = .init(); $0.exposure?.saturation = 30 }),
            ("levels", { $0.levels = .init(); $0.levels?.rgb.inputWhite = 0.9; $0.levels?.rgb.inputBlack = 0.02 }),
            ("curve", { $0.curves = .init(); $0.curves?.rgb = [.init(0, 0), .init(0.3, 0.25), .init(0.7, 0.78), .init(1, 1)] }),
            ("colour balance", { $0.colorBalance = .init(); $0.colorBalance?.highlights = .init(hue: 40, amount: 40) }),
            ("colour editor", { var e = EditRecipe.ColorEditor(); e[.orange] = .init(saturation: 30); $0.colorEditor = e }),
            ("hdr", { $0.highDynamicRange = .init(); $0.highDynamicRange?.highlights = -40; $0.highDynamicRange?.whites = 20 }),
            ("clarity", { $0.clarity = .init(); $0.clarity?.clarity = 50; $0.clarity?.structure = 40 }),
            ("dehaze", { $0.dehaze = .init(); $0.dehaze?.amount = 30 }),
            ("sharpening", { $0.sharpening = .init(); $0.sharpening?.amount = 200 }),
            ("fringe", { $0.purpleFringe = .init(); $0.purpleFringe?.amount = 50 }),
            ("grain", { $0.grain = .init(); $0.grain?.amount = 30 }),
            ("keystone", { $0.keystone = .init(); $0.keystone?.vertical = 10 }),
            ("rotation", { $0.geometry = .init(); $0.geometry?.angle = 2 }),
            ("noise reduction", { $0.noiseReduction = .init(luminance: 30, color: 30) }),
            ("lens", { $0.lens = .init(); $0.lens?.distortion = 10 }),
            ("layer", { $0.layers = [Self.layer(.full, tone: 0.3)] }),
        ]
        for (name, edit) in edits {
            let out = render(bright, edit)
            let p = out[150, 100]
            #expect(p.x > 1.2, "\(name): red \(p.x) was clipped from 2.0")
            #expect(p.x.isFinite && p.y.isFinite && p.z.isFinite, "\(name): not finite")
        }
    }

    @Test("The decoder's extended range is a recipe flag, off by default, and part of the proxy key")
    func extendedRangeFlag() throws {
        #expect(EditRecipe.BaseCharacteristics().highDynamicRange == false)
        var recipe = EditRecipe()
        recipe.base = .init()
        recipe.base?.highDynamicRange = true
        let data = try JSONEncoder().encode(recipe)
        let back = try JSONDecoder().decode(EditRecipe.self, from: data)
        #expect(back.base?.highDynamicRange == true)
        // A recipe written before the flag existed decodes with it off.
        let old = #"{"base":{"toneCurve":"linear"}}"#.data(using: .utf8) ?? Data()
        let decoded = try JSONDecoder().decode(EditRecipe.self, from: old)
        #expect(decoded.base?.highDynamicRange == false)
        #expect(recipe.normalized.base != nil, "the flag alone is an edit")
    }

    // MARK: Exposure warning

    @Test("The clipping warning marks white red and black blue, and leaves the rest")
    func clippingWarning() {
        func warned(_ r: Float, _ g: Float, _ b: Float) -> SIMD3<Float> {
            let image = make(8, 8) { _, _ in SIMD3(r, g, b) }
            return read(engine.clippingWarning(image))[4, 4]
        }
        #expect(warned(0.5, 0.4, 0.3) == SIMD3(0.5, 0.4, 0.3), "midtones pass")
        #expect(warned(1.0, 1.0, 1.0) == SIMD3(1, 0, 0), "white")
        #expect(warned(2.5, 1.2, 0.9) == SIMD3(1, 0, 0), "above white (EDR)")
        #expect(warned(1.0, 0.4, 0.3) == SIMD3(1, 0, 0), "one clipped channel is a clip")
        #expect(warned(0, 0, 0) == SIMD3(0, 0, 1), "black")
        #expect(warned(0, 0.3, 0) == SIMD3(0, 0.3, 0), "black in two channels is not black")
        #expect(warned(0.9, 0.9, 0.9) == SIMD3(0.9, 0.9, 0.9), "near white is not white")
    }

    @Test("The warning, alternating with renders, never returns a stale frame")
    func staleClippingWarning() {
        let options: [CIContextOption: Any] = [.workingColorSpace: Self.linear as Any, .cacheIntermediates: true]
        let image = make(240, 160) { x, _ in
            let v = Float(x) / 240 * 1.6
            return SIMD3(v, v * 0.9, v * 0.8)
        }
        let source = DevelopSource(stillImage: image)
        func go(_ edit: (inout EditRecipe) -> Void, warn: Bool, _ context: CIContext) -> Pixels {
            var recipe = EditRecipe()
            edit(&recipe)
            var out = engine.render(source, recipe: recipe, scale: 1).image
            if warn { out = engine.clippingWarning(out) }
            return read(out, context: context)
        }
        let steps: [(String, (inout EditRecipe) -> Void, Bool)] = [
            ("warn plain", { _ in }, true),
            ("tone", { $0.exposure = .init(); $0.exposure?.exposure = -1 }, false),
            ("warn tone", { $0.exposure = .init(); $0.exposure?.exposure = -1 }, true),
            ("vignette", { $0.vignette = .init(); $0.vignette?.amount = -50 }, false),
            ("warn vignette", { $0.vignette = .init(); $0.vignette?.amount = -50 }, true),
            ("warn plain again", { _ in }, true),
        ]
        let shared = CIContext(options: options)
        for (name, edit, warn) in steps {
            let alone = go(edit, warn: warn, CIContext(options: options))
            let together = go(edit, warn: warn, shared)
            #expect(maxDifference(alone, together) < 1e-3, "\(name) differed on a shared context")
        }
        // And the warning does mark the bright end of the ramp.
        let marked = go({ _ in }, warn: true, shared)
        #expect(marked[230, 80].x == 1 && marked[230, 80].y == 0, "bright end is red: \(marked[230, 80])")
        #expect(abs(marked[20, 80].x - 20.0 / 240 * 1.6) < 0.01, "dark end is untouched")
    }

    // MARK: Scale

    @Test("Clarity at half scale matches the full render scaled down")
    func fitMatchesFull() {
        let image = make(1200, 800) { x, y in
            let u = Float(x) / 1200, v = Float(y) / 800
            let g = 0.18 + 0.07 * sin(u * 14) * cos(v * 11) + 0.05 * u
            return SIMD3(g, g * 0.9, g * 0.8)
        }
        let edit: (inout EditRecipe) -> Void = {
            $0.clarity = .init(); $0.clarity?.clarity = 80
            $0.dehaze = .init(); $0.dehaze?.amount = 30
            $0.vignette = .init(); $0.vignette?.amount = -50
        }
        let full = render(image, scale: 1, edit)
        let half = render(image, scale: 0.5, edit)
        // The full render, scaled down by the same filter the half render's
        // source used.
        var recipe = EditRecipe()
        edit(&recipe)
        let developed = engine.render(DevelopSource(stillImage: image), recipe: recipe, scale: 1).image
        let filter = CIFilter.lanczosScaleTransform()
        filter.inputImage = developed
        filter.scale = 0.5
        filter.aspectRatio = 1
        let down = read((filter.outputImage ?? developed).cropped(to: CGRect(x: 0, y: 0, width: 600, height: 400)))
        let none = render(image, scale: 0.5) { _ in }
        let effect = meanDifference(half, none)
        let drift = meanDifference(half, down)
        #expect(effect > 0.01, "the edit does something: \(effect)")
        #expect(drift < effect * 0.25, "fit differs from 100% by \(drift) against an effect of \(effect)")
        _ = full
    }
}
