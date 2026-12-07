import CoreGraphics
import CoreImage
import Foundation
import MirumeCore
@testable import MirumeDevelop
import Testing

@Suite("Match a Look (Candidate 2B v5)")
struct LookMatchTests {
    @Test("Bundled FP16 v5 weights load cleanly with 156/68/28 dimensions")
    func bundledModelLoads() {
        let model = LookMatchModel.shared
        #expect(model != nil)
        #expect(model?.visualDim == 156)
        #expect(model?.targetDim == 68)
        #expect(model?.overlapDim == 28)
    }

    @Test("EditRecipe.LookMatch round-trips, normalises invalid entries, and stays off layers")
    func recipeCodableAndNormalization() throws {
        var recipe = EditRecipe()
        recipe.lookMatch = EditRecipe.LookMatch(name: "Empty", coefficients: [])
        #expect(recipe.normalized.lookMatch == nil)
        #expect(recipe.isIdentity)

        var coeffs = [Float](repeating: 0, count: EditRecipe.LookMatch.coefficientCount)
        coeffs[0] = 0.02
        coeffs[42] = -0.015
        recipe.lookMatch = EditRecipe.LookMatch(
            name: "Martin Parr",
            take: "balancedLUT",
            strength: 85,
            isEnabled: true,
            coefficients: coeffs
        )
        let encoded = try recipe.encoded()
        let decoded = try EditRecipe.decode(encoded)
        #expect(decoded.lookMatch == recipe.lookMatch)
        #expect(decoded.tools.contains(.lookMatch))
        // Whole-picture only: never carried into a layer's adjustments.
        #expect(decoded.layerAdjustments.lookMatch == nil)
        // Video-compatible pointwise stage.
        #expect(EditRecipe.videoTools.contains(.lookMatch))
    }

    @Test("Zero residual coefficients bake an identity 33³ display-sRGB cube")
    func zeroResidualIsIdentity() {
        let zeros = [Float](repeating: 0, count: EditRecipe.LookMatch.coefficientCount)
        let data = LookMatchResidualBaker.bakeDisplaySRGBCube(coefficients: zeros)
        let dim = LookMatchResidualBaker.dimension
        #expect(data.count == dim * dim * dim * 4 * MemoryLayout<Float>.size)

        var maxErr: Float = 0
        data.withUnsafeBytes { raw in
            let floats = raw.bindMemory(to: Float.self)
            let step = Float(1.0) / Float(dim - 1)
            var idx = 0
            for bi in 0..<dim {
                let bf = Float(bi) * step
                for gi in 0..<dim {
                    let gf = Float(gi) * step
                    for ri in 0..<dim {
                        let rf = Float(ri) * step
                        maxErr = max(maxErr, abs(floats[idx] - rf))
                        maxErr = max(maxErr, abs(floats[idx + 1] - gf))
                        maxErr = max(maxErr, abs(floats[idx + 2] - bf))
                        #expect(floats[idx + 3] == 1)
                        idx += 4
                    }
                }
            }
        }
        #expect(maxErr < 1e-4)
    }

    @Test("DevelopEngine smooth residual respects strength and enabled toggle")
    func engineResidualStageStrength() throws {
        let context = CIContext(options: [.workingFormat: CIFormat.RGBAh])
        let engine = DevelopEngine()
        let cg = makeGradientImage(width: 96, height: 64, warmShift: 0)
        let source = DevelopSource(stillImage: CIImage(cgImage: cg))

        var coeffs = [Float](repeating: 0, count: EditRecipe.LookMatch.coefficientCount)
        coeffs[0] = 0.04   // +L lift
        coeffs[1] = 0.03   // +a warm/magenta
        coeffs[2] = 0.03   // +b warm/yellow

        let base = renderMeanRGB(engine.render(source, recipe: EditRecipe(), scale: 1).image, context: context)

        var offRecipe = EditRecipe()
        offRecipe.lookMatch = .init(name: "Test", strength: 100, isEnabled: false, coefficients: coeffs)
        let offRGB = renderMeanRGB(engine.render(source, recipe: offRecipe, scale: 1).image, context: context)
        #expect(abs(offRGB.x - base.x) < 1e-3 && abs(offRGB.y - base.y) < 1e-3 && abs(offRGB.z - base.z) < 1e-3)

        var fullRecipe = EditRecipe()
        fullRecipe.lookMatch = .init(name: "Test", strength: 100, isEnabled: true, coefficients: coeffs)
        let fullRGB = renderMeanRGB(engine.render(source, recipe: fullRecipe, scale: 1).image, context: context)
        #expect(fullRGB.x > base.x + 0.02)

        var halfRecipe = fullRecipe
        halfRecipe.lookMatch?.strength = 50
        let halfRGB = renderMeanRGB(engine.render(source, recipe: halfRecipe, scale: 1).image, context: context)
        #expect(halfRGB.x > base.x && halfRGB.x < fullRGB.x)
    }

    @Test("LookMatchService returns 3 distinct Takes and preserves non-look tools")
    func endToEndThreeTakes() {
        let context = CIContext(options: [.workingFormat: CIFormat.RGBAh])
        let targetCG = makeGradientImage(width: 256, height: 192, warmShift: 0)
        let refCG = makeGradientImage(width: 256, height: 192, warmShift: 0.14)
        let source = DevelopSource(stillImage: CIImage(cgImage: targetCG))

        var existing = EditRecipe()
        var geom = EditRecipe.Geometry()
        geom.quarterTurns = 1
        existing.geometry = geom
        existing.whiteBalance = EditRecipe.WhiteBalance(temperature: 5800, tint: 4)

        let proposal = LookMatchService.match(
            reference: refCG,
            referenceName: "Warm Ref",
            target: source,
            baseRecipe: existing,
            context: context
        )
        #expect(proposal != nil)
        guard let proposal else { return }

        #expect(proposal.referenceName == "Warm Ref")
        #expect(proposal.takes.map(\.kind) == [.balancedEdit, .balancedLUT, .expressiveLUT])

        let editTake = proposal.take(.balancedEdit)!
        let balTake = proposal.take(.balancedLUT)!
        let expTake = proposal.take(.expressiveLUT)!

        // Balanced (Editable) must carry ZERO LUT residual.
        #expect(!editTake.usesSmoothLUT)
        #expect(editTake.recipe.lookMatch == nil)

        // All 3 takes must preserve framing & white balance untouched.
        for take in proposal.takes {
            #expect(take.recipe.geometry == existing.geometry)
            #expect(take.recipe.whiteBalance == existing.whiteBalance)
        }
        // Expressive and Balanced recipes must differ.
        #expect(balTake.recipe != expTake.recipe)
    }

    @Test("Non-portrait skin-hue guardrail tames extreme magenta/green drift while keeping subtle casts")
    func nonPortraitSkinHueGuardrail() {
        let context = CIContext(options: [.workingFormat: CIFormat.RGBAh])
        let engine = DevelopEngine()
        // Uniform warm skin patch (sRGB ~0.72, 0.54, 0.44 → OKLab hue ~45°)
        let skinCG = makeSolidImage(width: 128, height: 128, r: 0.72, g: 0.54, b: 0.44)
        let source = DevelopSource(stillImage: CIImage(cgImage: skinCG))
        let basePic = LookMatchPicture.render(from: CIImage(cgImage: skinCG), maxEdge: 128, context: context)
        let allIndices = Array(0..<basePic.lab.count)
        let baseSkin = LookMatchFeatures.measureSkin(pic: basePic, indices: allIndices, area: 0.15)!
        #expect(baseSkin.hDeg > 35 && baseSkin.hDeg < 55)

        // 1. Subtle warm shift should pass through untouched (no false trigger).
        var subtle = EditRecipe()
        var subtleCB = EditRecipe.ColorBalance()
        subtleCB.master = .init(hue: 60, amount: 8)
        subtle.colorBalance = subtleCB
        let subtleOut = LookMatchService.guardPortraitSkinAgainstNonPortraitRef(
            recipe: subtle, target: source, targetScale: 1.0,
            tgtBaseSkin: baseSkin, context: context, engine: engine
        )
        #expect(subtleOut.colorEditor == nil)

        // 2. Extreme magenta cast pushes skin way below 25° → guardrail nudges red/orange hue back.
        var extreme = EditRecipe()
        var extremeCB = EditRecipe.ColorBalance()
        extremeCB.master = .init(hue: 320, amount: 55)
        extremeCB.midtones = .init(hue: 325, amount: 55)
        extreme.colorBalance = extremeCB
        let rawOutPic = LookMatchPicture.render(
            from: engine.render(source, recipe: extreme, scale: 1.0).image,
            maxEdge: 128, context: context
        )
        let rawSkin = LookMatchFeatures.measureSkin(pic: rawOutPic, indices: allIndices, area: 0.15)!

        let guarded = LookMatchService.guardPortraitSkinAgainstNonPortraitRef(
            recipe: extreme, target: source, targetScale: 1.0,
            tgtBaseSkin: baseSkin, context: context, engine: engine
        )
        let guardedPic = LookMatchPicture.render(
            from: engine.render(source, recipe: guarded, scale: 1.0).image,
            maxEdge: 128, context: context
        )
        let guardedSkin = LookMatchFeatures.measureSkin(pic: guardedPic, indices: allIndices, area: 0.15)!

        #expect(guarded != extreme)
        #expect(abs(guardedSkin.hDeg - baseSkin.hDeg) < abs(rawSkin.hDeg - baseSkin.hDeg))
        #expect(guardedSkin.hDeg >= 24 && guardedSkin.hDeg <= 66)
    }

    // MARK: - Helpers

    private func makeSolidImage(width: Int, height: Int, r: Float, g: Float, b: Float) -> CGImage {
        var bytes = [UInt8](repeating: 255, count: width * height * 4)
        let rb = UInt8(min(max(r * 255, 0), 255))
        let gb = UInt8(min(max(g * 255, 0), 255))
        let bb = UInt8(min(max(b * 255, 0), 255))
        for i in stride(from: 0, to: bytes.count, by: 4) {
            bytes[i] = rb; bytes[i + 1] = gb; bytes[i + 2] = bb
        }
        let space = CGColorSpace(name: CGColorSpace.sRGB)!
        let provider = CGDataProvider(data: Data(bytes) as CFData)!
        return CGImage(
            width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32,
            bytesPerRow: width * 4, space: space,
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
            provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent
        )!
    }

    private func makeGradientImage(width: Int, height: Int, warmShift: Float) -> CGImage {
        var bytes = [UInt8](repeating: 255, count: width * height * 4)
        for y in 0..<height {
            let fy = Float(y) / Float(max(height - 1, 1))
            for x in 0..<width {
                let fx = Float(x) / Float(max(width - 1, 1))
                let r = min(max(0.15 + 0.65 * fx + warmShift, 0), 1)
                let g = min(max(0.20 + 0.55 * (1 - fy) + warmShift * 0.3, 0), 1)
                let b = min(max(0.25 + 0.55 * (1 - fx) - warmShift * 0.6, 0), 1)
                let i = (y * width + x) * 4
                bytes[i] = UInt8(r * 255)
                bytes[i + 1] = UInt8(g * 255)
                bytes[i + 2] = UInt8(b * 255)
            }
        }
        let space = CGColorSpace(name: CGColorSpace.sRGB)!
        let provider = CGDataProvider(data: Data(bytes) as CFData)!
        return CGImage(
            width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32,
            bytesPerRow: width * 4, space: space,
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
            provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent
        )!
    }

    private func renderMeanRGB(_ image: CIImage, context: CIContext) -> SIMD3<Float> {
        let rect = image.extent.integral
        let w = Int(rect.width), h = Int(rect.height)
        var floats = [Float](repeating: 0, count: w * h * 4)
        let space = CGColorSpace(name: CGColorSpace.sRGB)!
        floats.withUnsafeMutableBytes { buf in
            context.render(image, toBitmap: buf.baseAddress!, rowBytes: w * 16,
                           bounds: rect, format: .RGBAf, colorSpace: space)
        }
        var sum = SIMD3<Float>.zero
        for i in 0..<(w * h) {
            sum += SIMD3<Float>(floats[4 * i], floats[4 * i + 1], floats[4 * i + 2])
        }
        return sum / Float(max(w * h, 1))
    }
}
