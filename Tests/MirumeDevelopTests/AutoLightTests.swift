import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

/// Easy's Auto under Light, on synthetic stills with known answers.
@Suite("Auto Light")
struct AutoLightTests {
    let context = DevelopEngineTests.context

    /// A picture with every tone: a dark-to-light ramp, a little colour.
    func scene(top: Double = 0.85) -> DevelopSource {
        let gradient = CIFilter.smoothLinearGradient()
        gradient.point0 = .zero
        gradient.point1 = CGPoint(x: 600, y: 0)
        gradient.color0 = CIColor(red: 0.01, green: 0.012, blue: 0.015)
        gradient.color1 = CIColor(red: top, green: top * 0.95, blue: top * 0.9)
        return DevelopSource(stillImage: (gradient.outputImage ?? .empty()).cropped(to: CGRect(x: 0, y: 0, width: 600, height: 400)))
    }

    func tones(_ source: DevelopSource, _ recipe: EditRecipe) throws -> [Double] {
        let image = DevelopEngine().render(source, recipe: recipe, scale: 1).image
        let lightness = try #require(AutoLight.lightness(of: image, context: context))
        return AutoLight.quantiles(lightness, count: AutoLight.quantileCount)
    }

    func distance(_ a: [Double], _ b: [Double]) -> Double {
        (zip(a, b).reduce(0) { $0 + ($1.0 - $1.1) * ($1.0 - $1.1) } / Double(a.count)).squareRoot()
    }

    @Test("Aimed at its own tones, Auto leaves a picture alone")
    func ownTones() throws {
        let source = scene()
        let result = try #require(AutoLight.solve(source: source, recipe: EditRecipe(),
                                                  target: .tones(try tones(source, EditRecipe())), context: context))
        #expect(abs(result.exposure) < 0.1, "\(result)")
        #expect(abs(result.contrast) < 8 && abs(result.highlights) < 8 && abs(result.shadows) < 8, "\(result)")
    }

    @Test("Aimed at a brighter rendering, Auto brightens toward it")
    func brighterTarget() throws {
        let source = scene()
        var brighter = EditRecipe()
        brighter.exposure = .init()
        brighter.exposure?.exposure = 1
        let wanted = try tones(source, brighter)
        let result = try #require(AutoLight.solve(source: source, recipe: EditRecipe(), target: .tones(wanted),
                                                  context: context))
        #expect(result.exposure > 0.3, "\(result)")
        let before = distance(try tones(source, EditRecipe()), wanted)
        let after = distance(try tones(source, result.applied(to: EditRecipe())), wanted)
        #expect(after < before / 2, "before \(before), after \(after), \(result)")
    }

    @Test("Guards take clipped highlights off white")
    func guardsRecoverHighlights() throws {
        // A ramp running a third of the way past white.
        let source = scene(top: 1.6)
        let result = try #require(AutoLight.solve(source: source, recipe: EditRecipe(), target: .guards, context: context))
        let before = try tones(source, EditRecipe()), after = try tones(source, result.applied(to: EditRecipe()))
        #expect(after.last ?? 1 < before.last ?? 0, "\(result)")
    }

    @Test("A still has no camera preview to aim at: guards only")
    func stillTarget() {
        #expect(AutoLight.target(for: scene(), context: context) == .guards)
    }

    @Test("Applying sets the four values and keeps every other field")
    func appliedKeepsTheRest() {
        var recipe = EditRecipe()
        recipe.exposure = .init()
        recipe.exposure?.saturation = 12
        recipe.exposure?.brightness = -5
        recipe.highDynamicRange = .init()
        recipe.highDynamicRange?.whites = 20
        recipe.sharpening = .init()
        recipe.sharpening?.amount = 40
        recipe.whiteBalance = .init(temperature: 5200, tint: 4)
        let out = AutoLight.Result(exposure: 0.4, contrast: 10, highlights: 25, shadows: 15).applied(to: recipe)
        #expect(out.exposure?.exposure == 0.4 && out.exposure?.contrast == 10)
        #expect(out.highDynamicRange?.highlights == 25 && out.highDynamicRange?.shadows == 15)
        #expect(out.exposure?.saturation == 12 && out.exposure?.brightness == -5 && out.highDynamicRange?.whites == 20)
        #expect(out.sharpening == recipe.sharpening && out.whiteBalance == recipe.whiteBalance)
        #expect(out.noiseReduction == nil)
    }
}
