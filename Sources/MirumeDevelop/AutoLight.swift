import CoreImage
import Foundation
import MirumeCore

/// Easy's Auto under Light (docs/EDIT-MODES-PLAN.md): exposure, contrast,
/// highlights and shadows for a picture, and nothing else — never noise
/// reduction, sharpening or white balance.
///
/// For a RAW the target is the camera's own rendering: the tones of the
/// preview it embedded in the file. The four sliders are solved through the
/// real engine — render a small proxy, measure, step, as `WhiteBalancePicker`
/// does — until the picture's distribution of lightness matches the
/// camera's. Measured 2026-11-30 on 14 RAW+JPEG fixtures (3 Lumix S9, 11
/// GR IV Monochrome): the distance of the tone distribution to the camera's
/// JPEG fell from 5.83 to 2.86 on average; no photo moved further from it,
/// none gained clipped highlights or crushed blacks, and the GR IV frames'
/// crushed shadows (up to 27 % of a frame at black) opened. Generic targets
/// ("mean lightness to x") all moved photos further from the camera than
/// leaving them alone (reports/Reference look matching.md; the probe and its
/// runs are in research_notes/Reference look matching/).
///
/// Without a preview — a JPEG, HEIC or PNG, which already is a rendering,
/// or a RAW that carries none — only guards apply: the brightest 0.5 % kept
/// off white and the darkest 5 % off black. That path is not measured yet.
public enum AutoLight {
    /// The four values Auto sets, in the recipe's own units.
    public struct Result: Sendable, Hashable {
        public var exposure: Double
        public var contrast: Double
        public var highlights: Double
        public var shadows: Double

        public init(exposure: Double, contrast: Double, highlights: Double, shadows: Double) {
            self.exposure = exposure
            self.contrast = contrast
            self.highlights = highlights
            self.shadows = shadows
        }

        /// `recipe` with these four set, creating the groups if needed and
        /// leaving every other field — brightness, saturation, whites, blacks
        /// included — as it was.
        public func applied(to recipe: EditRecipe) -> EditRecipe {
            var out = recipe
            var exposureGroup = out.exposure ?? .init()
            exposureGroup.exposure = exposure
            exposureGroup.contrast = contrast
            out.exposure = exposureGroup
            var range = out.highDynamicRange ?? .init()
            range.highlights = highlights
            range.shadows = shadows
            out.highDynamicRange = range
            return out
        }
    }

    public enum Target: Sendable, Equatable {
        /// Quantiles of OKLab lightness, evenly spaced, to match.
        case tones([Double])
        /// Keep the ends of the range off white and off black; nothing else.
        case guards
    }

    /// The long edge every measurement is made at: 5–6 ms a render.
    static let longEdge = 192.0
    static let quantileCount = 16
    /// How hard the solve is pulled toward neutral sliders. At 0.02 the
    /// camera is matched a little closer (2.62 against 2.86) but by
    /// combinations like exposure −2.4 with shadows +96; at 0.2 no slider
    /// went past ±0.9 EV, contrast 16 or shadows 58 on the fixtures.
    static let regularisation = 0.2

    /// What to aim at: the embedded preview's tones for a RAW that has one,
    /// otherwise the guards.
    public static func target(for source: DevelopSource, context: CIContext) -> Target {
        guard let preview = source.embeddedPreview(maxPixelSize: 256),
              let lightness = lightness(of: CIImage(cgImage: preview), context: context)
        else { return .guards }
        return .tones(quantiles(lightness, count: quantileCount))
    }

    /// The four values for `recipe` on `source`, or nil when the picture
    /// cannot be measured. Pure: nothing is applied.
    ///
    /// Measured before the LUT stack (a look sits on top of the exposure;
    /// the bundled film sims keep mid-grey), on the whole frame (the
    /// preview is uncropped), with every other tool as the recipe has it.
    public static func solve(source: DevelopSource, recipe: EditRecipe, target: Target, context: CIContext,
                             engine: DevelopEngine = .init()) -> Result? {
        var base = recipe.normalized
        base.luts = nil
        if var geometry = base.geometry {
            geometry.crop = nil
            geometry.angle = 0
            base.geometry = geometry
        }
        base.keystone = nil
        let long = Double(max(source.orientedSize.width, source.orientedSize.height))
        guard long > 0 else { return nil }
        let scale = min(longEdge / long, 1)

        func residuals(_ u: [Double]) -> [Double]? {
            let developed = engine.render(source, recipe: result(u).applied(to: base), scale: scale,
                                          cacheIntermediates: false, preferLoadedScale: true)
            guard let lightness = lightness(of: developed.image, context: context) else { return nil }
            return features(lightness, target: target) + u.map { $0 * regularisation }
        }
        guard let u = levenbergMarquardt(parameters: 4, residuals: residuals) else { return nil }
        return result(u)
    }

    // MARK: - Parameters

    /// Unit steps: 1.5 EV of exposure, 50 of contrast, 60 of highlights or
    /// shadows, each clamped to its slider's range.
    static func result(_ u: [Double]) -> Result {
        func clamp(_ v: Double, _ r: ClosedRange<Double>) -> Double { min(max(v, r.lowerBound), r.upperBound) }
        return Result(
            exposure: (clamp(u[0] * 1.5, EditRecipe.Exposure.exposureRange) * 100).rounded() / 100,
            contrast: clamp(u[1] * 50, -100...100).rounded(),
            highlights: clamp(u[2] * 60, -100...100).rounded(),
            shadows: clamp(u[3] * 60, -100...100).rounded())
    }

    // MARK: - Measuring

    static func features(_ lightness: [Float], target: Target) -> [Double] {
        switch target {
        case .tones(let wanted):
            let have = quantiles(lightness, count: wanted.count)
            return zip(have, wanted).map { ($0 - $1) * 2 }
        case .guards:
            let sorted = lightness.sorted()
            func p(_ f: Double) -> Double { Double(sorted[min(Int(f * Double(sorted.count)), sorted.count - 1)]) }
            return [max(0, p(0.995) - 0.97) * 4, max(0, 0.09 - p(0.05)) * 4]
        }
    }

    /// OKLab lightness of every pixel of `image` brought to at most
    /// `longEdge`, as display-referred sRGB.
    static func lightness(of image: CIImage, context: CIContext) -> [Float]? {
        let extent = image.extent
        guard extent.width >= 1, extent.height >= 1, !extent.isInfinite else { return nil }
        let factor = min(longEdge / Double(max(extent.width, extent.height)), 1)
        let width = max(Int((Double(extent.width) * factor).rounded()), 1)
        let height = max(Int((Double(extent.height) * factor).rounded()), 1)
        let moved = image.transformed(by: CGAffineTransform(translationX: -extent.minX, y: -extent.minY))
        let small = moved.clampedToExtent()
            .transformed(by: CGAffineTransform(scaleX: Double(width) / extent.width, y: Double(height) / extent.height),
                         highQualityDownsample: true)
            .cropped(to: CGRect(x: 0, y: 0, width: width, height: height))
        guard let sRGB = CGColorSpace(name: CGColorSpace.sRGB) else { return nil }
        var floats = [Float](repeating: 0, count: width * height * 4)
        floats.withUnsafeMutableBytes { buffer in
            guard let base = buffer.baseAddress else { return }
            context.render(small, toBitmap: base, rowBytes: width * 16,
                           bounds: CGRect(x: 0, y: 0, width: width, height: height), format: .RGBAf, colorSpace: sRGB)
        }
        var out = [Float](repeating: 0, count: width * height)
        for i in 0..<(width * height) {
            out[i] = okLightness(floats[4 * i], floats[4 * i + 1], floats[4 * i + 2])
        }
        return out
    }

    /// OKLab L of a display-encoded sRGB colour, clamped to the display range.
    static func okLightness(_ r: Float, _ g: Float, _ b: Float) -> Float {
        func linear(_ c: Float) -> Float {
            let x = c.isFinite ? min(max(c, 0), 1) : 0
            return x <= 0.04045 ? x / 12.92 : powf((x + 0.055) / 1.055, 2.4)
        }
        let lr = linear(r), lg = linear(g), lb = linear(b)
        let l = cbrtf(0.4122214708 * lr + 0.5363325363 * lg + 0.0514459929 * lb)
        let m = cbrtf(0.2119034982 * lr + 0.6806995451 * lg + 0.1073969566 * lb)
        let s = cbrtf(0.0883024619 * lr + 0.2817188376 * lg + 0.6299787005 * lb)
        return 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s
    }

    static func quantiles(_ values: [Float], count: Int) -> [Double] {
        let sorted = values.sorted()
        guard !sorted.isEmpty else { return [Double](repeating: 0, count: count) }
        return (0..<count).map { i in
            let q = (Double(i) + 0.5) / Double(count)
            return Double(sorted[min(Int(q * Double(sorted.count)), sorted.count - 1)])
        }
    }

    // MARK: - Solving

    /// Levenberg–Marquardt with forward-difference Jacobians, from neutral.
    /// Nil only when the neutral picture itself cannot be measured.
    static func levenbergMarquardt(parameters n: Int, iterations: Int = 10, step h: Double = 0.04,
                                   residuals: ([Double]) -> [Double]?) -> [Double]? {
        var u = [Double](repeating: 0, count: n)
        guard var r = residuals(u) else { return nil }
        var cost = r.reduce(0) { $0 + $1 * $1 }
        var lambda = 1e-2
        for _ in 0..<iterations {
            var jacobian: [[Double]] = []
            for j in 0..<n {
                var probe = u
                probe[j] += h
                guard let rj = residuals(probe), rj.count == r.count else { return u }
                jacobian.append(zip(rj, r).map { ($0 - $1) / h })
            }
            var a = [[Double]](repeating: [Double](repeating: 0, count: n), count: n)
            var g = [Double](repeating: 0, count: n)
            for i in 0..<n {
                for j in i..<n {
                    let s = zip(jacobian[i], jacobian[j]).reduce(0) { $0 + $1.0 * $1.1 }
                    a[i][j] = s
                    a[j][i] = s
                }
                g[i] = zip(jacobian[i], r).reduce(0) { $0 + $1.0 * $1.1 }
            }
            var improved = false
            for _ in 0..<5 {
                var m = a
                for i in 0..<n { m[i][i] += lambda * (a[i][i] + 1e-6) }
                guard let delta = solveLinear(m, g.map { -$0 }) else {
                    lambda *= 4
                    continue
                }
                let next = zip(u, delta).map { min(max($0 + $1, -3), 3) }
                guard let rn = residuals(next) else { return u }
                let cn = rn.reduce(0) { $0 + $1 * $1 }
                if cn < cost {
                    let gain = (cost - cn) / max(cost, 1e-12)
                    u = next
                    r = rn
                    cost = cn
                    lambda = max(lambda / 3, 1e-6)
                    improved = true
                    if gain < 1e-3 { return u }
                    break
                }
                lambda *= 4
            }
            if !improved { break }
        }
        return u
    }

    static func solveLinear(_ a: [[Double]], _ b: [Double]) -> [Double]? {
        let n = b.count
        var m = a, x = b
        for col in 0..<n {
            guard let pivot = (col..<n).max(by: { abs(m[$0][col]) < abs(m[$1][col]) }),
                  abs(m[pivot][col]) > 1e-14 else { return nil }
            m.swapAt(col, pivot)
            x.swapAt(col, pivot)
            for row in (col + 1)..<n {
                let f = m[row][col] / m[col][col]
                if f == 0 { continue }
                for k in col..<n { m[row][k] -= f * m[col][k] }
                x[row] -= f * x[col]
            }
        }
        for row in stride(from: n - 1, through: 0, by: -1) {
            var s = x[row]
            for k in (row + 1)..<n { s -= m[row][k] * x[k] }
            x[row] = s / m[row][row]
        }
        return x
    }
}
