import CoreImage
import Foundation
import MirumeCore
import Synchronization

/// The colour editor, the black & white mixer and the skin range, baked into
/// one lookup table indexed by OKLCh hue: 361 × 2 RGBA floats.
///
/// Row 0: hue shift, saturation, lightness, each −1…1 (hue: ±60°) — the
/// sum of every band and range at that hue, weighted by how much the hue
/// belongs to it. Row 1: R = black & white sensitivity (−1…1), G = skin
/// membership (0…1). Alpha is always 1.
///
/// **Stored offset, as (v + 1) / 2.** Core Image clamps an image without a
/// colour space to 0…1, so a negative entry — every desaturation — read back
/// as zero. The kernel decodes with `2v − 1`.
///
/// Baked on the CPU when the recipe changes (a few thousand evaluations), so
/// the kernel pays one texture read whether there is one range or twenty.
/// Column 360 repeats column 0, so the sampler's interpolation wraps.
public enum ColorLUT {
    public static let width = 361

    private static let bandHues: [Double] = EditRecipe.ColorEditor.Band.allCases.map(\.hue)
    /// Red, yellow, green, cyan, blue, magenta at sRGB's primaries and secondaries.
    private static let monoCentres: [Double] = [29, 110, 142, 195, 264, 328]

    private struct CacheKey: Hashable, Sendable {
        let editor: EditRecipe.ColorEditor?
        let blackAndWhite: EditRecipe.BlackAndWhite?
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

    public static func image(editor: EditRecipe.ColorEditor?, blackAndWhite: EditRecipe.BlackAndWhite?) -> CIImage? {
        let editor = editor.flatMap { $0.isIdentity ? nil : $0 }
        let mono = blackAndWhite.flatMap { $0.isEnabled ? $0 : nil }
        guard editor != nil || mono != nil else { return nil }

        let key = CacheKey(editor: editor, blackAndWhite: mono)
        if let hit = cache.withLock({ state -> CIImage? in
            guard var entry = state.entries[key] else { return nil }
            state.clock &+= 1
            entry.lastUse = state.clock
            state.entries[key] = entry
            return entry.image
        }) {
            return hit
        }

        // 0.5 is zero once decoded.
        var values = [Float](repeating: 0.5, count: width * 2 * 4)
        // Alpha 1 throughout: Core Image treats bitmap data as premultiplied,
        // and a zero alpha reads back as zero colour.
        for i in stride(from: 3, to: values.count, by: 4) { values[i] = 1 }
        for column in 0..<width {
            let hue = Double(column % 360)
            if let editor {
                var shift = 0.0, saturation = 0.0, lightness = 0.0
                for (bandIndex, band) in EditRecipe.ColorEditor.Band.allCases.enumerated() {
                    let adjustment = editor[band]
                    guard !adjustment.isIdentity else { continue }
                    let w = bandWeight(hue, index: bandIndex)
                    shift += w * adjustment.hue
                    saturation += w * adjustment.saturation
                    lightness += w * adjustment.lightness
                }
                for range in editor.ranges where range.isEnabled {
                    let w = rangeWeight(hue, range)
                    shift += w * range.adjustment.hue
                    saturation += w * range.adjustment.saturation
                    lightness += w * range.adjustment.lightness
                }
                if let skin = editor.skinTone {
                    let w = rangeWeight(hue, skin.range)
                    shift += w * skin.range.adjustment.hue
                    saturation += w * skin.range.adjustment.saturation
                    lightness += w * skin.range.adjustment.lightness
                    values[index(row: 1, column: column) + 1] = encode(w)
                }
                let i = index(row: 0, column: column)
                values[i] = encode(shift / 60)
                values[i + 1] = encode(saturation / 100)
                values[i + 2] = encode(lightness / 100)
            }
            if let mono {
                values[index(row: 1, column: column)] = encode(monoWeight(hue, mono) / 100)
            }
        }
        let data = values.withUnsafeBufferPointer { Data(buffer: $0) }
        let built = CIImage(bitmapData: data, bytesPerRow: width * 16,
                            size: CGSize(width: width, height: 2), format: .RGBAf, colorSpace: nil)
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

    /// Where a row's entry lives in the bitmap. Bitmap memory runs top-down
    /// and Core Image's y axis bottom-up, so row 0 (y = 0.5 in the kernel)
    /// is the *last* row in memory.
    static func index(row: Int, column: Int) -> Int {
        ((1 - row) * width + column) * 4
    }

    static func encode(_ value: Double) -> Float {
        Float((min(max(value, -1), 1) + 1) / 2)
    }

    /// Signed angular distance a − b, in −180…180.
    static func angle(_ a: Double, _ b: Double) -> Double {
        var d = (a - b).truncatingRemainder(dividingBy: 360)
        if d > 180 { d -= 360 }
        if d < -180 { d += 360 }
        return d
    }

    /// The eight bands share the circle: each falls off with a raised cosine
    /// toward its neighbours' centres, so the weights always sum to one and a
    /// hue between two swatches answers to both.
    static func bandWeight(_ hue: Double, band: EditRecipe.ColorEditor.Band) -> Double {
        bandWeight(hue, index: EditRecipe.ColorEditor.Band.allCases.firstIndex(of: band) ?? 0)
    }

    static func bandWeight(_ hue: Double, index: Int) -> Double {
        circularPartition(hue, centres: bandHues, index: index)
    }

    static func monoWeight(_ hue: Double, _ mono: EditRecipe.BlackAndWhite) -> Double {
        mono.red * circularPartition(hue, centres: monoCentres, index: 0)
            + mono.yellow * circularPartition(hue, centres: monoCentres, index: 1)
            + mono.green * circularPartition(hue, centres: monoCentres, index: 2)
            + mono.cyan * circularPartition(hue, centres: monoCentres, index: 3)
            + mono.blue * circularPartition(hue, centres: monoCentres, index: 4)
            + mono.magenta * circularPartition(hue, centres: monoCentres, index: 5)
    }

    /// Weight of centre `index` at `hue`, for centres sorted around the circle.
    static func circularPartition(_ hue: Double, centres: [Double], index: Int) -> Double {
        let n = centres.count
        let centre = centres[index]
        let previous = centres[(index + n - 1) % n]
        let next = centres[(index + 1) % n]
        let d = angle(hue, centre)
        let span = d >= 0 ? abs(angle(next, centre)) : abs(angle(centre, previous))
        guard span > 0, abs(d) < span else { return 0 }
        let t = abs(d) / span
        return 0.5 * (1 + cos(.pi * t))
    }

    /// One inside the core, a raised-cosine feather outside it.
    static func rangeWeight(_ hue: Double, _ range: EditRecipe.ColorEditor.Range) -> Double {
        let d = abs(angle(hue, range.hue))
        let half = max(range.width, 1) / 2
        if d <= half { return 1 }
        let feather = max(range.width * range.smoothness / 100, 0.5)
        guard d < half + feather else { return 0 }
        return 0.5 * (1 + cos(.pi * (d - half) / feather))
    }
}

/// Colour balance as OKLab offsets, ready for the kernel: per zone
/// (Δa, Δb, saturation, lightness).
enum ColorBalanceParameters {
    /// At amount 100 a zone pushes this far in OKLab a/b: a strong grade,
    /// short of posterising.
    static let maximumPush = 0.06

    static func vector(_ zone: EditRecipe.ColorBalance.Zone) -> CIVector {
        let radians = zone.hue * .pi / 180
        let push = zone.amount / 100 * maximumPush
        return CIVector(x: push * cos(radians), y: push * sin(radians),
                        z: zone.saturation / 100, w: zone.lightness / 100)
    }

    /// Split toning's two tints, as (highlight Δa, Δb, shadow Δa, Δb).
    static func splitTone(_ mono: EditRecipe.BlackAndWhite) -> CIVector {
        let push = 0.05
        let h = mono.highlightHue * .pi / 180, s = mono.shadowHue * .pi / 180
        let hs = mono.highlightSaturation / 100 * push, ss = mono.shadowSaturation / 100 * push
        return CIVector(x: hs * cos(h), y: hs * sin(h), z: ss * cos(s), w: ss * sin(s))
    }
}
