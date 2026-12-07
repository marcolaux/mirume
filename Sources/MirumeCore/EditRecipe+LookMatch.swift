import Foundation

// Match a look (docs/MATCH-LOOK-PLAN.md): a reference photograph's rendering
// style transferred into editable native tools plus an optional smooth 3D
// colour finish (20-term Degree-3 + Hue-Harmonic OKLab residual baked to a
// 33³ display-sRGB CIColorCube at render time).
//
// Storing the 60 compact coefficients inline (~400 bytes of JSON) instead of a
// 575 KB cube file keeps the recipe self-contained in `library.sqlite` with
// zero side files, full undo/copy/paste/styles support, and exact deterministic
// renders across preview, thumbnails, and full-res export.

extension EditRecipe {
    public struct LookMatch: Sendable, Hashable, Codable {
        /// Exact coefficient count for the 20-term OKLab smooth residual basis (20 × 3).
        public static let coefficientCount = 60
        public static let strengthRange: ClosedRange<Double> = 0...100

        /// The reference image's display name (filename or "Pasted Image").
        public var name: String = ""
        /// Which Take produced this finish ("subtle", "balanced", "expressive").
        public var take: String = ""
        /// 0–100: scales the smooth 3D residual finish over the editable tools.
        public var strength: Double = 100
        /// Off keeps the finish in the recipe so re-enabling restores it.
        public var isEnabled: Bool = true
        /// 60 smooth basis coefficients (20 terms × [dL, dA, dB]).
        /// Empty means no smooth LUT residual (editable tools only).
        public var coefficients: [Float] = []

        public init() {}

        public init(name: String, take: String = "", strength: Double = 100,
                    isEnabled: Bool = true, coefficients: [Float]) {
            self.name = name
            self.take = take
            self.strength = strength
            self.isEnabled = isEnabled
            self.coefficients = coefficients
        }

        /// True when the group carries no valid smooth residual and normalises away.
        public var isIdentity: Bool {
            coefficients.count != Self.coefficientCount
        }

        /// True when the engine should apply the smooth 33³ display-sRGB residual.
        public var isEffective: Bool {
            isEnabled && strength > 0 && coefficients.count == Self.coefficientCount
        }
    }

    /// Lightweight provenance for the last Match a Look applied to this photo,
    /// persisted on the recipe so the reference card (thumbnail, name, take,
    /// and "Save to Looks" / "Saved to Looks" state) survives photo switches
    /// and app restarts — including for `.balancedEdit`, which has no 3D
    /// `lookMatch` finish.
    public struct LookMatchProvenance: Sendable, Hashable, Codable {
        /// Key into `ReferenceLookStore`'s applied-match cache (`{id}.jpg` and
        /// `{id}.profile.json`), or the `StoredReferenceLook.id` when applied
        /// directly from the Looks library.
        public var id: UUID
        /// Reference image display name (filename or "Pasted Image").
        public var referenceName: String
        /// `LookMatchTakeKind.rawValue` ("balanced_edit", "balanced_lut", "expressive_lut").
        public var take: String
        /// Non-nil once saved to the Looks library (or when applied from one).
        public var savedLookID: UUID?

        public init(id: UUID, referenceName: String, take: String, savedLookID: UUID? = nil) {
            self.id = id
            self.referenceName = referenceName
            self.take = take
            self.savedLookID = savedLookID
        }
    }
}

// Tolerant decoding, as every group (see EditRecipe.swift).
extension EditRecipe.LookMatch {
    private enum CodingKeys: String, CodingKey {
        case name, take, strength, isEnabled, coefficients
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = Self()
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? d.name
        take = try c.decodeIfPresent(String.self, forKey: .take) ?? d.take
        strength = try c.decodeIfPresent(Double.self, forKey: .strength) ?? d.strength
        isEnabled = try c.decodeIfPresent(Bool.self, forKey: .isEnabled) ?? d.isEnabled
        coefficients = try c.decodeIfPresent([Float].self, forKey: .coefficients) ?? d.coefficients
    }
}
