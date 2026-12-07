// Tool-level operations on a recipe. Copy/paste, styles and sync all reduce to
// "take these tools' groups from that recipe", so the mapping from a tool to
// its group lives in exactly one switch: adding a tool is one new case here.

extension EditRecipe {
    /// One tool group of a recipe: the unit of copy/paste, styles and sync.
    public enum Tool: String, Sendable, Hashable, Codable, CaseIterable {
        case base, whiteBalance, exposure, highDynamicRange, levels, curves, geometry
        case colorBalance, colorEditor, blackAndWhite, lut, lookMatch
        case clarity, dehaze, vignette, sharpening, noiseReduction, grain, purpleFringe, moire, lens, keystone
        case layers, smoothing
        case monochrome
        case protection, adaptiveTone
        case burnEdges
    }

    /// Tools this recipe changes (non-nil after `normalized`), in `Tool.allCases` order.
    public var tools: [Tool] {
        let recipe = normalized
        return Tool.allCases.filter { tool in
            var probe = EditRecipe()
            Self.copyGroup(tool, from: recipe, into: &probe)
            return probe != EditRecipe()
        }
    }

    /// A recipe holding only these tools' groups from self (others nil).
    public func extracting(_ tools: Set<Tool>) -> EditRecipe {
        var result = EditRecipe()
        result.schema = schema
        for tool in tools { Self.copyGroup(tool, from: self, into: &result) }
        return result
    }

    /// Self with these tools' groups replaced by `other`'s, including replacing
    /// with nil when `other` doesn't change that tool: a paste means "make it
    /// look like the source for these tools", not "add to what is there".
    public func applying(_ other: EditRecipe, tools: Set<Tool>) -> EditRecipe {
        var result = self
        let source = other.normalized
        for tool in tools { Self.copyGroup(tool, from: source, into: &result) }
        return result
    }

    /// Self with only the tools `style` changes replaced: a style layers on
    /// top, so tools it doesn't mention are kept.
    public func applyingStyle(_ style: EditRecipe) -> EditRecipe {
        applying(style, tools: Set(style.tools))
    }

    /// The one place that maps a tool to its group.
    private static func copyGroup(_ tool: Tool, from source: EditRecipe, into target: inout EditRecipe) {
        switch tool {
        case .base: target.base = source.base
        case .whiteBalance: target.whiteBalance = source.whiteBalance
        case .exposure: target.exposure = source.exposure
        case .highDynamicRange: target.highDynamicRange = source.highDynamicRange
        case .levels: target.levels = source.levels
        case .curves: target.curves = source.curves
        case .geometry: target.geometry = source.geometry
        case .colorBalance: target.colorBalance = source.colorBalance
        case .colorEditor: target.colorEditor = source.colorEditor
        case .blackAndWhite: target.blackAndWhite = source.blackAndWhite
        case .lut: target.luts = source.luts
        case .lookMatch: target.lookMatch = source.lookMatch
        case .clarity: target.clarity = source.clarity
        case .dehaze: target.dehaze = source.dehaze
        case .vignette: target.vignette = source.vignette
        case .sharpening: target.sharpening = source.sharpening
        case .noiseReduction: target.noiseReduction = source.noiseReduction
        case .grain: target.grain = source.grain
        case .purpleFringe: target.purpleFringe = source.purpleFringe
        case .moire: target.moire = source.moire
        case .lens: target.lens = source.lens
        case .keystone: target.keystone = source.keystone
        case .layers: target.layers = source.layers
        case .smoothing: target.smoothing = source.smoothing
        case .monochrome: target.monochrome = source.monochrome
        case .protection: target.protection = source.protection
        case .adaptiveTone: target.adaptiveTone = source.adaptiveTone
        case .burnEdges: target.burnEdges = source.burnEdges
        }
    }
}

extension EditRecipe.Tool {
    /// Tools a paste selects by default: everything but crop & rotation and
    /// keystone, which frame one picture rather than give it a look, and
    /// layers, whose masks are drawn on one picture's content (Lightroom and
    /// Capture One both default this way).
    public static let defaultPaste: Set<EditRecipe.Tool> = Set(allCases).subtracting([.geometry, .keystone, .layers])
}
