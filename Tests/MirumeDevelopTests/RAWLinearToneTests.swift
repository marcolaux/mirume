import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

/// Highlights and shadows inside the decoder, on a synthetic DNG: a left to
/// right ramp, so the bright side and the dark side can be read separately.
@Suite("RAW linear tone")
struct RAWLinearToneTests {
    static let linear = CGColorSpace(name: CGColorSpace.extendedLinearSRGB)
    static let context = CIContext(options: [.workingColorSpace: linear as Any, .cacheIntermediates: false])
    let engine = DevelopEngine(luts: TestLUTs.standard)

    func source() throws -> DevelopSource {
        try DevelopSource(rawData: SyntheticDNG.make(width: 1024, height: 768), identifierHint: "dng")
    }

    func pixels(_ image: CIImage) -> [Float] {
        let extent = image.extent.integral
        var out = [Float](repeating: 0, count: Int(extent.width) * Int(extent.height) * 4)
        out.withUnsafeMutableBytes { buffer in
            Self.context.render(image, toBitmap: buffer.baseAddress!, rowBytes: Int(extent.width) * 16,
                                bounds: extent, format: .RGBAf, colorSpace: Self.linear)
        }
        return out
    }

    func recipe(highlights: Double = 0, shadows: Double = 0, whites: Double = 0) -> EditRecipe {
        var recipe = EditRecipe()
        recipe.highDynamicRange = .init()
        recipe.highDynamicRange?.highlights = highlights
        recipe.highDynamicRange?.shadows = shadows
        recipe.highDynamicRange?.whites = whites
        return recipe
    }

    /// The mean green of the columns between two fractions of the width.
    func mean(_ px: [Float], width: Int, from: Double, to: Double) -> Float {
        let height = px.count / 4 / width
        var sum: Float = 0
        var count: Float = 0
        for y in 0..<height {
            for x in Int(Double(width) * from)..<Int(Double(width) * to) {
                sum += px[(y * width + x) * 4 + 1]
                count += 1
            }
        }
        return sum / count
    }

    func largestDifference(_ a: [Float], _ b: [Float]) -> Float {
        zip(a, b).reduce(0) { max($0, abs($1.0 - $1.1)) }
    }

    @Test("Back at zero, the decode is what it was before the slider moved")
    func zeroRestoresTheDecode() throws {
        let source = try source()
        let before = pixels(source.image(scale: 0.25, recipe: EditRecipe()).image)
        let moved = pixels(source.image(scale: 0.25, recipe: recipe(highlights: 80, shadows: 80)).image)
        #expect(largestDifference(before, moved) > 0.01)
        let after = pixels(source.image(scale: 0.25, recipe: EditRecipe()).image)
        #expect(largestDifference(before, after) < 1e-4)
    }

    /// The decoder's own shadow bias is off and the filter subtracts the same
    /// black point itself, so an untouched recipe must still give the
    /// decoder's own picture. In display levels, where a black point shows.
    @Test("An untouched recipe is the decoder's own picture, at any exposure")
    func untouchedMatchesTheDecoder() throws {
        let data = SyntheticDNG.make(width: 1024, height: 768)
        let source = try DevelopSource(rawData: data, identifierHint: "dng")
        func encode(_ x: Float) -> Float {
            let a = max(min(x, 1), 0)
            return a <= 0.0031308 ? a * 12.92 : 1.055 * pow(a, 1 / 2.4) - 0.055
        }
        for stops in [-2.0, 0, 1] {
            let own = try #require(DevelopSource.makeFilter(data, hint: "dng"))
            #expect(own.shadowBias != 0, "the fixture must have a bias for this to test anything")
            own.scaleFactor = 0.25
            own.exposure = Float(stops)
            own.scaleFactor = 0.25
            let decoder = pixels(try #require(own.outputImage)).map(encode)
            var recipe = EditRecipe()
            recipe.exposure = .init()
            recipe.exposure?.exposure = stops
            let ours = pixels(source.image(scale: 0.25, recipe: recipe).image).map(encode)
            let levels = largestDifference(decoder, ours) * 255
            #expect(levels < 1.5, "\(stops) EV: \(levels) levels")
        }
    }

    /// Shadows at 0 and just above it share one decoder setting now, so the
    /// first tick of a drag changes the picture by that tick alone.
    @Test("Shadows have no jump as they leave zero, at any exposure")
    func noJumpLeavingZero() throws {
        let source = try source()
        func encode(_ x: Float) -> Float {
            let a = max(min(x, 1), 0)
            return a <= 0.0031308 ? a * 12.92 : 1.055 * pow(a, 1 / 2.4) - 0.055
        }
        for stops in [-2.0, 0, 1] {
            var flat = EditRecipe()
            flat.exposure = .init()
            flat.exposure?.exposure = stops
            var barely = recipe(shadows: 0.1)
            barely.exposure = flat.exposure
            let before = pixels(source.image(scale: 0.25, recipe: flat).image).map(encode)
            let after = pixels(source.image(scale: 0.25, recipe: barely).image).map(encode)
            let levels = largestDifference(before, after) * 255
            #expect(levels < 2.5, "\(stops) EV: \(levels) levels")
        }
    }

    @Test("Highlights recover the bright side and leave the dark side")
    func highlightsRecover() throws {
        let source = try source()
        let width = 256
        let flat = pixels(source.image(scale: 0.25, recipe: EditRecipe()).image)
        let pulled = pixels(source.image(scale: 0.25, recipe: recipe(highlights: 100)).image)
        let flatBright = mean(flat, width: width, from: 0.7, to: 0.85)
        let pulledBright = mean(pulled, width: width, from: 0.7, to: 0.85)
        let flatDark = mean(flat, width: width, from: 0, to: 0.05)
        let pulledDark = mean(pulled, width: width, from: 0, to: 0.05)
        #expect(pulledBright < flatBright * 0.9, "\(flatBright) → \(pulledBright)")
        #expect(abs(pulledDark - flatDark) < flatDark * 0.1 + 0.002, "\(flatDark) → \(pulledDark)")
    }

    @Test("Negative highlights brighten")
    func highlightsBrighten() throws {
        let source = try source()
        let flat = pixels(source.image(scale: 0.25, recipe: EditRecipe()).image)
        let raised = pixels(source.image(scale: 0.25, recipe: recipe(highlights: -60)).image)
        #expect(mean(raised, width: 256, from: 0.4, to: 0.6) > mean(flat, width: 256, from: 0.4, to: 0.6))
    }

    @Test("Each new amount is used, in both directions, with no stale frame")
    func noStaleFrames() throws {
        let source = try source()
        let amounts = [recipe(highlights: 90), recipe(shadows: 90), recipe(highlights: 40),
                       recipe(highlights: 90), EditRecipe(), recipe(shadows: 90)]
        let frames = amounts.map { pixels(source.image(scale: 0.25, recipe: $0).image) }
        #expect(largestDifference(frames[0], frames[1]) > 0.01)
        #expect(largestDifference(frames[0], frames[2]) > 0.01)
        #expect(largestDifference(frames[0], frames[3]) < 1e-4)
        #expect(largestDifference(frames[1], frames[5]) < 1e-4)
    }

    /// `hdrTone` now runs twice in one graph on a RAW — in the decoder for
    /// highlights and shadows, after it for whites and blacks — which is the
    /// shape of the stale-frame hazard (docs/DEVELOP.md). Alternating the two
    /// must give each combination its own frame.
    @Test("Highlights in the decoder and whites after it alternate without a stale frame")
    func twoUsesOfOneKernel() throws {
        let source = try source()
        let both = recipe(highlights: 90, whites: 60)
        let frames = [both, recipe(highlights: 90), recipe(whites: 60), both, recipe(highlights: 90), recipe(whites: 60)]
            .map { pixels(engine.render(source, recipe: $0, scale: 0.25).image) }
        #expect(largestDifference(frames[0], frames[1]) > 0.01)
        #expect(largestDifference(frames[0], frames[2]) > 0.01)
        #expect(largestDifference(frames[1], frames[2]) > 0.01)
        #expect(largestDifference(frames[0], frames[3]) < 1e-4)
        #expect(largestDifference(frames[1], frames[4]) < 1e-4)
        #expect(largestDifference(frames[2], frames[5]) < 1e-4)
    }

    /// The decoder has done a RAW's highlights and shadows; the HDR stage must
    /// not do them a second time.
    @Test("The engine leaves a RAW's highlights and shadows to the decoder")
    func notAppliedTwice() throws {
        let raw = try source()
        let toned = recipe(highlights: 70, shadows: 50, whites: 20)
        let after = try #require(DevelopEngine.hdrAfterSource(toned, source: raw))
        #expect(after.highlights == 0 && after.shadows == 0 && after.whites == 20)
        #expect(DevelopEngine.hdrAfterSource(recipe(highlights: 70), source: raw) == nil)

        let still = DevelopSource(stillImage: CIImage(color: .gray).cropped(to: CGRect(x: 0, y: 0, width: 8, height: 8)))
        #expect(DevelopEngine.hdrAfterSource(toned, source: still) == toned.highDynamicRange)

        let direct = pixels(raw.image(scale: 0.25, recipe: recipe(highlights: 70)).image)
        let developed = pixels(engine.render(raw, recipe: recipe(highlights: 70), scale: 0.25).image)
        #expect(largestDifference(direct, developed) < 2e-3)
    }

    @Test("The reduced scales agree on the look")
    func sameLookAcrossScales() throws {
        let source = try source()
        let toned = recipe(highlights: 100)
        let half = pixels(source.image(scale: 0.5, recipe: toned).image)
        let quarter = pixels(source.image(scale: 0.25, recipe: toned).image)
        #expect(abs(mean(half, width: 512, from: 0.7, to: 0.85) - mean(quarter, width: 256, from: 0.7, to: 0.85)) < 0.01)
    }

    /// The kernel's desaturation, on a flat coloured patch with itself as
    /// base, so the pull is known: white-bright red, p.x = 1, and the base
    /// weight at 1.0 linear is 0.696, a pull of 1.39 stops.
    @Test("Recovered highlights give up colour only when pulled, and only as asked")
    func desaturationFollowsThePull() throws {
        let kernel = KernelLibrary.shared.hdrTone
        func run(_ rgb: (Float, Float, Float), highlights: Double, desaturation: Double) throws -> (chroma: Float, luminance: Float) {
            let size = 8
            let px = (0..<size * size * 4).map { [rgb.0, rgb.1, rgb.2, 1][$0 % 4] }
            let data = px.withUnsafeBufferPointer { Data(buffer: $0) }
            let patch = CIImage(bitmapData: data, bytesPerRow: size * 16, size: CGSize(width: size, height: size),
                                format: .RGBAf, colorSpace: Self.linear)
            let out = try #require(kernel.apply(extent: patch.extent, arguments: [
                patch, patch, CIVector(x: highlights, y: 0, z: 0, w: 0), desaturation]))
            let p = pixels(out)
            let r = p[0], g = p[1], b = p[2]
            return ((max(r, g, b) - min(r, g, b)) / max(r, g, b), 0.2126 * r + 0.7152 * g + 0.0722 * b)
        }
        let red: (Float, Float, Float) = (1.0, 0.5, 0.5)
        let plain = try run(red, highlights: 1, desaturation: 0)
        #expect(abs(plain.chroma - 0.5) < 1e-3, "a multiply keeps chromaticity: \(plain.chroma)")
        let eased = try run(red, highlights: 1, desaturation: 0.4)
        // The kernel's own arithmetic, so the test says what the shipped
        // numbers mean: the patch is its own base (luminance 0.606, zone
        // weight 0.39, a pull of 0.79 stops), the blend towards luminance is
        // 0.4 × pull / 1.4, and the spread (max − min) shrinks by (1 − a) while
        // the maximum moves towards the luminance. Luminance is kept.
        func smoothstep(_ e0: Float, _ e1: Float, _ x: Float) -> Float {
            let t = max(0, min(1, (x - e0) / (e1 - e0)))
            return t * t * (3 - 2 * t)
        }
        let input = SIMD3<Float>(1.0, 0.5, 0.5)
        let baseLuminance = 0.2126 * input.x + 0.7152 * input.y + 0.0722 * input.z
        let pull = 2 * smoothstep(0.25, 3.75, log2(baseLuminance / 0.18))
        let a = 0.4 * pull / 1.4
        let pulled = input * exp2(-pull)
        let luminance = 0.2126 * pulled.x + 0.7152 * pulled.y + 0.0722 * pulled.z
        let expected = (1 - a) * (pulled.x - pulled.y) / ((1 - a) * pulled.x + a * luminance)
        #expect(abs(eased.chroma - expected) < 0.01, "\(eased.chroma) vs \(expected), a = \(a)")
        #expect(eased.chroma < plain.chroma - 0.05, "the colour must visibly give: \(eased.chroma)")
        #expect(abs(eased.luminance - plain.luminance) < 1e-3)
        let brightened = try run(red, highlights: -1, desaturation: 0.4)
        #expect(abs(brightened.chroma - 0.5) < 1e-3, "brightening never desaturates: \(brightened.chroma)")
        let untouched = try run(red, highlights: 0, desaturation: 0.4)
        #expect(abs(untouched.chroma - 0.5) < 1e-3)
        let mid: (Float, Float, Float) = (0.18, 0.09, 0.09)
        let midtone = try run(mid, highlights: 1, desaturation: 0.4)
        #expect(abs(midtone.chroma - 0.5) < 1e-3, "mid-grey is outside the zone: \(midtone.chroma)")
    }

    /// The kernel's shape, on a still so the values are exact.
    @Test("Highlights leave mid-grey alone; shadows lift where shadows are")
    func zones() {
        func develop(_ value: Float, _ recipe: EditRecipe) -> Float {
            let size = 64
            let pixels = (0..<size * size * 4).map { [value, value, value, 1][$0 % 4] }
            let data = pixels.withUnsafeBufferPointer { Data(buffer: $0) }
            let image = CIImage(bitmapData: data, bytesPerRow: size * 16,
                                size: CGSize(width: size, height: size), format: .RGBAf, colorSpace: Self.linear)
            let out = engine.render(DevelopSource(stillImage: image), recipe: recipe, scale: 1).image
            return self.pixels(out)[(size * size / 2 + size / 2) * 4]
        }
        #expect(abs(develop(0.18, recipe(highlights: 100)) - 0.18) < 1e-3)
        #expect(develop(1, recipe(highlights: 100)) < 0.5)
        #expect(develop(1, recipe(highlights: 100)) > 0.3, "white should not fall to mid grey")
        #expect(abs(develop(0.18, recipe(shadows: 100)) - 0.18) < 2e-3)
        #expect(develop(0.05, recipe(shadows: 100)) > 0.05 * 1.6)
        #expect(develop(0.01, recipe(shadows: 100)) > 0.01 * 4)
    }
}
