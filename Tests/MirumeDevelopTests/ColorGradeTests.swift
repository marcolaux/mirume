import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

/// The colour pass on synthetic patches with known values.
@Suite("Colour grade")
struct ColorGradeTests {
    let helper = DevelopEngineTests()

    func develop(_ r: Float, _ g: Float, _ b: Float, _ edit: (inout EditRecipe) -> Void) -> SIMD3<Float> {
        helper.sample(helper.develop(helper.patch(r, g, b), edit))
    }

    func chroma(_ c: SIMD3<Float>) -> Float {
        // Max channel spread: zero for a neutral, large for a saturated colour.
        max(c.x, c.y, c.z) - min(c.x, c.y, c.z)
    }

    @Test("The colour pass leaves an untouched picture alone")
    func identity() {
        let out = develop(0.3, 0.1, 0.05) { $0.colorEditor = .init(); $0.colorBalance = .init(); $0.blackAndWhite = .init() }
        #expect(abs(out.x - 0.3) < 1e-3 && abs(out.y - 0.1) < 1e-3 && abs(out.z - 0.05) < 1e-3)
    }

    @Test("OKLab round trip is lossless through an enabled but empty pass")
    func roundTrip() {
        // A zero-amount master zone forces the kernel to run.
        let out = develop(0.6, 0.2, 0.9) {
            $0.colorBalance = .init()
            $0.colorBalance?.master = .init(hue: 0, amount: 0, saturation: 0, lightness: 0.0001)
        }
        #expect(abs(out.x - 0.6) < 2e-3 && abs(out.y - 0.2) < 2e-3 && abs(out.z - 0.9) < 2e-3, "got \(out)")
    }

    @Test("Black & white makes neutral grey; sensitivity brightens its colour")
    func blackAndWhite() {
        let plain = develop(0.5, 0.05, 0.05) { $0.blackAndWhite = .init(); $0.blackAndWhite?.isEnabled = true }
        #expect(chroma(plain) < 2e-3)
        let brighterReds = develop(0.5, 0.05, 0.05) {
            $0.blackAndWhite = .init()
            $0.blackAndWhite?.isEnabled = true
            $0.blackAndWhite?.red = 80
        }
        #expect(chroma(brighterReds) < 2e-3)
        #expect(brighterReds.x > plain.x * 1.2)
        // A blue patch does not answer to the red slider.
        let blueA = develop(0.05, 0.05, 0.5) { $0.blackAndWhite = .init(); $0.blackAndWhite?.isEnabled = true }
        let blueB = develop(0.05, 0.05, 0.5) {
            $0.blackAndWhite = .init(); $0.blackAndWhite?.isEnabled = true; $0.blackAndWhite?.red = 80
        }
        #expect(abs(blueA.x - blueB.x) < 2e-3)
    }

    @Test("Desaturating the red band greys red and leaves green")
    func redBand() {
        var desaturateRed: (inout EditRecipe) -> Void {
            { recipe in
                var editor = EditRecipe.ColorEditor()
                editor[.red] = .init(saturation: -100)
                recipe.colorEditor = editor
            }
        }
        let red = develop(0.5, 0.05, 0.05, desaturateRed)
        #expect(chroma(red) < 0.02)
        let green = develop(0.05, 0.4, 0.05, desaturateRed)
        #expect(abs(green.y - 0.4) < 3e-3 && abs(green.x - 0.05) < 3e-3)
        let grey = develop(0.2, 0.2, 0.2, desaturateRed)
        #expect(abs(grey.x - 0.2) < 1e-3, "neutrals are not touched")
    }

    /// Exact neutrals have no hue: `atan2(0, 0)` came back NaN on the GPU,
    /// and the colour pass turned 13 % of a monochrome DNG and every pure
    /// black pixel into NaN (2026-11-30, reports/Reference look matching.md).
    @Test("Exact neutrals stay numbers under the colour tools")
    func neutralsStayFinite() {
        let edits: [(String, (inout EditRecipe) -> Void)] = [
            ("balance tint", { $0.colorBalance = .init(); $0.colorBalance?.master = .init(hue: 60, amount: 5) }),
            ("balance saturation", { $0.colorBalance = .init(); $0.colorBalance?.shadows = .init(saturation: -20) }),
            ("editor band", { recipe in
                var editor = EditRecipe.ColorEditor()
                editor[.orange] = .init(saturation: 10)
                recipe.colorEditor = editor
            }),
        ]
        for grey: Float in [0, 0.001, 0.02, 0.18, 0.5, 1] {
            for (name, edit) in edits {
                let out = develop(grey, grey, grey, edit)
                #expect(out.x.isFinite && out.y.isFinite && out.z.isFinite, "\(name) on grey \(grey): \(out)")
            }
        }
        // Black takes a master tint like any other neutral, rather than vanishing.
        let tinted = develop(0, 0, 0) { $0.colorBalance = .init(); $0.colorBalance?.master = .init(hue: 264, amount: 60) }
        #expect(tinted.z.isFinite && tinted.z >= tinted.x)
    }

    @Test("A master tint toward blue pushes a grey toward blue")
    func masterTint() {
        let out = develop(0.2, 0.2, 0.2) {
            $0.colorBalance = .init()
            $0.colorBalance?.master = .init(hue: 264, amount: 60)
        }
        #expect(out.z > out.x + 0.01)
    }

    @Test("Shadows and highlights tint their own zone")
    func zones() {
        var warmHighlights: (inout EditRecipe) -> Void {
            { $0.colorBalance = .init(); $0.colorBalance?.highlights = .init(hue: 60, amount: 80) }
        }
        let bright = develop(0.8, 0.8, 0.8, warmHighlights)
        let dark = develop(0.005, 0.005, 0.005, warmHighlights)
        #expect(bright.x - bright.z > 0.02)
        #expect(abs(dark.x - dark.z) < abs(bright.x - bright.z) / 4)
    }

    @Test("Split toning warms highlights and cools shadows of a monochrome")
    func splitTone() {
        var duplex: (inout EditRecipe) -> Void {
            { recipe in
                var mono = EditRecipe.BlackAndWhite()
                mono.isEnabled = true
                mono.highlightHue = 60
                mono.highlightSaturation = 60
                mono.shadowHue = 250
                mono.shadowSaturation = 60
                recipe.blackAndWhite = mono
            }
        }
        let bright = develop(0.7, 0.7, 0.7, duplex)
        let dark = develop(0.01, 0.01, 0.01, duplex)
        #expect(bright.x > bright.z)
        #expect(dark.z > dark.x)
    }

    @Test("Band weights share the circle: they sum to one everywhere")
    func partition() {
        for hue in stride(from: 0.0, to: 360, by: 0.5) {
            let sum = EditRecipe.ColorEditor.Band.allCases.reduce(0) { $0 + ColorLUT.bandWeight(hue, band: $1) }
            #expect(abs(sum - 1) < 1e-9, "at \(hue)°")
        }
    }

    @Test("A range is full in its core, feathered outside, wraps through 0°")
    func rangeWeight() {
        let range = EditRecipe.ColorEditor.Range(hue: 10, width: 40, smoothness: 50)
        #expect(ColorLUT.rangeWeight(350, range) == 1, "−10° is 20° from centre, inside the core")
        #expect(ColorLUT.rangeWeight(45, range) > 0 && ColorLUT.rangeWeight(45, range) < 1)
        #expect(ColorLUT.rangeWeight(60, range) == 0)
    }

    /// Core Image returned a stale frame — the previous render's output,
    /// whatever the new input — for the second of two sampler kernels used on
    /// one context. Tone and colour are one kernel since; this pins it. The
    /// LUT leg adds the look stage's two stock filters (`CIColorCube`,
    /// `CIDissolveTransition`) to the alternation.
    @Test("Alternating tone, colour and LUT edits never return a stale frame")
    func noStaleFrames() {
        let graded = SIMD3<Float>(Float(helper.decode(0.25)), Float(helper.decode(0.5)), Float(helper.decode(0.75)))
        for i in 0..<12 {
            let v = Float(i) / 20 + 0.1
            let out: SIMD3<Float>
            switch i % 3 {
            case 0:
                out = develop(v, v * 0.5, 0.05) { $0.exposure = .init(); $0.exposure?.contrast = 0.0001 }
            case 1:
                out = develop(v, v * 0.5, 0.05) {
                    $0.colorBalance = .init(); $0.colorBalance?.master = .init(lightness: 0.0001)
                }
            default:
                out = develop(v, v * 0.5, 0.05) { $0.luts = [.init(digest: "constant")] }
            }
            switch i % 3 {
            case 0, 1:
                #expect(abs(out.x - v) < 2e-3, "render \(i): got \(out.x), want \(v)")
            default:
                // The constant look is independent of the patch; a stale
                // frame from the render before would not be.
                #expect(abs(out.x - graded.x) < 3e-3 && abs(out.y - graded.y) < 3e-3
                        && abs(out.z - graded.z) < 3e-3, "render \(i): got \(out)")
            }
        }
    }
}

@Suite("Histogram proxy")
struct HistogramProxyTests {
    /// A horizontal ramp, so the histogram has shape.
    func ramp() -> CIImage {
        let gradient = CIFilter.smoothLinearGradient()
        gradient.point0 = .zero
        gradient.point1 = CGPoint(x: 2000, y: 0)
        gradient.color0 = CIColor(red: 0.01, green: 0.02, blue: 0.05)
        gradient.color1 = CIColor(red: 0.9, green: 0.7, blue: 0.4)
        return (gradient.outputImage ?? .empty()).cropped(to: CGRect(x: 0, y: 0, width: 2000, height: 1200))
    }

    func waitForCurrent(_ engine: DevelopEngine, _ source: DevelopSource, _ recipe: EditRecipe) async -> CIImage? {
        for _ in 0..<200 {
            if let proxy = engine.renderProxy(source, recipe: recipe, context: DevelopEngineTests.context), proxy.isCurrent {
                return proxy.image
            }
            try? await Task.sleep(for: .milliseconds(20))
        }
        return nil
    }

    func mean(_ bins: [Float]) -> Float {
        bins.enumerated().reduce(0) { $0 + Float($1.offset) * $1.element } / max(bins.reduce(0, +), 1e-6)
    }

    @Test("The proxy's histogram matches the full render's")
    func matchesFull() async throws {
        let engine = DevelopEngine()
        let source = DevelopSource(stillImage: ramp())
        var recipe = EditRecipe()
        recipe.exposure = .init()
        recipe.exposure?.contrast = 30
        let proxy = try #require(await waitForCurrent(engine, source, recipe))
        #expect(max(proxy.extent.width, proxy.extent.height) <= 512)
        let probe = HistogramProbe(context: DevelopEngineTests.context)
        let small = try #require(probe.measure(proxy))
        let full = try #require(probe.measure(engine.render(source, recipe: recipe, scale: 1).image))
        #expect(abs(mean(small.luma) - mean(full.luma)) < 2, "\(mean(small.luma)) vs \(mean(full.luma))")
    }

    @Test("After a white balance change the proxy catches up, never blocking")
    func catchesUp() async throws {
        let engine = DevelopEngine()
        let source = DevelopSource(stillImage: ramp())
        _ = try #require(await waitForCurrent(engine, source, EditRecipe()))
        var warm = EditRecipe()
        warm.whiteBalance = .init(temperature: 4000, tint: 0)
        let immediate = try #require(engine.renderProxy(source, recipe: warm, context: DevelopEngineTests.context))
        #expect(!immediate.isCurrent, "the old proxy is returned at once while the new one waits")
        let caught = await waitForCurrent(engine, source, warm)
        #expect(caught != nil)
    }
}
