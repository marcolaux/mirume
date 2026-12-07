import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

/// The film grain kind against Silver Efex's grain as measured
/// (`research_notes/Silver Efex hands-on/measurements.md`, "Grain").
@Suite("Film grain")
struct FilmGrainTests {
    let helper = DetailOpticsTests()
    static let levels: [Double] = [0, 32, 128, 224, 255]

    /// Five flat bands on a 1400 px frame times `k`.
    func flats(_ k: Int = 1) -> CIImage {
        helper.make(1400 * k, 500 * k) { _, y in
            let l = StructureTests.linear(Self.levels[min(y / (100 * k), 4)])
            return SIMD3(l, l, l)
        }
    }

    struct Stats { var mean: Double; var std: Double; var lag: [Double] }

    func stats(_ p: DetailOpticsTests.Pixels, band: Int, k: Int = 1) -> Stats {
        let rows = (band * 100 * k + 10 * k)..<((band + 1) * 100 * k - 10 * k)
        let cols = (20 * k)..<(1380 * k)
        var sum = 0.0, count = 0.0
        for y in rows { for x in cols { sum += StructureTests.level(p.luma(x, y)); count += 1 } }
        let mean = sum / count
        var variance = 0.0
        var products = [Double](repeating: 0, count: 5)
        for y in rows { for x in cols {
            let a = StructureTests.level(p.luma(x, y)) - mean
            variance += a * a
            for lag in 1..<5 { products[lag] += a * (StructureTests.level(p.luma(x + lag, y)) - mean) }
        } }
        return Stats(mean: mean, std: sqrt(variance / count), lag: products.map { $0 / max(variance, 1e-12) })
    }

    func render(_ image: CIImage, _ edit: (inout EditRecipe.Grain) -> Void) -> DetailOpticsTests.Pixels {
        helper.render(image) { var g = EditRecipe.Grain(); g.kind = .film; g.amount = 100; edit(&g); $0.grain = g }
    }

    @Test("Follows tone: strongest in the middle, none in pure black or white, mean kept")
    func envelope() {
        let p = render(flats()) { _ in }
        let s = (0..<5).map { stats(p, band: $0) }
        #expect(s[0].std == 0, "black: \(s[0].std)")
        #expect(s[4].std < 0.01, "white: \(s[4].std)")
        // Silver Efex at its strongest setting but one: 32 at 128; 58% of that at 32 and 224.
        #expect(abs(s[2].std - 32) < 4, "middle: \(s[2].std)")
        #expect(abs(s[1].std / s[2].std - 0.58) < 0.08, "\(s[1].std / s[2].std)")
        #expect(abs(s[3].std / s[2].std - 0.58) < 0.08, "\(s[3].std / s[2].std)")
        #expect(abs(s[2].mean - 128) < 1, "mean \(s[2].mean)")
        // Impact scales it.
        let half = stats(render(flats()) { $0.amount = 50 }, band: 2)
        #expect(abs(half.std / s[2].std - 0.5) < 0.05)
    }

    @Test("Hardness tilts the spectrum; size makes it coarser; strength stays")
    func spectrum() {
        let image = flats()
        let normal = stats(render(image) { _ in }, band: 2)
        let soft = stats(render(image) { $0.hardness = -100 }, band: 2)
        let hard = stats(render(image) { $0.hardness = 100 }, band: 2)
        // Silver Efex, neighbour correlation: 0.60 soft, 0.27 hard, 0.19 to 0.57 by size.
        #expect(abs(soft.lag[1] - 0.60) < 0.1, "soft \(soft.lag[1])")
        #expect(abs(hard.lag[1] - 0.27) < 0.1, "hard \(hard.lag[1])")
        #expect(normal.lag[1] > hard.lag[1] && normal.lag[1] < soft.lag[1], "normal \(normal.lag[1])")
        for s in [soft, hard] { #expect(abs(s.std / normal.std - 1) < 0.12, "std \(s.std) against \(normal.std)") }
        let fine = stats(render(image) { $0.granularity = 0 }, band: 2)
        let coarse = stats(render(image) { $0.granularity = 100 }, band: 2)
        #expect(fine.lag[1] < normal.lag[1] && normal.lag[1] < coarse.lag[1], "\(fine.lag[1]) \(normal.lag[1]) \(coarse.lag[1])")
        #expect(abs(coarse.std / normal.std - 1) < 0.15)
    }

    @Test("Sized by the file's pixels: twice the pixels, the same grain pixel for pixel")
    func pixelRelative() {
        // Silver Efex's grain reads 26.4 levels and 0.53 neighbour correlation on a 1.7 MP and on a 27 MP file.
        let small = stats(render(flats()) { _ in }, band: 2)
        let large = stats(render(flats(2)) { _ in }, band: 2, k: 2)
        #expect(abs(large.std / small.std - 1) < 0.1, "\(small.std) and \(large.std)")
        #expect(abs(large.lag[1] - small.lag[1]) < 0.06, "\(small.lag[1]) and \(large.lag[1]) at 1 px")
        // The finest setting is as strong as the default at 100%, only finer.
        let fine = stats(render(flats()) { $0.granularity = 0 }, band: 2)
        #expect(abs(fine.std / small.std - 1) < 0.15, "finest \(fine.std) against \(small.std)")
    }

    @Test("A smaller render shows the grain a reduction of the full one would")
    func reducedRender() {
        let image = flats(2)
        func half(_ edit: @escaping (inout EditRecipe.Grain) -> Void) -> (rendered: Double, reduced: Double) {
            let grain: (inout EditRecipe) -> Void = { var g = EditRecipe.Grain(); g.kind = .film; g.amount = 100; edit(&g); $0.grain = g }
            let full = helper.render(image, grain)
            let small = helper.render(image, scale: 0.5, grain)
            // The middle grey band: rows 200..<300 of the full render, 100..<150 of the half one.
            var sum = 0.0, squares = 0.0, count = 0.0
            for y in stride(from: 420, to: 580, by: 2) { for x in stride(from: 40, to: 2760, by: 2) {
                let v = (0..<4).reduce(0.0) { $0 + StructureTests.level(full.luma(x + $1 % 2, y + $1 / 2)) } / 4
                sum += v; squares += v * v; count += 1
            } }
            let reduced = sqrt(max(squares / count - (sum / count) * (sum / count), 0))
            sum = 0; squares = 0; count = 0
            for y in 210..<290 { for x in 20..<1380 {
                let v = StructureTests.level(small.luma(x, y)); sum += v; squares += v * v; count += 1
            } }
            return (sqrt(max(squares / count - (sum / count) * (sum / count), 0)), reduced)
        }
        for (name, edit) in [("default", { (_: inout EditRecipe.Grain) in }), ("finest", { $0.granularity = 0 }),
                             ("coarsest", { $0.granularity = 100 })] as [(String, (inout EditRecipe.Grain) -> Void)] {
            let r = half(edit)
            #expect(abs(r.rendered / r.reduced - 1) < 0.25, "\(name): rendered at half size \(r.rendered), the full one reduced \(r.reduced)")
        }
    }

    @Test("The old kinds are as they were, and ignore hardness")
    func oldKinds() {
        let image = flats()
        for kind in [EditRecipe.Grain.Kind.fine, .soft, .harsh] {
            let a = helper.render(image) { var g = EditRecipe.Grain(); g.kind = kind; g.amount = 60; $0.grain = g }
            let b = helper.render(image) { var g = EditRecipe.Grain(); g.kind = kind; g.amount = 60; g.hardness = 80; $0.grain = g }
            #expect(helper.maxDifference(a, b) == 0)
            // Their floor in clipped black is still there: that is the old look.
            #expect(stats(a, band: 0).std > 0)
        }
        var recipe = EditRecipe()
        recipe.grain = .init(); recipe.grain?.kind = .film; recipe.grain?.hardness = -40; recipe.grain?.amount = 20
        #expect((try? EditRecipe.decode(recipe.encoded())) == recipe)
    }
}
