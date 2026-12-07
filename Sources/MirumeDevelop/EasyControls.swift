import Foundation
import MirumeCore

// Easy's controls as data (docs/EDIT-MODES-PLAN.md, "Decided 2026-11-30
// (late)"): every Easy-sized control there is, which section it lives in,
// what it reads and writes, when it is in use and how it resets. The Easy
// face draws whatever this says is shown, so a control in use is never
// hidden: one the layout lacks appears in its section, marked, until it is
// back at its default or kept.

extension EasyEdit {
    /// Easy's sections, top to bottom.
    public enum Section: String, CaseIterable, Sendable {
        case looks, light, color, effects, crop, portrait
    }

    /// The Advanced tool a control comes from, named above a run of them
    /// where the control's own label would be ambiguous (Tonality
    /// Protection's "Shadows").
    public enum Group: String, CaseIterable, Sendable {
        case blackAndWhite, splitTone, toning, adaptiveTone, protection, base, log, clarity, structure
        case vignette, grain, sharpening, noise, keystone, lens
    }

    /// What kind of view a control is.
    public enum Kind: Sendable {
        /// `slider(_:)` says everything.
        case slider
        /// `toggle` says everything.
        case toggle
        /// A choice among a few values, or a grid of them; the app draws it.
        case picker
        /// A button or a row of buttons; the app draws it.
        case action
        /// Drawn by the app from its own state (the skin layer).
        case custom
    }

    /// Every Easy-sized control. The raw values are stored (a customised
    /// layout), so a case is never renamed.
    public enum Control: String, CaseIterable, Sendable {
        // Looks
        case look, lookIntensity, matchLook, matchStrength, blackAndWhite
        case bwRed, bwYellow, bwGreen, bwCyan, bwBlue, bwMagenta
        case splitHighlightHue, splitHighlightSaturation, splitShadowHue, splitShadowSaturation
        case toningPresets, toningSilverHue, toningSilverStrength, toningPaperHue, toningPaperStrength, toningBalance
        // Light
        case autoLight, exposure, contrast, highlights, shadows, whites, blacks, brightness
        case dynamicBrightness, amplifyWhites, amplifyBlacks, softContrast
        case protectionShadows, protectionHighlights
        case toneCurve, highlightRecovery, highDynamicRange, logInterpretation
        // Color
        case autoWhiteBalance, warmth, tint, saturation, fade
        // Effects
        case clarity, clarityMethod, clarityStructure
        case structure, structureShadows, structureMidtones, structureHighlights, fineStructure
        case dehaze
        case vignette, vignetteMidpoint, vignetteRoundness, vignetteFeather, vignetteCenterX, vignetteCenterY
        case grain, grainKind, grainSize, grainHardness
        case sharpening, sharpeningRadius, sharpeningThreshold, sharpeningHalo
        case noiseLuminance, noiseColor, noiseDetail
        case purpleFringe, moire
        // Crop & Straighten
        case cropTool, cropPresets, angle, rotateFlip
        case keystoneVertical, keystoneHorizontal, keystoneAspect
        case lensDistortion, lensRedCyan, lensBlueYellow, lensFalloff, cameraLensCorrection
        // Portrait
        case skinSmoothing
    }

    /// Each section's controls in the order drawn. Fade is in two: under
    /// Light on a monochrome sensor's file (which has no Color section),
    /// under Color otherwise.
    static let order: [Section: [Control]] = [
        .looks: [
            .look, .lookIntensity, .matchLook, .matchStrength, .blackAndWhite,
            .bwRed, .bwYellow, .bwGreen, .bwCyan, .bwBlue, .bwMagenta,
            .splitHighlightHue, .splitHighlightSaturation, .splitShadowHue, .splitShadowSaturation,
            .toningPresets, .toningSilverHue, .toningSilverStrength, .toningPaperHue, .toningPaperStrength, .toningBalance,
        ],
        .light: [
            .autoLight, .exposure, .contrast, .highlights, .shadows, .fade, .whites, .blacks, .brightness,
            .dynamicBrightness, .amplifyWhites, .amplifyBlacks, .softContrast,
            .protectionShadows, .protectionHighlights,
            .toneCurve, .highlightRecovery, .highDynamicRange, .logInterpretation,
        ],
        .color: [.autoWhiteBalance, .warmth, .tint, .saturation, .fade],
        .effects: [
            .clarity, .clarityMethod, .clarityStructure,
            .structure, .structureShadows, .structureMidtones, .structureHighlights, .fineStructure,
            .dehaze,
            .vignette, .vignetteMidpoint, .vignetteRoundness, .vignetteFeather, .vignetteCenterX, .vignetteCenterY,
            .grain, .grainKind, .grainSize, .grainHardness,
            .sharpening, .sharpeningRadius, .sharpeningThreshold, .sharpeningHalo,
            .noiseLuminance, .noiseColor, .noiseDetail,
            .purpleFringe, .moire,
        ],
        .crop: [
            .cropTool, .cropPresets, .angle, .rotateFlip,
            .keystoneVertical, .keystoneHorizontal, .keystoneAspect,
            .lensDistortion, .lensRedCyan, .lensBlueYellow, .lensFalloff, .cameraLensCorrection,
        ],
        .portrait: [.skinSmoothing],
    ]

    /// A section's controls for this picture, in drawing order, available
    /// or not.
    public static func controls(in section: Section, _ context: Context) -> [Control] {
        (order[section] ?? []).filter { $0.section(context) == section }
    }

    // MARK: - Layouts

    /// The controls a layout starts with: the plan's set (docs/EDIT-MODES-PLAN.md).
    /// On a black-and-white picture the tonings join the looks; a monochrome
    /// sensor's file has the tonings instead of the looks and no colour.
    public static func defaultControls(_ recipe: EditRecipe, _ context: Context) -> Set<Control> {
        var controls: Set<Control> = [
            .autoLight, .exposure, .contrast, .highlights, .shadows,
            .clarity, .structure, .vignette, .grain,
            .cropTool, .cropPresets, .angle, .rotateFlip,
            .skinSmoothing, .fade,
        ]
        if context.isMonochromeSensor {
            controls.insert(.toningPresets)
        } else {
            controls.formUnion([.look, .lookIntensity, .matchLook, .matchStrength, .blackAndWhite, .autoWhiteBalance, .warmth, .tint, .saturation])
            if isMonochrome(recipe, context) { controls.insert(.toningPresets) }
        }
        return controls
    }

    /// The user's changes to a layout: controls kept on top of the
    /// defaults, and defaults taken away. Stored as the difference, so a
    /// control a later version adds to the defaults appears for everyone.
    public struct Customization: Hashable, Sendable, Codable {
        public var added: Set<Control> = []
        public var removed: Set<Control> = []

        public init(added: Set<Control> = [], removed: Set<Control> = []) {
            self.added = added
            self.removed = removed
        }

        public var isDefault: Bool { added.isEmpty && removed.isEmpty }

        /// "Keep in Easy": in the layout from now on, in use or not.
        public mutating func keep(_ control: Control) {
            added.insert(control)
            removed.remove(control)
        }

        /// The − button: out of the layout. In use, it is still shown.
        public mutating func remove(_ control: Control) {
            removed.insert(control)
            added.remove(control)
        }

        private enum CodingKeys: String, CodingKey { case added, removed }

        /// A control a later version stored and this one does not know is
        /// dropped, not the whole layout.
        public init(from decoder: any Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            added = Set((try c.decodeIfPresent([String].self, forKey: .added) ?? []).compactMap(Control.init(rawValue:)))
            removed = Set((try c.decodeIfPresent([String].self, forKey: .removed) ?? []).compactMap(Control.init(rawValue:)))
        }

        public func encode(to encoder: any Encoder) throws {
            var c = encoder.container(keyedBy: CodingKeys.self)
            try c.encode(added.map(\.rawValue).sorted(), forKey: .added)
            try c.encode(removed.map(\.rawValue).sorted(), forKey: .removed)
        }
    }

    /// The controls the layout has chosen for this picture: the defaults,
    /// plus what was kept, minus what was removed, of those it can use.
    public static func chosenControls(_ recipe: EditRecipe, _ context: Context,
                                      _ customization: Customization) -> Set<Control> {
        defaultControls(recipe, context).union(customization.added).subtracting(customization.removed)
            .filter { $0.isAvailable(context) }
    }

    /// One control as a section draws it.
    public struct Shown: Hashable, Sendable {
        public let control: Control
        /// Not in the layout, shown because it is in use: marked, with
        /// Keep in Easy and its own reset. It goes when it is back at its
        /// default.
        public let isRevealed: Bool

        public init(control: Control, isRevealed: Bool) {
            self.control = control
            self.isRevealed = isRevealed
        }
    }

    /// A section's controls for this recipe: the layout's, and every other
    /// control in use there, in drawing order.
    public static func shownControls(in section: Section, _ recipe: EditRecipe, _ context: Context,
                                     _ customization: Customization) -> [Shown] {
        let r = recipe.normalized
        let chosen = chosenControls(r, context, customization)
        return controls(in: section, context).compactMap { control in
            guard control.isAvailable(context) else { return nil }
            if chosen.contains(control) { return Shown(control: control, isRevealed: false) }
            if control.isInUse(r, context) { return Shown(control: control, isRevealed: true) }
            return nil
        }
    }

    /// What a section's "Add Control" menu offers: every control the picture
    /// can use that the layout does not have, revealed ones included.
    public static func addableControls(in section: Section, _ recipe: EditRecipe, _ context: Context,
                                       _ customization: Customization) -> [Control] {
        let chosen = chosenControls(recipe.normalized, context, customization)
        return controls(in: section, context).filter { $0.isAvailable(context) && !chosen.contains($0) }
    }
}

// MARK: - One control

extension EasyEdit.Control {
    public typealias Section = EasyEdit.Section
    public typealias Context = EasyEdit.Context

    /// A slider's range, default and mapping into the recipe.
    public struct Slider {
        public var range: ClosedRange<Double>
        /// Where double-click returns and the track's mark stands.
        public var defaultValue: Double
        public var precision: Int
        public var get: (EditRecipe) -> Double
        public var set: (Double, EditRecipe) -> EditRecipe
    }

    /// A switch's mapping into the recipe.
    public struct Switch {
        public var defaultValue: Bool
        public var get: (EditRecipe) -> Bool
        public var set: (Bool, EditRecipe) -> EditRecipe
    }

    public func section(_ context: Context) -> Section {
        if self == .fade { return context.isMonochromeSensor ? .light : .color }
        return EasyEdit.Section.allCases.first { EasyEdit.order[$0]?.contains(self) == true } ?? .effects
    }

    public var group: EasyEdit.Group? {
        switch self {
        case .bwRed, .bwYellow, .bwGreen, .bwCyan, .bwBlue, .bwMagenta: .blackAndWhite
        case .splitHighlightHue, .splitHighlightSaturation, .splitShadowHue, .splitShadowSaturation: .splitTone
        case .toningSilverHue, .toningSilverStrength, .toningPaperHue, .toningPaperStrength, .toningBalance: .toning
        case .dynamicBrightness, .amplifyWhites, .amplifyBlacks, .softContrast: .adaptiveTone
        case .protectionShadows, .protectionHighlights: .protection
        case .toneCurve, .highlightRecovery, .highDynamicRange: .base
        case .logInterpretation: .log
        case .clarityMethod, .clarityStructure: .clarity
        case .structureShadows, .structureMidtones, .structureHighlights, .fineStructure: .structure
        case .vignetteMidpoint, .vignetteRoundness, .vignetteFeather, .vignetteCenterX, .vignetteCenterY: .vignette
        case .grainKind, .grainSize, .grainHardness: .grain
        case .sharpening, .sharpeningRadius, .sharpeningThreshold, .sharpeningHalo: .sharpening
        case .noiseLuminance, .noiseColor, .noiseDetail: .noise
        case .keystoneVertical, .keystoneHorizontal, .keystoneAspect: .keystone
        case .lensDistortion, .lensRedCyan, .lensBlueYellow, .lensFalloff, .cameraLensCorrection: .lens
        default: nil
        }
    }

    /// The recipe group the control writes, for what the picture takes.
    public var tool: EditRecipe.Tool? {
        switch self {
        case .look, .lookIntensity: .lut
        case .matchLook, .matchStrength: .lookMatch
        case .blackAndWhite, .bwRed, .bwYellow, .bwGreen, .bwCyan, .bwBlue, .bwMagenta,
             .splitHighlightHue, .splitHighlightSaturation, .splitShadowHue, .splitShadowSaturation: .blackAndWhite
        case .toningPresets, .toningSilverHue, .toningSilverStrength, .toningPaperHue, .toningPaperStrength,
             .toningBalance, .structure, .structureShadows, .structureMidtones, .structureHighlights, .fineStructure: .monochrome
        case .autoLight: nil
        case .exposure, .contrast, .brightness, .saturation: .exposure
        case .highlights, .shadows, .whites, .blacks: .highDynamicRange
        case .dynamicBrightness, .amplifyWhites, .amplifyBlacks, .softContrast: .adaptiveTone
        case .protectionShadows, .protectionHighlights: .protection
        case .toneCurve, .highlightRecovery, .highDynamicRange, .logInterpretation, .cameraLensCorrection: .base
        case .autoWhiteBalance, .warmth, .tint: .whiteBalance
        case .fade: .levels
        case .clarity, .clarityMethod, .clarityStructure: .clarity
        case .dehaze: .dehaze
        case .vignette, .vignetteMidpoint, .vignetteRoundness, .vignetteFeather, .vignetteCenterX, .vignetteCenterY: .vignette
        case .grain, .grainKind, .grainSize, .grainHardness: .grain
        case .sharpening, .sharpeningRadius, .sharpeningThreshold, .sharpeningHalo: .sharpening
        case .noiseLuminance, .noiseColor, .noiseDetail: .noiseReduction
        case .purpleFringe: .purpleFringe
        case .moire: .moire
        case .cropTool, .cropPresets, .angle, .rotateFlip: .geometry
        case .keystoneVertical, .keystoneHorizontal, .keystoneAspect: .keystone
        case .lensDistortion, .lensRedCyan, .lensBlueYellow, .lensFalloff: .lens
        case .skinSmoothing: .layers
        }
    }

    public var kind: EasyEdit.Kind {
        switch self {
        case .blackAndWhite, .highlightRecovery, .highDynamicRange, .cameraLensCorrection: .toggle
        case .look, .toningPresets, .toneCurve, .logInterpretation, .clarityMethod, .grainKind, .cropPresets: .picker
        case .autoLight, .autoWhiteBalance, .cropTool, .rotateFlip: .action
        case .skinSmoothing, .matchLook: .custom
        default: .slider
        }
    }

    /// Whether the picture can use the control at all: what a clip or a
    /// monochrome sensor's file ignores is neither shown nor offered, as
    /// Advanced does not show it either.
    public func isAvailable(_ context: Context) -> Bool {
        if let tool, !EasyEdit.isCountable(tool, context) { return false }
        switch self {
        case .autoLight, .autoWhiteBalance, .clarityStructure, .matchLook:
            // Auto and Match a Look read a decoded still picture, which a clip has not;
            // a clip also drops clarity's structure (`videoSubset`).
            return !context.isVideo && (self != .matchLook || !context.isMonochromeSensor)
        case .toneCurve, .highlightRecovery, .highDynamicRange, .cameraLensCorrection, .moire:
            // The RAW decoder's.
            return context.isRAW && !context.isVideo
        case .logInterpretation:
            return context.isVideo
        case .saturation, .noiseColor:
            // No colour to saturate, no colour noise.
            return !context.isMonochromeSensor
        default:
            return true
        }
    }

    // MARK: Reading and writing

    private static func field<Group>(_ group: WritableKeyPath<EditRecipe, Group?>, _ fallback: Group,
                                     _ path: WritableKeyPath<Group, Double>, _ range: ClosedRange<Double>,
                                     default defaultValue: Double = 0, precision: Int = 0) -> Slider {
        Slider(range: range, defaultValue: defaultValue, precision: precision,
               get: { ($0[keyPath: group] ?? fallback)[keyPath: path] },
               set: { value, recipe in
                   var r = recipe
                   var current = r[keyPath: group] ?? fallback
                   current[keyPath: path] = value
                   r[keyPath: group] = current
                   return r
               })
    }

    /// A field whose nil means "the decoder's own": the slider stands at the
    /// decoder's value, and writing that value back stores nil.
    private static func decoderField(_ path: WritableKeyPath<EditRecipe.NoiseReduction, Double?>,
                                     default fallback: Double) -> Slider {
        Slider(range: 0...100, defaultValue: fallback, precision: 0,
               get: { $0.noiseReduction?[keyPath: path] ?? fallback },
               set: { value, recipe in
                   var r = recipe
                   var current = r.noiseReduction ?? .init()
                   current[keyPath: path] = abs(value - fallback) < 1e-9 ? nil : value
                   r.noiseReduction = current
                   return r
               })
    }

    /// The slider of a `.slider` control; nil for any other kind.
    public func slider(_ context: Context) -> Slider? {
        typealias R = EditRecipe
        let signed: ClosedRange<Double> = -100...100
        switch self {
        case .lookIntensity:
            return Slider(range: R.LUT.intensityRange, defaultValue: 100, precision: 0,
                          get: { $0.luts?.first?.intensity ?? 100 },
                          set: { value, recipe in
                              var r = recipe
                              guard var stack = r.luts, !stack.isEmpty else { return r }
                              stack[0].intensity = value
                              r.luts = stack
                              return r
                          })
        case .matchStrength:
            return Slider(range: R.LookMatch.strengthRange, defaultValue: 100, precision: 0,
                          get: { $0.lookMatch?.strength ?? 100 },
                          set: { value, recipe in
                              var r = recipe
                              guard r.lookMatch != nil else { return r }
                              r.lookMatch?.strength = value
                              return r
                          })
        case .bwRed: return Self.field(\.blackAndWhite, .init(), \.red, signed)
        case .bwYellow: return Self.field(\.blackAndWhite, .init(), \.yellow, signed)
        case .bwGreen: return Self.field(\.blackAndWhite, .init(), \.green, signed)
        case .bwCyan: return Self.field(\.blackAndWhite, .init(), \.cyan, signed)
        case .bwBlue: return Self.field(\.blackAndWhite, .init(), \.blue, signed)
        case .bwMagenta: return Self.field(\.blackAndWhite, .init(), \.magenta, signed)
        case .splitHighlightHue:
            return Self.field(\.blackAndWhite, .init(), \.highlightHue, 0...360, default: R.BlackAndWhite().highlightHue)
        case .splitHighlightSaturation: return Self.field(\.blackAndWhite, .init(), \.highlightSaturation, 0...100)
        case .splitShadowHue:
            return Self.field(\.blackAndWhite, .init(), \.shadowHue, 0...360, default: R.BlackAndWhite().shadowHue)
        case .splitShadowSaturation: return Self.field(\.blackAndWhite, .init(), \.shadowSaturation, 0...100)
        case .toningSilverHue:
            return Self.field(\.monochrome, .init(), \.toning.silverHue, 0...360, default: R.Toning().silverHue)
        case .toningSilverStrength: return Self.field(\.monochrome, .init(), \.toning.silverStrength, R.Toning.strengthRange)
        case .toningPaperHue:
            return Self.field(\.monochrome, .init(), \.toning.paperHue, 0...360, default: R.Toning().paperHue)
        case .toningPaperStrength: return Self.field(\.monochrome, .init(), \.toning.paperStrength, R.Toning.strengthRange)
        case .toningBalance: return Self.field(\.monochrome, .init(), \.toning.balance, R.Toning.balanceRange)
        case .exposure: return Self.field(\.exposure, .init(), \.exposure, R.Exposure.exposureRange, precision: 2)
        case .contrast: return Self.field(\.exposure, .init(), \.contrast, signed)
        case .highlights:
            // Right is brighter, as in Advanced: the recipe keeps its own
            // sign (positive recovers) and the slider shows it flipped.
            return Slider(range: signed, defaultValue: 0, precision: 0,
                          get: { recipe in
                              let value = recipe.highDynamicRange?.highlights ?? 0
                              return value == 0 ? 0 : -value
                          },
                          set: { value, recipe in
                              var r = recipe
                              var hdr = r.highDynamicRange ?? .init()
                              hdr.highlights = value == 0 ? 0 : -value
                              r.highDynamicRange = hdr
                              return r
                          })
        case .shadows: return Self.field(\.highDynamicRange, .init(), \.shadows, signed)
        case .whites: return Self.field(\.highDynamicRange, .init(), \.whites, signed)
        case .blacks: return Self.field(\.highDynamicRange, .init(), \.blacks, signed)
        case .brightness: return Self.field(\.exposure, .init(), \.brightness, signed)
        case .dynamicBrightness: return Self.field(\.adaptiveTone, .init(), \.dynamicBrightness, R.AdaptiveTone.signedRange)
        case .amplifyWhites: return Self.field(\.adaptiveTone, .init(), \.amplifyWhites, R.AdaptiveTone.amountRange)
        case .amplifyBlacks: return Self.field(\.adaptiveTone, .init(), \.amplifyBlacks, R.AdaptiveTone.amountRange)
        case .softContrast: return Self.field(\.adaptiveTone, .init(), \.softContrast, R.AdaptiveTone.signedRange)
        case .protectionShadows: return Self.field(\.protection, .init(), \.shadows, R.TonalityProtection.range)
        case .protectionHighlights: return Self.field(\.protection, .init(), \.highlights, R.TonalityProtection.range)
        case .warmth:
            return Slider(range: EasyEdit.warmthRange, defaultValue: 0, precision: 0,
                          get: { EasyEdit.warmth(in: $0, context) },
                          set: { EasyEdit.settingWarmth($0, in: $1, context) })
        case .tint:
            return Slider(range: EasyEdit.tintRange, defaultValue: 0, precision: 0,
                          get: { EasyEdit.tint(in: $0, context) },
                          set: { EasyEdit.settingTint($0, in: $1, context) })
        case .saturation: return Self.field(\.exposure, .init(), \.saturation, signed)
        case .fade:
            return Slider(range: EasyEdit.fadeRange, defaultValue: 0, precision: 0,
                          get: { EasyEdit.fade(in: $0) },
                          set: { EasyEdit.settingFade($0, in: $1) })
        case .clarity: return Self.field(\.clarity, .init(), \.clarity, signed)
        case .clarityStructure: return Self.field(\.clarity, .init(), \.structure, signed)
        case .structure: return Self.field(\.monochrome, .init(), \.structure, R.Monochrome.structureRange)
        case .structureShadows: return Self.field(\.monochrome, .init(), \.structureShadows, R.Monochrome.structureRange)
        case .structureMidtones: return Self.field(\.monochrome, .init(), \.structureMidtones, R.Monochrome.structureRange)
        case .structureHighlights:
            return Self.field(\.monochrome, .init(), \.structureHighlights, R.Monochrome.structureRange)
        case .fineStructure: return Self.field(\.monochrome, .init(), \.fineStructure, R.Monochrome.structureRange)
        case .dehaze: return Self.field(\.dehaze, .init(), \.amount, signed)
        case .vignette: return Self.field(\.vignette, .init(), \.amount, signed)
        case .vignetteMidpoint:
            return Self.field(\.vignette, .init(), \.midpoint, 0...100, default: R.Vignette().midpoint)
        case .vignetteRoundness: return Self.field(\.vignette, .init(), \.roundness, signed)
        case .vignetteFeather: return Self.field(\.vignette, .init(), \.feather, 0...100, default: R.Vignette().feather)
        case .vignetteCenterX: return Self.field(\.vignette, .init(), \.centerX, R.Vignette.centerRange)
        case .vignetteCenterY: return Self.field(\.vignette, .init(), \.centerY, R.Vignette.centerRange)
        case .grain:
            return Slider(range: 0...100, defaultValue: 0, precision: 0,
                          get: { $0.grain?.amount ?? 0 },
                          set: { EasyEdit.settingGrain($0, in: $1) })
        case .grainSize:
            return Self.field(\.grain, EasyEdit.easyGrain, \.granularity, 0...100, default: EasyEdit.easyGrain.granularity)
        case .grainHardness: return Self.field(\.grain, EasyEdit.easyGrain, \.hardness, signed)
        case .sharpening: return Self.field(\.sharpening, .init(), \.amount, R.Sharpening.amountRange)
        case .sharpeningRadius:
            return Self.field(\.sharpening, .init(), \.radius, R.Sharpening.radiusRange,
                              default: R.Sharpening().radius, precision: 1)
        case .sharpeningThreshold:
            return Self.field(\.sharpening, .init(), \.threshold, R.Sharpening.thresholdRange,
                              default: R.Sharpening().threshold, precision: 1)
        case .sharpeningHalo: return Self.field(\.sharpening, .init(), \.haloSuppression, 0...100)
        case .noiseLuminance: return Self.decoderField(\.luminance, default: context.decoderNoise?.luminance ?? 0)
        case .noiseColor: return Self.decoderField(\.color, default: context.decoderNoise?.color ?? 0)
        case .noiseDetail: return Self.decoderField(\.detail, default: context.decoderNoise?.detail ?? 0)
        case .purpleFringe: return Self.field(\.purpleFringe, .init(), \.amount, 0...100)
        case .moire:
            let fallback = context.decoderMoire ?? 0
            return Slider(range: 0...100, defaultValue: fallback, precision: 0,
                          get: { $0.moire?.amount ?? fallback },
                          set: { value, recipe in
                              var r = recipe
                              // The decoder's default back is nil: "leave it to the decoder".
                              r.moire = abs(value - fallback) < 1e-9 ? nil : .init(amount: value)
                              return r
                          })
        case .angle: return Self.field(\.geometry, .init(), \.angle, -45...45, precision: 1)
        case .keystoneVertical: return Self.field(\.keystone, .init(), \.vertical, signed)
        case .keystoneHorizontal: return Self.field(\.keystone, .init(), \.horizontal, signed)
        case .keystoneAspect: return Self.field(\.keystone, .init(), \.aspect, 0...100, default: R.Keystone().aspect)
        case .lensDistortion: return Self.field(\.lens, .init(), \.distortion, signed)
        case .lensRedCyan: return Self.field(\.lens, .init(), \.redCyan, signed)
        case .lensBlueYellow: return Self.field(\.lens, .init(), \.blueYellow, signed)
        case .lensFalloff: return Self.field(\.lens, .init(), \.lightFalloff, signed)
        case .look, .matchLook, .blackAndWhite, .toningPresets, .autoLight, .toneCurve, .highlightRecovery, .highDynamicRange,
             .logInterpretation, .autoWhiteBalance, .clarityMethod, .grainKind, .cropTool, .cropPresets, .rotateFlip,
             .cameraLensCorrection, .skinSmoothing:
            return nil
        }
    }

    private static func baseSwitch(_ path: WritableKeyPath<EditRecipe.BaseCharacteristics, Bool>) -> Switch {
        let fallback = EditRecipe.BaseCharacteristics()[keyPath: path]
        return Switch(defaultValue: fallback,
                      get: { ($0.base ?? .init())[keyPath: path] },
                      set: { value, recipe in
                          var r = recipe
                          var base = r.base ?? .init()
                          base[keyPath: path] = value
                          r.base = base
                          return r
                      })
    }

    /// The switch of a `.toggle` control; nil for any other kind.
    public var toggle: Switch? {
        switch self {
        case .blackAndWhite:
            return Switch(defaultValue: false,
                          get: { $0.blackAndWhite?.isEnabled ?? false },
                          set: { value, recipe in
                              var r = recipe
                              var mix = r.blackAndWhite ?? .init()
                              mix.isEnabled = value
                              r.blackAndWhite = mix
                              return r
                          })
        case .highlightRecovery: return Self.baseSwitch(\.highlightRecovery)
        case .highDynamicRange: return Self.baseSwitch(\.highDynamicRange)
        case .cameraLensCorrection: return Self.baseSwitch(\.vendorLensCorrection)
        default: return nil
        }
    }

    // MARK: In use, and back

    /// Whether the control's value is not its default and shows in the
    /// picture. A shape is in use only while its amount is (a vignette's
    /// midpoint with no vignette changes nothing), the B&W mix only while
    /// B&W is on, a toning's sliders only for a toning that is no preset.
    public func isInUse(_ recipe: EditRecipe, _ context: Context) -> Bool {
        let r = recipe
        let mix = r.blackAndWhite ?? .init()
        let vignetteOn = (r.vignette?.amount ?? 0) != 0
        let grainOn = (r.grain?.amount ?? 0) > 0
        let sharpeningOn = (r.sharpening?.amount ?? 0) != 0
        let toning = r.monochrome?.toning ?? .init()
        switch self {
        case .look:
            return !(r.luts ?? []).isEmpty
        case .matchLook:
            return r.lookMatch != nil
        case .bwRed, .bwYellow, .bwGreen, .bwCyan, .bwBlue, .bwMagenta:
            return mix.isEnabled && differs(r, context)
        case .splitHighlightHue, .splitHighlightSaturation:
            return mix.isEnabled && mix.highlightSaturation > 0
        case .splitShadowHue, .splitShadowSaturation:
            return mix.isEnabled && mix.shadowSaturation > 0
        case .toningPresets:
            return !toning.isIdentity
        case .toningSilverHue, .toningSilverStrength, .toningPaperHue, .toningPaperStrength, .toningBalance:
            return EasyEdit.toningPreset(toning) == nil
        case .autoLight, .autoWhiteBalance, .cropPresets:
            return false
        case .toneCurve:
            return (r.base?.toneCurve ?? .auto) != .auto
        case .logInterpretation:
            return (r.base?.logInterpretation ?? .automatic) != .automatic
        case .clarityMethod:
            return (r.clarity?.method ?? .natural) != .natural && (r.clarity?.clarity ?? 0) != 0
        case .vignetteMidpoint, .vignetteRoundness, .vignetteFeather, .vignetteCenterX, .vignetteCenterY:
            return vignetteOn && differs(r, context)
        case .grainKind:
            return grainOn && r.grain?.kind != EasyEdit.easyGrain.kind
        case .grainSize, .grainHardness:
            return grainOn && differs(r, context)
        case .sharpeningRadius, .sharpeningThreshold, .sharpeningHalo:
            return sharpeningOn && differs(r, context)
        case .noiseLuminance:
            return r.noiseReduction?.luminance != nil
        case .noiseColor:
            return r.noiseReduction?.color != nil
        case .noiseDetail:
            return r.noiseReduction?.detail != nil
        case .moire:
            return r.moire?.amount != nil
        case .keystoneAspect:
            return !(r.keystone?.isIdentity ?? true) && differs(r, context)
        case .cropTool:
            return r.geometry?.crop != nil
        case .rotateFlip:
            let geometry = r.geometry ?? .init()
            return geometry.quarterTurns != 0 || geometry.flipHorizontal || geometry.flipVertical
        case .skinSmoothing:
            return (r.layers ?? []).contains { EasyEdit.isSkinLayer($0) && ($0.adjustments.smoothing?.amount ?? 0) > 0 }
        default:
            return differs(r, context)
        }
    }

    /// A slider or switch away from its default.
    private func differs(_ recipe: EditRecipe, _ context: Context) -> Bool {
        if let slider = slider(context) { return abs(slider.get(recipe) - slider.defaultValue) > 1e-9 }
        if let toggle { return toggle.get(recipe) != toggle.defaultValue }
        return false
    }

    /// The control's own reset: its value back to the default, nothing else.
    public func resetting(_ recipe: EditRecipe, _ context: Context) -> EditRecipe {
        var r = recipe
        switch self {
        case .look:
            // Slot 1 goes; a look stacked after it moves up, as None does.
            guard var stack = r.luts, !stack.isEmpty else { return r }
            stack.removeFirst()
            r.luts = stack.isEmpty ? nil : stack
        case .matchLook:
            r.lookMatch = nil
        case .toningPresets:
            r.monochrome?.toning = .init()
        case .toneCurve:
            r.base?.toneCurve = .auto
        case .logInterpretation:
            r.base?.logInterpretation = .automatic
        case .clarityMethod:
            r.clarity?.method = .natural
        case .grainKind:
            r.grain?.kind = EasyEdit.easyGrain.kind
        case .noiseLuminance:
            r.noiseReduction?.luminance = nil
        case .noiseColor:
            r.noiseReduction?.color = nil
        case .noiseDetail:
            r.noiseReduction?.detail = nil
        case .moire:
            r.moire = nil
        case .cropTool, .cropPresets:
            r.geometry?.crop = nil
        case .rotateFlip:
            // The crop is drawn in the turned frame: it goes with the turn.
            r.geometry?.quarterTurns = 0
            r.geometry?.flipHorizontal = false
            r.geometry?.flipVertical = false
            r.geometry?.crop = nil
        case .skinSmoothing:
            guard let stack = r.layers else { return r }
            let kept = stack.compactMap { layer -> EditRecipe.Layer? in
                guard EasyEdit.isSkinLayer(layer) else { return layer }
                var layer = layer
                layer.adjustments.smoothing = nil
                return layer.retouch == nil && layer.adjustments.layerAdjustments.isIdentity ? nil : layer
            }
            r.layers = kept.isEmpty ? nil : kept
        case .autoLight, .autoWhiteBalance:
            break
        default:
            if let slider = slider(context) {
                r = slider.set(slider.defaultValue, r)
            } else if let toggle {
                r = toggle.set(toggle.defaultValue, r)
            }
        }
        return r
    }
}

// MARK: - Advanced's tools

/// Advanced's tools by tab, by their `ToolSection` ids: what its layout
/// can take away and give back. Its unit is the tool, not the slider: its
/// tools are editors (a curve, wheels, levels) that do not come apart.
public enum AdvancedTools {
    public static let byTab: [(tab: EasyEdit.Tab, tools: [String])] = [
        (.base, ["base", "logInterpretation", "styles", "monochromeStyles"]),
        (.geometry, ["rotation", "crop", "keystone", "lens"]),
        (.adjust, ["wb", "exposure", "hdr", "adaptiveTone", "levels", "curve", "protection",
                   "clarity", "dehaze", "vignette", "burnEdges"]),
        (.color, ["colorBalance", "colorEditor", "blackAndWhite", "tonalStructure", "toning"]),
        (.looks, ["matchLook", "lutStack", "lutLibrary"]),
        (.portrait, ["portraitFaces", "portraitBlemishes", "portraitSkin", "portraitEyes", "portraitIrises",
                     "portraitTeeth", "portraitLips"]),
        (.detail, ["sharpening", "noiseReduction", "grain", "moire", "purpleFringe"]),
    ]

    public static func tools(in tab: EasyEdit.Tab) -> [String] {
        byTab.first { $0.tab == tab }?.tools ?? []
    }

    /// The tab a tool is on; nil for a section that is no tool of a tab
    /// (Layers & Masks, a layer's mask, Easy's sections), which never goes.
    public static func tab(of tool: String) -> EasyEdit.Tab? {
        byTab.first { $0.tools.contains(tool) }?.tab
    }

    /// Whether a removed tool is drawn: only while it is in use (a style
    /// set it, a paste, a snapshot), or while the layout is being edited
    /// with the tool still in it.
    public static func isShown(_ tool: String, removed: Set<String>, isInUse: Bool) -> Bool {
        tab(of: tool) == nil || !removed.contains(tool) || isInUse
    }
}
