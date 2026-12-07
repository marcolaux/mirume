import CoreGraphics
import Foundation
import MirumeCore
import Testing
import MirumeDevelop

// Easy mode's rules (docs/EDIT-MODES-PLAN.md, "N advanced adjustments
// active"): what counts, what Reset takes away and keeps, and the mappings
// behind the relative sliders.

private typealias Tool = EditRecipe.Tool

private let still = EasyEdit.Context()
private let raw = EasyEdit.Context(isRAW: true, asShot: .init(temperature: 5200, tint: 8))
private let clip = EasyEdit.Context(isVideo: true)
private let monoSensor = EasyEdit.Context(isRAW: true, isMonochromeSensor: true, asShot: .init(temperature: 5200, tint: 0))
private let contexts = [still, raw, clip, monoSensor]

/// Easy's own skin layer, as its slider makes it.
private func easySkinLayer(amount: Double = 40) -> EditRecipe.Layer {
    var adjustments = EditRecipe()
    adjustments.smoothing = .init(amount: amount, texture: PortraitAdjustments.defaultTexture)
    return EditRecipe.Layer(
        name: "Portrait · Skin",
        mask: .init(components: [.init(.face(.init(part: .skin, face: nil)))]),
        adjustments: adjustments)
}

/// A recipe whose `tool` has a leftover Easy cannot show, and the item it
/// should count as; nil for a tool Easy shows whole. The switch is
/// exhaustive, so a new tool fails to compile here until it has a fixture.
private func fixture(_ tool: Tool) -> (recipe: EditRecipe, item: EasyEdit.Item)? {
    var r = EditRecipe()
    var item = EasyEdit.Item.tool(tool)
    switch tool {
    case .base:
        var base = EditRecipe.BaseCharacteristics()
        base.toneCurve = .linear
        base.logInterpretation = .asRecorded
        r.base = base
    case .whiteBalance, .geometry:
        return nil
    case .exposure:
        var exposure = EditRecipe.Exposure()
        exposure.brightness = 12
        r.exposure = exposure
    case .highDynamicRange:
        var hdr = EditRecipe.HighDynamicRange()
        hdr.whites = 20
        r.highDynamicRange = hdr
    case .levels:
        var levels = EditRecipe.Levels()
        levels.red.inputBlack = 0.1
        r.levels = levels
    case .curves:
        var curves = EditRecipe.Curves()
        curves.rgb = [.init(0, 0), .init(0.5, 0.6), .init(1, 1)]
        r.curves = curves
    case .colorBalance:
        var balance = EditRecipe.ColorBalance()
        balance.master.amount = 30
        r.colorBalance = balance
    case .colorEditor:
        var editor = EditRecipe.ColorEditor()
        editor[.red] = .init(saturation: 20)
        r.colorEditor = editor
    case .blackAndWhite:
        var mix = EditRecipe.BlackAndWhite()
        mix.isEnabled = true
        mix.red = 20
        r.blackAndWhite = mix
    case .lut:
        r.luts = [.init(digest: "first", name: "First"), .init(digest: "second", name: "Second")]
        item = .look(1)
    case .lookMatch:
        r.lookMatch = .init(name: "Ref", coefficients: [Float](repeating: 0.01, count: EditRecipe.LookMatch.coefficientCount))
    case .clarity:
        var clarity = EditRecipe.Clarity()
        clarity.clarity = 10
        clarity.method = .punch
        r.clarity = clarity
    case .dehaze:
        var dehaze = EditRecipe.Dehaze()
        dehaze.amount = 10
        r.dehaze = dehaze
    case .vignette:
        var vignette = EditRecipe.Vignette()
        vignette.amount = -20
        vignette.midpoint = 30
        r.vignette = vignette
    case .sharpening:
        var sharpening = EditRecipe.Sharpening()
        sharpening.amount = 100
        r.sharpening = sharpening
    case .noiseReduction:
        r.noiseReduction = .init(luminance: 0)
    case .grain:
        var grain = EditRecipe.Grain()
        grain.kind = .fine
        grain.amount = 20
        r.grain = grain
    case .purpleFringe:
        var fringe = EditRecipe.PurpleFringe()
        fringe.amount = 10
        r.purpleFringe = fringe
    case .moire:
        r.moire = .init(amount: 0)
    case .lens:
        var lens = EditRecipe.LensCorrection()
        lens.distortion = 10
        r.lens = lens
    case .keystone:
        var keystone = EditRecipe.Keystone()
        keystone.vertical = 10
        r.keystone = keystone
    case .layers:
        var adjustments = EditRecipe()
        var exposure = EditRecipe.Exposure()
        exposure.exposure = 0.5
        adjustments.exposure = exposure
        let layer = EditRecipe.Layer(name: "Sky", mask: .init(components: [.init(.full)]), adjustments: adjustments)
        r.layers = [layer]
        item = .layer(layer.id)
    case .smoothing:
        r.smoothing = .init(amount: 10)
    case .monochrome:
        var mono = EditRecipe.Monochrome()
        mono.structureShadows = 10
        r.monochrome = mono
    case .protection:
        r.protection = .init(shadows: 10)
    case .adaptiveTone:
        var adaptive = EditRecipe.AdaptiveTone()
        adaptive.dynamicBrightness = 10
        r.adaptiveTone = adaptive
    case .burnEdges:
        var burn = EditRecipe.BurnEdges()
        burn.left = .init(strength: 30)
        r.burnEdges = burn
    }
    return (r, item)
}

/// Every fixture at once, plus a value in every field Easy shows.
private func everything() -> EditRecipe {
    var r = EditRecipe()
    for tool in Tool.allCases {
        guard let (fixture, _) = fixture(tool) else { continue }
        r = r.applying(fixture, tools: [tool])
    }
    r.exposure?.exposure = 0.5
    r.exposure?.contrast = 10
    r.exposure?.saturation = -15
    r.highDynamicRange?.highlights = 30
    r.highDynamicRange?.shadows = 25
    r.levels?.rgb.outputBlack = 0.05
    r.whiteBalance = .init(temperature: 4800, tint: 6)
    var geometry = EditRecipe.Geometry()
    geometry.angle = 2
    geometry.quarterTurns = 1
    r.geometry = geometry
    r.luts?[0].intensity = 70
    r.clarity?.clarity = 20
    r.clarity?.structure = 15
    r.monochrome?.structure = 35
    r.monochrome?.toning = EditRecipe.Toning.Preset.sepia.toning
    r.grain?.amount = 25
    r.layers?.append(easySkinLayer())
    return r
}

/// The gates some controls need before they show in the picture.
private func gated() -> EditRecipe {
    var r = EditRecipe()
    var mix = EditRecipe.BlackAndWhite()
    mix.isEnabled = true
    r.blackAndWhite = mix
    var vignette = EditRecipe.Vignette()
    vignette.amount = -20
    r.vignette = vignette
    r = EasyEdit.settingGrain(20, in: r)
    var sharpening = EditRecipe.Sharpening()
    sharpening.amount = 100
    r.sharpening = sharpening
    var keystone = EditRecipe.Keystone()
    keystone.vertical = 10
    r.keystone = keystone
    return r
}

/// A recipe with `control` in use, from `gated()`; nil for a control that
/// never is (an action).
private func inUse(_ control: EasyEdit.Control, _ context: EasyEdit.Context) -> EditRecipe? {
    var r = gated()
    switch control {
    case .autoLight, .autoWhiteBalance, .cropPresets:
        return nil
    case .look:
        r.luts = [.init(digest: "first")]
    case .lookIntensity:
        r.luts = [.init(digest: "first", intensity: 40)]
    case .matchLook:
        r.lookMatch = .init(name: "Ref", coefficients: [Float](repeating: 0.01, count: EditRecipe.LookMatch.coefficientCount))
    case .matchStrength:
        r.lookMatch = .init(name: "Ref", strength: 45, coefficients: [Float](repeating: 0.01, count: EditRecipe.LookMatch.coefficientCount))
    case .blackAndWhite:
        return gated()
    case .splitHighlightHue, .splitHighlightSaturation:
        r.blackAndWhite?.highlightSaturation = 30
    case .splitShadowHue, .splitShadowSaturation:
        r.blackAndWhite?.shadowSaturation = 30
    case .toningPresets:
        var mono = EditRecipe.Monochrome()
        mono.toning = EditRecipe.Toning.Preset.sepia.toning
        r.monochrome = mono
    case .toningSilverHue, .toningSilverStrength, .toningPaperHue, .toningPaperStrength, .toningBalance:
        var mono = EditRecipe.Monochrome()
        mono.toning = EditRecipe.Toning(silverHue: 10, silverStrength: 33, paperHue: 90, paperStrength: 5)
        r.monochrome = mono
    case .toneCurve:
        var base = EditRecipe.BaseCharacteristics()
        base.toneCurve = .linear
        r.base = base
    case .logInterpretation:
        var base = EditRecipe.BaseCharacteristics()
        base.logInterpretation = .asRecorded
        r.base = base
    case .clarityMethod:
        var clarity = EditRecipe.Clarity()
        clarity.clarity = 20
        clarity.method = .punch
        r.clarity = clarity
    case .grainKind:
        r.grain?.kind = .harsh
    case .cropTool:
        var geometry = EditRecipe.Geometry()
        geometry.crop = .init(x: 0.1, y: 0.1, width: 0.5, height: 0.5)
        r.geometry = geometry
    case .rotateFlip:
        var geometry = EditRecipe.Geometry()
        geometry.quarterTurns = 1
        r.geometry = geometry
    case .skinSmoothing:
        r.layers = [easySkinLayer()]
    default:
        if let toggle = control.toggle {
            return toggle.set(!toggle.defaultValue, r)
        }
        guard let slider = control.slider(context) else { return nil }
        let candidates = [slider.range.upperBound, slider.range.lowerBound,
                          (slider.range.lowerBound + slider.range.upperBound) / 2]
        guard let value = candidates.first(where: { abs($0 - slider.defaultValue) > 1e-6 }) else { return nil }
        // Warmth past +100 mireds from a RAW's as-shot can clamp; a half step stays exact.
        r = slider.set(control == .warmth || control == .tint ? value / 2 : value, r)
    }
    return r
}

/// Anything Easy could show for this recipe: a control in use anywhere,
/// or a row item.
private func easyShowsSomething(_ recipe: EditRecipe, _ context: EasyEdit.Context) -> Bool {
    let r = recipe.normalized
    let controls = EasyEdit.Control.allCases.filter { $0.isAvailable(context) && $0.isInUse(r, context) }
    return !controls.isEmpty || !EasyEdit.unshowableItems(in: r, context).isEmpty
}

@Suite("Easy mode")
struct EasyEditTests {
    // MARK: The catalogue

    @Test("Every control has one place, and Fade two")
    func catalogue() {
        for control in EasyEdit.Control.allCases {
            let sections = EasyEdit.Section.allCases.filter { section in
                contexts.contains { EasyEdit.controls(in: section, $0).contains(control) }
            }
            #expect(sections.count == (control == .fade ? 2 : 1), "\(control)")
        }
        #expect(EasyEdit.Control.fade.section(monoSensor) == .light)
        #expect(EasyEdit.Control.fade.section(still) == .color)
    }

    @Test("Each kind has what draws it")
    func kinds() {
        for control in EasyEdit.Control.allCases {
            #expect((control.kind == .slider) == (control.slider(raw) != nil), "\(control)")
            #expect((control.kind == .toggle) == (control.toggle != nil), "\(control)")
        }
    }

    @Test("Every slider reads back what it writes")
    func slidersRoundTrip() throws {
        // Intensity is slot 1's: there has to be a look; finish strength needs a lookMatch.
        var base = gated()
        base.luts = [.init(digest: "first")]
        base.lookMatch = .init(name: "Ref", coefficients: [Float](repeating: 0.01, count: EditRecipe.LookMatch.coefficientCount))
        for control in EasyEdit.Control.allCases {
            for context in [still, raw] where control.isAvailable(context) {
                guard let slider = control.slider(context) else { continue }
                let range = slider.range
                for fraction in [0.25, 0.5, 0.75] {
                    var value = range.lowerBound + (range.upperBound - range.lowerBound) * fraction
                    if control == .warmth || control == .tint { value /= 2 }
                    let r = slider.set(value, base)
                    #expect(abs(slider.get(r) - value) < 1e-6, "\(control) \(value)")
                }
            }
        }
    }

    @Test("Every control that can be in use is, and its own reset takes it back")
    func inUseAndReset() throws {
        // Paired with another control: the hue shows while its saturation
        // does, a toning's sliders while the toning is custom.
        let paired: Set<EasyEdit.Control> = [.splitHighlightHue, .splitShadowHue, .toningSilverHue,
                                             .toningSilverStrength, .toningPaperHue, .toningPaperStrength,
                                             .toningBalance]
        for control in EasyEdit.Control.allCases {
            let context = control.isAvailable(raw) ? raw : clip
            guard let recipe = inUse(control, context) else { continue }
            #expect(control.isInUse(recipe.normalized, context), "\(control)")
            guard !paired.contains(control) else { continue }
            let reset = control.resetting(recipe, context)
            #expect(!control.isInUse(reset.normalized, context), "\(control)")
        }
        // The pairs: the saturation's reset takes the hue with it.
        let split = try #require(inUse(.splitHighlightSaturation, still))
        let cleared = EasyEdit.Control.splitHighlightSaturation.resetting(split, still)
        #expect(!EasyEdit.Control.splitHighlightHue.isInUse(cleared, still))
    }

    @Test("Actions are never in use")
    func actions() {
        for control in [EasyEdit.Control.autoLight, .autoWhiteBalance, .cropPresets] {
            #expect(!control.isInUse(everything(), raw))
        }
    }

    @Test("Nothing is lost: every tool's change shows in Easy, as a control or in the row")
    func nothingLost() {
        for tool in Tool.allCases {
            guard let (recipe, _) = fixture(tool) else { continue }
            let context = tool == .base || tool == .moire ? raw : still
            #expect(easyShowsSomething(recipe, context), "\(tool)")
        }
    }

    @Test("Tools covered by controls have at least one")
    func coverage() {
        for tool in Tool.allCases where EasyEdit.coverage(tool) != .row {
            #expect(EasyEdit.Control.allCases.contains { $0.tool == tool }, "\(tool)")
        }
    }

    // MARK: Layouts

    @Test("The default layout is the plan's, by picture")
    func defaults() {
        let colour = EasyEdit.defaultControls(EditRecipe(), still)
        #expect(colour.isSuperset(of: [.look, .lookIntensity, .blackAndWhite, .warmth, .tint, .autoWhiteBalance,
                                       .saturation, .fade, .exposure, .contrast, .highlights, .shadows, .autoLight,
                                       .clarity, .structure, .vignette, .grain, .cropPresets, .angle, .rotateFlip,
                                       .cropTool, .skinSmoothing]))
        #expect(!colour.contains(.toningPresets))
        #expect(!colour.contains(.whites))
        #expect(!colour.contains(.sharpening) && !colour.contains(.noiseLuminance))
        var bw = EditRecipe()
        var mix = EditRecipe.BlackAndWhite()
        mix.isEnabled = true
        bw.blackAndWhite = mix
        #expect(EasyEdit.defaultControls(bw, still).contains(.toningPresets))
        let mono = EasyEdit.defaultControls(EditRecipe(), monoSensor)
        #expect(mono.contains(.toningPresets) && mono.contains(.fade))
        #expect(mono.isDisjoint(with: [.look, .warmth, .tint, .saturation, .blackAndWhite, .autoWhiteBalance]))
        // No sharpening or noise reduction in any default.
        for context in contexts {
            let chosen = EasyEdit.chosenControls(EditRecipe(), context, .init())
            #expect(chosen.allSatisfy { $0.tool != .sharpening && $0.tool != .noiseReduction })
        }
    }

    @Test("A control in use that the layout lacks shows in its section, marked; at its default it goes")
    func revealed() {
        var r = EditRecipe()
        var hdr = EditRecipe.HighDynamicRange()
        hdr.whites = 25
        r.highDynamicRange = hdr
        let light = EasyEdit.shownControls(in: .light, r, still, .init())
        #expect(light.contains(.init(control: .whites, isRevealed: true)))
        #expect(light.contains(.init(control: .exposure, isRevealed: false)))
        // In drawing order: after Shadows.
        let order = light.map(\.control)
        #expect((order.firstIndex(of: .shadows) ?? 99) < (order.firstIndex(of: .whites) ?? -1))
        r = EasyEdit.Control.whites.resetting(r, still)
        #expect(!EasyEdit.shownControls(in: .light, r, still, .init()).contains { $0.control == .whites })
    }

    @Test("Kept stays; removed goes unless in use")
    func customised() throws {
        var layout = EasyEdit.Customization()
        layout.keep(.whites)
        layout.remove(.contrast)
        let quiet = EasyEdit.shownControls(in: .light, EditRecipe(), still, layout)
        #expect(quiet.contains(.init(control: .whites, isRevealed: false)))
        #expect(!quiet.contains { $0.control == .contrast })
        var busy = EditRecipe()
        var exposure = EditRecipe.Exposure()
        exposure.contrast = 20
        busy.exposure = exposure
        #expect(EasyEdit.shownControls(in: .light, busy, still, layout).contains(.init(control: .contrast, isRevealed: true)))
        // The Add menu offers what the layout lacks, revealed ones too.
        let addable = EasyEdit.addableControls(in: .light, busy, still, layout)
        #expect(addable.contains(.contrast) && addable.contains(.blacks))
        #expect(!addable.contains(.whites) && !addable.contains(.exposure))
        // Keeping it again undoes the removal.
        layout.keep(.contrast)
        #expect(layout.removed.isEmpty)
        // Stored, and read back; an unknown control is dropped, not the layout.
        let data = try JSONEncoder().encode(layout)
        #expect(try JSONDecoder().decode(EasyEdit.Customization.self, from: data) == layout)
        let future = Data(#"{"added":["whites","somethingNew"],"removed":[]}"#.utf8)
        #expect(try JSONDecoder().decode(EasyEdit.Customization.self, from: future).added == [.whites])
    }

    @Test("What a picture cannot take is neither shown nor offered")
    func unavailable() {
        var r = EditRecipe()
        var mono = EditRecipe.Monochrome()
        mono.structure = 40
        r.monochrome = mono
        var sharpening = EditRecipe.Sharpening()
        sharpening.amount = 100
        r.sharpening = sharpening
        #expect(!EasyEdit.shownControls(in: .effects, r, clip, .init()).contains { $0.control == .structure })
        #expect(!EasyEdit.shownControls(in: .effects, r, clip, .init()).contains { $0.control == .sharpening })
        #expect(!EasyEdit.addableControls(in: .effects, r, clip, .init()).contains(.sharpening))
        #expect(EasyEdit.shownControls(in: .color, EditRecipe(), monoSensor, .init()).filter {
            $0.control != .fade
        }.isEmpty)
        // A RAW decoder's switches are a RAW's.
        #expect(!EasyEdit.Control.highlightRecovery.isAvailable(still))
        #expect(EasyEdit.Control.highlightRecovery.isAvailable(raw))
        #expect(EasyEdit.Control.logInterpretation.isAvailable(clip) && !EasyEdit.Control.logInterpretation.isAvailable(raw))
    }

    @Test("A style reveals what it sets")
    func styleReveals() {
        // A B&W style's kind of recipe: protection, adaptive tone, structure by range.
        var style = EditRecipe()
        style.protection = .init(shadows: 20, highlights: 30)
        var adaptive = EditRecipe.AdaptiveTone()
        adaptive.softContrast = 15
        style.adaptiveTone = adaptive
        var mono = EditRecipe.Monochrome()
        mono.structureMidtones = 12
        style.monochrome = mono
        let r = EditRecipe().applyingStyle(style)
        let light = EasyEdit.shownControls(in: .light, r, raw, .init()).filter(\.isRevealed).map(\.control)
        #expect(light == [.softContrast, .protectionShadows, .protectionHighlights])
        let effects = EasyEdit.shownControls(in: .effects, r, raw, .init()).filter(\.isRevealed).map(\.control)
        #expect(effects == [.structureMidtones])
        #expect(EasyEdit.unshowableItems(in: r, raw).isEmpty)
    }

    // MARK: The row

    @Test("Only what has no Easy-sized control is in the row")
    func row() throws {
        let r = everything()
        let items = EasyEdit.unshowableItems(in: r, still)
        let sky = try #require(r.layers?.first { $0.name == "Sky" })
        #expect(items == [.tool(.levels), .tool(.curves), .tool(.colorBalance), .tool(.colorEditor), .look(1),
                          .tool(.smoothing), .tool(.burnEdges), .layer(sky.id)])
        // A clip has no layers, burn edges aside nothing it ignores.
        #expect(!EasyEdit.unshowableItems(in: r, clip).contains(.layer(sky.id)))
        #expect(!EasyEdit.unshowableItems(in: r, clip).contains(.tool(.smoothing)))
        // A monochrome sensor's file has no colour tools.
        let mono = EasyEdit.unshowableItems(in: r, monoSensor)
        #expect(!mono.contains(.tool(.colorBalance)) && !mono.contains(.tool(.colorEditor)))
    }

    @Test("The row's Reset clears the row and keeps every control")
    func rowReset() {
        for context in contexts {
            let before = everything().normalized
            let after = EasyEdit.resettingUnshowable(before, context)
            #expect(EasyEdit.unshowableItems(in: after, context).isEmpty, "\(context)")
            for control in EasyEdit.Control.allCases where control.isAvailable(context) {
                if let slider = control.slider(context) {
                    #expect(abs(slider.get(after) - slider.get(before)) < 1e-9, "\(control) \(context)")
                }
                if let toggle = control.toggle {
                    #expect(toggle.get(after) == toggle.get(before), "\(control) \(context)")
                }
            }
            #expect(after.luts?.first == before.luts?.first)
            #expect(after.geometry == before.geometry)
            #expect(after.layers?.filter(EasyEdit.isEasySkinLayer).count == 1)
        }
    }

    @Test("Easy's skin layer, and what makes it an ordinary layer")
    func skinLayer() {
        #expect(EasyEdit.isEasySkinLayer(easySkinLayer()))
        var texture = easySkinLayer()
        texture.adjustments.smoothing?.texture = 30
        #expect(!EasyEdit.isEasySkinLayer(texture))
        var evenTone = easySkinLayer()
        var editor = EditRecipe.ColorEditor()
        var skin = EditRecipe.ColorEditor.SkinTone()
        skin.uniformityHue = 20
        editor.skinTone = skin
        evenTone.adjustments.colorEditor = editor
        #expect(!EasyEdit.isEasySkinLayer(evenTone))
        var oneFace = easySkinLayer()
        oneFace.mask.components[0].shape = .face(.init(part: .skin, face: 1))
        #expect(!EasyEdit.isEasySkinLayer(oneFace))
        var faded = easySkinLayer()
        faded.opacity = 60
        #expect(!EasyEdit.isEasySkinLayer(faded))
        var feathered = easySkinLayer()
        feathered.mask.feather = 10
        #expect(!EasyEdit.isEasySkinLayer(feathered))
        var refined = easySkinLayer()
        refined.mask.components.append(.init(.full, mode: .subtract))
        #expect(!EasyEdit.isEasySkinLayer(refined))
        var renamed = easySkinLayer()
        renamed.name = "Skin"
        #expect(!EasyEdit.isEasySkinLayer(renamed))

        var r = EditRecipe()
        r.layers = [easySkinLayer()]
        #expect(EasyEdit.unshowableItems(in: r, still).isEmpty)
        r.layers = [texture]
        #expect(EasyEdit.unshowableItems(in: r, still) == [.layer(texture.id)])
        // Skin Smoothing's reset takes the smoothing, and an emptied layer with it.
        var easy = EditRecipe()
        easy.layers = [easySkinLayer()]
        #expect(EasyEdit.Control.skinSmoothing.resetting(easy, still).layers == nil)
        var kept = EditRecipe()
        kept.layers = [evenTone]
        #expect(EasyEdit.Control.skinSmoothing.resetting(kept, still).layers?.count == 1)
    }

    @Test("A preset toning is the presets' control; any other shows its sliders")
    func toning() {
        var r = EditRecipe()
        var mono = EditRecipe.Monochrome()
        mono.toning = EditRecipe.Toning.Preset.cyanotype.toning
        r.monochrome = mono
        #expect(!EasyEdit.Control.toningBalance.isInUse(r, still))
        #expect(EasyEdit.Control.toningPresets.isInUse(r, still))
        r.monochrome?.toning.balance += 5
        #expect(EasyEdit.Control.toningBalance.isInUse(r, still))
        #expect(EasyEdit.toningPreset(EditRecipe.Toning(silverHue: 10, silverStrength: 0, paperHue: 20, paperStrength: 0))
            == .neutral)
    }

    @Test("Grain is Easy's film grain until its shape is changed")
    func grain() {
        var r = EasyEdit.settingGrain(30, in: EditRecipe())
        #expect(r.grain?.kind == .film)
        #expect(!EasyEdit.Control.grainSize.isInUse(r, still))
        r.grain?.granularity = 70
        #expect(EasyEdit.Control.grainSize.isInUse(r, still))
        r.grain?.amount = 0
        #expect(!EasyEdit.Control.grainSize.isInUse(r, still))
        // A grain with no amount is a new grain: it starts as Easy's.
        var harsh = EditRecipe.Grain()
        harsh.kind = .harsh
        var started = EditRecipe()
        started.grain = harsh
        started = EasyEdit.settingGrain(20, in: started)
        var expected = EasyEdit.easyGrain
        expected.amount = 20
        #expect(started.grain == expected)
        // One with an amount keeps its shape.
        var kept = EasyEdit.settingGrain(10, in: started)
        kept.grain?.granularity = 80
        kept = EasyEdit.settingGrain(40, in: kept)
        #expect(kept.grain?.granularity == 80)
    }

    // MARK: Advanced's tools

    @Test("Advanced's tools have one tab each; other sections never go")
    func advancedTools() {
        let all = AdvancedTools.byTab.flatMap(\.tools)
        #expect(Set(all).count == all.count)
        #expect(Set(AdvancedTools.byTab.map(\.tab)) == Set(EasyEdit.Tab.allCases))
        #expect(AdvancedTools.tab(of: "curve") == .adjust)
        for fixed in ["mask", "layersPanel", "easy.light"] {
            #expect(AdvancedTools.tab(of: fixed) == nil)
            #expect(AdvancedTools.isShown(fixed, removed: [fixed], isInUse: false))
        }
        #expect(!AdvancedTools.isShown("curve", removed: ["curve"], isInUse: false))
        #expect(AdvancedTools.isShown("curve", removed: ["curve"], isInUse: true))
        #expect(AdvancedTools.isShown("curve", removed: [], isInUse: false))
    }

    // MARK: Mappings

    @Test("Warmth and Tint round-trip, on a still and on a RAW")
    func whiteBalanceRoundTrip() {
        for context in [still, raw, clip] {
            for w in stride(from: -100.0, through: 100, by: 12.5) {
                let r = EasyEdit.settingWarmth(w, in: EditRecipe(), context)
                #expect(abs(EasyEdit.warmth(in: r, context) - w) < 1e-6, "\(w)")
            }
            // Within the recipe's ±150 from either reference.
            for t in stride(from: -90.0, through: 90, by: 15) {
                let r = EasyEdit.settingTint(t, in: EditRecipe(), context)
                #expect(abs(EasyEdit.tint(in: r, context) - t) < 1e-9, "\(t)")
            }
        }
    }

    @Test("Warmth is in mireds from the reference, warmer to the right")
    func warmthScale() throws {
        let warm = EasyEdit.settingWarmth(20, in: EditRecipe(), still)
        let temperature = try #require(warm.whiteBalance?.temperature)
        #expect(abs(temperature - 1e6 / (1e6 / 6500 - 20)) < 1e-6)
        #expect(temperature > 6500)
        // On a RAW, from the camera's; the other half is filled as Advanced does.
        let rawWarm = EasyEdit.settingWarmth(-10, in: EditRecipe(), raw)
        #expect(rawWarm.whiteBalance?.tint == 8)
        #expect(try #require(rawWarm.whiteBalance?.temperature) < 5200)
        let rawTint = EasyEdit.settingTint(10, in: EditRecipe(), raw)
        #expect(rawTint.whiteBalance?.temperature == 5200)
        #expect(abs(try #require(rawTint.whiteBalance?.tint) - 23) < 1e-9)
    }

    @Test("Back at 0 the balance is as shot again")
    func whiteBalanceZeroIsAsShot() {
        for context in [still, raw] {
            var r = EasyEdit.settingWarmth(30, in: EditRecipe(), context)
            r = EasyEdit.settingWarmth(0, in: r, context)
            #expect(r.whiteBalance == nil, "\(context)")
            r = EasyEdit.settingTint(-20, in: r, context)
            r = EasyEdit.settingTint(0, in: r, context)
            #expect(r.whiteBalance == nil, "\(context)")
        }
    }

    @Test("A RAW with no camera values leaves the balance alone")
    func rawWithoutAsShot() {
        let unknown = EasyEdit.Context(isRAW: true)
        #expect(!EasyEdit.canSetWhiteBalance(unknown))
        #expect(EasyEdit.settingWarmth(30, in: EditRecipe(), unknown) == EditRecipe())
        #expect(EasyEdit.settingTint(30, in: EditRecipe(), unknown) == EditRecipe())
        #expect(EasyEdit.canSetWhiteBalance(raw))
        #expect(EasyEdit.canSetWhiteBalance(still))
    }

    @Test("Warmth past the recipe's range stops at its end, and reads back true")
    func warmthOutOfRange() throws {
        let hot = EasyEdit.Context(isRAW: true, asShot: .init(temperature: 12000, tint: 0))
        let r = EasyEdit.settingWarmth(100, in: EditRecipe(), hot)
        #expect(r.whiteBalance?.temperature == EditRecipe.WhiteBalance.temperatureRange.upperBound)
        // A value Advanced set beyond Easy's range shows its true number.
        var far = EditRecipe()
        far.whiteBalance = .init(temperature: 2000, tint: 0)
        #expect(EasyEdit.warmth(in: far, still) < -100)
    }

    @Test("Fade is levels' output black, 100 to the ceiling, and leaves the rest")
    func fade() {
        for f in stride(from: 0.0, through: 100, by: 5) {
            let r = EasyEdit.settingFade(f, in: EditRecipe())
            #expect(abs(EasyEdit.fade(in: r) - f) < 1e-9)
        }
        #expect(EasyEdit.settingFade(100, in: EditRecipe()).levels?.rgb.outputBlack == EasyEdit.fadeCeiling)
        #expect(EasyEdit.settingFade(0, in: EditRecipe()).levels == nil)
        var curve = EditRecipe()
        var levels = EditRecipe.Levels()
        levels.rgb.inputWhite = 0.9
        curve.levels = levels
        let faded = EasyEdit.settingFade(50, in: curve)
        #expect(faded.levels?.rgb.inputWhite == 0.9)
        #expect(EasyEdit.unshowableItems(in: faded, still) == [.tool(.levels)])
    }

    // MARK: Monochrome

    @Test("Three routes make a picture monochrome")
    func monochromeRoutes() {
        #expect(!EasyEdit.isMonochrome(EditRecipe(), still))
        #expect(EasyEdit.isMonochrome(EditRecipe(), monoSensor))
        var bw = EditRecipe()
        var mix = EditRecipe.BlackAndWhite()
        mix.isEnabled = true
        bw.blackAndWhite = mix
        #expect(EasyEdit.isMonochrome(bw, still))
        var toned = EditRecipe()
        var mono = EditRecipe.Monochrome()
        mono.toning = EditRecipe.Toning.Preset.sepia.toning
        toned.monochrome = mono
        #expect(EasyEdit.isMonochrome(toned, still))
        var structured = EditRecipe()
        var structure = EditRecipe.Monochrome()
        structure.structure = 50
        structured.monochrome = structure
        #expect(!EasyEdit.isMonochrome(structured, still))
    }

    // MARK: Crop presets

    @Test("Each chip's shape in both orientations; Original and 1:1 ignore the toggle")
    func cropPresets() {
        typealias P = EasyEdit.CropPreset
        #expect(P.original.aspect(portrait: true) == nil)
        #expect(P.square.aspect(portrait: true) == 1)
        #expect(P.square.aspect(portrait: false) == 1)
        #expect(P.fourFive.aspect(portrait: true) == 4.0 / 5)
        #expect(P.fourFive.aspect(portrait: false) == 5.0 / 4)
        #expect(P.threeFour.aspect(portrait: false) == 4.0 / 3)
        #expect(P.nineSixteen.aspect(portrait: false) == 16.0 / 9)
        #expect(P.twoThree.aspect(portrait: false) == 3.0 / 2)
        #expect(P.fourFive.ratio(portrait: true) == "4:5")
        #expect(P.fourFive.ratio(portrait: false) == "5:4")
        #expect(P.nineSixteen.ratio(portrait: false) == "16:9")
        #expect(P.square.ratio(portrait: false) == "1:1")
        #expect(P.original.ratio(portrait: false) == nil)
        #expect(!P.original.followsOrientation && !P.square.followsOrientation)
        #expect(P.allCases.filter(\.followsOrientation).count == 4)
    }

    @Test("The toggle starts at the frame's own orientation after quarter turns")
    func orientation() {
        let landscape = CGSize(width: 6000, height: 4000)
        #expect(!EasyEdit.isPortrait(landscape, quarterTurns: 0))
        #expect(EasyEdit.isPortrait(landscape, quarterTurns: 1))
        #expect(!EasyEdit.isPortrait(landscape, quarterTurns: 2))
        #expect(EasyEdit.isPortrait(CGSize(width: 4000, height: 6000), quarterTurns: 0))
        #expect(!EasyEdit.isPortrait(CGSize(width: 100, height: 100), quarterTurns: 0))
    }

    @Test("A preset crop is the largest centred rectangle of its shape")
    func centredCrop() {
        let size = CGSize(width: 6000, height: 4000)
        let square = EasyEdit.centredCrop(aspect: 1, size: size, geometry: .init())
        #expect(abs(square.height - 1) < 1e-12)
        #expect(abs(square.width - 4000.0 / 6000) < 1e-12)
        #expect(abs(square.x - (1 - square.width) / 2) < 1e-12)
        #expect(square.y == 0)
        // Turned a quarter, the frame is 4000 × 6000.
        var turned = EditRecipe.Geometry()
        turned.quarterTurns = 1
        let wide = EasyEdit.centredCrop(aspect: 16.0 / 9, size: size, geometry: turned)
        #expect(abs(wide.width - 1) < 1e-12)
        #expect(abs(wide.height * 6000 - 4000 * 9.0 / 16) < 1e-6)
        // Straightened, inside the clean area.
        var straightened = EditRecipe.Geometry()
        straightened.angle = 5
        let clean = GeometryMath.inscribed(angle: 5, size: size)
        let tilted = EasyEdit.centredCrop(aspect: 3.0 / 2, size: size, geometry: straightened)
        #expect(tilted.width <= clean.width + 1e-12 && tilted.height <= clean.height + 1e-12)
    }

    // MARK: Show

    @Test("Show lands on the tab and section Advanced keeps each item in")
    func places() {
        var r = EditRecipe()
        let portrait = easySkinLayer()
        var plain = easySkinLayer()
        plain.name = "Sky"
        r.layers = [portrait, plain]
        #expect(EasyEdit.place(of: .look(1), in: r) == .init(tab: .looks, section: "lutStack"))
        #expect(EasyEdit.place(of: .tool(.curves), in: r) == .init(tab: .adjust, section: "curve"))
        #expect(EasyEdit.place(of: .tool(.sharpening), in: r) == .init(tab: .detail, section: "sharpening"))
        #expect(EasyEdit.place(of: .tool(.keystone), in: r) == .init(tab: .geometry, section: "keystone"))
        #expect(EasyEdit.place(of: .tool(.monochrome), in: r) == .init(tab: .color, section: "tonalStructure"))
        #expect(EasyEdit.place(of: .layer(portrait.id), in: r).tab == .portrait)
        #expect(EasyEdit.place(of: .layer(plain.id), in: r).tab == .adjust)
    }

    // MARK: The E key

    @Test("The second E puts back exactly what the first found")
    func editKeyRoundTrip() {
        typealias S = EditFaceKey.State
        let starts = [S(isEditFace: false, isPanelShown: false), S(isEditFace: false, isPanelShown: true),
                      S(isEditFace: true, isPanelShown: false)]
        for start in starts {
            let first = EditFaceKey.press(start, remembered: nil)
            #expect(first.next == S(isEditFace: true, isPanelShown: true))
            let second = EditFaceKey.press(first.next, remembered: first.remember)
            #expect(second.next == start)
            #expect(second.remember == nil)
        }
    }

    @Test("E on an Edit face it did not open goes to Info, the panel staying open")
    func editKeyWithoutMemory() {
        typealias S = EditFaceKey.State
        let result = EditFaceKey.press(S(isEditFace: true, isPanelShown: true), remembered: nil)
        #expect(result.next == S(isEditFace: false, isPanelShown: true))
        #expect(result.remember == nil)
    }
}
