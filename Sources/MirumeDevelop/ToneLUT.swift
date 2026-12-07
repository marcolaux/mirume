import CoreImage
import Foundation
import MirumeCore
import Synchronization

/// Levels and curves baked into one 1-D lookup table: a 1024 × 1 RGBA float
/// image the display kernel samples. RGB hold each channel's full chain
/// (levels RGB → levels channel → curve RGB → curve channel, Capture One's
/// order); A holds the luma curve.
///
/// Built on the CPU when the recipe changes (1024 × 5 evaluations, well under a
/// millisecond), so the per-pixel cost of any number of curve points is one
/// texture read per channel.
public enum ToneLUT {
    public static let size = 1024

    private struct CacheKey: Hashable, Sendable {
        let levels: EditRecipe.Levels
        let curves: EditRecipe.Curves
        let beyondBlack: Bool
        let beyondWhite: Bool
    }

    private struct CacheEntry: Sendable {
        let image: CIImage
        var lastUse: UInt64
    }

    private struct CacheState: Sendable {
        var entries: [CacheKey: CacheEntry] = [:]
        var clock: UInt64 = 0
    }

    private static let cacheCapacity = 16
    private static let cache = Mutex(CacheState())

    /// Nil when levels and curves are both untouched, so the kernel skips the lookup.
    ///
    /// `beyond`: with Tonality Protection on, the ends do not clip. A tone
    /// below a levels black point or left of a curve's first point (and
    /// above the white point, right of the last) continues with slope 1
    /// instead of sitting on the end value, so it still exists, beyond black
    /// or white, for the toe or the shoulder to bring back inside.
    public static func image(levels: EditRecipe.Levels?, curves: EditRecipe.Curves?,
                             beyond: (black: Bool, white: Bool) = (false, false)) -> CIImage? {
        let levels = levels ?? .init()
        let curves = curves ?? .init()
        guard !(levels.isIdentity && curves.isIdentity) else { return nil }

        let key = CacheKey(levels: levels, curves: curves, beyondBlack: beyond.black, beyondWhite: beyond.white)
        if let hit = cache.withLock({ state -> CIImage? in
            guard var entry = state.entries[key] else { return nil }
            state.clock &+= 1
            entry.lastUse = state.clock
            state.entries[key] = entry
            return entry.image
        }) {
            return hit
        }

        let rgbCurve = MonotoneCurve(curves.rgb)
        let channelCurves = [MonotoneCurve(curves.red), MonotoneCurve(curves.green), MonotoneCurve(curves.blue)]
        let channelLevels = [levels.red, levels.green, levels.blue]
        let lumaCurve = MonotoneCurve(curves.luma)

        var values = [Float](repeating: 0, count: size * 4)
        for i in 0..<size {
            let x = Double(i) / Double(size - 1)
            let shared = apply(levels.rgb, to: x, beyond: beyond)
            for channel in 0..<3 {
                let leveled = apply(channelLevels[channel], to: shared, beyond: beyond)
                values[i * 4 + channel] = Float(channelCurves[channel].value(
                    at: rgbCurve.value(at: leveled, beyond: beyond), beyond: beyond))
            }
            values[i * 4 + 3] = Float(lumaCurve.value(at: x, beyond: beyond))
        }
        let data = values.withUnsafeBufferPointer { Data(buffer: $0) }
        // No colour space: these are numbers, and must not be colour-matched.
        let built = CIImage(bitmapData: data, bytesPerRow: size * 16,
                            size: CGSize(width: size, height: 1), format: .RGBAf, colorSpace: nil)
        return cache.withLock { state in
            state.clock &+= 1
            if var existing = state.entries[key] {
                existing.lastUse = state.clock
                state.entries[key] = existing
                return existing.image
            }
            state.entries[key] = CacheEntry(image: built, lastUse: state.clock)
            while state.entries.count > cacheCapacity,
                  let oldest = state.entries.min(by: { $0.value.lastUse < $1.value.lastUse })?.key {
                state.entries[oldest] = nil
            }
            return built
        }
    }

    static func apply(_ level: EditRecipe.Levels.Channel, to x: Double,
                      beyond: (black: Bool, white: Bool) = (false, false)) -> Double {
        guard !level.isIdentity else { return x }
        let span = max(level.inputWhite - level.inputBlack, 1e-6)
        let raw = (x - level.inputBlack) / span
        let t = min(max(raw, 0), 1)
        let shaped = pow(t, 1 / max(level.midtone, 1e-3))
        let inside = level.outputBlack + shaped * (level.outputWhite - level.outputBlack)
        // Past an end the input's own steps carry on (slope 1 in x).
        if beyond.black, raw < 0 { return inside + (x - level.inputBlack) }
        if beyond.white, raw > 1 { return inside + (x - level.inputWhite) }
        return inside
    }
}

/// A monotone cubic (Fritsch–Carlson) through the user's points: smooth, and
/// never overshooting between points, so a curve can't invert a tone range
/// the user didn't ask it to.
public struct MonotoneCurve: Sendable {
    let xs: [Double]
    let ys: [Double]
    let tangents: [Double]

    public init(_ points: [EditRecipe.Curves.Point]) {
        var sorted = points.sorted { $0.x < $1.x }
        // Drop points that share an x; the curve is a function.
        sorted = sorted.reduce(into: []) { result, point in
            if let last = result.last, abs(last.x - point.x) < 1e-9 { result[result.count - 1] = point } else { result.append(point) }
        }
        if sorted.count < 2 { sorted = EditRecipe.Curves.identity }
        xs = sorted.map(\.x)
        ys = sorted.map(\.y)

        let n = xs.count
        var slopes = [Double](repeating: 0, count: n - 1)
        for i in 0..<(n - 1) { slopes[i] = (ys[i + 1] - ys[i]) / (xs[i + 1] - xs[i]) }
        var m = [Double](repeating: 0, count: n)
        m[0] = slopes[0]
        m[n - 1] = slopes[n - 2]
        for i in 1..<(n - 1) {
            m[i] = slopes[i - 1] * slopes[i] <= 0 ? 0 : (slopes[i - 1] + slopes[i]) / 2
        }
        for i in 0..<(n - 1) where slopes[i] == 0 {
            m[i] = 0
            m[i + 1] = 0
        }
        for i in 0..<(n - 1) where slopes[i] != 0 {
            let a = m[i] / slopes[i], b = m[i + 1] / slopes[i]
            let h = a * a + b * b
            if h > 9 {
                let t = 3 / h.squareRoot()
                m[i] = t * a * slopes[i]
                m[i + 1] = t * b * slopes[i]
            }
        }
        tangents = m
    }

    /// Flat beyond the first and last point, as every editor's curve is.
    /// `beyond`: carry on with slope 1 past that end instead (`ToneLUT.image`).
    public func value(at x: Double, beyond: (black: Bool, white: Bool) = (false, false)) -> Double {
        guard let first = xs.first, let last = xs.last else { return x }
        if x <= first { return ys[0] + (beyond.black ? x - first : 0) }
        if x >= last { return ys[ys.count - 1] + (beyond.white ? x - last : 0) }
        var i = 0
        while i < xs.count - 2, x > xs[i + 1] { i += 1 }
        let h = xs[i + 1] - xs[i]
        let t = (x - xs[i]) / h
        let t2 = t * t, t3 = t2 * t
        return (2 * t3 - 3 * t2 + 1) * ys[i] + (t3 - 2 * t2 + t) * h * tangents[i]
            + (-2 * t3 + 3 * t2) * ys[i + 1] + (t3 - t2) * h * tangents[i + 1]
    }
}
