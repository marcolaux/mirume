import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("Portrait slider mappings")
struct PortraitAdjustmentsTests {
    typealias Part = EditRecipe.FaceRegion.Part

    func values(_ pairs: [String: Double]) -> PortraitAdjustments {
        var v = PortraitAdjustments()
        for (key, value) in pairs { v[key] = value }
        return v
    }

    @Test("skin: smoothing, texture and even tone map as documented and read back")
    func skin() throws {
        let v = values(["smoothing": 40, "texture": 70, "evenTone": 50])
        let a = v.adjustments(for: .skin)
        #expect(a.smoothing == .init(amount: 40, texture: 70))
        let tone = try #require(a.colorEditor?.skinTone)
        #expect(tone.uniformityHue == 50 && tone.uniformitySaturation == 30 && tone.uniformityLightness == 20)

        let back = PortraitAdjustments.read(.skin, from: a)
        #expect(back["smoothing"] == 40 && back["texture"] == 70 && back["evenTone"] == 50)
    }

    @Test("eyes: brighten is EV, whiten lowers saturation and lifts brightness")
    func eyes() throws {
        let a = values(["brighten": 50, "whiten": 100]).adjustments(for: .eyes)
        let e = try #require(a.exposure)
        #expect(abs(e.exposure - 0.5) < 1e-9)
        #expect(e.saturation == -60 && e.brightness == 30)
        let back = PortraitAdjustments.read(.eyes, from: a)
        #expect(abs(back["brighten"] - 50) < 1e-9 && abs(back["whiten"] - 100) < 1e-9)
    }

    @Test("irises, teeth and lips")
    func others() throws {
        let iris = values(["enhance": 100]).adjustments(for: .irises)
        #expect(iris.clarity?.clarity == 50 && iris.exposure?.saturation == 40)
        #expect(abs(PortraitAdjustments.read(.irises, from: iris)["enhance"] - 100) < 1e-9)

        let teeth = values(["whiten": 100]).adjustments(for: .teeth)
        #expect(teeth.exposure?.saturation == -60 && teeth.exposure?.brightness == 25)
        #expect(abs(PortraitAdjustments.read(.teeth, from: teeth)["whiten"] - 100) < 1e-9)

        let lips = values(["saturation": -35]).adjustments(for: .lips)
        #expect(lips.exposure?.saturation == -35)
        #expect(PortraitAdjustments.read(.lips, from: lips)["saturation"] == -35)
    }

    @Test("everything back at zero is neutral: the layer goes")
    func neutral() {
        for part in Part.allCases {
            #expect(PortraitAdjustments().isNeutral(for: part), "\(part)")
        }
        // Texture alone changes nothing, so it does not keep a skin layer.
        #expect(values(["texture": 80]).isNeutral(for: .skin))
        #expect(!values(["smoothing": 1]).isNeutral(for: .skin))
        #expect(!values(["evenTone": 1]).isNeutral(for: .skin))
        #expect(!values(["saturation": -1]).isNeutral(for: .lips))
        #expect(!values(["brighten": 1]).isNeutral(for: .eyes))
        #expect(values(["whiten": 0]).isNeutral(for: .teeth))
    }

    @Test("reading a layer that has no adjustments gives the defaults")
    func defaults() {
        let v = PortraitAdjustments.read(.skin, from: nil)
        #expect(v["smoothing"] == 0 && v["texture"] == PortraitAdjustments.defaultTexture && v["evenTone"] == 0)
    }

    @Test("a portrait layer is recognised by its single face mask and its name")
    func recognition() {
        var layer = EditRecipe.Layer(
            name: "Portrait · Skin",
            mask: .init(components: [.init(.face(.init(part: .skin)))]))
        #expect(layer.isPortrait)
        layer.name = "Sky"
        #expect(!layer.isPortrait)
        let brush = EditRecipe.Layer(name: "Portrait · Hand", mask: .init(components: [.init(.brush(.init()))]))
        #expect(!brush.isPortrait)
        var two = EditRecipe.Layer(name: "Portrait · Skin", mask: .init(components: [.init(.face(.init(part: .skin))), .init(.full)]))
        #expect(!two.isPortrait)
        two.mask.components.removeLast()
        #expect(two.isPortrait)
    }
}
