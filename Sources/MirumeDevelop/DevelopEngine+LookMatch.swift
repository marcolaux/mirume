import CoreImage
import Foundation
import MirumeCore
import simd
import Synchronization

// Smooth display-sRGB 33³ 3D LUT residual stage for Match a Look.
//
// Applied in display-sRGB space (`CILinearToSRGBToneCurve` → `CIColorCube` →
// `CISRGBToneCurveToLinear`) rather than working linear-sRGB so dark shadows
// retain full 33-point lattice precision without dark-cell quantization.
//
// Cubes are baked deterministically from the 60 inline basis coefficients in
// `< 1.5 ms` and cached as immutable `NSData` instances so Core Image reuses
// the uploaded GPU 3D texture across frames.

extension DevelopEngine {
    static let lookMatchCubeDimension = 33

    func lookMatchStage(_ picture: CIImage, recipe: EditRecipe) -> CIImage {
        guard let lookMatch = recipe.lookMatch, lookMatch.isEffective else { return picture }
        let cubeData = LookMatchCubeCache.shared.cubeData(for: lookMatch.coefficients)
        let srgb = picture.applyingFilter("CILinearToSRGBToneCurve")
        let gradedSRGB = srgb.applyingFilter("CIColorCube", parameters: [
            "inputCubeDimension": Self.lookMatchCubeDimension,
            "inputCubeData": cubeData,
        ])
        let graded = gradedSRGB.applyingFilter("CISRGBToneCurveToLinear")
        let t = min(max(lookMatch.strength / 100, 0), 1)
        guard t < 1 else { return graded }
        return graded.applyingFilter("CIDissolveTransition", parameters: [
            "inputTargetImage": picture,
            "inputTime": 1 - t,
        ])
    }
}

/// Deterministic CPU baker and bounded LRU cache for Match a Look's 33³
/// display-sRGB smooth OKLab residual cubes.
public enum LookMatchResidualBaker {
    public static let dimension = 33

    /// Bakes a 33³ display-sRGB RGBA float32 cube (red varying fastest) from
    /// 60 smooth basis coefficients (20 terms × [dL, dA, dB]).
    public static func bakeDisplaySRGBCube(coefficients: [Float], dimension dim: Int = dimension) -> Data {
        precondition(coefficients.count == EditRecipe.LookMatch.coefficientCount)
        var vals = [Float](repeating: 0, count: dim * dim * dim * 4)
        let step = Float(1.0) / Float(dim - 1)
        var idx = 0
        for bi in 0..<dim {
            let bf = Float(bi) * step
            for gi in 0..<dim {
                let gf = Float(gi) * step
                for ri in 0..<dim {
                    let rf = Float(ri) * step
                    let lab = LookMatchColor.srgbToOKLab(SIMD3<Float>(rf, gf, bf))
                    let lc = lab.x - 0.5
                    let a = lab.y
                    let b = lab.z
                    let c2 = a * a + b * b
                    let c = (c2 + 1e-6).squareRoot()
                    let cw = smoothstep(0.01, 0.05, c)
                    let c2h = cw * (a * a - b * b) / c
                    let s2h = cw * (2 * a * b) / c
                    let c3h = cw * (a * (a * a - 3 * b * b)) / (c2 + 1e-6)
                    let s3h = cw * (b * (3 * a * a - b * b)) / (c2 + 1e-6)
                    let lc2 = lc * lc

                    let b0: Float = 1
                    let b1 = lc
                    let b2 = a
                    let b3 = b
                    let b4 = lc2
                    let b5 = a * a
                    let b6 = b * b
                    let b7 = lc * a
                    let b8 = lc * b
                    let b9 = a * b
                    let b10 = lc2 * lc
                    let b11 = lc2 * a
                    let b12 = lc2 * b
                    let b13 = lc * c2
                    let b14 = c2h
                    let b15 = s2h
                    let b16 = c3h
                    let b17 = s3h
                    let b18 = lc * c2h
                    let b19 = lc * s2h

                    var dL = b0 * coefficients[0] + b1 * coefficients[3] + b2 * coefficients[6] + b3 * coefficients[9]
                        + b4 * coefficients[12] + b5 * coefficients[15] + b6 * coefficients[18] + b7 * coefficients[21]
                        + b8 * coefficients[24] + b9 * coefficients[27] + b10 * coefficients[30] + b11 * coefficients[33]
                        + b12 * coefficients[36] + b13 * coefficients[39] + b14 * coefficients[42] + b15 * coefficients[45]
                        + b16 * coefficients[48] + b17 * coefficients[51] + b18 * coefficients[54] + b19 * coefficients[57]

                    var dA = b0 * coefficients[1] + b1 * coefficients[4] + b2 * coefficients[7] + b3 * coefficients[10]
                        + b4 * coefficients[13] + b5 * coefficients[16] + b6 * coefficients[19] + b7 * coefficients[22]
                        + b8 * coefficients[25] + b9 * coefficients[28] + b10 * coefficients[31] + b11 * coefficients[34]
                        + b12 * coefficients[37] + b13 * coefficients[40] + b14 * coefficients[43] + b15 * coefficients[46]
                        + b16 * coefficients[49] + b17 * coefficients[52] + b18 * coefficients[55] + b19 * coefficients[58]

                    var dB = b0 * coefficients[2] + b1 * coefficients[5] + b2 * coefficients[8] + b3 * coefficients[11]
                        + b4 * coefficients[14] + b5 * coefficients[17] + b6 * coefficients[20] + b7 * coefficients[23]
                        + b8 * coefficients[26] + b9 * coefficients[29] + b10 * coefficients[32] + b11 * coefficients[35]
                        + b12 * coefficients[38] + b13 * coefficients[41] + b14 * coefficients[44] + b15 * coefficients[47]
                        + b16 * coefficients[50] + b17 * coefficients[53] + b18 * coefficients[56] + b19 * coefficients[59]

                    dL = 0.08 * tanhf(dL / 0.08)
                    dA = 0.085 * tanhf(dA / 0.085)
                    dB = 0.085 * tanhf(dB / 0.085)

                    let outSRGB = LookMatchColor.oklabToSRGB(
                        SIMD3<Float>(min(max(lab.x + dL, 0), 1), lab.y + dA, lab.z + dB)
                    )
                    vals[idx] = outSRGB.x
                    vals[idx + 1] = outSRGB.y
                    vals[idx + 2] = outSRGB.z
                    vals[idx + 3] = 1
                    idx += 4
                }
            }
        }
        return vals.withUnsafeBufferPointer { Data(buffer: $0) }
    }

    @inline(__always)
    private static func smoothstep(_ e0: Float, _ e1: Float, _ x: Float) -> Float {
        let t = min(max((x - e0) / (e1 - e0), 0), 1)
        return t * t * (3 - 2 * t)
    }
}

/// Process-wide bounded cache of baked 33³ residual cubes (immutable `NSData`
/// boxes so Core Image keeps the uploaded GPU 3D texture hot).
private final class LookMatchCubeCache: Sendable {
    static let shared = LookMatchCubeCache()
    private static let maxEntries = 24

    private final class Box: @unchecked Sendable {
        let data: NSData
        init(_ data: Data) { self.data = data as NSData }
    }

    private struct State: Sendable {
        var entries: [[Float]: Box] = [:]
        var order: [[Float]] = []
    }

    private let state = Mutex<State>(State())

    func cubeData(for coefficients: [Float]) -> NSData {
        if let hit = state.withLock({ $0.entries[coefficients] }) {
            return hit.data
        }
        let baked = Box(LookMatchResidualBaker.bakeDisplaySRGBCube(coefficients: coefficients))
        return state.withLock { st in
            if let existing = st.entries[coefficients] { return existing.data }
            st.entries[coefficients] = baked
            st.order.append(coefficients)
            if st.order.count > Self.maxEntries {
                let oldest = st.order.removeFirst()
                st.entries.removeValue(forKey: oldest)
            }
            return baked.data
        }
    }
}
