import Foundation
import Testing
@testable import MirumeCore

@Suite("Edit recipe")
struct EditRecipeTests {
    @Test("An empty recipe is the identity")
    func emptyIsIdentity() {
        #expect(EditRecipe().isIdentity)
    }

    @Test("Touched-then-reset hashes like never touched")
    func resetGroupsNormaliseAway() {
        var touched = EditRecipe()
        touched.exposure = .init()
        touched.curves = .init()
        touched.levels = .init()
        #expect(touched.isIdentity)
        #expect(touched.contentHash == EditRecipe().contentHash)
    }

    @Test("Round-trips through its stored form")
    func roundTrip() throws {
        var recipe = EditRecipe()
        recipe.exposure = .init()
        recipe.exposure?.exposure = 0.7
        recipe.whiteBalance = .init(temperature: 4800, tint: 6)
        recipe.curves = .init()
        recipe.curves?.rgb = [.init(0, 0), .init(0.25, 0.2), .init(0.75, 0.8), .init(1, 1)]
        recipe.geometry = .init()
        recipe.geometry?.crop = NormalizedRect(x: 0.1, y: 0.1, width: 0.8, height: 0.7)

        let decoded = try EditRecipe.decode(recipe.encoded())
        #expect(decoded == recipe.normalized)
        #expect(decoded.contentHash == recipe.contentHash)
    }

    @Test("The hash is canonical, independent of how the value was built")
    func hashIsCanonical() {
        var a = EditRecipe()
        a.highDynamicRange = .init()
        a.highDynamicRange?.shadows = 30
        a.highDynamicRange?.highlights = 40
        var b = EditRecipe()
        b.highDynamicRange = .init()
        b.highDynamicRange?.highlights = 40
        b.highDynamicRange?.shadows = 30
        #expect(a.contentHash == b.contentHash)
        #expect(a.contentHash.count == 64)
    }

    @Test("Tools a newer version wrote are dropped, known ones kept")
    func forwardCompatible() throws {
        let json = #"{"schema":1,"exposure":{"exposure":1,"futureSlider":5},"futureTool":{"x":3}}"#
        let decoded = try EditRecipe.decode(Data(json.utf8))
        #expect(decoded.exposure?.exposure == 1)
        #expect(decoded.exposure?.contrast == 0)
    }

    @Test("A recipe stored before a tool gained a field still decodes")
    func backwardCompatible() throws {
        // Older recipes lack keys a newer tool has; each falls back to its default.
        let json = #"{"levels":{"rgb":{"inputBlack":0.1}},"geometry":{"angle":2},"base":{"toneCurve":"filmic-v9"}}"#
        let decoded = try EditRecipe.decode(Data(json.utf8))
        #expect(decoded.levels?.rgb.inputBlack == 0.1)
        #expect(decoded.levels?.rgb.inputWhite == 1)
        #expect(decoded.geometry?.angle == 2)
        #expect(decoded.base?.toneCurve == .auto)
    }
}
