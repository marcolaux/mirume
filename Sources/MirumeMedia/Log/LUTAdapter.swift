import Foundation
import MirumeCore
import simd

/// Pre-adapts a `.cube` from the encoding it was baked for to the engine's
/// working space (extended linear sRGB), so that applying it at runtime is
/// only `CIColorCube` and an intensity blend — no per-render conversion, no
/// new Metal kernel, and the stale-kernel hazard stays untouched
/// (docs/COMPARE-LUT-PLAN.md, C1).
///
/// Video-world LUTs are the reason this exists: a V-Log or S-Log3 LUT
/// assumes its input is the camera's log code values in the camera's gamut,
/// and applying one to scene-referred data without that conversion is the
/// classic mis-grade — flat, washed out, and looking like a bad LUT rather
/// than like plumbing. The bake is the plumbing, done once per (digest,
/// domain) on the CPU: for every lattice point of the *adapted* cube, it
/// encodes the working-space sample into the domain the LUT expects, samples
/// the LUT there, and stores the LUT's answer. The cube's output is the
/// LUT's own display encoding and is passed through untouched; the engine's
/// stage tags it (Rec.709 for the log domains, sRGB for display-sRGB LUTs)
/// and matches back into the working space — `LogCorrection.apply`'s
/// convention.
public enum LUTAdapter {
    /// A domain whose curve the vendor has not published, so the input
    /// cannot be encoded into it. Guessing would produce a conversion that
    /// looks plausible and is wrong — LogToRec709's own header forbids it in
    /// as many words — so the bake fails and the caller explains.
    public enum BakeError: Error, Sendable, Equatable {
        case unpublishedCurve(EditRecipe.LUTDomain)
    }

    /// The adapted cube for `lut`, indexed by working-linear-sRGB and safe to
    /// hand to `CIColorCube`. `dimension` is the adapted lattice's size;
    /// 33 matches the vendor convention (and Lumix's own limit) at half a
    /// megabyte.
    public static func bake(lut: CubeLUT, domain: EditRecipe.LUTDomain, dimension: Int = 33) throws -> LUTCube {
        precondition(dimension >= 2, "a cube needs at least two samples per axis")
        let source = lut.table()
        var values = [Float]()
        values.reserveCapacity(dimension * dimension * dimension * 4)

        let step = 1.0 / Double(dimension - 1)
        for blue in 0..<dimension {
            for green in 0..<dimension {
                for red in 0..<dimension {
                    // The sample the runtime will feed this cell: a
                    // working-linear-sRGB triple.
                    let linear = SIMD3(Double(red), Double(green), Double(blue)) * step
                    // What the LUT expects there: its own input encoding.
                    let input = try encoded(linear, domain: domain)
                    // And the LUT's answer, sampled over its declared domain.
                    let normalized = SIMD3(
                        domainCoordinate(input.x, lut.domainMin.x, lut.domainMax.x),
                        domainCoordinate(input.y, lut.domainMin.y, lut.domainMax.y),
                        domainCoordinate(input.z, lut.domainMin.z, lut.domainMax.z)
                    )
                    let sampled = sample(source, dimension: lut.dimension, at: normalized)
                    values.append(Float(sampled.x))
                    values.append(Float(sampled.y))
                    values.append(Float(sampled.z))
                    values.append(1)
                }
            }
        }
        return LUTCube(
            dimension: dimension,
            data: values.withUnsafeBufferPointer { Data(buffer: $0) }
        )
    }

    /// A working-linear-sRGB sample, encoded into what a LUT of `domain`
    /// expects on its input.
    ///
    /// Display-sRGB LUTs (film simulations, community stills LUTs) take
    /// sRGB-encoded display values. Log-domain LUTs take the camera's code
    /// values: the working-space linear sample — which is in sRGB/709
    /// primaries — is carried into the profile's own gamut and then through
    /// the profile's OETF. Both halves, always; a curve without its gamut is
    /// the "nearly right" conversion LogToRec709's header warns about.
    static func encoded(_ linear: SIMD3<Double>, domain: EditRecipe.LUTDomain) throws -> SIMD3<Double> {
        switch domain {
        case .displaySRGB:
            return SIMD3(sRGBSignal(linear.x), sRGBSignal(linear.y), sRGBSignal(linear.z))
        default:
            guard let input = domain.logInput else {
                throw BakeError.unpublishedCurve(domain)
            }
            let inGamut = ColorGamut.rec709.matrix(to: input.gamut) * linear
            return SIMD3(
                input.curve.codeValue(fromSceneLinear: inGamut.x),
                input.curve.codeValue(fromSceneLinear: inGamut.y),
                input.curve.codeValue(fromSceneLinear: inGamut.z)
            )
        }
    }
}

extension EditRecipe.LUTDomain {
    /// The curve and gamut a LUT of this domain expects on its input — the
    /// same pairings `LogProfile.analyticSupport` rules for the analytic
    /// conversion, because the two paths must agree about what a profile is.
    /// Nil for `displaySRGB` (handled directly above) and for `djiDLogM`,
    /// whose curve DJI has never published.
    public var logInput: (curve: LogCurve, gamut: ColorGamut)? {
        switch self {
        case .displaySRGB, .djiDLogM: return nil
        case .appleLog: return (.appleLog, .rec2020)
        case .sonySLog3: return (.sonySLog3, .sGamut3)
        case .sonySLog2: return (.sonySLog2, .sGamut3)
        case .panasonicVLog: return (.panasonicVLog, .vGamut)
        case .canonCLog3: return (.canonCLog3, .cinemaGamut)
        case .nikonNLog: return (.nikonNLog, .rec2020)
        case .fujiFLog2: return (.fujiFLog2, .rec2020)
        }
    }
}

// MARK: - Sampling

extension CubeLUT {
    /// The table as RGBA floats, blue slowest — the order `bake` walks it in.
    fileprivate func table() -> [Float] {
        data.withUnsafeBytes { Array($0.bindMemory(to: Float.self)) }
    }
}

extension LUTAdapter {
    /// Trilinear sample of a `dimension³` RGBA table (red fastest) at a
    /// point already normalized to 0…1 per axis.
    static func sample(_ table: [Float], dimension: Int, at p: SIMD3<Double>) -> SIMD3<Double> {
        // Clamp to half-open lattice coordinates; a coordinate of exactly 1
        // folds onto the last cell rather than reading past the table.
        let cell = SIMD3(max(0, min(p.x, 1)), max(0, min(p.y, 1)), max(0, min(p.z, 1)))
            * Double(dimension - 1)
        let i0 = min(Int(cell.x), dimension - 2), j0 = min(Int(cell.y), dimension - 2), k0 = min(Int(cell.z), dimension - 2)
        let f = SIMD3(cell.x - Double(i0), cell.y - Double(j0), cell.z - Double(k0))

        func entry(_ i: Int, _ j: Int, _ k: Int) -> SIMD3<Double> {
            let base = ((k * dimension + j) * dimension + i) * 4
            return SIMD3(Double(table[base]), Double(table[base + 1]), Double(table[base + 2]))
        }

        let c00 = entry(i0, j0, k0) + (entry(i0 + 1, j0, k0) - entry(i0, j0, k0)) * f.x
        let c10 = entry(i0, j0 + 1, k0) + (entry(i0 + 1, j0 + 1, k0) - entry(i0, j0 + 1, k0)) * f.x
        let c01 = entry(i0, j0, k0 + 1) + (entry(i0 + 1, j0, k0 + 1) - entry(i0, j0, k0 + 1)) * f.x
        let c11 = entry(i0, j0 + 1, k0 + 1) + (entry(i0 + 1, j0 + 1, k0 + 1) - entry(i0, j0 + 1, k0 + 1)) * f.x
        let c0 = c00 + (c10 - c00) * f.y
        let c1 = c01 + (c11 - c01) * f.y
        return c0 + (c1 - c0) * f.z
    }

    /// A LUT's declared input range maps its own encoding onto the 0…1 the
    /// lattice is sampled over — the bake-side twin of the rescale
    /// `LogCorrection.domainParameters` does at render time.
    static func domainCoordinate(_ value: Double, _ min: Float, _ max: Float) -> Double {
        let range = Double(max - min)
        guard range > 0 else { return 0 }
        return (value - Double(min)) / range
    }

    /// The sRGB OETF, as it applies to a working-linear sample: display
    /// value out. IEC 61966-2-1's published constants.
    static func sRGBSignal(_ linear: Double) -> Double {
        linear <= 0.0031308 ? 12.92 * linear : 1.055 * pow(linear, 1 / 2.4) - 0.055
    }
}