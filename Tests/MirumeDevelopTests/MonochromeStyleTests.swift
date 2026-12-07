import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("Monochrome styles")
struct MonochromeStyleTests {
    let helper = DetailOpticsTests()

    /// Colour bands over a grey ramp, so both the mix and the tone show.
    var chart: CIImage {
        helper.make(700, 200) { x, y in
            if y < 100 { return ControlPointTests.linear(ColorFilterTests.patches[min(x / 100, 6)]) }
            let l = StructureTests.linear(Double(x) / 699 * 255)
            return SIMD3(l, l, l)
        }
    }

    @Test("Every style makes a monochrome picture of a colour file, and all differ")
    func styles() {
        var seen: [MonochromeStyle: [Double]] = [:]
        for style in MonochromeStyle.allCases {
            let recipe = style.recipe(monochromeSensor: false)
            #expect(recipe.blackAndWhite?.isEnabled == true, "\(style) leaves colour in")
            // A style is on the base edit: it never carries layers, geometry or optics.
            #expect(recipe.layers == nil && recipe.geometry == nil && recipe.lens == nil && recipe.base == nil)
            #expect(recipe.normalized == recipe)
            let p = helper.render(chart) { $0 = $0.applyingStyle(recipe) }
            // Untoned styles are grey in every pixel; toned ones keep their hue's order.
            let toned = recipe.monochrome.map { !$0.toning.isIdentity } ?? false
            var reading: [Double] = []
            for x in stride(from: 50, to: 700, by: 100) {
                let c = p[x, 50]
                if !toned { #expect(abs(c.x - c.z) < 0.02 && abs(c.x - c.y) < 0.02, "\(style) has colour at \(x)") }
                reading.append(StructureTests.level(p.luma(x, 50)))
            }
            for x in stride(from: 70, to: 700, by: 140) {
                // Averaged over a patch: grain would otherwise be the reading.
                var sum = 0.0
                for dx in -20..<20 { for y in 130..<170 { sum += StructureTests.level(p.luma(x + dx, y)) } }
                reading.append(sum / 1600)
            }
            if toned { let c = p[350, 150]; reading.append(Double(c.x - c.z) * 255) }
            seen[style] = reading
        }
        let all = MonochromeStyle.allCases
        for (i, a) in all.enumerated() {
            for b in all[(i + 1)...] {
                let apart = zip(seen[a] ?? [], seen[b] ?? []).map { abs($0 - $1) }.max() ?? 0
                #expect(apart > 4 || (seen[a]?.count != seen[b]?.count), "\(a) and \(b) look the same (max \(apart) levels apart)")
            }
        }
    }

    @Test("On a monochrome sensor's file the Black & White group is left alone")
    func monochromeSensor() {
        for style in MonochromeStyle.allCases {
            let recipe = style.recipe(monochromeSensor: true)
            #expect(recipe.blackAndWhite == nil, "\(style)")
            #expect(!recipe.tools.contains(.blackAndWhite))
        }
        #expect(MonochromeStyle.neutral.recipe(monochromeSensor: true).isIdentity)
        // The rest of the style is the same as on a colour file.
        var colour = MonochromeStyle.pushed.recipe(monochromeSensor: false)
        colour.blackAndWhite = nil
        #expect(colour.normalized == MonochromeStyle.pushed.recipe(monochromeSensor: true))
    }

    @Test("A style goes on top of an edit and leaves the tools it does not mention")
    func onTop() {
        var edit = EditRecipe()
        edit.exposure = .init(); edit.exposure?.exposure = 0.7
        edit.sharpening = .init(); edit.sharpening?.amount = 120
        edit.grain = .init(); edit.grain?.amount = 5
        let styled = edit.applyingStyle(MonochromeStyle.classic.recipe(monochromeSensor: false))
        #expect(styled.exposure?.exposure == 0.7 && styled.sharpening?.amount == 120)
        #expect(styled.grain?.kind == .film && styled.grain?.amount == 30)
        #expect(styled.curves != nil && styled.blackAndWhite?.isEnabled == true)
    }

    @Test("A toning style keeps the structure that was set, a structure style keeps the toning")
    func sharedGroup() {
        var edit = EditRecipe()
        edit.monochrome = .init()
        edit.monochrome?.structure = 40
        edit.monochrome?.structureMidtones = 30
        edit.monochrome?.fineStructure = 15
        let sepia = MonochromeStyle.sepia.applied(to: edit, monochromeSensor: true)
        #expect(sepia.monochrome?.structure == 40 && sepia.monochrome?.structureMidtones == 30)
        #expect(sepia.monochrome?.fineStructure == 15)
        #expect(sepia.monochrome?.toning == EditRecipe.Toning.Preset.sepia.toning)

        var toned = EditRecipe()
        toned.monochrome = .init()
        toned.monochrome?.toning = EditRecipe.Toning.Preset.selenium.toning
        let dramatic = MonochromeStyle.dramatic.applied(to: toned, monochromeSensor: true)
        #expect(dramatic.monochrome?.toning == EditRecipe.Toning.Preset.selenium.toning)
        #expect(dramatic.monochrome?.structure == 35 && dramatic.monochrome?.structureShadows == 15)
        // A style that sets structure sets all of it.
        let fine = MonochromeStyle.fine.applied(to: edit, monochromeSensor: true)
        #expect(fine.monochrome?.structure == 0 && fine.monochrome?.fineStructure == 25)

        // Black & White's split toning is nobody's to reset either.
        var split = EditRecipe()
        split.blackAndWhite = .init()
        split.blackAndWhite?.isEnabled = true
        split.blackAndWhite?.shadowSaturation = 20
        let classic = MonochromeStyle.classic.applied(to: split, monochromeSensor: false)
        #expect(classic.blackAndWhite?.shadowSaturation == 20 && classic.blackAndWhite?.isEnabled == true)
        // On an untouched picture it is the plain style.
        #expect(MonochromeStyle.pushed.applied(to: EditRecipe(), monochromeSensor: false)
            == EditRecipe().applyingStyle(MonochromeStyle.pushed.recipe(monochromeSensor: false)))
    }

    @Test("The looks point the way their names say")
    func direction() {
        func mid(_ style: MonochromeStyle, _ level: Double) -> Double {
            let p = helper.render(chart) { $0 = $0.applyingStyle(style.recipe(monochromeSensor: false)) }
            let x = Int(level / 255 * 699)
            var sum = 0.0
            for dx in -15..<15 { for y in 130..<170 { sum += StructureTests.level(p.luma(x + dx, y)) } }
            return sum / 1200
        }
        let plain = mid(.neutral, 128)
        #expect(mid(.lowKey, 128) < plain - 12)
        #expect(mid(.highKey, 128) > plain + 12)
        // Pushed: darker shadows and lighter highlights than neutral.
        #expect(mid(.pushed, 50) < mid(.neutral, 50) - 6)
        #expect(mid(.pushed, 200) > mid(.neutral, 200) + 6)
        // The red filter darkens blue and cyan, lightens red.
        let red = helper.render(chart) { $0 = $0.applyingStyle(MonochromeStyle.redFilter.recipe(monochromeSensor: false)) }
        let none = helper.render(chart) { $0 = $0.applyingStyle(MonochromeStyle.neutral.recipe(monochromeSensor: false)) }
        #expect(red.luma(450, 50) < none.luma(450, 50) && red.luma(50, 50) > none.luma(50, 50))
    }
}
