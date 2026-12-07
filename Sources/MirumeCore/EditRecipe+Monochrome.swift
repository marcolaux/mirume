import Foundation

// The monochrome toolset: what a black-and-white picture needs that the
// colour tools do not give it. Built first for files from sensors without a
// colour filter array (Ricoh GR IV Monochrome, Leica Monochrom), where there
// is no colour to mix and the picture is one channel from the first byte, but
// nothing here asks what the source was: on a colour picture the structure
// works on its luminance and a toning makes it a toned monochrome.

extension EditRecipe {
    /// Structure by tonal range, and toning.
    public struct Monochrome: Sendable, Hashable, Codable {
        /// Structure, −100…100: local contrast at every scale from the
        /// finest texture to shapes a few percent of the frame wide, all by
        /// the same amount (+100 is about ×2.5, −100 about ×0.5). A strong
        /// edge is not treated as texture, so nothing spreads from a roofline
        /// into the sky.
        public var structure: Double = 0
        /// The same operator by tonal range, each −100…100, weighted by how
        /// bright the surroundings are and added to `structure`. Unlike
        /// Clarity's structure, which leaves both ends of the scale alone,
        /// this is how texture is brought out of a dark coat without
        /// touching the sky.
        public var structureShadows: Double = 0
        public var structureMidtones: Double = 0
        public var structureHighlights: Double = 0
        /// Fine Structure, −100…100: only the small differences in a narrow
        /// band of fine scales. Anything with a clear edge is left exactly
        /// as it was.
        public var fineStructure: Double = 0

        /// The print's colour (see `Toning`).
        public var toning = Toning()

        public init() {}

        public var hasStructure: Bool {
            structure != 0 || structureShadows != 0 || structureMidtones != 0 || structureHighlights != 0
                || fineStructure != 0
        }

        /// Self with the structure sliders only: what a layer may carry
        /// (a toning belongs to the whole print).
        public var structureOnly: Monochrome {
            var copy = self
            copy.toning = Toning()
            return copy
        }

        /// Sets every structure slider back to zero.
        public mutating func resetStructure() {
            structure = 0
            structureShadows = 0
            structureMidtones = 0
            structureHighlights = 0
            fineStructure = 0
        }

        public var isIdentity: Bool { !hasStructure && toning.isIdentity }

        public static let structureRange: ClosedRange<Double> = -100...100
    }

    /// A darkroom toning, as two colours: the silver's (what the dark tones
    /// take on, where a print has most silver) and the paper's (what shows
    /// through where there is little). Selenium is a cool purple-brown silver
    /// on a neutral paper; sepia a warm silver on a cream one.
    ///
    /// A toned picture is a monochrome one: its own colour, if it had any, is
    /// replaced by the toning's.
    public struct Toning: Sendable, Hashable, Codable {
        /// Hue of the silver in degrees (OKLab hue), and how strongly, 0…100.
        public var silverHue: Double = 60
        public var silverStrength: Double = 0
        /// Hue of the paper, and how strongly, 0…100.
        public var paperHue: Double = 85
        public var paperStrength: Double = 0
        /// Where the silver's colour gives way to the paper's, −100…100:
        /// negative keeps the silver's colour to the darkest tones only,
        /// positive carries it up into the lights.
        public var balance: Double = 0

        public init() {}

        public init(silverHue: Double, silverStrength: Double, paperHue: Double, paperStrength: Double,
                    balance: Double = 0) {
            self.silverHue = silverHue
            self.silverStrength = silverStrength
            self.paperHue = paperHue
            self.paperStrength = paperStrength
            self.balance = balance
        }

        /// No strength is no toning, whatever the hues say.
        public var isIdentity: Bool { silverStrength == 0 && paperStrength == 0 }

        public static let strengthRange: ClosedRange<Double> = 0...100
        public static let balanceRange: ClosedRange<Double> = -100...100
    }
}

extension EditRecipe.Toning {
    /// The classic darkroom tonings, as starting points.
    public enum Preset: String, Sendable, CaseIterable {
        case neutral, selenium, sepia, gold, cyanotype, platinum, coffee, copper

        public var toning: EditRecipe.Toning {
            switch self {
            case .neutral: .init()
            // Selenium: cool, slightly purple-brown in the shadows; the paper stays neutral.
            case .selenium: .init(silverHue: 350, silverStrength: 22, paperHue: 85, paperStrength: 4, balance: -20)
            // Sepia (sulphide): warm brown silver, cream lights.
            case .sepia: .init(silverHue: 62, silverStrength: 45, paperHue: 85, paperStrength: 22, balance: 20)
            // Gold over a warm paper: blue-black shadows, warm lights.
            case .gold: .init(silverHue: 250, silverStrength: 20, paperHue: 80, paperStrength: 12, balance: -10)
            // Cyanotype: Prussian blue throughout.
            case .cyanotype: .init(silverHue: 245, silverStrength: 70, paperHue: 230, paperStrength: 25, balance: 40)
            // Platinum/palladium: a gentle warm neutral with long, soft lights.
            case .platinum: .init(silverHue: 70, silverStrength: 18, paperHue: 90, paperStrength: 14, balance: 30)
            // Coffee/tea staining: mostly the paper.
            case .coffee: .init(silverHue: 65, silverStrength: 12, paperHue: 78, paperStrength: 34, balance: 0)
            // Copper: red-brown shadows.
            case .copper: .init(silverHue: 35, silverStrength: 48, paperHue: 70, paperStrength: 14, balance: 10)
            }
        }
    }
}

// MARK: - Tolerant decoding (see EditRecipe.swift)

extension KeyedDecodingContainer {
    fileprivate func value<T: Decodable>(_ key: Key, or fallback: T) throws -> T {
        try decodeIfPresent(T.self, forKey: key) ?? fallback
    }
}

extension EditRecipe.Monochrome {
    private enum CodingKeys: String, CodingKey {
        case structure, structureShadows, structureMidtones, structureHighlights, fineStructure, toning
    }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        structure = try c.value(.structure, or: 0)
        fineStructure = try c.value(.fineStructure, or: 0)
        structureShadows = try c.value(.structureShadows, or: 0)
        structureMidtones = try c.value(.structureMidtones, or: 0)
        structureHighlights = try c.value(.structureHighlights, or: 0)
        toning = try c.value(.toning, or: EditRecipe.Toning())
    }
}

extension EditRecipe.Toning {
    private enum CodingKeys: String, CodingKey {
        case silverHue, silverStrength, paperHue, paperStrength, balance
    }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = Self()
        silverHue = try c.value(.silverHue, or: d.silverHue)
        silverStrength = try c.value(.silverStrength, or: 0)
        paperHue = try c.value(.paperHue, or: d.paperHue)
        paperStrength = try c.value(.paperStrength, or: 0)
        balance = try c.value(.balance, or: 0)
    }
}
