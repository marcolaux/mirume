import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

/// The sRGB OETF — `DevelopEngineTests.encode`, at file scope so `TestLUTs`
/// can build its cells with it.
private func sRGBSignal(_ x: Double) -> Double {
    x <= 0.0031308 ? 12.92 * x : 1.055 * pow(x, 1 / 2.4) - 0.055
}

/// The cubes the develop tests resolve: pre-adapted tables in the layout
/// `LUTAdapter.bake` produces — indexed by working-linear sRGB, cells
/// holding the LUT's own sRGB display values — because the engine never
/// bakes, so neither do its tests. The digest is whatever the test recipe
/// says; the app's catalog keys by SHA-256 of the file, which changes
/// nothing the stage does with the answer.
struct TestLUTs: LUTResolving {
    private let cubes: [String: LUTCube]
    init(_ cubes: [String: LUTCube]) { self.cubes = cubes }
    func lutCube(for digest: String) -> LUTCube? { cubes[digest] }

    /// A cube whose cells answer `cell` to the lattice point's working-linear
    /// value, with red varying fastest and blue slowest.
    static func cube(dimension: Int = 33, _ cell: (SIMD3<Double>) -> SIMD3<Double>) -> LUTCube {
        var values = [Float]()
        values.reserveCapacity(dimension * dimension * dimension * 4)
        let step = 1.0 / Double(dimension - 1)
        for blue in 0..<dimension {
            for green in 0..<dimension {
                for red in 0..<dimension {
                    let out = cell(SIMD3(Double(red), Double(green), Double(blue)) * step)
                    values.append(Float(out.x))
                    values.append(Float(out.y))
                    values.append(Float(out.z))
                    values.append(1)
                }
            }
        }
        return LUTCube(dimension: dimension,
                       data: values.withUnsafeBufferPointer { Data(buffer: $0) })
    }

    /// Every digest the tests ask for, plus the one the shared harnesses
    /// resolve so a LUT leg can join the stale-frame matrices
    /// (`DetailOpticsTests.pairwise` and `staleAll`, `ColorGradeTests.noStaleFrames`).
    static let standard = TestLUTs([
        // A constant look: whatever goes in, sRGB (0.25, 0.5, 0.75) comes
        // out — decode(0.25), decode(0.5), decode(0.75) in the working
        // space, exactly the values the stage tests expect.
        "constant": cube { _ in SIMD3<Double>(0.25, 0.5, 0.75) },
        // sRGB-encoding of the lattice point: after the stage tags the
        // output sRGB and matches it back, the round trip is the identity.
        "identity": cube { SIMD3(sRGBSignal($0.x), sRGBSignal($0.y), sRGBSignal($0.z)) },
        // Below 0.4 luminance black, above it white — a step the placement
        // tests can put on either side of.
        "threshold": cube { p in
            let luma = 0.2126 * p.x + 0.7152 * p.y + 0.0722 * p.z
            return SIMD3<Double>(repeating: luma < 0.4 ? 0 : 1)
        },
        // A highlight clamp: everything above 0.4 per channel lands on the
        // same flat 0.8 — a look with a shoulder, and the probe the stage
        // order test uses, because detail sharpened *before* such a LUT is
        // erased by it.
        "clamp": cube { p in
            SIMD3(p.x <= 0.4 ? sRGBSignal(p.x) : sRGBSignal(0.8),
                  p.y <= 0.4 ? sRGBSignal(p.y) : sRGBSignal(0.8),
                  p.z <= 0.4 ? sRGBSignal(p.z) : sRGBSignal(0.8))
        },
    ])
}

/// A resolver with one bake per digest and domain, as `LUTCatalog` keeps
/// them. Its plain answer is deliberately nil: the engine must ask by domain.
struct DomainLUTs: LUTDomainResolving {
    struct Key: Hashable {
        let digest: String
        let domain: EditRecipe.LUTDomain
    }
    private let cubes: [Key: LUTCube]
    init(_ cubes: [Key: LUTCube]) { self.cubes = cubes }
    func lutCube(for digest: String) -> LUTCube? { nil }
    func lutCube(for digest: String, domain: EditRecipe.LUTDomain) -> LUTCube? {
        cubes[Key(digest: digest, domain: domain)]
    }
}

/// The look stage: `CIColorCube` over the pre-adapted cube, tagged back into
/// the working space, blended with the passthrough by intensity — placed
/// after tone and colour, before detail, so it sees the graded picture and
/// nothing sharpens what it has not yet graded.
@Suite("LUT stage")
struct LUTStageTests {
    let helper = DevelopEngineTests()
    let engine = DevelopEngine(luts: TestLUTs.standard)

    /// The centre pixel of a developed flat patch, through `engine`.
    func develop(_ r: Float, _ g: Float, _ b: Float, edit: (inout EditRecipe) -> Void) -> SIMD3<Float> {
        var recipe = EditRecipe()
        edit(&recipe)
        return helper.sample(engine.render(DevelopSource(stillImage: helper.patch(r, g, b)),
                                           recipe: recipe, scale: 1).image)
    }

    func lut(_ digest: String, intensity: Double = 100) -> (inout EditRecipe) -> Void {
        { recipe in
            recipe.luts = [.init(digest: digest, intensity: intensity)]
        }
    }

    /// The working-linear value a constant sRGB display value decodes to.
    func linear(_ display: Double) -> Float { Float(helper.decode(display)) }

    @Test("A missing LUT — no resolver, an unknown digest, a disabled group, zero intensity — is a passthrough")
    func missingLUT() {
        let v = SIMD3<Float>(0.2, 0.3, 0.4)
        var recipe = EditRecipe()
        recipe.luts = [.init(digest: "not-there", name: "Since deleted")]
        // An engine with no resolver at all: developbench's, and the app's
        // before the catalog is injected.
        let bare = DevelopEngine()
        let out = helper.sample(bare.render(DevelopSource(stillImage: helper.patch(v.x, v.y, v.z)),
                                           recipe: recipe, scale: 1).image)
        #expect(abs(out.x - v.x) < 1e-3 && abs(out.y - v.y) < 1e-3 && abs(out.z - v.z) < 1e-3, "no resolver: \(out)")

        // A resolver that doesn't know the digest: tiles and exports keep
        // working while a LUT is missing.
        let miss = develop(v.x, v.y, v.z, edit: lut("not-there"))
        #expect(abs(miss.x - v.x) < 1e-3 && abs(miss.y - v.y) < 1e-3 && abs(miss.z - v.z) < 1e-3, "\(miss)")

        var recipe2 = EditRecipe()
        recipe2.luts = [.init(digest: "constant", isEnabled: false)]
        let disabled = helper.sample(engine.render(DevelopSource(stillImage: helper.patch(v.x, v.y, v.z)),
                                                    recipe: recipe2, scale: 1).image)
        #expect(abs(disabled.x - v.x) < 1e-3 && abs(disabled.y - v.y) < 1e-3 && abs(disabled.z - v.z) < 1e-3, "\(disabled)")

        let zero = develop(v.x, v.y, v.z, edit: lut("constant", intensity: 0))
        #expect(abs(zero.x - v.x) < 1e-3 && abs(zero.y - v.y) < 1e-3 && abs(zero.z - v.z) < 1e-3, "\(zero)")
    }

    @Test("A constant cube paints its cells' sRGB value, decoded into the working space")
    func constantCube() {
        let out = develop(0.2, 0.4, 0.8, edit: lut("constant"))
        #expect(abs(out.x - linear(0.25)) < 3e-3, "got \(out)")
        #expect(abs(out.y - linear(0.5)) < 3e-3)
        #expect(abs(out.z - linear(0.75)) < 3e-3)
    }

    @Test("An identity cube — sRGB-encode in the cells — round-trips to a passthrough")
    func identityCube() {
        // Lattice points of 33 (i/32), so the cube's lookup is exact.
        let out = develop(0.5, 0.25, 0.75, edit: lut("identity"))
        #expect(abs(out.x - 0.5) < 3e-3 && abs(out.y - 0.25) < 3e-3 && abs(out.z - 0.75) < 3e-3, "got \(out)")
    }

    @Test("Intensity blends the graded picture with the passthrough in the working space")
    func intensity() {
        let passthrough = SIMD3<Float>(repeating: 0.2)
        let graded = SIMD3<Float>(linear(0.25), linear(0.5), linear(0.75))

        let zero = develop(0.2, 0.2, 0.2, edit: lut("constant", intensity: 0))
        #expect(abs(zero.x - passthrough.x) < 2e-3 && abs(zero.y - passthrough.y) < 2e-3
                && abs(zero.z - passthrough.z) < 2e-3, "0 must be the passthrough: \(zero)")
        let full = develop(0.2, 0.2, 0.2, edit: lut("constant", intensity: 100))
        #expect(abs(full.x - graded.x) < 3e-3 && abs(full.y - graded.y) < 3e-3
                && abs(full.z - graded.z) < 3e-3, "100 must be the full table: \(full)")
        let half = develop(0.2, 0.2, 0.2, edit: lut("constant", intensity: 50))
        let expected = (graded + passthrough) / 2
        #expect(abs(half.x - expected.x) < 4e-3 && abs(half.y - expected.y) < 4e-3
                && abs(half.z - expected.z) < 4e-3, "50 must be the mean: \(half)")
        // Asymmetric on purpose: 0, 50 and 100 alone can't tell a blended
        // t from a blended (1 − t) apart, and the dissolve once ran the
        // wrong way round.
        let quarter = develop(0.2, 0.2, 0.2, edit: lut("constant", intensity: 25))
        let quarterExpected = graded * 0.25 + passthrough * 0.75
        #expect(abs(quarter.x - quarterExpected.x) < 4e-3 && abs(quarter.y - quarterExpected.y) < 4e-3
                && abs(quarter.z - quarterExpected.z) < 4e-3,
                "25 must be a quarter of the table: \(quarter)")
    }

    @Test("The LUT sees the graded picture: exposure moves the answer across the step")
    func seesTheGrade() {
        // 0.3 is below the threshold cube's step, +1 EV of it is above.
        let dark = develop(0.3, 0.3, 0.3, edit: lut("threshold"))
        #expect(dark.x < 0.01 && dark.y < 0.01 && dark.z < 0.01, "0.3 stays black: \(dark)")
        var lifted = EditRecipe()
        lut("threshold")(&lifted)
        lifted.exposure = .init()
        lifted.exposure?.exposure = 1
        let out = helper.sample(engine.render(DevelopSource(stillImage: helper.patch(0.3, 0.3, 0.3)),
                                               recipe: lifted, scale: 1).image)
        #expect(out.x > 0.99 && out.y > 0.99 && out.z > 0.99, "0.6 goes white: \(out)")
    }

    @Test("Sharpening runs on the LUT's output, not before it")
    func sharpenRunsAfterTheLUT() {
        // A step under the clamp LUT: 0.1 passes through, 0.5 lands on the
        // flat 0.8. Sharpening after the LUT overshoots above that shoulder;
        // sharpening before it would be clamped away, leaving the bright side
        // a perfect flat 0.8.
        let width = 256, height = 256, split = 128
        var pixels = [Float](repeating: 0, count: width * height * 4)
        for y in 0..<height {
            for x in 0..<width {
                let v: Float = x < split ? 0.1 : 0.5
                let i = (y * width + x) * 4
                pixels[i] = v; pixels[i + 1] = v; pixels[i + 2] = v; pixels[i + 3] = 1
            }
        }
        let image = CIImage(
            bitmapData: pixels.withUnsafeBufferPointer { Data(buffer: $0) },
            bytesPerRow: width * 16, size: CGSize(width: width, height: height),
            format: .RGBAf, colorSpace: DevelopEngineTests.linear)

        /// Pixels of the middle row above the clamp's shoulder.
        func overshoot(_ sharpen: Double) -> Int {
            var recipe = EditRecipe()
            lut("clamp")(&recipe)
            if sharpen > 0 {
                recipe.sharpening = .init()
                recipe.sharpening?.amount = sharpen
                recipe.sharpening?.threshold = 0
            }
            let out = engine.render(DevelopSource(stillImage: image), recipe: recipe, scale: 1).image
            var row = [Float](repeating: 0, count: width * 4)
            row.withUnsafeMutableBytes { buffer in
                if let base = buffer.baseAddress {
                    DevelopEngineTests.context.render(out, toBitmap: base, rowBytes: width * 16,
                                                      bounds: CGRect(x: 0, y: 128, width: width, height: 1),
                                                      format: .RGBAf, colorSpace: DevelopEngineTests.linear)
                }
            }
            var count = 0
            for i in 0..<width {
                let v = max(row[i * 4], row[i * 4 + 1], row[i * 4 + 2])
                if v > 0.81 { count += 1 }
            }
            return count
        }
        #expect(overshoot(0) == 0, "the clamp alone leaves the bright side a flat 0.8")
        #expect(overshoot(300) > 0, "sharpening after the LUT must overshoot past the shoulder")
    }

    /// The stage is two more Core Image filters in the graph — `CIColorCube`
    /// and, below full intensity, `CIDissolveTransition` — so it joins the
    /// checks that keep the stale-kernel hazard dead: one shared context,
    /// alternating renders, each answer its own.
    @Test("Alternating LUT, partial-LUT and tone renders never return a stale frame")
    func noStaleFrames() {
        let graded = SIMD3<Float>(linear(0.25), linear(0.5), linear(0.75))
        for i in 0..<12 {
            let v = Float(i) / 20 + 0.1
            let out: SIMD3<Float>
            switch i % 3 {
            case 0: out = develop(v, v * 0.5, 0.05, edit: lut("constant"))
            case 1: out = develop(v, v * 0.5, 0.05, edit: lut("constant", intensity: 50))
            default: out = develop(v, v * 0.5, 0.05) {
                $0.exposure = .init(); $0.exposure?.contrast = 0.0001
            }
            }
            switch i % 3 {
            case 0:
                // The constant look must not depend on the patch: a stale
                // frame from render i−1 would.
                #expect(abs(out.x - graded.x) < 3e-3 && abs(out.y - graded.y) < 3e-3
                        && abs(out.z - graded.z) < 3e-3, "render \(i): got \(out)")
            case 1:
                let patch = SIMD3<Float>(v, v * 0.5, 0.05)
                let expected = (graded + patch) / 2
                #expect(abs(out.x - expected.x) < 4e-3 && abs(out.y - expected.y) < 4e-3
                        && abs(out.z - expected.z) < 4e-3, "render \(i): got \(out)")
            default:
                #expect(abs(out.x - v) < 2e-3, "render \(i): got \(out.x), want \(v)")
            }
        }
    }

    // MARK: - The stack

    /// Entries in recipe order, each over the previous one's blended result.
    func stack(_ entries: [EditRecipe.LUT]) -> (inout EditRecipe) -> Void {
        { $0.luts = entries }
    }

    @Test("A stack applies in order: the last entry has the last word")
    func stackOrder() {
        let graded = SIMD3<Float>(linear(0.25), linear(0.5), linear(0.75))
        // identity then constant: the constant wins, whatever went in.
        let a = develop(0.2, 0.4, 0.8, edit: stack([.init(digest: "identity"), .init(digest: "constant")]))
        #expect(abs(a.x - graded.x) < 3e-3 && abs(a.y - graded.y) < 3e-3 && abs(a.z - graded.z) < 3e-3, "\(a)")
        // constant then identity: the identity passes the constant through.
        let b = develop(0.2, 0.4, 0.8, edit: stack([.init(digest: "constant"), .init(digest: "identity")]))
        #expect(abs(b.x - graded.x) < 4e-3 && abs(b.y - graded.y) < 4e-3 && abs(b.z - graded.z) < 4e-3, "\(b)")
        // constant then threshold: the constant's luma (~0.17 linear) is
        // below the step, so the stack lands on black — the reverse order
        // would be the constant again. Same two cubes, two different looks.
        let c = develop(0.9, 0.9, 0.9, edit: stack([.init(digest: "constant"), .init(digest: "threshold")]))
        #expect(c.x < 0.01 && c.y < 0.01 && c.z < 0.01, "constant → threshold goes black: \(c)")
        let d = develop(0.9, 0.9, 0.9, edit: stack([.init(digest: "threshold"), .init(digest: "constant")]))
        #expect(abs(d.x - graded.x) < 3e-3 && abs(d.y - graded.y) < 3e-3 && abs(d.z - graded.z) < 3e-3, "\(d)")
    }

    @Test("Each entry's intensity blends against its own input, not the stack's")
    func stackIntensity() {
        let patch = SIMD3<Float>(repeating: 0.2)
        let graded = SIMD3<Float>(linear(0.25), linear(0.5), linear(0.75))
        // constant at 50 over the patch, then identity at 50: the identity
        // half-blends its (identical) output with its input, so the answer
        // is still the first entry's half blend.
        let half = (graded + patch) / 2
        let out = develop(0.2, 0.2, 0.2, edit: stack([.init(digest: "constant", intensity: 50),
                                                      .init(digest: "identity", intensity: 50)]))
        #expect(abs(out.x - half.x) < 4e-3 && abs(out.y - half.y) < 4e-3 && abs(out.z - half.z) < 4e-3, "\(out)")
        // identity first, constant at 25 second: a quarter of the way from
        // the (unchanged) patch to the constant.
        let quarter = graded * 0.25 + patch * 0.75
        let out2 = develop(0.2, 0.2, 0.2, edit: stack([.init(digest: "identity"),
                                                       .init(digest: "constant", intensity: 25)]))
        #expect(abs(out2.x - quarter.x) < 4e-3 && abs(out2.y - quarter.y) < 4e-3
                && abs(out2.z - quarter.z) < 4e-3, "\(out2)")
    }

    @Test("A disabled, zero or missing entry drops out of the stack without silencing its neighbours")
    func stackSkips() {
        let graded = SIMD3<Float>(linear(0.25), linear(0.5), linear(0.75))
        for broken in [EditRecipe.LUT(digest: "threshold", isEnabled: false),
                       EditRecipe.LUT(digest: "threshold", intensity: 0),
                       EditRecipe.LUT(digest: "not-there")] {
            let out = develop(0.2, 0.4, 0.8, edit: stack([.init(digest: "constant"), broken]))
            #expect(abs(out.x - graded.x) < 3e-3 && abs(out.y - graded.y) < 3e-3
                    && abs(out.z - graded.z) < 3e-3, "\(broken.digest): \(out)")
            let before = develop(0.2, 0.4, 0.8, edit: stack([broken, .init(digest: "constant")]))
            #expect(abs(before.x - graded.x) < 3e-3 && abs(before.y - graded.y) < 3e-3
                    && abs(before.z - graded.z) < 3e-3, "\(broken.digest) first: \(before)")
        }
    }

    @Test("A fifth entry is not applied, even on a recipe that was never normalised")
    func stackCap() {
        // Four identities then a constant: the engine stops at maxStack, so
        // the constant never runs and the patch comes back as it went in —
        // within the drift four 33-point resamples accumulate (measured
        // ~0.011 on the red channel, 2026-11-08: the precision cost that
        // motivated the cap and that pre-composing the stack would remove).
        // The constant would land at (0.05, 0.21, 0.52), far outside.
        var entries = (0..<EditRecipe.LUT.maxStack).map { _ in EditRecipe.LUT(digest: "identity") }
        entries.append(.init(digest: "constant"))
        let out = develop(0.5, 0.25, 0.75, edit: stack(entries))
        #expect(abs(out.x - 0.5) < 2e-2 && abs(out.y - 0.25) < 2e-2 && abs(out.z - 0.75) < 2e-2, "got \(out)")
    }

    /// The catalog bakes one table once per input domain; a long-lived
    /// engine (the canvas) must follow a slot's domain change rather than
    /// keep the first bake it uploaded, or screen and export disagree.
    @Test("One digest in two domains renders two looks from one engine, each matching a fresh engine")
    func domainChangeReachesALongLivedEngine() {
        let lutA = TestLUTs.cube { _ in SIMD3<Double>(0.25, 0.5, 0.75) }
        let lutB = TestLUTs.cube { _ in SIMD3<Double>(0.75, 0.5, 0.25) }
        let resolver = DomainLUTs([
            .init(digest: "table", domain: .sonySLog3): lutA,
            .init(digest: "table", domain: .panasonicVLog): lutB,
        ])
        let shared = DevelopEngine(luts: resolver)
        func render(_ engine: DevelopEngine, _ domain: EditRecipe.LUTDomain) -> SIMD3<Float> {
            var recipe = EditRecipe()
            recipe.luts = [.init(digest: "table", inputDomain: domain)]
            return helper.sample(engine.render(DevelopSource(stillImage: helper.patch(0.3, 0.3, 0.3)),
                                               recipe: recipe, scale: 1).image)
        }
        func close(_ a: SIMD3<Float>, _ b: SIMD3<Float>) -> Bool {
            abs(a.x - b.x) < 2e-3 && abs(a.y - b.y) < 2e-3 && abs(a.z - b.z) < 2e-3
        }
        let first = render(shared, .sonySLog3)
        let second = render(shared, .panasonicVLog)
        // Both log domains tag the output Rec.709, so only the cube differs:
        // red and blue swap sides.
        #expect(first.x < first.z && second.x > second.z, "S-Log3 \(first), V-Log \(second)")
        #expect(close(second, render(DevelopEngine(luts: resolver), .panasonicVLog)),
                "the long-lived engine must show what a fresh export engine shows")
        #expect(close(render(shared, .sonySLog3), first), "back to S-Log3")
        #expect(close(render(shared, .panasonicVLog), second), "and to V-Log again")
    }

    @Test("Two cubes alternating on one context each keep their own look")
    func twoCubes() {
        for i in 0..<10 {
            let out = develop(0.5, 0.25, 0.75, edit: lut(i.isMultiple(of: 2) ? "constant" : "identity"))
            if i.isMultiple(of: 2) {
                let graded = SIMD3<Float>(linear(0.25), linear(0.5), linear(0.75))
                #expect(abs(out.x - graded.x) < 3e-3 && abs(out.y - graded.y) < 3e-3
                        && abs(out.z - graded.z) < 3e-3, "render \(i): got \(out)")
            } else {
                #expect(abs(out.x - 0.5) < 3e-3 && abs(out.y - 0.25) < 3e-3
                        && abs(out.z - 0.75) < 3e-3, "render \(i): got \(out)")
            }
        }
    }
}