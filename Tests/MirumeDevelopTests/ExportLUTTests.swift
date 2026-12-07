import CoreImage
import Foundation
import MirumeCore
import MirumeMedia
import simd
import Testing
@testable import MirumeDevelop

/// The export bake: a lattice through the real graph, cells read back into
/// the un-adapted `.cube` convention — verified against the engine itself,
/// never against a second copy of the maths.
@Suite("Export LUT")
struct ExportLUTTests {
    static let linear = CGColorSpace(name: CGColorSpace.extendedLinearSRGB)

    /// The sRGB OETF (IEC 61966-2-1) and the BT.709 OETF — copies, as the
    /// adapter tests keep theirs, so the expectations do not call the code
    /// under test.
    static func sRGBSignal(_ x: Double) -> Double {
        x <= 0.0031308 ? 12.92 * x : 1.055 * pow(x, 1 / 2.4) - 0.055
    }
    static func oetf709(_ x: Double) -> Double {
        x < 0.018 ? 4.5 * x : 1.099 * pow(x, 0.45) - 0.099
    }

    /// One lattice cell of a baked cube (red fastest, blue slowest) — the
    /// same reader the adapter tests use, against the export dimensioning.
    static func cell(_ cube: LUTCube, _ i: Int, _ j: Int, _ k: Int) throws -> SIMD3<Double> {
        let floats = cube.data.withUnsafeBytes { Array($0.bindMemory(to: Float.self)) }
        let base = ((k * cube.dimension + j) * cube.dimension + i) * 4
        guard floats.count > base + 2 else {
            Issue.record("cube too short for cell (\(i),\(j),\(k)): \(floats.count) floats")
            return SIMD3()
        }
        #expect(floats[base + 3] == 1, "alpha")
        return SIMD3(Double(floats[base]), Double(floats[base + 1]), Double(floats[base + 2]))
    }

    /// A ramp whose working-space values are exact lattice-unaligned linear
    /// triples, built through `bitmapData` — no `CIImage(color:)` blending
    /// anywhere near a value the test pins (the lattice lesson).
    static func ramp(width: Int = 35, height: Int = 5) -> CIImage {
        var pixels = [Float]()
        pixels.reserveCapacity(width * height * 4)
        for y in 0..<height {
            for x in 0..<width {
                let r = Double(x) / Double(width - 1)
                let g = Double(y) / Double(height - 1)
                let b = 0.25 + 0.5 * (r + g) / 2
                pixels.append(Float(r)); pixels.append(Float(g)); pixels.append(Float(b)); pixels.append(1)
            }
        }
        let data = pixels.withUnsafeBufferPointer { Data(buffer: $0) }
        return CIImage(bitmapData: data, bytesPerRow: width * 16,
                       size: CGSize(width: width, height: height),
                       format: .RGBAf, colorSpace: linear)
    }

    /// Every pixel's working-space value, read back the way the bake reads
    /// the rendered lattice back — the two sides of the comparison are on
    /// one footing.
    static func pixels(_ image: CIImage) -> [Float] {
        let width = Int(image.extent.width), height = Int(image.extent.height)
        var buffer = [Float](repeating: 0, count: width * height * 4)
        let context = CIContext(options: [.workingColorSpace: linear as Any, .cacheIntermediates: false])
        buffer.withUnsafeMutableBytes { raw in
            if let base = raw.baseAddress {
                context.render(image, toBitmap: base, rowBytes: width * 16,
                               bounds: image.extent, format: .RGBAf, colorSpace: linear)
            }
        }
        return buffer
    }

    /// The bake's engine, resolving the freshly exported digest only.
    static func engine(with cube: LUTCube) -> (any LUTResolving) {
        TestLUTs(["exported": cube])
    }

    @Test("An identity bake's cells are the lattice points back, sRGB-encoded")
    func identityBake() throws {
        let baked = try ExportLUT.bake(recipe: EditRecipe(), domain: .displaySRGB)
        #expect(baked.dimension == 33 && baked.data.count == 33 * 33 * 33 * 16)

        // An empty recipe passes the lattice through untouched, so a cell is
        // its own coordinate re-encoded: sRGB(sRGBDecode(c)) — which is c,
        // the OETF round-tripping exactly. The GPU noise is the tolerance.
        for (i, j, k) in [(8, 16, 24), (0, 0, 0), (32, 32, 32), (11, 5, 29)] {
            let c = SIMD3(Double(i), Double(j), Double(k)) / 32
            let got = try Self.cell(baked, i, j, k)
            #expect(abs(got.x - c.x) < 1e-3 && abs(got.y - c.y) < 1e-3 && abs(got.z - c.z) < 1e-3,
                    "cell (\(i),\(j),\(k)): got \(got)")
        }
    }

    @Test("The reduction keeps the bakeable tools and names every stage it drops")
    func reduction() {
        var recipe = EditRecipe()
        recipe.exposure = .init(); recipe.exposure?.exposure = 0.4
        recipe.luts = [.init(digest: "a-look")]
        recipe.whiteBalance = .init()
        recipe.noiseReduction = .init()
        recipe.geometry = .init()
        recipe.grain = .init()

        let (reduced, excluded) = ExportLUT.bakeableRecipe(recipe)
        // Kept: the pointwise colour tools the LUT can carry, values intact.
        #expect(reduced.exposure?.exposure == 0.4)
        #expect(reduced.luts?.first?.digest == "a-look")
        // Dropped: everything else, named in graph order.
        #expect(excluded == ["noiseReduction", "whiteBalance", "geometry", "grain"])
        #expect(reduced.noiseReduction == nil && reduced.whiteBalance == nil)
        #expect(reduced.geometry == nil && reduced.grain == nil)
        // And an empty recipe drops nothing.
        let (emptyReduced, emptyExcluded) = ExportLUT.bakeableRecipe(EditRecipe())
        #expect(emptyExcluded.isEmpty && emptyReduced == EditRecipe())
    }

    @Test("DJI D-Log M has no published curve: the export fails honestly, it never guesses")
    func djiThrows() {
        #expect(throws: LUTAdapter.BakeError.unpublishedCurve(.djiDLogM)) {
            try ExportLUT.bake(recipe: EditRecipe(), domain: .djiDLogM)
        }
    }

    @Test("Dimensions below 2 or above the plan ceiling are refused before any rendering")
    func dimensionGuard() {
        #expect(throws: ExportLUT.Error.unsupportedDimension(1)) {
            try ExportLUT.bake(recipe: EditRecipe(), dimension: 1)
        }
        #expect(throws: ExportLUT.Error.unsupportedDimension(66)) {
            try ExportLUT.bake(recipe: EditRecipe(), dimension: 66, domain: .displaySRGB)
        }
    }

    @Test("The exported cube through a LUT stage renders the reduced recipe directly")
    func rampMatchesDirectRender() throws {
        // The reduced recipe: a real, non-identity look — a gain and an
        // S-curve — chosen to stay inside the display's 0…1, because the
        // runtime stage cannot carry more: `CIColorCube` clamps its result
        // to the unit cube, so an exported cell above 1 (a +EV look's
        // highlights, a saturation push past gamut) comes back clamped at
        // the stage, while the round trip itself carries the value
        // faithfully. The comparison is against what the seam can represent;
        // the out-of-range clamp is the runtime stage's fact, not the
        // bake's, and belongs to the coordinator, not the export.
        let reduced = { () -> EditRecipe in
            var recipe = EditRecipe()
            recipe.exposure = .init(); recipe.exposure?.exposure = -0.4
            recipe.exposure?.contrast = 35
            return recipe
        }()

        // Bake, write the file out, load it back the way a re-imported cube
        // arrives, and adapt it for the runtime stage — the exported file's
        // full journey, exercised at once.
        let baked = try ExportLUT.bake(recipe: reduced, domain: .displaySRGB)
        let exported = CubeLUT(dimension: baked.dimension, data: baked.data,
                               domainMin: SIMD3(repeating: 0), domainMax: SIMD3(repeating: 1),
                               digestHex: "", name: "exported")
        let data = CubeLUTWriter.write(cube: exported, title: "Test look",
                                       domain: .displaySRGB, lumixStyle: false)
        let url = FileManager.default.temporaryDirectory
            .appendingPathComponent("exportlut-test-\(UUID().uuidString).cube")
        try data.write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        let loaded = try CubeLUT.load(contentsOf: url)
        let adapted = try LUTAdapter.bake(lut: loaded, domain: .displaySRGB)

        let engine = DevelopEngine(luts: TestLUTs(["exported": adapted]))

        // Via the LUT: an otherwise empty recipe whose look stage is the
        // exported cube.
        var viaLUTRecipe = EditRecipe()
        viaLUTRecipe.luts = [.init(digest: "exported")]

        let ramp = Self.ramp()
        let direct = engine.render(DevelopSource(stillImage: ramp), recipe: reduced, scale: 1).image
        let viaLUT = engine.render(DevelopSource(stillImage: ramp), recipe: viaLUTRecipe, scale: 1).image

        let a = Self.pixels(direct), b = Self.pixels(viaLUT)
        #expect(a.count == b.count && a.count == 35 * 5 * 4, "both renders at the ramp's own size")

        // The lattice is 33 wide over a unit axis and trilinear carries the
        // smooth map between points; the LUT route lands within a cell of a
        // hundredth. GPU float noise is well under that.
        var maxDiff: Double = 0
        for (index, pair) in zip(a, b).enumerated() where index % 4 != 3 {
            maxDiff = max(maxDiff, abs(Double(pair.0 - pair.1)))
        }
        #expect(maxDiff < 0.01, "worst cell \(maxDiff) off the direct render")
        let raw = Self.pixels(ramp)

        // And the recipe really moved the pixels — a pass with both sides
        // passthrough would be the cheapest false pass there is.
        let moved = zip(raw, a).reduce(0) { max($0, abs(Double($1.0 - $1.1))) }
        #expect(moved > 0.02, "a gain and an S-curve must be visible in the direct render (\(moved))")
    }

    @Test("An Apple Log bake carries grey through its curve and back over the 709 OETF")
    func appleLogGrey() throws {
        let baked = try ExportLUT.bake(recipe: EditRecipe(), domain: .appleLog)
        // Code value 0.5, curve-decoded and carried rec2020 → 709; a grey
        // shares D65 with both gamuts, so the matrix rows sum to one and the
        // grey survives the carry. Empty recipe, so the expected cell is the
        // 709 OETF of that scene-linear value — the pairing table applied by
        // hand from the published primitives, not from the code under test.
        let linear = ColorGamut.rec2020.matrix(to: .rec709)
            * SIMD3<Double>(repeating: LogCurve.appleLog.sceneLinear(fromCodeValue: 0.5))
        let expected = SIMD3(Self.oetf709(linear.x), Self.oetf709(linear.y), Self.oetf709(linear.z))
        let got = try Self.cell(baked, 16, 16, 16)
        #expect(abs(got.x - expected.x) < 1e-4, "got \(got.x), want \(expected.x)")
        #expect(abs(got.y - got.z) < 1e-4, "a grey must bake to a grey: \(got)")
    }

    @Test("The stack bakes into the table when kept, and stays out when the sheet strips it")
    func stackIncludedOrNot() throws {
        // A LUT that swaps red and green: unmistakable in any cell off the
        // grey axis, and nothing a curve could be confused with.
        let swap = TestLUTs.cube { SIMD3($0.y, $0.x, $0.z) }
        let luts = TestLUTs(["swap": swap])

        var recipe = EditRecipe()
        recipe.exposure = .init()
        recipe.exposure?.contrast = 20
        recipe.luts = [.init(digest: "swap")]

        // "Include the LUT stack" on: the whole reduced recipe.
        let withStack = try ExportLUT.bake(recipe: recipe, dimension: 9, domain: .displaySRGB, luts: luts)
        // Off: the sheet nils the stack before baking — the same recipe
        // without its LUTs, so the table carries the colour tools alone.
        var colourOnly = ExportLUT.bakeableRecipe(recipe).reduced
        colourOnly.luts = nil
        let withoutStack = try ExportLUT.bake(recipe: colourOnly, dimension: 9, domain: .displaySRGB, luts: luts)

        // Lattice point (red high, green low): the swapped bake must answer
        // green-dominant, the colour-only bake red-dominant.
        let swapped = try Self.cell(withStack, 7, 1, 1)
        let plain = try Self.cell(withoutStack, 7, 1, 1)
        #expect(swapped.y > swapped.x, "the stack's swap must be in the table: \(swapped)")
        #expect(plain.x > plain.y, "without the stack the table keeps red red: \(plain)")
    }
}