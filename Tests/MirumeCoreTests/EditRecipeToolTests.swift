import Foundation
import Testing
@testable import MirumeCore

@Suite("Edit recipe tools")
struct EditRecipeToolTests {
    /// Every group set to a non-default value. A new group must be added here,
    /// which fails `coversEveryGroup` until `Tool` and its switch know it.
    static func fullRecipe() -> EditRecipe {
        var r = EditRecipe()
        r.base = .init()
        r.base?.toneCurve = .linear
        r.whiteBalance = .init(temperature: 5200, tint: 4)
        r.exposure = .init()
        r.exposure?.exposure = 0.5
        r.highDynamicRange = .init()
        r.highDynamicRange?.shadows = 30
        r.levels = .init()
        r.levels?.rgb.inputBlack = 0.05
        r.curves = .init()
        r.curves?.rgb = [.init(0, 0), .init(0.5, 0.6), .init(1, 1)]
        r.geometry = .init()
        r.geometry?.angle = 2
        r.colorBalance = .init()
        r.colorBalance?.shadows.amount = 20
        r.colorEditor = .init()
        r.colorEditor?[.green] = .init(hue: 5, saturation: -10, lightness: 0)
        r.blackAndWhite = .init()
        r.blackAndWhite?.isEnabled = true
        r.luts = [.init(digest: "0123abcd", name: "Velvia")]
        r.lookMatch = .init(name: "Ref", take: "balancedLUT", strength: 90,
                            coefficients: [Float](repeating: 0.01, count: EditRecipe.LookMatch.coefficientCount))
        r.clarity = .init()
        r.clarity?.structure = 20
        r.dehaze = .init()
        r.dehaze?.amount = 15
        r.vignette = .init()
        r.vignette?.amount = -30
        r.sharpening = .init()
        r.sharpening?.amount = 140
        r.noiseReduction = .init(luminance: 40)
        r.grain = .init()
        r.grain?.amount = 25
        r.purpleFringe = .init()
        r.purpleFringe?.amount = 50
        r.moire = .init(amount: 10)
        r.lens = .init()
        r.lens?.distortion = 12
        r.keystone = .init()
        r.keystone?.vertical = 30
        var adjustments = EditRecipe()
        adjustments.exposure = .init()
        adjustments.exposure?.exposure = 0.4
        r.layers = [.init(name: "Sky", mask: .init(components: [
            .init(.linear(.init(start: .init(x: 0.5, y: 0), end: .init(x: 0.5, y: 0.4)))),
            .init(.brush(.init(strokes: [.init(points: [.init(x: 0.2, y: 0.2)], radius: 0.05)])), mode: .subtract),
        ]), adjustments: adjustments)]
        r.smoothing = .init(amount: 30)
        r.monochrome = .init(); r.monochrome?.structureMidtones = 20
        r.protection = .init(shadows: 20, highlights: 40)
        r.adaptiveTone = .init(); r.adaptiveTone?.softContrast = 30
        r.burnEdges = .init(); r.burnEdges?.left = .init(strength: 40)
        return r
    }

    @Test("Every group is covered by a tool")
    func coversEveryGroup() throws {
        let recipe = Self.fullRecipe()
        #expect(recipe.extracting(Set(EditRecipe.Tool.allCases)) == recipe)
        #expect(recipe.tools == EditRecipe.Tool.allCases)
        let decoded = try EditRecipe.decode(recipe.encoded())
        #expect(decoded == recipe.normalized)
    }

    /// The guard above only works if the full recipe sets every group. This
    /// one needs no upkeep: every stored property except non-tool metadata
    /// (`schema`, `lookMatchProvenance`) is a group, and each must be a tool.
    @Test("EditRecipe has exactly one tool per group")
    func oneToolPerGroup() {
        // The one group whose property is not its tool's name: `luts` is the
        // stack (2026-11-08), while the tool stays `lut` because its raw
        // value is stored in style files and paste selections.
        let plural = ["luts": "lut"]
        let metadata: Set<String> = ["schema", "lookMatchProvenance"]
        let groups = Mirror(reflecting: EditRecipe()).children.compactMap(\.label).filter { !metadata.contains($0) }
            .map { plural[$0] ?? $0 }
        #expect(groups.count == EditRecipe.Tool.allCases.count, "groups: \(groups)")
        #expect(Set(groups) == Set(EditRecipe.Tool.allCases.map(\.rawValue)))
    }

    @Test("Extracting a subset leaves the others nil")
    func extractSubset() {
        let part = Self.fullRecipe().extracting([.exposure, .curves])
        #expect(part.tools == [.exposure, .curves])
        #expect(part.exposure == Self.fullRecipe().exposure)
        #expect(part.base == nil)
        #expect(part.geometry == nil)
        #expect(part.blackAndWhite == nil)
    }

    @Test("Applying replaces exactly the chosen tools, clearing to nil")
    func applyingReplaces() {
        let target = Self.fullRecipe()
        var source = EditRecipe()
        source.exposure = .init()
        source.exposure?.exposure = -1

        let result = target.applying(source, tools: [.exposure, .curves])
        #expect(result.exposure?.exposure == -1)
        #expect(result.curves == nil)
        #expect(result.whiteBalance == target.whiteBalance)
        #expect(result.geometry == target.geometry)
        #expect(result.colorEditor == target.colorEditor)
    }

    @Test("A style keeps the tools it doesn't mention")
    func styleLayers() {
        let target = Self.fullRecipe()
        var style = EditRecipe()
        style.whiteBalance = .init(temperature: 3200, tint: nil)
        style.blackAndWhite = .init()
        style.blackAndWhite?.isEnabled = true
        style.blackAndWhite?.red = 40

        let result = target.applyingStyle(style)
        #expect(result.whiteBalance == style.whiteBalance)
        #expect(result.blackAndWhite == style.blackAndWhite)
        #expect(result.exposure == target.exposure)
        #expect(result.geometry == target.geometry)
        #expect(result.tools == EditRecipe.Tool.allCases)
    }

    @Test("A paste selects everything but framing (crop, rotation, keystone) by default")
    func defaultPaste() {
        #expect(!EditRecipe.Tool.defaultPaste.contains(.geometry))
        let others = Set(EditRecipe.Tool.allCases).subtracting([.geometry, .keystone, .layers])
        #expect(EditRecipe.Tool.defaultPaste == others)
    }

    @Test("An identity recipe changes no tool")
    func identityHasNoTools() {
        #expect(EditRecipe().tools.isEmpty)
        var reset = EditRecipe()
        reset.exposure = .init()
        reset.blackAndWhite = .init()
        #expect(reset.tools.isEmpty)
    }
}

@Suite("Edit recipe LUT")
struct EditRecipeLUTTests {
    @Test("An entry without a digest is nothing; a disabled LUT is kept")
    func normalizes() {
        var r = EditRecipe()
        r.luts = [.init(digest: "", intensity: 40)]
        #expect(r.normalized.luts == nil)
        #expect(r.isIdentity)

        r.luts = [.init(digest: "abc123", isEnabled: false)]
        #expect(r.normalized.luts?.first?.digest == "abc123")
        #expect(!r.isIdentity)

        // A nameless entry in the middle drops out; the others keep their order.
        r.luts = [.init(digest: "a"), .init(digest: ""), .init(digest: "b")]
        #expect(r.normalized.luts?.map(\.digest) == ["a", "b"])
    }

    @Test("The stack is capped at maxStack, keeping the first entries")
    func capped() throws {
        var r = EditRecipe()
        r.luts = (0..<(EditRecipe.LUT.maxStack + 2)).map { .init(digest: "d\($0)") }
        let kept = try #require(r.normalized.luts)
        #expect(kept.count == EditRecipe.LUT.maxStack)
        #expect(kept.map(\.digest) == (0..<EditRecipe.LUT.maxStack).map { "d\($0)" })
        // The cap survives the round trip: encoded() writes the normalised form.
        #expect(try EditRecipe.decode(r.encoded()).luts?.count == EditRecipe.LUT.maxStack)
    }

    @Test("Decoding is tolerant: no key, the pre-stack single `lut`, and an unknown domain")
    func decoding() throws {
        var r = EditRecipe()
        r.luts = [.init(digest: "deadbeef", name: "Portra 400", inputDomain: .panasonicVLog, intensity: 60),
                  .init(digest: "cafe", name: "Tint", intensity: 30)]
        let decoded = try EditRecipe.decode(r.encoded())
        #expect(decoded.luts == r.luts)

        // No lut key at all: a recipe stored before the tool existed.
        var plain = EditRecipe()
        plain.exposure = .init()
        #expect(try EditRecipe.decode(plain.encoded()).luts == nil)

        // A recipe stored before the stack (2026-11-08) carries one `lut`
        // object; it decodes as a one-entry stack and re-encodes as `luts`.
        let legacy = Data("""
        {"schema":1,"lut":{"digest":"deadbeef","name":"Portra 400","inputDomain":"panasonicVLog","intensity":60,"isEnabled":true}}
        """.utf8)
        let upgraded = try EditRecipe.decode(legacy)
        #expect(upgraded.luts == [.init(digest: "deadbeef", name: "Portra 400", inputDomain: .panasonicVLog, intensity: 60)])
        let reencoded = try #require(String(data: upgraded.encoded(), encoding: .utf8))
        #expect(reencoded.contains("\"luts\":[") && !reencoded.contains("\"lut\":"))

        // A domain a later version added: the recipe must survive it.
        var json = try #require(String(data: r.encoded(), encoding: .utf8))
        json = json.replacingOccurrences(of: "\"panasonicVLog\"", with: "\"voodooLog\"")
        let lenient = try EditRecipe.decode(Data(json.utf8))
        #expect(lenient.luts?.first?.inputDomain == .displaySRGB)
        #expect(lenient.luts?.first?.digest == "deadbeef")
        #expect(lenient.luts?.count == 2)
    }

    @Test("The digest is the identity: a different cube is a different look")
    func hashCapturesTheLook() throws {
        var a = EditRecipe()
        a.luts = [.init(digest: "aa", name: "Same name, different cube")]
        var b = a
        b.luts?[0].digest = "bb"
        #expect(a.contentHash != b.contentHash)

        // A rename re-renders once: `contentHash` covers the whole canonical
        // encoding, display name included. That is accepted — renames are
        // rare and a re-render is only wasted work — because the inverse
        // property is the one that matters: replacing a LUT's *file* under
        // the same name changes the digest and therefore the hash, so no
        // cached tile can survive a swapped look.
        b = a
        b.luts?[0].name = "Renamed"
        #expect(a.contentHash != b.contentHash)

        // Order is part of the look: the same two cubes the other way round
        // compose differently and must not share a cached render.
        var ab = EditRecipe()
        ab.luts = [.init(digest: "aa"), .init(digest: "bb")]
        var ba = EditRecipe()
        ba.luts = [.init(digest: "bb"), .init(digest: "aa")]
        #expect(ab.contentHash != ba.contentHash)
    }

    @Test("A LUT pastes and reaches video, but not into a layer")
    func toolMembership() {
        #expect(EditRecipe.Tool.defaultPaste.contains(.lut))
        #expect(!EditRecipe.Tool.layerTools.contains(.lut))
    }
}

@Suite("Edit recipe layers")
struct EditRecipeLayerTests {
    @Test("A layer keeps only layer tools, and an empty list is none")
    func normalizes() {
        var adjustments = EditRecipe()
        adjustments.exposure = .init()
        adjustments.exposure?.exposure = 1
        adjustments.sharpening = .init()
        adjustments.sharpening?.amount = 200
        adjustments.geometry = .init()
        adjustments.geometry?.angle = 3
        var r = EditRecipe()
        r.layers = [.init(name: "Face", mask: .init(components: [.init(.subject)]), adjustments: adjustments)]
        let layer = try? #require(r.normalized.layers?.first)
        #expect(layer?.adjustments.exposure?.exposure == 1)
        #expect(layer?.adjustments.sharpening == nil)
        #expect(layer?.adjustments.geometry == nil)
        #expect(layer?.isEffective == true)
        r.layers = []
        #expect(r.normalized.layers == nil)
        #expect(r.isIdentity)
    }

    @Test("Layers round-trip, and an unknown mask shape is dropped, not fatal")
    func decoding() throws {
        var r = EditRecipe()
        r.layers = [.init(name: "Sky", mask: .init(components: [
            .init(.radial(.init(center: .init(x: 0.5, y: 0.5), radiusX: 0.2, radiusY: 0.1))),
            .init(.select(.init(include: [.init(x: 0.4, y: 0.6)])), mode: .intersect, isInverted: true),
        ], feather: 20))]
        r.layers?[0].adjustments.exposure = .init()
        r.layers?[0].adjustments.exposure?.exposure = -0.5
        let decoded = try EditRecipe.decode(r.encoded())
        #expect(decoded == r.normalized)

        var json = try #require(String(data: r.encoded(), encoding: .utf8))
        json = json.replacingOccurrences(of: "\"radial\"", with: "\"hologram\"")
        let lenient = try EditRecipe.decode(Data(json.utf8))
        #expect(lenient.layers?.first?.mask.components.count == 1)
        #expect(lenient.layers?.first?.adjustments.exposure?.exposure == -0.5)
    }
}

@Suite("Edit recipe retouch layers")
struct EditRecipeRetouchTests {
    @Test("A heal layer is effective without adjustments, and round-trips")
    func heal() throws {
        var layer = EditRecipe.Layer(name: "Heal", mask: .init(components: [
            .init(.brush(.init(strokes: [.init(points: [.init(x: 0.3, y: 0.3)], radius: 0.01)]))),
        ]))
        #expect(!layer.isEffective)
        layer.retouch = .init(mode: .heal, offset: .init(x: 0.05, y: -0.02))
        #expect(layer.isEffective)
        var r = EditRecipe()
        r.layers = [layer]
        let decoded = try EditRecipe.decode(r.encoded())
        #expect(decoded.layers?.first?.retouch == layer.retouch)
    }
}
