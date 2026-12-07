import Foundation

// Colour tools: Capture One's Color Balance, Color Editor and Black & White.
//
// Hues are OKLCh hue angles in degrees (0…360), the space the colour kernel
// works in: perceptually even, so a band 30° wide is as wide in red as in
// blue. For orientation, sRGB's primaries sit at red 29°, yellow 110°,
// green 142°, cyan 195°, blue 264°, magenta 328°.

extension EditRecipe {
    /// Tints by tonal zone: a master wheel over everything, and shadows,
    /// midtones and highlights ("3-way").
    public struct ColorBalance: Sendable, Hashable, Codable {
        public struct Zone: Sendable, Hashable, Codable {
            /// Direction of the tint, degrees.
            public var hue: Double = 0
            /// Strength of the tint, 0…100 (the wheel's radius).
            public var amount: Double = 0
            /// The zone's own saturation, −100…100 (the wheel's left arc).
            public var saturation: Double = 0
            /// The zone's lightness, −100…100 (the wheel's right arc).
            public var lightness: Double = 0

            public init(hue: Double = 0, amount: Double = 0, saturation: Double = 0, lightness: Double = 0) {
                self.hue = hue
                self.amount = amount
                self.saturation = saturation
                self.lightness = lightness
            }

            public var isIdentity: Bool { amount == 0 && saturation == 0 && lightness == 0 }
        }

        public var master = Zone()
        public var shadows = Zone()
        public var midtones = Zone()
        public var highlights = Zone()

        public init() {}

        public var isIdentity: Bool {
            master.isIdentity && shadows.isIdentity && midtones.isIdentity && highlights.isIdentity
        }
    }

    /// Changes to one colour range: hue shift, saturation, lightness.
    public struct ColorAdjustment: Sendable, Hashable, Codable {
        /// Degrees, −30…30.
        public var hue: Double = 0
        /// −100…100.
        public var saturation: Double = 0
        /// −100…100.
        public var lightness: Double = 0

        public init(hue: Double = 0, saturation: Double = 0, lightness: Double = 0) {
            self.hue = hue
            self.saturation = saturation
            self.lightness = lightness
        }

        public var isIdentity: Bool { hue == 0 && saturation == 0 && lightness == 0 }
    }

    /// Capture One's Color Editor: eight fixed bands (Basic), any number of
    /// user-placed ranges (Advanced), and one skin-tone range (Skin Tone).
    public struct ColorEditor: Sendable, Hashable, Codable {
        /// The Basic tab's eight swatches.
        public enum Band: String, Sendable, Hashable, Codable, CaseIterable {
            case red, orange, yellow, green, cyan, blue, purple, magenta

            /// Centre hue, OKLCh degrees.
            public var hue: Double {
                switch self {
                case .red: 29
                case .orange: 62
                case .yellow: 110
                case .green: 142
                case .cyan: 195
                case .blue: 264
                case .purple: 300
                case .magenta: 340
                }
            }
        }

        /// A range on the hue circle with soft edges.
        public struct Range: Sendable, Hashable, Codable, Identifiable {
            public var id = UUID()
            public var isEnabled = true
            /// Centre, degrees.
            public var hue: Double
            /// Full width of the fully affected core, degrees, 4…180.
            public var width: Double = 30
            /// Feather on each side, 0…100 (as a share of the width).
            public var smoothness: Double = 20
            public var adjustment = ColorAdjustment()

            public init(hue: Double, width: Double = 30, smoothness: Double = 20, adjustment: ColorAdjustment = .init()) {
                self.hue = hue
                self.width = width
                self.smoothness = smoothness
                self.adjustment = adjustment
            }
        }

        /// Skin: a range plus *uniformity*, which pulls the hue, saturation
        /// and lightness inside it toward their centre to even out blotchy
        /// skin.
        public struct SkinTone: Sendable, Hashable, Codable {
            public var range = Range(hue: 50, width: 40, smoothness: 25)
            /// 0…100 each.
            public var uniformityHue: Double = 0
            public var uniformitySaturation: Double = 0
            public var uniformityLightness: Double = 0
            /// The skin colour uniformity pulls toward: OKLCh chroma and
            /// lightness of the picked tone (hue is the range's centre).
            public var targetChroma: Double = 0.08
            public var targetLightness: Double = 0.7

            public init() {}

            public var isIdentity: Bool {
                range.adjustment.isIdentity && uniformityHue == 0 && uniformitySaturation == 0 && uniformityLightness == 0
            }
        }

        /// Keyed by `Band.rawValue`; an absent band is untouched.
        public var bands: [String: ColorAdjustment] = [:]
        public var ranges: [Range] = []
        public var skinTone: SkinTone?

        public init() {}

        public subscript(band: Band) -> ColorAdjustment {
            get { bands[band.rawValue] ?? ColorAdjustment() }
            set { bands[band.rawValue] = newValue.isIdentity ? nil : newValue }
        }

        public var isIdentity: Bool {
            bands.values.allSatisfy(\.isIdentity)
                && ranges.allSatisfy { !$0.isEnabled || $0.adjustment.isIdentity }
                && (skinTone?.isIdentity ?? true)
        }
    }

    /// Monochrome conversion with per-colour sensitivity, and split toning.
    public struct BlackAndWhite: Sendable, Hashable, Codable {
        public var isEnabled = false
        /// How bright each colour turns out in grey, −100…100.
        public var red: Double = 0
        public var yellow: Double = 0
        public var green: Double = 0
        public var cyan: Double = 0
        public var blue: Double = 0
        public var magenta: Double = 0
        /// Split toning (Capture One's "Duplex"): hue in degrees, saturation 0…100.
        public var highlightHue: Double = 50
        public var highlightSaturation: Double = 0
        public var shadowHue: Double = 230
        public var shadowSaturation: Double = 0

        public init() {}

        /// Off is the identity whatever the sliders say: toggling it off keeps
        /// the mix, as Capture One does.
        public var isIdentity: Bool { !isEnabled }
    }
}

// MARK: - Tolerant decoding (see EditRecipe.swift)

extension KeyedDecodingContainer {
    fileprivate func value<T: Decodable>(_ key: Key, or fallback: T) throws -> T {
        try decodeIfPresent(T.self, forKey: key) ?? fallback
    }
}

extension EditRecipe.ColorBalance.Zone {
    private enum CodingKeys: String, CodingKey { case hue, amount, saturation, lightness }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        hue = try c.value(.hue, or: 0)
        amount = try c.value(.amount, or: 0)
        saturation = try c.value(.saturation, or: 0)
        lightness = try c.value(.lightness, or: 0)
    }
}

extension EditRecipe.ColorBalance {
    private enum CodingKeys: String, CodingKey { case master, shadows, midtones, highlights }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        master = try c.value(.master, or: Zone())
        shadows = try c.value(.shadows, or: Zone())
        midtones = try c.value(.midtones, or: Zone())
        highlights = try c.value(.highlights, or: Zone())
    }
}

extension EditRecipe.ColorAdjustment {
    private enum CodingKeys: String, CodingKey { case hue, saturation, lightness }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        hue = try c.value(.hue, or: 0)
        saturation = try c.value(.saturation, or: 0)
        lightness = try c.value(.lightness, or: 0)
    }
}

extension EditRecipe.ColorEditor.Range {
    private enum CodingKeys: String, CodingKey { case id, isEnabled, hue, width, smoothness, adjustment }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.value(.id, or: UUID())
        isEnabled = try c.value(.isEnabled, or: true)
        hue = try c.value(.hue, or: 0)
        width = try c.value(.width, or: 30)
        smoothness = try c.value(.smoothness, or: 20)
        adjustment = try c.value(.adjustment, or: EditRecipe.ColorAdjustment())
    }
}

extension EditRecipe.ColorEditor.SkinTone {
    private enum CodingKeys: String, CodingKey {
        case range, uniformityHue, uniformitySaturation, uniformityLightness, targetChroma, targetLightness
    }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = Self()
        range = try c.value(.range, or: d.range)
        uniformityHue = try c.value(.uniformityHue, or: 0)
        uniformitySaturation = try c.value(.uniformitySaturation, or: 0)
        uniformityLightness = try c.value(.uniformityLightness, or: 0)
        targetChroma = try c.value(.targetChroma, or: d.targetChroma)
        targetLightness = try c.value(.targetLightness, or: d.targetLightness)
    }
}

extension EditRecipe.ColorEditor {
    private enum CodingKeys: String, CodingKey { case bands, ranges, skinTone }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        bands = try c.value(.bands, or: [:])
        ranges = try c.value(.ranges, or: [])
        skinTone = try c.decodeIfPresent(SkinTone.self, forKey: .skinTone)
    }
}

extension EditRecipe.BlackAndWhite {
    private enum CodingKeys: String, CodingKey {
        case isEnabled, red, yellow, green, cyan, blue, magenta
        case highlightHue, highlightSaturation, shadowHue, shadowSaturation
    }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = Self()
        isEnabled = try c.value(.isEnabled, or: false)
        red = try c.value(.red, or: 0)
        yellow = try c.value(.yellow, or: 0)
        green = try c.value(.green, or: 0)
        cyan = try c.value(.cyan, or: 0)
        blue = try c.value(.blue, or: 0)
        magenta = try c.value(.magenta, or: 0)
        highlightHue = try c.value(.highlightHue, or: d.highlightHue)
        highlightSaturation = try c.value(.highlightSaturation, or: 0)
        shadowHue = try c.value(.shadowHue, or: d.shadowHue)
        shadowSaturation = try c.value(.shadowSaturation, or: 0)
    }
}
