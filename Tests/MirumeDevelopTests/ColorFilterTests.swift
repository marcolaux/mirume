import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("Colour filters for black and white")
struct ColorFilterTests {
    let helper = DetailOpticsTests()
    /// Saturated red, yellow, green, cyan, blue, magenta, then a grey, in bands.
    static let patches: [SIMD3<Double>] = [
        SIMD3(220, 40, 40), SIMD3(225, 220, 40), SIMD3(40, 190, 60), SIMD3(40, 200, 210), SIMD3(40, 60, 210),
        SIMD3(210, 50, 200), SIMD3(128, 128, 128),
    ]

    var chart: CIImage {
        helper.make(700, 100) { x, _ in ControlPointTests.linear(Self.patches[min(x / 100, 6)]) }
    }

    func greys(_ filter: ColorFilter?, strength: Double = 100) -> [Double] {
        let p = helper.render(chart) {
            var mix = EditRecipe.BlackAndWhite()
            mix.isEnabled = true
            $0.blackAndWhite = filter.map { $0.applied(to: mix, strength: strength) } ?? mix
        }
        return (0..<7).map { StructureTests.level(p.luma($0 * 100 + 50, 50)) }
    }

    @Test("A filter lightens its own colour, darkens the opposite and leaves grey alone")
    func filters() {
        let none = greys(nil)
        // Patch indices: red 0, yellow 1, green 2, cyan 3, blue 4, magenta 5, grey 6.
        let expectations: [(ColorFilter, lighter: [Int], darker: [Int])] = [
            (.red, [0, 1, 5], [2, 3, 4]), (.orange, [0, 1], [3, 4]), (.yellow, [0, 1, 2], [3, 4, 5]),
            (.green, [1, 2, 3], [0, 4, 5]), (.blue, [3, 4, 5], [0, 1, 2]),
        ]
        for (filter, lighter, darker) in expectations {
            let g = greys(filter, strength: ColorFilter.defaultStrength)
            for i in lighter { #expect(g[i] > none[i] + 15, "\(filter): patch \(i) \(g[i]) against \(none[i])") }
            for i in darker { #expect(g[i] < none[i] - 15, "\(filter): patch \(i) \(g[i]) against \(none[i])") }
            #expect(abs(g[6] - none[6]) < 1, "\(filter) moved neutral grey")
        }
        // The red filter at the default: the measured direction of Silver Efex's
        // (red 76 → 227, green 150 → 30, cyan 179 → 1), at our gentler scale.
        let red = greys(.red, strength: ColorFilter.defaultStrength)
        #expect(red[0] > none[0] * 1.4)
        #expect(red[3] < none[3] * 0.75)
        // Stronger is more of the same.
        let strong = greys(.red, strength: 100)
        #expect(strong[0] > red[0] && strong[3] < red[3])
        // Neutral is the plain conversion.
        for (a, b) in zip(greys(.neutral), none) { #expect(abs(a - b) < 0.01) }
    }

    @Test("A filter is a setting of the six sensitivities, and is recognised again")
    func settings() {
        #expect(ColorFilter.sensitivities(hue: 0, strength: 100) == [100, 50, -50, -100, -50, 50])
        #expect(ColorFilter.sensitivities(hue: 240, strength: 50) == [-25, -50, -25, 25, 50, 25])
        #expect(ColorFilter.sensitivities(hue: 120, strength: 400) == ColorFilter.sensitivities(hue: 120, strength: 100))
        var mix = EditRecipe.BlackAndWhite()
        mix.highlightSaturation = 30
        let orange = ColorFilter.orange.applied(to: mix)
        #expect(orange.isEnabled && orange.highlightSaturation == 30)
        #expect(ColorFilter.orange.matches(orange) && !ColorFilter.red.matches(orange) && !ColorFilter.neutral.matches(orange))
        #expect(ColorFilter.neutral.matches(ColorFilter.neutral.applied(to: orange)))
        // Off is no filter at all, whatever the sliders say.
        var off = orange
        off.isEnabled = false
        #expect(ColorFilter.allCases.allSatisfy { !$0.matches(off) })
    }
}
