import CryptoKit
import Foundation

/// A version's non-destructive edit: everything the develop engine needs to
/// turn the untouched source into what the user sees.
///
/// Edits are display-time GPU work (PLAN.md, "Develop"); this value is the
/// whole of what is stored, in `library.sqlite`, never beside the media.
///
/// Every tool is an optional group, and nil means "untouched", never "zero".
/// That one rule makes copy/paste by group, styles, sync and forward
/// compatibility the same operation: a recipe written by a later version
/// decodes here with its unknown tools dropped, and an older one decodes with
/// the newer tools nil. A group that is present but equal to its default is
/// normalised away by `normalized`, so "touched, then reset" and "never
/// touched" hash the same and share one cached render.
public struct EditRecipe: Sendable, Hashable, Codable {
    /// Bumped when a tool's meaning changes in a way old values must be
    /// migrated for. Not bumped for new tools.
    public static let currentSchema = 1

    public var schema: Int = EditRecipe.currentSchema

    public var base: BaseCharacteristics?
    public var whiteBalance: WhiteBalance?
    public var exposure: Exposure?
    public var highDynamicRange: HighDynamicRange?
    public var levels: Levels?
    public var curves: Curves?
    public var geometry: Geometry?
    public var colorBalance: ColorBalance?
    public var colorEditor: ColorEditor?
    public var blackAndWhite: BlackAndWhite?
    /// LUTs applied as a look, in order, the last colour stage (see
    /// `EditRecipe+LUT`). At most `LUT.maxStack` after `normalized`.
    public var luts: [LUT]?
    /// Smooth 3D colour residual from Match a Look (see `EditRecipe+LookMatch`).
    public var lookMatch: LookMatch?
    /// Reference provenance for Match a Look, persisted across restarts for all
    /// three Takes (including `.balancedEdit`).
    public var lookMatchProvenance: LookMatchProvenance?
    public var clarity: Clarity?
    public var dehaze: Dehaze?
    public var vignette: Vignette?
    public var sharpening: Sharpening?
    public var noiseReduction: NoiseReduction?
    public var grain: Grain?
    public var purpleFringe: PurpleFringe?
    public var moire: Moire?
    public var lens: LensCorrection?
    public var keystone: Keystone?
    /// Local adjustments, applied in order over the base edit.
    public var layers: [Layer]?
    /// Skin smoothing; meaningful inside a layer (portrait retouching).
    public var smoothing: Smoothing?
    /// Structure by tonal range and toning (see `EditRecipe+Monochrome`).
    public var monochrome: Monochrome?
    /// A toe and a shoulder at the ends of the scale (see `EditRecipe+Protection`).
    public var protection: TonalityProtection?
    /// Tone by surroundings (see `EditRecipe+AdaptiveTone`).
    public var adaptiveTone: AdaptiveTone?
    /// The print darkened from its borders (see `EditRecipe+Detail`).
    public var burnEdges: BurnEdges?

    public init() {}

    /// True when nothing would change the picture.
    public var isIdentity: Bool { normalized == EditRecipe() }

    /// The same edit with every group that equals its default removed.
    public var normalized: EditRecipe {
        var copy = self
        copy.schema = Self.currentSchema
        if copy.base == BaseCharacteristics() { copy.base = nil }
        if copy.whiteBalance == WhiteBalance() { copy.whiteBalance = nil }
        if copy.exposure == Exposure() { copy.exposure = nil }
        if copy.highDynamicRange == HighDynamicRange() { copy.highDynamicRange = nil }
        if let levels = copy.levels, levels.isIdentity { copy.levels = nil }
        if let curves = copy.curves, curves.isIdentity { copy.curves = nil }
        if copy.geometry == Geometry() { copy.geometry = nil }
        if let balance = copy.colorBalance, balance.isIdentity { copy.colorBalance = nil }
        if var editor = copy.colorEditor {
            editor.bands = editor.bands.filter { !$0.value.isIdentity }
            if editor.skinTone == EditRecipe.ColorEditor.SkinTone() { editor.skinTone = nil }
            copy.colorEditor = editor == ColorEditor() ? nil : editor
        }
        // Off but mixed is kept: switching it back on returns the mix.
        if copy.blackAndWhite == BlackAndWhite() { copy.blackAndWhite = nil }
        // A LUT entry that never named a cube is nothing; a disabled one is
        // kept — re-enabling it should return the look. The stack is capped
        // here, so a recipe can never carry more than the engine applies.
        if let luts = copy.luts {
            let kept = Array(luts.filter { !$0.digest.isEmpty }.prefix(LUT.maxStack))
            copy.luts = kept.isEmpty ? nil : kept
        }
        if let lookMatch = copy.lookMatch, lookMatch.isIdentity { copy.lookMatch = nil }
        // Detail and optics: dropped only at their defaults, so a radius or a
        // grain size survives its amount going back to zero.
        if copy.clarity == Clarity() { copy.clarity = nil }
        if copy.dehaze == Dehaze() { copy.dehaze = nil }
        if copy.vignette == Vignette() { copy.vignette = nil }
        if copy.sharpening == Sharpening() { copy.sharpening = nil }
        if copy.noiseReduction == NoiseReduction() { copy.noiseReduction = nil }
        if copy.grain == Grain() { copy.grain = nil }
        if copy.purpleFringe == PurpleFringe() { copy.purpleFringe = nil }
        if copy.moire == Moire() { copy.moire = nil }
        if copy.lens == LensCorrection() { copy.lens = nil }
        if copy.keystone == Keystone() { copy.keystone = nil }
        if copy.smoothing == Smoothing() { copy.smoothing = nil }
        // Hues with no strength are kept only beside something that shows.
        if let monochrome = copy.monochrome, monochrome.isIdentity { copy.monochrome = nil }
        if let protection = copy.protection, protection.isIdentity { copy.protection = nil }
        if let burn = copy.burnEdges, burn.isIdentity { copy.burnEdges = nil }
        if let adaptive = copy.adaptiveTone, adaptive.isIdentity { copy.adaptiveTone = nil }
        // A layer keeps only what a layer can do; an empty list is none.
        if let layers = copy.layers {
            let kept = layers.map { layer -> Layer in
                var layer = layer
                layer.adjustments = layer.adjustments.layerAdjustments
                return layer
            }
            copy.layers = kept.isEmpty ? nil : kept
        }
        // Provenance alone never marks an otherwise unedited photo as edited.
        if copy.lookMatchProvenance != nil {
            var withoutProvenance = copy
            withoutProvenance.lookMatchProvenance = nil
            if withoutProvenance == EditRecipe() {
                copy.lookMatchProvenance = nil
            }
        }
        return copy
    }

    /// The stored form: canonical JSON of the normalised recipe.
    public func encoded() throws -> Data {
        try Self.encoder.encode(normalized)
    }

    public static func decode(_ data: Data) throws -> EditRecipe {
        try JSONDecoder().decode(EditRecipe.self, from: data)
    }

    /// Stable across launches and machines: SHA-256 of the canonical encoding,
    /// hex. Cache keys for edited renders are built from it (non-visual
    /// provenance excluded so saving a look to the library does not bust renders).
    public var contentHash: String {
        var visual = normalized
        visual.lookMatchProvenance = nil
        let data = (try? Self.encoder.encode(visual)) ?? Data()
        return SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
    }

    private static let encoder: JSONEncoder = {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        return encoder
    }()
}

// MARK: - Tool groups

extension EditRecipe {
    /// What the RAW decoder does before any tool: Capture One's "Base
    /// characteristics". Ignored for non-RAW sources.
    public struct BaseCharacteristics: Sendable, Hashable, Codable {
        public enum ToneCurve: String, Sendable, Hashable, Codable, CaseIterable {
            /// The decoder's own global tone curve (`boostAmount` 1).
            case auto
            /// Scene-linear response (`boostAmount` 0), Capture One's
            /// "Linear Response". The starting point for flat, gradeable work.
            case linear
        }

        /// What a log clip is edited from: its correction to Rec.709, or
        /// the flat log signal as recorded, for grading from scratch.
        /// Automatic follows the viewer's own log-correction switch. Clips
        /// only, and only log ones; an export bakes in what was shown.
        public enum LogInterpretation: String, Sendable, Hashable, Codable, CaseIterable {
            case automatic
            case corrected
            case asRecorded
        }

        public var toneCurve: ToneCurve = .auto
        /// Apple's highlight recovery, where the decoder supports it.
        public var highlightRecovery = true
        /// The camera maker's embedded lens correction, where present.
        public var vendorLensCorrection = true
        public var logInterpretation: LogInterpretation = .automatic
        /// Ask the RAW decoder for extended range: values above 1 survive
        /// where the tone curve would clip highlights (the decoder's
        /// `extendedDynamicRangeAmount`). Off by default; for HDR export and
        /// an EDR display. Stills and clips ignore it.
        public var highDynamicRange = false

        public init() {}
    }

    /// Nil temperature and tint mean "as shot".
    public struct WhiteBalance: Sendable, Hashable, Codable {
        /// Kelvin, 2000–50000 (the RAW decoder's range).
        public var temperature: Double?
        /// −150…150, green to magenta.
        public var tint: Double?

        public init(temperature: Double? = nil, tint: Double? = nil) {
            self.temperature = temperature
            self.tint = tint
        }

        public static let temperatureRange: ClosedRange<Double> = 2000...50000
        public static let tintRange: ClosedRange<Double> = -150...150
    }

    /// Capture One's Exposure tool.
    public struct Exposure: Sendable, Hashable, Codable {
        /// Stops, −4…+4.
        public var exposure: Double = 0
        /// −100…100 each.
        public var contrast: Double = 0
        public var brightness: Double = 0
        public var saturation: Double = 0

        public init() {}

        public static let exposureRange: ClosedRange<Double> = -4...4
    }

    /// Capture One's HDR tool. −100…100 each; positive highlights darken
    /// them (recovery), positive shadows lift them.
    public struct HighDynamicRange: Sendable, Hashable, Codable {
        public var highlights: Double = 0
        public var shadows: Double = 0
        public var whites: Double = 0
        public var blacks: Double = 0

        public init() {}
    }

    /// Black point, white point and midtone per channel, on display-referred
    /// values 0…1.
    public struct Levels: Sendable, Hashable, Codable {
        public struct Channel: Sendable, Hashable, Codable {
            public var inputBlack: Double = 0
            public var inputWhite: Double = 1
            /// Gamma applied between the input points; 1 is neutral.
            public var midtone: Double = 1
            public var outputBlack: Double = 0
            public var outputWhite: Double = 1

            public init() {}

            public var isIdentity: Bool { self == Channel() }
        }

        public var rgb = Channel()
        public var red = Channel()
        public var green = Channel()
        public var blue = Channel()

        public init() {}

        public var isIdentity: Bool {
            rgb.isIdentity && red.isIdentity && green.isIdentity && blue.isIdentity
        }
    }

    /// Point curves on display-referred values 0…1, interpolated with a
    /// monotone cubic so a curve never overshoots between its points.
    public struct Curves: Sendable, Hashable, Codable {
        public struct Point: Sendable, Hashable, Codable {
            public var x: Double
            public var y: Double
            public init(_ x: Double, _ y: Double) { self.x = x; self.y = y }
        }

        public static let identity = [Point(0, 0), Point(1, 1)]

        public var rgb: [Point] = Curves.identity
        /// Applied to luminance only, preserving hue and saturation.
        public var luma: [Point] = Curves.identity
        public var red: [Point] = Curves.identity
        public var green: [Point] = Curves.identity
        public var blue: [Point] = Curves.identity

        public init() {}

        public var isIdentity: Bool {
            [rgb, luma, red, green, blue].allSatisfy(Self.isIdentity)
        }

        public static func isIdentity(_ points: [Point]) -> Bool {
            points.allSatisfy { abs($0.x - $0.y) < 1e-9 }
        }
    }

    /// Rotation, flip and crop. The crop is a rectangle in the rotated,
    /// uncropped image, in normalised coordinates with the origin top-left, so
    /// it survives any render scale.
    public struct Geometry: Sendable, Hashable, Codable {
        /// Clockwise quarter turns, 0…3, applied first.
        public var quarterTurns = 0
        public var flipHorizontal = false
        public var flipVertical = false
        /// Straighten, degrees, −45…45, clockwise positive.
        public var angle: Double = 0
        /// Nil keeps the whole frame. With a non-zero angle and no crop, the
        /// engine crops to the largest upright rectangle of the original aspect.
        public var crop: NormalizedRect?

        public init() {}
    }
}

/// A rectangle in normalised image coordinates, origin top-left.
public struct NormalizedRect: Sendable, Hashable, Codable {
    public var x: Double
    public var y: Double
    public var width: Double
    public var height: Double

    public init(x: Double, y: Double, width: Double, height: Double) {
        self.x = x
        self.y = y
        self.width = width
        self.height = height
    }

    public static let full = NormalizedRect(x: 0, y: 0, width: 1, height: 1)
}

// MARK: - Tolerant decoding
//
// Synthesised `Decodable` requires every key, even for a property with a
// default. A tool that gains a field would then fail to decode every recipe
// stored before it, so each group decodes a missing key as its default.

extension KeyedDecodingContainer {
    fileprivate func value<T: Decodable>(_ key: Key, or fallback: T) throws -> T {
        try decodeIfPresent(T.self, forKey: key) ?? fallback
    }
}

extension EditRecipe {
    private enum CodingKeys: String, CodingKey {
        case schema, base, whiteBalance, exposure, highDynamicRange, levels, curves, geometry
        case colorBalance, colorEditor, blackAndWhite, luts, lookMatch, lookMatchProvenance
        case clarity, dehaze, vignette, sharpening, noiseReduction, grain, purpleFringe, moire, lens, keystone
        case layers, smoothing, monochrome, protection, adaptiveTone, burnEdges
    }

    /// Read only: the single-LUT form every recipe stored before the stack
    /// (2026-11-08) used. Kept apart from `CodingKeys` so the synthesised
    /// encoder never writes it; such a recipe re-encodes as a one-entry `luts`.
    private enum LegacyCodingKeys: String, CodingKey {
        case lut
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        schema = try c.value(.schema, or: Self.currentSchema)
        base = try c.decodeIfPresent(BaseCharacteristics.self, forKey: .base)
        whiteBalance = try c.decodeIfPresent(WhiteBalance.self, forKey: .whiteBalance)
        exposure = try c.decodeIfPresent(Exposure.self, forKey: .exposure)
        highDynamicRange = try c.decodeIfPresent(HighDynamicRange.self, forKey: .highDynamicRange)
        levels = try c.decodeIfPresent(Levels.self, forKey: .levels)
        curves = try c.decodeIfPresent(Curves.self, forKey: .curves)
        geometry = try c.decodeIfPresent(Geometry.self, forKey: .geometry)
        colorBalance = try c.decodeIfPresent(ColorBalance.self, forKey: .colorBalance)
        colorEditor = try c.decodeIfPresent(ColorEditor.self, forKey: .colorEditor)
        blackAndWhite = try c.decodeIfPresent(BlackAndWhite.self, forKey: .blackAndWhite)
        luts = try c.decodeIfPresent([LUT].self, forKey: .luts)
            ?? decoder.container(keyedBy: LegacyCodingKeys.self).decodeIfPresent(LUT.self, forKey: .lut).map { [$0] }
        lookMatch = try? c.decodeIfPresent(LookMatch.self, forKey: .lookMatch)
        lookMatchProvenance = try? c.decodeIfPresent(LookMatchProvenance.self, forKey: .lookMatchProvenance)
        clarity = try c.decodeIfPresent(Clarity.self, forKey: .clarity)
        dehaze = try c.decodeIfPresent(Dehaze.self, forKey: .dehaze)
        vignette = try c.decodeIfPresent(Vignette.self, forKey: .vignette)
        sharpening = try c.decodeIfPresent(Sharpening.self, forKey: .sharpening)
        noiseReduction = try c.decodeIfPresent(NoiseReduction.self, forKey: .noiseReduction)
        grain = try c.decodeIfPresent(Grain.self, forKey: .grain)
        purpleFringe = try c.decodeIfPresent(PurpleFringe.self, forKey: .purpleFringe)
        moire = try c.decodeIfPresent(Moire.self, forKey: .moire)
        lens = try c.decodeIfPresent(LensCorrection.self, forKey: .lens)
        keystone = try c.decodeIfPresent(Keystone.self, forKey: .keystone)
        layers = try c.decodeIfPresent([Layer].self, forKey: .layers)
        smoothing = try? c.decodeIfPresent(Smoothing.self, forKey: .smoothing)
        monochrome = try? c.decodeIfPresent(Monochrome.self, forKey: .monochrome)
        protection = try? c.decodeIfPresent(TonalityProtection.self, forKey: .protection)
        adaptiveTone = try? c.decodeIfPresent(AdaptiveTone.self, forKey: .adaptiveTone)
        burnEdges = try? c.decodeIfPresent(BurnEdges.self, forKey: .burnEdges)
    }
}

extension EditRecipe.BaseCharacteristics {
    private enum CodingKeys: String, CodingKey {
        case toneCurve, highlightRecovery, vendorLensCorrection, logInterpretation, highDynamicRange
    }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = Self()
        toneCurve = (try? c.value(.toneCurve, or: d.toneCurve)) ?? d.toneCurve
        highlightRecovery = try c.value(.highlightRecovery, or: d.highlightRecovery)
        vendorLensCorrection = try c.value(.vendorLensCorrection, or: d.vendorLensCorrection)
        logInterpretation = (try? c.value(.logInterpretation, or: d.logInterpretation)) ?? d.logInterpretation
        highDynamicRange = try c.value(.highDynamicRange, or: d.highDynamicRange)
    }
}

extension EditRecipe.Exposure {
    private enum CodingKeys: String, CodingKey { case exposure, contrast, brightness, saturation }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        exposure = try c.value(.exposure, or: 0)
        contrast = try c.value(.contrast, or: 0)
        brightness = try c.value(.brightness, or: 0)
        saturation = try c.value(.saturation, or: 0)
    }
}

extension EditRecipe.HighDynamicRange {
    private enum CodingKeys: String, CodingKey { case highlights, shadows, whites, blacks }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        highlights = try c.value(.highlights, or: 0)
        shadows = try c.value(.shadows, or: 0)
        whites = try c.value(.whites, or: 0)
        blacks = try c.value(.blacks, or: 0)
    }
}

extension EditRecipe.Levels {
    private enum CodingKeys: String, CodingKey { case rgb, red, green, blue }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        rgb = try c.value(.rgb, or: Channel())
        red = try c.value(.red, or: Channel())
        green = try c.value(.green, or: Channel())
        blue = try c.value(.blue, or: Channel())
    }
}

extension EditRecipe.Levels.Channel {
    private enum CodingKeys: String, CodingKey { case inputBlack, inputWhite, midtone, outputBlack, outputWhite }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        inputBlack = try c.value(.inputBlack, or: 0)
        inputWhite = try c.value(.inputWhite, or: 1)
        midtone = try c.value(.midtone, or: 1)
        outputBlack = try c.value(.outputBlack, or: 0)
        outputWhite = try c.value(.outputWhite, or: 1)
    }
}

extension EditRecipe.Curves {
    private enum CodingKeys: String, CodingKey { case rgb, luma, red, green, blue }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        rgb = try c.value(.rgb, or: Self.identity)
        luma = try c.value(.luma, or: Self.identity)
        red = try c.value(.red, or: Self.identity)
        green = try c.value(.green, or: Self.identity)
        blue = try c.value(.blue, or: Self.identity)
    }
}

extension EditRecipe.Geometry {
    private enum CodingKeys: String, CodingKey { case quarterTurns, flipHorizontal, flipVertical, angle, crop }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        quarterTurns = try c.value(.quarterTurns, or: 0)
        flipHorizontal = try c.value(.flipHorizontal, or: false)
        flipVertical = try c.value(.flipVertical, or: false)
        angle = try c.value(.angle, or: 0)
        crop = try c.decodeIfPresent(NormalizedRect.self, forKey: .crop)
    }
}
