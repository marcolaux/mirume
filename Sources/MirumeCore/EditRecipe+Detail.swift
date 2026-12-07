import Foundation

// Detail and optics tools (Phase 3): Capture One's Clarity, Dehaze,
// Vignetting, Sharpening, Noise Reduction, Film Grain, Purple Fringing,
// Moiré, Lens Correction and Keystone.
//
// Every value's neutral is its default, so `normalized` drops an untouched
// group by comparing with `Group()`. Radii and sizes are in source pixels
// (sharpening) or fractions of the picture (everything else), so a render at
// fit and one at 100% agree.

extension EditRecipe {
    /// Local contrast. Clarity works at a large radius (midtone punch),
    /// structure at a small one (texture, fine detail).
    public struct Clarity: Sendable, Hashable, Codable {
        public enum Method: String, Sendable, Hashable, Codable, CaseIterable {
            /// Local contrast on luminance only, saturation untouched.
            case natural
            /// Stronger, with the saturation that comes with contrast.
            case punch
            /// Like natural, gentler on already contrasty edges.
            case neutral
        }

        public var method: Method = .natural
        /// −100…100 each.
        public var clarity: Double = 0
        public var structure: Double = 0

        public init() {}

        public var isIdentity: Bool { clarity == 0 && structure == 0 }
    }

    /// Haze removal: dark-channel transmission, so distant, low-contrast
    /// areas gain more than near ones.
    public struct Dehaze: Sendable, Hashable, Codable {
        /// −100…100; negative adds haze.
        public var amount: Double = 0

        public init() {}
    }

    /// Post-crop vignetting: an elliptical falloff fitted to the output frame.
    public struct Vignette: Sendable, Hashable, Codable {
        /// −100…100; negative darkens the corners.
        public var amount: Double = 0
        /// Where the falloff starts, 0…100 of the way from centre to corner.
        public var midpoint: Double = 50
        /// −100…100: −100 follows the frame's aspect, 100 is a circle.
        public var roundness: Double = 0
        /// Softness of the transition, 0…100.
        public var feather: Double = 50
        /// Where the vignette is centred, −100…100 each, as a share of half
        /// the output frame: 0 is the middle, −100 the left border (the
        /// bottom one for `centerY`), 100 the right (the top).
        public var centerX: Double = 0
        public var centerY: Double = 0

        public init() {}

        public var isIdentity: Bool { amount == 0 }

        public static let centerRange: ClosedRange<Double> = -100...100
    }

    /// Burn Edges: the print darkened from its borders inwards, each border
    /// by itself, as a printer holds back the middle under the enlarger.
    /// On the output frame, like the vignette.
    public struct BurnEdges: Sendable, Hashable, Codable {
        public struct Edge: Sendable, Hashable, Codable {
            /// 0…100: how dark the border itself gets; 100 is black.
            public var strength: Double = 0
            /// 0…100: how far in the burn has fallen to half; 100 is a
            /// little past the middle of the frame.
            public var size: Double = 50
            /// 0…100: 0 is a hard line at that distance, 100 a ramp from the
            /// border to twice as far in.
            public var transition: Double = 50

            public init() {}

            public init(strength: Double, size: Double = 50, transition: Double = 50) {
                self.strength = strength
                self.size = size
                self.transition = transition
            }

            public var isIdentity: Bool { strength <= 0 || size <= 0 }
        }

        public var left = Edge()
        public var right = Edge()
        public var top = Edge()
        public var bottom = Edge()

        public init() {}

        public var isIdentity: Bool { left.isIdentity && right.isIdentity && top.isIdentity && bottom.isIdentity }

        public static let range: ClosedRange<Double> = 0...100
    }

    /// Luminance unsharp masking.
    public struct Sharpening: Sendable, Hashable, Codable {
        /// 0…1000 (Capture One's scale; 100 is a gentle output sharpen).
        public var amount: Double = 0
        /// Source pixels, 0.2…2.5.
        public var radius: Double = 1
        /// Contrast below which nothing is sharpened, 0…10 (levels of 255).
        public var threshold: Double = 1
        /// 0…100: limits bright and dark overshoot at strong edges.
        public var haloSuppression: Double = 0

        public init() {}

        public var isIdentity: Bool { amount == 0 }

        public static let amountRange: ClosedRange<Double> = 0...1000
        public static let radiusRange: ClosedRange<Double> = 0.2...2.5
        public static let thresholdRange: ClosedRange<Double> = 0...10
    }

    /// Nil means "the decoder's default" for a RAW (Apple's decoder applies
    /// its own noise reduction) and "none" for anything else; 0 means off.
    public struct NoiseReduction: Sendable, Hashable, Codable {
        /// 0…100 each.
        public var luminance: Double?
        public var color: Double?
        /// How much fine detail luminance NR keeps, 0…100.
        public var detail: Double?

        public init(luminance: Double? = nil, color: Double? = nil, detail: Double? = nil) {
            self.luminance = luminance
            self.color = color
            self.detail = detail
        }
    }

    /// Film grain, seeded in image space so it stays put while panning and
    /// scales with zoom like the picture.
    public struct Grain: Sendable, Hashable, Codable {
        public enum Kind: String, Sendable, Hashable, Codable, CaseIterable {
            case fine, soft, harsh
            /// Grain as a print shows it: clumps at several sizes at once
            /// instead of one noise per cell, strongest in the middle tones
            /// and absent where the picture is pure black or white, and
            /// sized as a fraction of the frame, so a small render and a
            /// full-size export show the same grain.
            case film
        }

        public var kind: Kind = .fine
        /// 0…100.
        public var amount: Double = 0
        /// Grain size, 0…100.
        public var granularity: Double = 50
        /// −100…100, the film kind only: soft clumps (negative) to crisp
        /// points (positive).
        public var hardness: Double = 0

        public init() {}

        public var isIdentity: Bool { amount == 0 }
    }

    /// Desaturates purple and magenta fringes along high-contrast edges.
    public struct PurpleFringe: Sendable, Hashable, Codable {
        /// 0…100.
        public var amount: Double = 0

        public init() {}
    }

    /// The RAW decoder's moiré suppression. Ignored for non-RAW sources.
    public struct Moire: Sendable, Hashable, Codable {
        /// 0…100; nil is the decoder's own default, which may not be 0, so
        /// "off" stays reachable.
        public var amount: Double?

        public init(amount: Double? = nil) { self.amount = amount }
    }

    /// Manual lens correction, applied before geometry. The camera maker's
    /// embedded correction is a base characteristic (`vendorLensCorrection`).
    public struct LensCorrection: Sendable, Hashable, Codable {
        /// −100…100: positive straightens barrel distortion, negative pincushion.
        public var distortion: Double = 0
        /// −100…100 each: radial scale of the red and blue channels against
        /// green (lateral chromatic aberration).
        public var redCyan: Double = 0
        public var blueYellow: Double = 0
        /// −100…100: positive brightens the corners (corrects falloff).
        public var lightFalloff: Double = 0

        public init() {}
    }

    /// Perspective correction, applied to the oriented frame before
    /// straighten and crop. The corrected picture fills the whole frame, so
    /// a crop stays meaningful.
    public struct Keystone: Sendable, Hashable, Codable {
        /// −100…100: positive pulls converging verticals (a tall building
        /// shot from below) back to parallel.
        public var vertical: Double = 0
        /// −100…100: the same for horizontals.
        public var horizontal: Double = 0
        /// 0…100: how much of the correction's vertical stretch to keep.
        /// 100 keeps proportions natural; 0 leaves the frame squashed.
        public var aspect: Double = 100

        public init() {}

        public var isIdentity: Bool { vertical == 0 && horizontal == 0 }
    }
}

// MARK: - Tolerant decoding (see EditRecipe.swift)

extension KeyedDecodingContainer {
    fileprivate func value<T: Decodable>(_ key: Key, or fallback: T) throws -> T {
        try decodeIfPresent(T.self, forKey: key) ?? fallback
    }
}

extension EditRecipe.Clarity {
    private enum CodingKeys: String, CodingKey { case method, clarity, structure }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        method = (try? c.value(.method, or: Method.natural)) ?? .natural
        clarity = try c.value(.clarity, or: 0)
        structure = try c.value(.structure, or: 0)
    }
}

extension EditRecipe.Dehaze {
    private enum CodingKeys: String, CodingKey { case amount }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        amount = try c.value(.amount, or: 0)
    }
}

extension EditRecipe.Vignette {
    private enum CodingKeys: String, CodingKey { case amount, midpoint, roundness, feather, centerX, centerY }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = Self()
        amount = try c.value(.amount, or: 0)
        midpoint = try c.value(.midpoint, or: d.midpoint)
        roundness = try c.value(.roundness, or: 0)
        feather = try c.value(.feather, or: d.feather)
        centerX = try c.value(.centerX, or: 0)
        centerY = try c.value(.centerY, or: 0)
    }
}

extension EditRecipe.BurnEdges.Edge {
    private enum CodingKeys: String, CodingKey { case strength, size, transition }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = Self()
        strength = try c.value(.strength, or: 0)
        size = try c.value(.size, or: d.size)
        transition = try c.value(.transition, or: d.transition)
    }
}

extension EditRecipe.BurnEdges {
    private enum CodingKeys: String, CodingKey { case left, right, top, bottom }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        left = try c.decodeIfPresent(Edge.self, forKey: .left) ?? .init()
        right = try c.decodeIfPresent(Edge.self, forKey: .right) ?? .init()
        top = try c.decodeIfPresent(Edge.self, forKey: .top) ?? .init()
        bottom = try c.decodeIfPresent(Edge.self, forKey: .bottom) ?? .init()
    }
}

extension EditRecipe.Sharpening {
    private enum CodingKeys: String, CodingKey { case amount, radius, threshold, haloSuppression }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = Self()
        amount = try c.value(.amount, or: 0)
        radius = try c.value(.radius, or: d.radius)
        threshold = try c.value(.threshold, or: d.threshold)
        haloSuppression = try c.value(.haloSuppression, or: 0)
    }
}

extension EditRecipe.NoiseReduction {
    private enum CodingKeys: String, CodingKey { case luminance, color, detail }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        luminance = try c.decodeIfPresent(Double.self, forKey: .luminance)
        color = try c.decodeIfPresent(Double.self, forKey: .color)
        detail = try c.decodeIfPresent(Double.self, forKey: .detail)
    }
}

extension EditRecipe.Grain {
    private enum CodingKeys: String, CodingKey { case kind, amount, granularity, hardness }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = Self()
        kind = (try? c.value(.kind, or: Kind.fine)) ?? .fine
        amount = try c.value(.amount, or: 0)
        granularity = try c.value(.granularity, or: d.granularity)
        hardness = try c.value(.hardness, or: 0)
    }
}

extension EditRecipe.PurpleFringe {
    private enum CodingKeys: String, CodingKey { case amount }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        amount = try c.value(.amount, or: 0)
    }
}

extension EditRecipe.Moire {
    private enum CodingKeys: String, CodingKey { case amount }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        amount = try c.decodeIfPresent(Double.self, forKey: .amount)
    }
}

extension EditRecipe.LensCorrection {
    private enum CodingKeys: String, CodingKey { case distortion, redCyan, blueYellow, lightFalloff }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        distortion = try c.value(.distortion, or: 0)
        redCyan = try c.value(.redCyan, or: 0)
        blueYellow = try c.value(.blueYellow, or: 0)
        lightFalloff = try c.value(.lightFalloff, or: 0)
    }
}

extension EditRecipe.Keystone {
    private enum CodingKeys: String, CodingKey { case vertical, horizontal, aspect }
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = Self()
        vertical = try c.value(.vertical, or: 0)
        horizontal = try c.value(.horizontal, or: 0)
        aspect = try c.value(.aspect, or: d.aspect)
    }
}
