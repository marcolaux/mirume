import Foundation

extension EditRecipe {
    /// Tonality Protection: a toe and a shoulder at the ends of the scale.
    ///
    /// The pipeline keeps tones that an edit pushed past black or white (or
    /// that a RAW holds above white) until the display clips them. Each
    /// slider bends its end of the scale so that those tones come back
    /// inside: 0 is the plain clip, 100 starts bending 40% of the way in.
    /// A picture with nothing beyond its ends is left exactly as it is.
    public struct TonalityProtection: Sendable, Hashable, Codable {
        /// 0…100: how far the toe reaches up from black.
        public var shadows: Double = 0
        /// 0…100: how far the shoulder reaches down from white.
        public var highlights: Double = 0

        public init() {}

        public init(shadows: Double = 0, highlights: Double = 0) {
            self.shadows = shadows
            self.highlights = highlights
        }

        public var isIdentity: Bool { shadows <= 0 && highlights <= 0 }

        public static let range: ClosedRange<Double> = 0...100
    }
}

// Tolerant decoding (see EditRecipe.swift).
extension EditRecipe.TonalityProtection {
    private enum CodingKeys: String, CodingKey { case shadows, highlights }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        shadows = try c.decodeIfPresent(Double.self, forKey: .shadows) ?? 0
        highlights = try c.decodeIfPresent(Double.self, forKey: .highlights) ?? 0
    }
}
