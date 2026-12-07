import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

/// The on-screen aids: focus peaking beside the exposure warning.
@Suite("Overlays")
struct OverlayTests {
    let helper = DetailOpticsTests()
    let engine = DevelopEngine()
    static let linear = CGColorSpace(name: CGColorSpace.extendedLinearSRGB)

    /// Vertical stripes with hard edges, `period` px.
    func stripes(_ w: Int, _ h: Int, period: Int = 16, low: Float = 0.2, high: Float = 0.6) -> CIImage {
        helper.make(w, h) { x, _ in
            let v = (x / (period / 2)) % 2 == 0 ? low : high
            return SIMD3(v, v, v)
        }
    }

    /// The left half as is, the right half blurred by `sigma`.
    func halfBlurred(_ image: CIImage, sigma: Double) -> CIImage {
        let blurred = image.clampedToExtent().applyingGaussianBlur(sigma: sigma).cropped(to: image.extent)
        let left = image.cropped(to: CGRect(x: 0, y: 0, width: image.extent.width / 2, height: image.extent.height))
        return left.composited(over: blurred)
    }

    /// The share of pixels in the box that are the overlay's green.
    func marked(_ p: DetailOpticsTests.Pixels, x: Range<Int>, y: Range<Int> = 20..<180) -> Float {
        var n = 0, total = 0
        for j in y { for i in x {
            total += 1
            let c = p[i, j]
            // The pictures are grey: any green over red is the overlay (it mixes
            // in with its strength, so a faint mark counts too).
            if c.y > c.x + 0.12 { n += 1 }
        } }
        return Float(n) / Float(max(total, 1))
    }

    func peaked(_ image: CIImage, scale: Double = 1, strength: Double = 0.5,
                context: CIContext = DevelopEngineTests.context) -> DetailOpticsTests.Pixels {
        helper.read(engine.focusPeaking(image, scale: scale, strength: strength), context: context)
    }

    @Test("Sharp edges are marked, defocused ones are not")
    func sharpVersusBlurred() {
        let image = halfBlurred(stripes(400, 200), sigma: 3)
        let out = peaked(image)
        let sharp = marked(out, x: 20..<180), soft = marked(out, x: 220..<380)
        #expect(sharp > 0.15, "sharp side marked: \(sharp)")
        #expect(soft < 0.02, "blurred side not: \(soft)")
    }

    @Test("Dark edges are as marked as bright ones")
    func darkAndBright() {
        let dark = peaked(stripes(400, 200, low: 0.004, high: 0.02))
        let bright = peaked(stripes(400, 200, low: 0.5, high: 0.9))
        let d = marked(dark, x: 20..<380), b = marked(bright, x: 20..<380)
        #expect(d > 0.1 && b > 0.1, "dark \(d), bright \(b)")
    }

    @Test("Noise in a flat area is not marked")
    func noise() {
        var seed: UInt32 = 7
        let noisy = helper.make(300, 200) { _, _ in
            seed = seed &* 1664525 &+ 1013904223
            let n = (Float(seed >> 8) / Float(1 << 24) - 0.5) * 0.004
            return SIMD3(0.3 + n, 0.3 + n, 0.3 + n)
        }
        #expect(marked(peaked(noisy), x: 20..<280) < 0.01)
    }

    @Test("Strength marks more")
    func strength() {
        // A lightly defocused edge pattern: only a sensitive setting takes it.
        let image = stripes(400, 200, period: 24, low: 0.2, high: 0.6)
            .clampedToExtent().applyingGaussianBlur(sigma: 0.9).cropped(to: CGRect(x: 0, y: 0, width: 400, height: 200))
        let low = marked(peaked(image, strength: 0.0), x: 20..<380)
        let high = marked(peaked(image, strength: 1.0), x: 20..<380)
        #expect(high > low + 0.02, "\(high) vs \(low)")
    }

    @Test("At fit the same edges are marked, as far as half the pixels allow")
    func atFit() {
        // Wide stripes: at half size a 16 px stripe is 4 px of picture, which
        // the coarse band (3σ) blurs away; that is the honest limit.
        let full = halfBlurred(stripes(800, 400, period: 48), sigma: 5)
        let half = CIFilterLanczos.scaled(full, 0.5)
        let atFull = peaked(full, scale: 1)
        let atFit = peaked(half, scale: 0.5)
        let sharpFull = marked(atFull, x: 40..<360, y: 40..<360), softFull = marked(atFull, x: 440..<760, y: 40..<360)
        let sharpFit = marked(atFit, x: 20..<180, y: 20..<180), softFit = marked(atFit, x: 220..<380, y: 20..<180)
        #expect(sharpFull > 0.05 && softFull < 0.02, "100%: \(sharpFull) / \(softFull)")
        #expect(sharpFit > 0.05, "fit marks the sharp side: \(sharpFit)")
        #expect(softFit < sharpFit / 4, "fit keeps the blurred side apart: \(softFit) vs \(sharpFit)")
    }

    @Test("The overlay leaves unmarked pixels exactly as they were")
    func unmarkedPass() {
        let image = helper.make(100, 100) { _, _ in SIMD3(0.31, 0.22, 0.12) }
        let out = peaked(image)
        #expect(out[50, 50] == SIMD3(0.31, 0.22, 0.12))
    }

    @Test("Focus peaking and the exposure warning alternate on one context without a stale frame")
    func stale() {
        let options: [CIContextOption: Any] = [.workingColorSpace: Self.linear as Any, .cacheIntermediates: true]
        let image = halfBlurred(helper.make(300, 200) { x, _ in
            let v = Float(x % 20 < 10 ? 0.2 : 1.4)
            return SIMD3(v, v, v)
        }, sigma: 2.5)
        enum Step { case focus(Double), clip, plain }
        let steps: [Step] = [.focus(0.2), .clip, .focus(0.9), .plain, .clip, .focus(0.2), .focus(0.9)]
        func go(_ step: Step, _ context: CIContext) -> DetailOpticsTests.Pixels {
            switch step {
            case .focus(let s): helper.read(engine.focusPeaking(image, scale: 1, strength: s), context: context)
            case .clip: helper.read(engine.clippingWarning(image), context: context)
            case .plain: helper.read(image, context: context)
            }
        }
        let shared = CIContext(options: options)
        for (index, step) in steps.enumerated() {
            let alone = go(step, CIContext(options: options))
            let together = go(step, shared)
            #expect(helper.maxDifference(alone, together) < 1e-3, "step \(index) differed on a shared context")
        }
    }
}
