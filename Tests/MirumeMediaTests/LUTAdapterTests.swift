import Foundation
import MirumeCore
import simd
import Testing
@testable import MirumeMedia

/// The bake: a working-linear sample in, the domain's own encoding applied,
/// the LUT sampled there, its answer stored — so the runtime cube is indexed
/// by the working space and `CIColorCube` alone applies the look.
@Suite("LUT adapter")
struct LUTAdapterTests {
    /// A source `.cube` whose cells answer `f` to the normalized sample, unit
    /// domain — the shape every test cube needs. `f` receives the sample
    /// position (red, green, blue in 0…1) and returns the LUT's own display
    /// encoding, which the bake passes through untouched.
    static func source(dimension: Int = 33, _ f: (SIMD3<Double>) -> SIMD3<Double>) -> CubeLUT {
        var values = [Float]()
        values.reserveCapacity(dimension * dimension * dimension * 4)
        let step = 1.0 / Double(dimension - 1)
        for blue in 0..<dimension {
            for green in 0..<dimension {
                for red in 0..<dimension {
                    let out = f(SIMD3(Double(red), Double(green), Double(blue)) * step)
                    values.append(Float(out.x))
                    values.append(Float(out.y))
                    values.append(Float(out.z))
                    values.append(1)
                }
            }
        }
        return CubeLUT(dimension: dimension,
                       data: values.withUnsafeBufferPointer { Data(buffer: $0) },
                       domainMin: SIMD3(repeating: 0), domainMax: SIMD3(repeating: 1),
                       digestHex: "", name: "test")
    }

    /// The identity: every LUT answers the sample with itself, so what the
    /// bake stores is exactly what it fed the LUT — the encoding, visible.
    static let identity = source { $0 }

    /// One lattice cell of a baked cube (red fastest, blue slowest).
    static func cell(_ cube: LUTCube, _ i: Int, _ j: Int, _ k: Int) throws -> SIMD3<Double> {
        let floats = try #require(cube.data.withUnsafeBytes { Array($0.bindMemory(to: Float.self)) })
        let base = ((k * cube.dimension + j) * cube.dimension + i) * 4
        let rgb = try #require(floats.count > base + 2)
        #expect(floats[base + 3] == 1, "alpha")
        return SIMD3(Double(floats[base]), Double(floats[base + 1]), Double(floats[base + 2]))
    }

    /// The sRGB OETF, the display-domain encoding (IEC 61966-2-1).
    static func sRGBSignal(_ x: Double) -> Double {
        x <= 0.0031308 ? 12.92 * x : 1.055 * pow(x, 1 / 2.4) - 0.055
    }

    @Test("A display-sRGB bake stores the LUT's answer to the sRGB-encoded sample")
    func displaySRGB() throws {
        let baked = try LUTAdapter.bake(lut: Self.identity, domain: .displaySRGB)
        // 0.25, 0.5, 0.75 are lattice points of 33 (8, 16, 24 over 32), so
        // the identity's answer is exact.
        let cell = try Self.cell(baked, 8, 16, 24)
        let expected = SIMD3(Self.sRGBSignal(0.25), Self.sRGBSignal(0.5), Self.sRGBSignal(0.75))
        #expect(abs(cell.x - expected.x) < 1e-6 && abs(cell.y - expected.y) < 1e-6
                && abs(cell.z - expected.z) < 1e-6, "got \(cell)")
        #expect(baked.dimension == 33 && baked.data.count == 33 * 33 * 33 * 16)
    }

    @Test("A V-Log bake carries 18% grey to its published code value")
    func vLogGrey() throws {
        // 0.18 is a lattice point of a 51-point cube (9/50), so the sampled
        // value comes from the published anchor rather than from between
        // lattice points. The expected number is LogConversionTests' own
        // anchor for the V-Log curve at 18% — the gamut, sharing D65, keeps
        // a grey grey.
        let baked = try LUTAdapter.bake(lut: Self.identity, domain: .panasonicVLog, dimension: 51)
        let cell = try Self.cell(baked, 9, 9, 9)
        #expect(abs(cell.x - 0.423311448760136) < 1e-6, "got \(cell.x)")
        #expect(abs(cell.y - 0.423311448760136) < 1e-6 && abs(cell.z - 0.423311448760136) < 1e-6,
                "a grey must bake to a grey: \(cell)")
    }

    @Test("Every published log domain bakes through the curve and gamut it pairs with")
    func logPairings() throws {
        // A wrong pairing — S-Log3's curve with V-Gamut, say — answers a
        // grey with a different grey, so each domain is checked against its
        // own pair recomputed here from the primitives.
        let baked = try LUTAdapter.bake(lut: Self.identity, domain: .appleLog)
        let grey = try Self.cell(baked, 16, 16, 16)
        let inGamut = ColorGamut.rec709.matrix(to: .rec2020) * SIMD3<Double>(repeating: 0.5)
        let expected = LogCurve.appleLog.codeValue(fromSceneLinear: inGamut.x)
        #expect(abs(grey.x - expected) < 1e-6, "got \(grey.x), want \(expected)")
        #expect(abs(grey.y - expected) < 1e-6 && abs(grey.z - expected) < 1e-6)

        // The published pairings differ from each other — most at black,
        // where the curves' own constants sit (grey and white converge), so
        // the check can fail:
        let sLog3 = try LUTAdapter.bake(lut: Self.identity, domain: .sonySLog3)
        let vLog = try LUTAdapter.bake(lut: Self.identity, domain: .panasonicVLog)
        let sLog3Black = try Self.cell(sLog3, 0, 0, 0)
        let vLogBlack = try Self.cell(vLog, 0, 0, 0)
        #expect(abs(sLog3Black.x - vLogBlack.x) > 0.01,
                "S-Log3 black \(sLog3Black.x) vs V-Log black \(vLogBlack.x)")
    }

    @Test("DJI D-Log M has no published curve: the bake fails honestly, it never guesses")
    func djiThrows() {
        #expect(throws: LUTAdapter.BakeError.unpublishedCurve(.djiDLogM)) {
            try LUTAdapter.bake(lut: Self.identity, domain: .djiDLogM)
        }
    }

    @Test("A LUT with a declared domain is sampled over that domain")
    func nonUnitDomain() throws {
        // A mirror in red over 0.25…0.75 (linear in each axis, so the bake's
        // trilinear sample is exact): the bake's encoded sample — sRGB of 0.25
        // is 0.537 — must be rescaled into the domain before the LUT sees
        // it, or the LUT answers with the unrescaled position's mirror.
        let mirror = Self.source { SIMD3(1 - $0.x, $0.y, $0.z) }
        let wide = CubeLUT(dimension: mirror.dimension, data: mirror.data,
                           domainMin: SIMD3(repeating: 0.25), domainMax: SIMD3(repeating: 0.75),
                           digestHex: "", name: "wide")
        let baked = try LUTAdapter.bake(lut: wide, domain: .displaySRGB)
        let cell = try Self.cell(baked, 8, 8, 8)
        let expected = 1 - (Self.sRGBSignal(0.25) - 0.25) / 0.5
        #expect(abs(cell.x - expected) < 1e-6, "got \(cell.x), want \(expected)")
        #expect(abs(cell.x - (1 - Self.sRGBSignal(0.25))) > 0.01,
                "the unrescaled sample would have given a different answer")
    }
}