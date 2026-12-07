import Foundation

// The LUT tool: up to `LUT.maxStack` 3D lookups chosen from the catalog (the
// bundled film simulations and the user's imported cubes), applied in order
// as the recipe's last colour stage — after tone and colour, before detail
// and geometry, so the first sees the fully graded picture the way a display
// LUT does and each later one sees the previous one's blended result.

extension EditRecipe {
    /// The encoding a LUT's input assumes. Video-world LUTs are baked for a
    /// camera log (V-Log, S-Log3, …): applying one to scene-referred data
    /// without that conversion is why an imported LUT so often looks wrong.
    /// The domain is snapshotted into the recipe — not looked up at render
    /// time — so `contentHash` fully captures the look and a cached tile can
    /// never diverge from a side file.
    public enum LUTDomain: String, Sendable, Hashable, Codable, CaseIterable {
        /// sRGB-encoded display values: the default for stills, and what the
        /// bundled film simulations expect.
        case displaySRGB
        case appleLog
        case sonySLog3
        case sonySLog2
        case panasonicVLog
        case canonCLog3
        case nikonNLog
        case fujiFLog2
        case djiDLogM
    }

    /// One LUT applied as a look. `digest` is the *content* — SHA-256 of the
    /// cube file's bytes, the same identity `CubeLUT.digestHex` computes —
    /// not the filename, so replacing one LUT with another under the same
    /// name re-renders everything and tidying the folder does not. `name`
    /// is a snapshot for display and for recipes whose file has been deleted.
    public struct LUT: Sendable, Hashable, Codable {
        /// SHA-256 hex of the cube file's bytes. Empty means "none": a group
        /// that never named a LUT normalises away.
        public var digest: String = ""
        public var name: String = ""
        public var inputDomain: LUTDomain = .displaySRGB
        /// 0–100: 100 is the full table, 0 a passthrough.
        public var intensity: Double = 100
        public var isEnabled: Bool = true

        public init() {}

        public init(digest: String, name: String = "", inputDomain: LUTDomain = .displaySRGB,
                    intensity: Double = 100, isEnabled: Bool = true) {
            self.digest = digest
            self.name = name
            self.inputDomain = inputDomain
            self.intensity = intensity
            self.isEnabled = isEnabled
        }

        public static let intensityRange: ClosedRange<Double> = 0...100

        /// How deep `EditRecipe.luts` may go. Four is the agreed ceiling
        /// (2026-11-08): a camera-log conversion, a stock, a print, a tint is
        /// already a long chain, each stage resampling a 33-point lattice and
        /// clamping to the unit cube; `normalized` drops anything past it.
        public static let maxStack = 4
    }
}

/// A LUT's table, already adapted to the engine's working space (extended
/// linear sRGB) — what `LUTAdapter.bake` produces. Runtime is then only
/// `CIColorCube` plus an intensity blend: no per-render domain conversion,
/// and no new Metal kernel, so the stale-kernel hazard is untouched.
public struct LUTCube: Sendable, Hashable {
    public let dimension: Int
    /// `dimension³` RGBA float quadruples, red varying fastest — the layout
    /// `CIColorCube` wants, the same layout `CubeLUT.data` loads.
    public let data: Data

    public init(dimension: Int, data: Data) {
        self.dimension = dimension
        self.data = data
    }
}

/// Supplies pre-adapted cubes by digest: the app's `LUTCatalog`. Synchronous
/// by design — a render asks for the cube its recipe named, and a digest
/// that isn't (yet) available makes the stage skip silently rather than
/// stall a tile. The catalog pre-warms before renders ask.
public protocol LUTResolving: Sendable {
    func lutCube(for digest: String) -> LUTCube?
}

// Tolerant decoding, as every group: a recipe stored before this tool
// existed decodes with the group nil, and one stored by a later version
// keeps its defaults for any field it doesn't name.
extension EditRecipe.LUT {
    private enum CodingKeys: String, CodingKey {
        case digest, name, inputDomain, intensity, isEnabled
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = Self()
        digest = try c.value(.digest, or: d.digest)
        name = try c.value(.name, or: d.name)
        // A domain added later is a Swift enum: decoding an unknown raw
        // value must fall back, not fail the whole recipe.
        inputDomain = (try? c.value(.inputDomain, or: d.inputDomain)) ?? d.inputDomain
        intensity = try c.value(.intensity, or: d.intensity)
        isEnabled = try c.value(.isEnabled, or: d.isEnabled)
    }
}

extension KeyedDecodingContainer {
    fileprivate func value<T: Decodable>(_ key: Key, or fallback: T) throws -> T {
        try decodeIfPresent(T.self, forKey: key) ?? fallback
    }
}