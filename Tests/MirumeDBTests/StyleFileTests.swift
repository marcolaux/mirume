import Foundation
import MirumeCore
import Testing
@testable import MirumeDB

@Suite("Style files")
struct StyleFileTests {
    func recipe() -> EditRecipe {
        var r = EditRecipe()
        r.exposure = .init()
        r.exposure?.exposure = 0.7
        r.exposure?.contrast = 12
        r.clarity = .init()
        r.clarity?.clarity = 25
        var balance = EditRecipe.ColorBalance()
        balance.shadows = .init(hue: 220, amount: 20)
        r.colorBalance = balance
        var curves = EditRecipe.Curves()
        curves.rgb = [.init(0, 0), .init(0.3, 0.25), .init(1, 1)]
        r.curves = curves
        return r
    }

    @Test("a style survives a file round trip, recipe and all")
    func roundTrip() throws {
        let style = EditStyle(name: "Warm Portrait", kind: .style, recipe: recipe())
        let data = try StyleFile.encode(style)
        let back = try StyleFile.decode(data)
        #expect(back.name == "Warm Portrait")
        #expect(back.kind == .style)
        #expect(back.recipe == recipe().normalized)
        // A copy of a style is a new one.
        #expect(back.id != style.id)
    }

    @Test("a preset keeps its kind")
    func presetKind() throws {
        let preset = EditStyle(name: "Curve", kind: .preset, recipe: recipe())
        #expect(try StyleFile.decode(StyleFile.encode(preset)).kind == .preset)
    }

    @Test("the file is readable JSON with the documented keys")
    func shape() throws {
        let data = try StyleFile.encode(EditStyle(name: "A", kind: .style, recipe: recipe()))
        let object = try #require(try JSONSerialization.jsonObject(with: data) as? [String: Any])
        #expect(object["name"] as? String == "A")
        #expect(object["kind"] as? String == "style")
        #expect(object["version"] as? Int == 1)
        #expect((object["recipe"] as? [String: Any])?["exposure"] != nil)
    }

    @Test("tolerant: unknown tools, a missing kind and extra keys are ignored")
    func tolerant() throws {
        let json = """
        {"name": "From The Future", "futureField": [1, 2],
         "recipe": {"exposure": {"exposure": 0.5}, "hologram": {"amount": 90}, "schema": 99,
                    "layers": [{"name": "L", "mystery": true}]}}
        """
        let style = try StyleFile.decode(Data(json.utf8))
        #expect(style.name == "From The Future")
        #expect(style.kind == .style)
        #expect(style.recipe.exposure?.exposure == 0.5)
    }

    @Test("garbage is refused, not guessed at")
    func garbage() {
        #expect(throws: StyleFile.Failure.self) { try StyleFile.decode(Data("not json".utf8)) }
        #expect(throws: StyleFile.Failure.self) { try StyleFile.decode(Data("[1,2,3]".utf8)) }
        #expect(throws: StyleFile.Failure.self) { try StyleFile.decode(Data(#"{"recipe": {}}"#.utf8)) }
        #expect(throws: StyleFile.Failure.emptyName) {
            try StyleFile.decode(Data(#"{"name": "   ", "recipe": {}}"#.utf8))
        }
        #expect(throws: StyleFile.Failure.self) { try StyleFile.decode(Data(#"{"name": "x", "recipe": 5}"#.utf8)) }
    }

    @Test("a name clash gets a number")
    func names() {
        #expect(StyleFile.uniqueName("Warm", among: []) == "Warm")
        #expect(StyleFile.uniqueName("Warm", among: ["Warm"]) == "Warm 2")
        #expect(StyleFile.uniqueName("Warm", among: ["Warm", "Warm 2", "Warm 3"]) == "Warm 4")
        #expect(StyleFile.uniqueName("Cool", among: ["Warm"]) == "Cool")
    }

    @Test("file names drop path characters")
    func fileNames() {
        #expect(StyleFile.fileName(for: EditStyle(name: "A/B: C", kind: .style, recipe: EditRecipe())) == "A-B- C.mirumestyle")
        #expect(StyleFile.fileName(for: EditStyle(name: "  ", kind: .style, recipe: EditRecipe())) == "Style.mirumestyle")
    }
}
