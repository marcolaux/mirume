import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

/// The adaptive tone group against Silver Efex's numbers
/// (`research_notes/Silver Efex hands-on/measurements.md`). The result of
/// these tools depends on what surrounds a tone, so the picture here follows
/// the measuring chart's layout: a grey ramp and noise patches on a 119 ground.
@Suite("Adaptive tone")
struct AdaptiveToneTests {
    let helper = DetailOpticsTests()
    static let means: [Double] = [40, 128, 220]

    var chart: CIImage {
        helper.make(1400, 600) { x, y in
            var v = 119.0
            if (60..<140).contains(y), (60..<1340).contains(x) { v = Double(x - 60) / 1279 * 255 }
            if (300..<500).contains(y), (60..<1340).contains(x) {
                v = Self.means[min((x - 60) / 427, 2)] + 8 * StructureTests.noise(x, y)
            }
            let l = StructureTests.linear(v)
            return SIMD3(l, l, l)
        }
    }

    struct Reading {
        var tone: (Double) -> Double
        var texture: [Double]
    }

    func read(_ p: DetailOpticsTests.Pixels) -> Reading {
        let texture = (0..<3).map { i -> Double in
            // Detrended: the base varies across a patch, and that slope is not texture.
            var sum = 0.0, count = 0.0
            for y in 330..<470 { for x in (60 + i * 427 + 40)..<(60 + (i + 1) * 427 - 40) {
                let centre = StructureTests.level(p.luma(x, y))
                let around = (StructureTests.level(p.luma(x - 3, y)) + StructureTests.level(p.luma(x + 3, y))
                    + StructureTests.level(p.luma(x, y - 3)) + StructureTests.level(p.luma(x, y + 3))) / 4
                sum += (centre - around) * (centre - around); count += 1
            } }
            return sqrt(sum / count)
        }
        return Reading(tone: { input in
            let x = 60 + Int((input / 255 * 1279).rounded())
            return (95..<105).reduce(0.0) { $0 + StructureTests.level(p.luma(x, $1)) } / 10
        }, texture: texture)
    }

    func render(_ edit: (inout EditRecipe.AdaptiveTone) -> Void) -> Reading {
        read(helper.render(chart) { $0.adaptiveTone = .init(); edit(&$0.adaptiveTone!) })
    }

    static let inputs: [Double] = [0, 15, 30, 60, 90, 120, 150, 180, 210, 240, 255]

    /// Silver Efex's tone rows at full strength (measurements.md, "Tone and
    /// local behaviour") and how far ours may lie from them between 30 and
    /// 180. The chart here is a smaller one with other surroundings, and
    /// these tools answer to surroundings, so the bound is loose; the fit on
    /// their own chart is in `docs/DEVELOP.md`.
    static let targets: [(name: String, edit: @Sendable (inout EditRecipe.AdaptiveTone) -> Void, tone: [Double], within: Double)] = [
        ("Dynamic Brightness +100", { $0.dynamicBrightness = 100 }, [0, 48, 74, 103, 130, 159, 183, 201, 220, 240, 255], 8),
        ("Dynamic Brightness −100", { $0.dynamicBrightness = -100 }, [0, 7, 16, 34, 56, 83, 114, 141, 164, 210, 248], 12),
        ("Amplify Whites 100", { $0.amplifyWhites = 100 }, [0, 54, 97, 124, 154, 188, 205, 208, 224, 240, 255], 26),
        ("Amplify Blacks 100", { $0.amplifyBlacks = 100 }, [0, 14, 25, 44, 66, 85, 113, 132, 136, 204, 255], 26),
        ("Soft Contrast +100", { $0.softContrast = 100 }, [0, 1, 3, 17, 53, 113, 180, 222, 245, 253, 255], 20),
        ("Soft Contrast −100", { $0.softContrast = -100 }, [0, 38, 70, 110, 127, 127, 118, 125, 153, 213, 255], 26),
    ]

    @Test("Tone follows Silver Efex's rows, black and white stay put", arguments: 0..<6)
    func tone(_ index: Int) {
        let target = Self.targets[index]
        let r = render(target.edit)
        for (input, theirs) in zip(Self.inputs, target.tone) where (30...180).contains(input) {
            #expect(abs(r.tone(input) - theirs) <= target.within, "\(target.name) at \(input): \(r.tone(input)) against \(theirs)")
        }
        #expect(r.tone(0) < 1.5, "\(target.name) moves black")
        #expect(r.tone(255) > 253.5, "\(target.name) moves white")
        // One tone scale, in order: no slider folds the ramp over.
        let tones = Self.inputs.map(r.tone)
        for (a, b) in zip(tones, tones.dropFirst()) { #expect(b >= a - 0.5, "\(target.name) is not monotone") }
    }

    @Test("Direction: each slider moves the middle tones the way its name says")
    func direction() {
        let plain = read(helper.render(chart) { _ in })
        #expect(render { $0.dynamicBrightness = 100 }.tone(90) > plain.tone(90) + 25)
        #expect(render { $0.dynamicBrightness = -100 }.tone(150) < plain.tone(150) - 20)
        #expect(render { $0.amplifyWhites = 100 }.tone(120) > plain.tone(120) + 40)
        #expect(render { $0.amplifyBlacks = 100 }.tone(120) < plain.tone(120) - 20)
        // Soft Contrast: an S around the middle, and its reverse.
        let up = render { $0.softContrast = 100 }, down = render { $0.softContrast = -100 }
        #expect(up.tone(60) < plain.tone(60) - 25); #expect(up.tone(180) > plain.tone(180) + 20)
        #expect(down.tone(60) > plain.tone(60) + 25); #expect(down.tone(180) < plain.tone(180) - 20)
    }

    /// The point of the group against a plain curve: the texture riding on a
    /// tone is kept or gained, also where the curve itself flattens
    /// (Silver Efex: 1.05 to 2.6 over these patches, never below 1).
    @Test("Brightness and the Amplify sliders never flatten fine texture")
    func textureKept() {
        let plain = read(helper.render(chart) { _ in })
        let edits: [(String, (inout EditRecipe.AdaptiveTone) -> Void)] = [
            ("db+", { $0.dynamicBrightness = 100 }), ("db−", { $0.dynamicBrightness = -100 }),
            ("whites", { $0.amplifyWhites = 100 }), ("blacks", { $0.amplifyBlacks = 100 }),
        ]
        for (name, edit) in edits {
            let r = render(edit)
            for i in 0..<3 {
                let gain = r.texture[i] / plain.texture[i]
                #expect(gain > 0.95 && gain < 2.8, "\(name) patch \(i): ×\(gain)")
            }
        }
        // Where each one works hardest (theirs: ×1.99 at 40, ×2.36 at 220,
        // ×2.47 at 40, ×2.62 at 220).
        #expect(render { $0.amplifyWhites = 100 }.texture[0] / plain.texture[0] > 1.5)
        #expect(render { $0.amplifyBlacks = 100 }.texture[2] / plain.texture[2] > 1.7)
    }

    /// Soft Contrast +100 calms shadows and highlights and steepens the
    /// middle (theirs 0.28 / 2.06 / 0.23); −100 does the reverse at the ends
    /// (1.98 / 1.84 / 2.27; our middle falls short of theirs, see the docs).
    @Test("Soft Contrast calms the ends and steepens the middle")
    func softTexture() {
        let plain = read(helper.render(chart) { _ in })
        let up = render { $0.softContrast = 100 }, down = render { $0.softContrast = -100 }
        #expect(up.texture[0] / plain.texture[0] < 0.4); #expect(up.texture[2] / plain.texture[2] < 0.4)
        #expect(up.texture[1] / plain.texture[1] > 1.15)
        #expect(down.texture[0] / plain.texture[0] > 1.5); #expect(down.texture[2] / plain.texture[2] > 1.7)
    }

    @Test("Half the slider is half the move; zero and out-of-range amounts are safe")
    func amounts() {
        let plain = read(helper.render(chart) { _ in })
        for target in Self.targets {
            let full = render(target.edit)
            let half = render { target.edit(&$0); $0.dynamicBrightness /= 2; $0.amplifyWhites /= 2; $0.amplifyBlacks /= 2; $0.softContrast /= 2 }
            for input in [60.0, 120, 180] {
                let whole = full.tone(input) - plain.tone(input)
                #expect(abs((half.tone(input) - plain.tone(input)) - whole / 2) < max(abs(whole) * 0.2, 3), "\(target.name) at \(input)")
            }
        }
        let zero = render { _ in }
        for input in Self.inputs { #expect(abs(zero.tone(input) - plain.tone(input)) < 0.01) }
        // Amplify takes no negative amount; beyond 100 is 100.
        let negative = render { $0.amplifyWhites = -50; $0.amplifyBlacks = -50 }
        let over = render { $0.amplifyWhites = 400 }, full = render { $0.amplifyWhites = 100 }
        for input in Self.inputs {
            #expect(abs(negative.tone(input) - plain.tone(input)) < 0.01)
            #expect(abs(over.tone(input) - full.tone(input)) < 0.01)
        }
    }

    /// The blurs are fractions of the frame: the same picture at twice the
    /// size gets the same tones.
    @Test("A larger render of the same picture agrees")
    func scaleFree() {
        let big = helper.make(2800, 1200) { x, y in
            var v = 119.0
            if (120..<280).contains(y), (120..<2680).contains(x) { v = Double(x - 120) / 2559 * 255 }
            let l = StructureTests.linear(v)
            return SIMD3(l, l, l)
        }
        let small = helper.make(1400, 600) { x, y in
            var v = 119.0
            if (60..<140).contains(y), (60..<1340).contains(x) { v = Double(x - 60) / 1279 * 255 }
            let l = StructureTests.linear(v)
            return SIMD3(l, l, l)
        }
        for target in Self.targets {
            let a = helper.render(small) { $0.adaptiveTone = .init(); target.edit(&$0.adaptiveTone!) }
            let b = helper.render(big) { $0.adaptiveTone = .init(); target.edit(&$0.adaptiveTone!) }
            for x in stride(from: 120, to: 1300, by: 118) {
                let one = StructureTests.level(a.luma(x, 100)), two = StructureTests.level(b.luma(x * 2, 200))
                #expect(abs(one - two) < 3, "\(target.name) at x \(x): \(one) against \(two)")
            }
        }
    }

    /// A hard edge gets no rim: the tone 2 px from a 20|235 step is the tone
    /// 24 px from it, to a few levels. (Further out the tone does drift, by
    /// design: the base is a fifth of the frame wide.)
    @Test("No halo beside a hard edge")
    func hardEdge() {
        let step = helper.make(1400, 600) { x, _ in
            let l = StructureTests.linear(x < 700 ? 20 : 235)
            return SIMD3(l, l, l)
        }
        let edits: [(String, (inout EditRecipe.AdaptiveTone) -> Void)] = [
            ("db+", { $0.dynamicBrightness = 100 }), ("db−", { $0.dynamicBrightness = -100 }),
            ("whites", { $0.amplifyWhites = 100 }), ("blacks", { $0.amplifyBlacks = 100 }),
        ]
        for (name, edit) in edits {
            let p = helper.render(step) { $0.adaptiveTone = .init(); edit(&$0.adaptiveTone!) }
            func at(_ x: Int) -> Double { StructureTests.level(p.luma(x, 300)) }
            for offset in [2, 4, 8, 12] {
                #expect(abs(at(699 - offset) - at(675)) < 6, "\(name) dark side \(offset) px: \(at(699 - offset)) against \(at(675))")
                #expect(abs(at(700 + offset) - at(724)) < 6, "\(name) bright side \(offset) px: \(at(700 + offset)) against \(at(724))")
            }
        }
    }

    @Test("Nothing is drawn beside a hard edge")
    func noOutline() {
        // 20 | 235. Until 2026-11-30 Dynamic Brightness and Amplify Whites at 100 drew a line 8 px inside
        // the dark side, 13 and 14 levels above the tone around it; Silver Efex's side is smooth.
        let image = helper.make(1400, 400) { x, _ in
            let l = StructureTests.linear(x < 700 ? 20 : 235)
            return SIMD3(l, l, l)
        }
        let edits: [(String, (inout EditRecipe.AdaptiveTone) -> Void)] = [
            ("Dynamic Brightness +100", { $0.dynamicBrightness = 100 }), ("Dynamic Brightness −100", { $0.dynamicBrightness = -100 }),
            ("Amplify Whites 100", { $0.amplifyWhites = 100 }), ("Amplify Blacks 100", { $0.amplifyBlacks = 100 }),
        ]
        for (name, edit) in edits {
            let p = helper.render(image) { $0.adaptiveTone = .init(); edit(&$0.adaptiveTone!) }
            func level(_ x: Int) -> Double { (150..<250).reduce(0.0) { $0 + StructureTests.level(p.luma(x, $1)) } / 100 }
            // The tone may drift towards the edge (the wide surroundings change); it may not jump.
            for (side, near) in [("dark", (640..<699).map(level)), ("bright", (701..<760).map(level))] {
                let worst = zip(near, near.dropFirst()).map { abs($0 - $1) }.max() ?? 0
                #expect(worst < 1.5, "\(name), \(side) side: a jump of \(worst) levels between neighbouring columns")
            }
        }
    }
}
