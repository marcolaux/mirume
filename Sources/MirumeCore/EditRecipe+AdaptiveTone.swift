import Foundation

extension EditRecipe {
    /// Tone controls that look at a pixel's surroundings: the same slider
    /// value does different things in a dark corner and in an open sky.
    /// Each is a tone shift by the pixel's own brightness plus a pull away
    /// from (or towards) the brightness of the wide area around it.
    public struct AdaptiveTone: Sendable, Hashable, Codable {
        /// −100…100. Positive lifts the shadows and middle tones and leaves
        /// white where it is; negative darkens and leaves black. Either way
        /// local contrast is kept or gained, where a plain brightness curve
        /// would flatten it.
        public var dynamicBrightness: Double = 0
        /// 0…100: the lighter tones of each area are pushed towards white.
        public var amplifyWhites: Double = 0
        /// 0…100: the darker tones of each area are pushed towards black.
        public var amplifyBlacks: Double = 0
        /// −100…100. Positive: more contrast between large areas, with soft
        /// transitions and calmer shadows and highlights. Negative: the
        /// scale is compressed and every area keeps its texture.
        public var softContrast: Double = 0

        public init() {}

        public var isIdentity: Bool {
            dynamicBrightness == 0 && amplifyWhites <= 0 && amplifyBlacks <= 0 && softContrast == 0
        }

        public static let signedRange: ClosedRange<Double> = -100...100
        public static let amountRange: ClosedRange<Double> = 0...100
    }
}

// Tolerant decoding (see EditRecipe.swift).
extension EditRecipe.AdaptiveTone {
    private enum CodingKeys: String, CodingKey { case dynamicBrightness, amplifyWhites, amplifyBlacks, softContrast }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        dynamicBrightness = try c.decodeIfPresent(Double.self, forKey: .dynamicBrightness) ?? 0
        amplifyWhites = try c.decodeIfPresent(Double.self, forKey: .amplifyWhites) ?? 0
        amplifyBlacks = try c.decodeIfPresent(Double.self, forKey: .amplifyBlacks) ?? 0
        softContrast = try c.decodeIfPresent(Double.self, forKey: .softContrast) ?? 0
    }
}
