import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

/// The structure family against the numbers measured on Silver Efex's
/// renders of a 1400 px chart (`research_notes/Silver Efex hands-on/
/// measurements.md`): values here are display levels, 0…255, as there.
@Suite("Structure family")
struct StructureTests {
    let helper = DetailOpticsTests()

    static func linear(_ level: Double) -> Float {
        let v = min(max(level / 255, 0), 1)
        return Float(v <= 0.04045 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4))
    }
    static func level(_ linear: Float) -> Double {
        let v = Double(max(linear, 0))
        return 255 * (v <= 0.0031308 ? v * 12.92 : 1.055 * pow(v, 1 / 2.4) - 0.055)
    }
    /// A repeatable noise, about normal, standard deviation 1.
    static func noise(_ x: Int, _ y: Int) -> Double {
        func hash(_ a: Int, _ b: Int, _ c: Int) -> Double {
            var h = UInt64(truncatingIfNeeded: a &* 73856093 ^ b &* 19349663 ^ c &* 83492791)
            h ^= h >> 33; h = h &* 0xff51afd7ed558ccd; h ^= h >> 33; h = h &* 0xc4ceb9fe1a85ec53; h ^= h >> 33
            return Double(h % 1_000_000) / 1_000_000
        }
        return ((0..<4).reduce(0.0) { $0 + hash(x, y, $1) } - 2) * sqrt(3.0)
    }

    static let periods: [Double] = [6, 14, 54, 216]
    static let edges: [(Double, Double)] = [(20, 235), (100, 140), (30, 60)]
    static let means: [Double] = [40, 128, 220]
    static let band = 200

    /// Three bands, each 200 px of a 1400 px frame times `k`: hard edges on
    /// flat ground, ±20 sines at four periods, fine noise at three levels.
    func chart(_ k: Int = 1) -> CIImage {
        helper.make(1400 * k, Self.band * 3 * k) { px, py in
            let x = px / k, y = py / k
            var v = 119.0
            switch y / Self.band {
            case 0:
                let i = x / 400
                if i < Self.edges.count { v = x % 400 < 200 ? Self.edges[i].0 : Self.edges[i].1 }
            case 1:
                let i = min(x / 350, 3)
                v = 128 + 20 * sin(2 * .pi * (Double(px) / Double(k)) / Self.periods[i])
            default:
                let i = min(x / 466, 2)
                v = Self.means[i] + 8 * Self.noise(px / k, py / k)
            }
            let l = Self.linear(v)
            return SIMD3(l, l, l)
        }
    }

    struct Reading {
        /// Amplitude of each sine, by period.
        var sine: [Double]
        /// Standard deviation of each noise patch, by mean.
        var texture: [Double]
        /// Level at a distance from each edge: negative on the dark side.
        var edge: (Int, Int) -> Double
    }

    func read(_ p: DetailOpticsTests.Pixels, k: Int = 1) -> Reading {
        func at(_ x: Int, _ y: Int) -> Double { Self.level(p.luma(x * k, y * k)) }
        let sine = (0..<4).map { i -> Double in
            let row = Self.band + Self.band / 2
            let values = ((i * 350 + 60)..<(i * 350 + 290)).map { at($0, row) }.sorted()
            return (values[values.count * 98 / 100] - values[values.count * 2 / 100]) / 2
        }
        let texture = (0..<3).map { i -> Double in
            var values: [Double] = []
            for y in stride(from: 2 * Self.band + 40, to: 3 * Self.band - 40, by: 1) {
                for x in (i * 466 + 60)..<(i * 466 + 400) { values.append(at(x, y)) }
            }
            let mean = values.reduce(0, +) / Double(values.count)
            return sqrt(values.reduce(0) { $0 + ($1 - mean) * ($1 - mean) } / Double(values.count))
        }
        return Reading(sine: sine, texture: texture) { edge, distance in
            at(edge * 400 + 200 + distance - (distance < 0 ? 0 : 0), Self.band / 2)
        }
    }

    func render(_ image: CIImage, _ edit: (inout EditRecipe.Monochrome) -> Void) -> DetailOpticsTests.Pixels {
        helper.render(image) { $0.monochrome = .init(); edit(&$0.monochrome!) }
    }

    func gains(_ image: CIImage, k: Int = 1, _ edit: (inout EditRecipe.Monochrome) -> Void)
        -> (sine: [Double], texture: [Double], reading: Reading) {
        let plain = read(helper.render(image) { _ in }, k: k)
        let r = read(render(image, edit), k: k)
        return (zip(r.sine, plain.sine).map { $0 / $1 }, zip(r.texture, plain.texture).map { $0 / $1 }, r)
    }

    @Test("Structure: one gain from fine to coarse, ×2.5 at +100, ×1.75 at +50, ×0.5 at −100")
    func structureGain() {
        let image = chart()
        // Silver Efex: sines 2.51 2.51 2.43 2.13 (14, 54, 216 px; 7 px 2.50), texture 2.48 2.63 2.44.
        let up = gains(image) { $0.structure = 100 }
        for (period, gain) in zip(Self.periods, up.sine) {
            #expect(abs(gain - (period > 100 ? 2.15 : 2.5)) < 0.2, "+100, \(period) px: ×\(gain)")
        }
        for gain in up.texture { #expect(abs(gain - 2.5) < 0.15, "+100 texture ×\(gain)") }
        // 1.75 1.75 1.71 1.56, texture 1.74 1.80 1.72.
        let half = gains(image) { $0.structure = 50 }
        for (period, gain) in zip(Self.periods, half.sine) {
            #expect(abs(gain - (period > 100 ? 1.57 : 1.75)) < 0.12, "+50, \(period) px: ×\(gain)")
        }
        // 0.50 0.50 0.54 0.62, texture 0.53 0.55 0.56.
        let down = gains(image) { $0.structure = -100 }
        for (period, gain) in zip(Self.periods, down.sine) {
            #expect(abs(gain - (period > 100 ? 0.62 : 0.5)) < 0.06, "−100, \(period) px: ×\(gain)")
        }
        for gain in down.texture { #expect(abs(gain - 0.52) < 0.05, "−100 texture ×\(gain)") }
    }

    @Test("Structure leaves a hard edge and the flat tone beside it alone; a weak edge is texture")
    func structureEdges() {
        let r = gains(chart()) { $0.structure = 100 }.reading
        // 20 | 235: Silver Efex overshoots by about 9 within 10 px and
        // nothing beyond. Ours: within the limit everywhere, flat beyond.
        for d in [-100, -40, -20, -10] { #expect(abs(r.edge(0, d) - 20) < 1.5, "dark side at \(d): \(r.edge(0, d))") }
        for d in [10, 20, 40, 100] { #expect(abs(r.edge(0, d) - 235) < 1.5, "bright side at \(d): \(r.edge(0, d))") }
        for d in -9..<0 { #expect(abs(r.edge(0, d) - 20) < 16) }
        for d in 0..<10 { #expect(abs(r.edge(0, d) - 235) < 16) }
        // 100 | 140: 76 and 169 at the edge in Silver Efex, fading over tens of pixels.
        #expect(abs(r.edge(1, -1) - 76) < 10, "\(r.edge(1, -1))")
        #expect(abs(r.edge(1, 0) - 169) < 10, "\(r.edge(1, 0))")
        #expect(r.edge(1, 19) > 145 && r.edge(1, 19) < r.edge(1, 0))
    }

    @Test("Each tonal range reaches its own tones in full and a little of the next")
    func zones() {
        let image = chart()
        // Silver Efex, texture at 40 / 128 / 220: shadows 2.06 1.09 1.00,
        // midtones 1.30 2.56 1.24, highlights 1.00 1.10 2.10.
        let targets: [(String, WritableKeyPath<EditRecipe.Monochrome, Double>, [Double])] = [
            ("shadows", \.structureShadows, [2.06, 1.09, 1.00]),
            ("midtones", \.structureMidtones, [1.30, 2.56, 1.24]),
            ("highlights", \.structureHighlights, [1.00, 1.10, 2.10]),
        ]
        for (name, path, target) in targets {
            let g = gains(image) { $0[keyPath: path] = 100 }
            for (gain, wanted) in zip(g.texture, target) {
                #expect(abs(gain - wanted) < 0.12, "\(name): ×\(gain), measured ×\(wanted)")
            }
        }
        // A range slider and the master add up.
        let both = gains(image) { $0.structure = 50; $0.structureMidtones = 50 }
        #expect(abs(both.texture[1] - 2.5) < 0.15)
    }

    @Test("Fine Structure: a band peaking near 14 to 20 px, hard edges exactly as they were")
    func fineStructure() {
        let image = chart()
        // Silver Efex at +100: 1.65 (7 px) 2.07 1.64 1.13, texture 1.51; at −100: 0.75 at 14 px, texture 0.90.
        let up = gains(image) { $0.fineStructure = 100 }
        #expect(abs(up.sine[1] - 2.1) < 0.2, "14 px ×\(up.sine[1])")
        #expect(up.sine[0] > 1.5 && up.sine[0] < up.sine[1] + 0.05, "6 px ×\(up.sine[0])")
        #expect(abs(up.sine[2] - 1.6) < 0.2, "54 px ×\(up.sine[2])")
        #expect(up.sine[3] < 1.2, "216 px ×\(up.sine[3])")
        for gain in up.texture { #expect(gain > 1.25 && gain < 1.6, "texture ×\(gain)") }
        for (edge, levels) in Self.edges.enumerated() {
            for d in [-100, -20, -4, -2, -1] { #expect(abs(up.reading.edge(edge, d) - levels.0) < 0.3) }
            for d in [0, 1, 3, 19, 99] { #expect(abs(up.reading.edge(edge, d) - levels.1) < 0.3) }
        }
        let down = gains(image) { $0.fineStructure = -100 }
        #expect(abs(down.sine[1] - 0.75) < 0.06, "−100, 14 px ×\(down.sine[1])")
        for gain in down.texture { #expect(abs(gain - 0.92) < 0.05) }
    }

    @Test("The mean brightness holds")
    func mean() {
        let image = chart()
        func mean(_ p: DetailOpticsTests.Pixels) -> Double {
            var sum = 0.0
            for y in stride(from: 0, to: p.height, by: 3) { for x in stride(from: 0, to: p.width, by: 3) {
                sum += Self.level(p.luma(x, y)) } }
            return sum
        }
        let plain = mean(helper.render(image) { _ in })
        for amount in [100.0, -100] {
            #expect(abs(mean(render(image) { $0.structure = amount }) / plain - 1) < 0.01)
            #expect(abs(mean(render(image) { $0.fineStructure = amount }) / plain - 1) < 0.01)
        }
    }

    @Test("A frame twice the size gets the same Structure (fractions of the frame); Fine Structure keeps to the file's pixels")
    func frameRelative() {
        let big = chart(2)
        for (index, edit) in [{ (m: inout EditRecipe.Monochrome) in m.structure = 100 }, { $0.fineStructure = 100 }].enumerated() {
            let small = gains(chart(), edit)
            let large = gains(big, k: 2, edit)
            if index == 0 {
                for (a, b) in zip(small.sine, large.sine) {
                    #expect(abs(a / b - 1) < 0.16, "sine ×\(a) at 1400 px, ×\(b) at 2800 px")
                }
                // Noise finer than a frame unit (the bigger frame's own
                // pixels) is only partly in Structure's limited finest part,
                // so its gain is a little lower there: 2.4 against 2.5.
                for (a, b) in zip(small.texture, large.texture) {
                    #expect(a / b > 0.95 && a / b < 1.22, "texture ×\(a) at 1400 px, ×\(b) at 2800 px")
                }
            } else {
                // The bigger chart's sines are 12, 28, 108 and 432 px long.
                // Fine Structure's band is the same in pixels on any file
                // (Silver Efex at +100: ×1.9 at 10 px, ×2.1 at 14 to 19, ×2.0
                // at 27, ×1.26 at 108, on a 1.7 and on a 27 MP file alike), so
                // the big chart reads like the small one would at those
                // lengths, not like the small one at half of them.
                #expect(large.sine[0] > 1.7 && large.sine[0] < 2.3, "12 px: ×\(large.sine[0])")
                #expect(large.sine[1] > 1.8 && large.sine[1] < 2.3, "28 px: ×\(large.sine[1])")
                #expect(large.sine[2] > 1.05 && large.sine[2] < 1.35, "108 px: ×\(large.sine[2])")
                #expect(large.sine[3] < 1.1, "432 px: ×\(large.sine[3])")
                #expect(abs(small.sine[1] - 2.2) < 0.2 && abs(small.sine[2] - 1.5) < 0.15, "14 and 54 px: \(small.sine)")
            }
            // The bases see the bigger frame through a copy in which a hard
            // edge is a frame unit wide. Beside 20 | 235 that costs an
            // overshoot of the size Silver Efex has (theirs 9 to 17 levels
            // within 10 px), and nothing further out.
            for d in [-60, -30, 30, 60] {
                #expect(abs(large.reading.edge(0, d) - (d < 0 ? 20 : 235)) < 5, "\(d): \(large.reading.edge(0, d))")
            }
            for d in -8..<8 { #expect(abs(large.reading.edge(0, d) - (d < 0 ? 20 : 235)) < 24) }
            // And never the wrong way: the dark flank is not lifted, the
            // bright one not lowered (the gradient reversal `edgeAwarePass`
            // pairs its taps against).
            for d in -8..<0 { #expect(large.reading.edge(0, d) < 21.5, "\(d): \(large.reading.edge(0, d))") }
            for d in 0..<8 { #expect(large.reading.edge(0, d) > 233.5, "\(d): \(large.reading.edge(0, d))") }
        }
    }

    @Test("One pixel at a time renders, quickly, and is the same pixel as in the whole picture",
          .timeLimit(.minutes(1)))
    func onePixel() {
        // The readout under the pointer asks for single pixels. Before the
        // bases were walled off (`wholeFrame`), the first such render through
        // the cascade made more IOSurfaces than a process may hold and never
        // came back.
        let image = helper.make(700, 466) { x, y in
            let l = Self.linear(40 + Double((x * 7 + y * 13) % 160))
            return SIMD3(l, l, l)
        }
        var recipe = EditRecipe()
        recipe.monochrome = .init()
        recipe.monochrome?.structure = 60
        recipe.monochrome?.fineStructure = 40
        let developed = helper.engine.render(DevelopSource(stillImage: image), recipe: recipe, scale: 1).image
        let whole = helper.read(developed)
        let context = DevelopEngineTests.context
        for i in 0..<24 {
            let x = (i * 137) % 690 + 5, y = (i * 53) % 456 + 5
            var pixel = [Float](repeating: 0, count: 4)
            pixel.withUnsafeMutableBytes { buffer in
                guard let base = buffer.baseAddress else { return }
                // Core Image counts rows from the bottom; `read` from the top.
                context.render(developed, toBitmap: base, rowBytes: 16,
                               bounds: CGRect(x: x, y: whole.height - 1 - y, width: 1, height: 1),
                               format: .RGBAf, colorSpace: DetailOpticsTests.linear)
            }
            #expect(abs(pixel[0] - whole[x, y].x) < 0.002, "pixel \(x),\(y): \(pixel[0]) alone, \(whole[x, y].x) in the picture")
        }
    }

    @Test("In a layer the structure sliders work through the mask; a toning does not travel")
    func inLayers() {
        let image = chart()
        var layer = DetailOpticsTests.layer(.linear(.init(start: .init(x: 0.45, y: 0.5), end: .init(x: 0.55, y: 0.5))))
        layer.adjustments.monochrome = .init()
        layer.adjustments.monochrome?.structure = 100
        layer.adjustments.monochrome?.toning = EditRecipe.Toning.Preset.sepia.toning
        #expect(EditRecipe.Tool.layerTools.contains(.monochrome))
        #expect(layer.isEffective)
        #expect(layer.adjustments.layerAdjustments.monochrome?.toning == EditRecipe.Toning())
        let plain = helper.render(image) { _ in }
        let out = helper.render(image) { $0.layers = [layer] }
        func spread(_ p: DetailOpticsTests.Pixels, _ xs: Range<Int>) -> Double {
            let values = xs.map { Self.level(p.luma($0, 2 * Self.band + 100)) }
            let mean = values.reduce(0, +) / Double(values.count)
            return sqrt(values.reduce(0) { $0 + ($1 - mean) * ($1 - mean) } / Double(values.count))
        }
        // Which side the gradient opens on is the mask's business; one side
        // is untouched and the other has the full gain.
        let left = spread(out, 60..<400) / spread(plain, 60..<400)
        let right = spread(out, 1000..<1340) / spread(plain, 1000..<1340)
        #expect(abs(min(left, right) - 1) < 0.03, "×\(min(left, right))")
        #expect(abs(max(left, right) - 2.5) < 0.2, "×\(max(left, right))")
        // Neutral stays neutral: no toning came through.
        let c = out[700, 2 * Self.band + 100]
        #expect(abs(c.x - c.z) < 1e-4)
    }

    // MARK: What the comparison with Silver Efex's files found (2026-11-30)

    /// Mid grey with blocks on it, as display levels.
    func blocks(_ width: Int, _ height: Int, _ blocks: [(x: Range<Int>, y: Range<Int>, level: Double)]) -> CIImage {
        helper.make(width, height) { x, y in
            var v = 119.0
            for b in blocks where b.x.contains(x) && b.y.contains(y) { v = b.level }
            let l = Self.linear(v)
            return SIMD3(l, l, l)
        }
    }

    @Test("A flat area beside a medium step stays smooth: no lines at the taps' distances")
    func noLines() {
        // 200 beside 230 (a 30-level step, texture) on 119 (81 and 111 levels away, edges): the first build
        // drew lines of up to 19 levels across the 200 block at +100; Silver Efex's largest is 0.4.
        let image = blocks(1400, 800, [(300..<500, 200..<600, 200), (500..<700, 200..<600, 230)])
        let p = render(image) { $0.structure = 100 }
        let rows = (220..<580).map { y in (320..<480).reduce(0.0) { $0 + Self.level(p.luma($1, y)) } / 160 }
        let columns = (320..<480).map { x in (220..<580).reduce(0.0) { $0 + Self.level(p.luma(x, $1)) } / 360 }
        let rowJump = zip(rows, rows.dropFirst()).map { abs($0 - $1) }.max() ?? 0
        let columnJump = zip(columns, columns.dropFirst()).map { abs($0 - $1) }.max() ?? 0
        #expect(rowJump < 1.5, "largest jump between neighbouring rows: \(rowJump)")
        #expect(columnJump < 1.5, "largest jump between neighbouring columns: \(columnJump)")
    }

    @Test("A 20-level step is texture and lifts the area beside it; a 60-level step is an edge and does not")
    func stepHeights() {
        // An 80 px strip across the frame, read along its middle, 40 px from either border. On Silver
        // Efex's chart (a ramp with other blocks close by) a part 20 levels above its surroundings rose by
        // 11 at +100 and ours by 9, and one 60 above by nothing; alone on a wide ground, as here, the
        // 20-level strip rises by about 15.
        func lift(_ step: Double) -> Double {
            let image = blocks(1400, 400, [(60..<1340, 160..<240, 119 + step)])
            let p = render(image) { $0.structure = 100 }
            let middle = (400..<1000).reduce(0.0) { $0 + Self.level(p.luma($1, 200)) } / 600
            return middle - (119 + step)
        }
        let texture = lift(20), edge = lift(60), dark = lift(-60)
        #expect(texture > 8 && texture < 20, "20-level step: \(texture)")
        #expect(abs(edge) < 3, "60-level step: \(edge)")
        #expect(abs(dark) < 3, "−60-level step: \(dark)")
    }

    @Test("A 3:2 frame above the copy's size: no band along a border")
    func wholePixelCopy() {
        // 3000 × 2000 makes a copy 933⅓ px high. Cut to 934 rows, its last row was mostly nothing and
        // structure lifted the top 200 rows by up to 20 levels at +100.
        let image = helper.make(3000, 2000) { x, y in
            let l = Self.linear(128 + 8 * Self.noise(x / 2, y / 2))
            return SIMD3(l, l, l)
        }
        let p = render(image) { $0.structure = 100 }
        func mean(_ xs: Range<Int>, _ ys: Range<Int>) -> Double {
            var sum = 0.0
            for y in ys { for x in stride(from: xs.lowerBound, to: xs.upperBound, by: 3) { sum += Self.level(p.luma(x, y)) } }
            return sum / Double(ys.count * ((xs.count + 2) / 3))
        }
        let middle = mean(600..<2400, 900..<1100)
        for (name, value) in [("top", mean(600..<2400, 12..<200)), ("bottom", mean(600..<2400, 1800..<1988)),
                              ("left", mean(12..<200, 400..<1600)), ("right", mean(2800..<2988, 400..<1600))] {
            #expect(abs(value - middle) < 3, "\(name) border: \(value) against \(middle) mid frame")
        }
    }
}
