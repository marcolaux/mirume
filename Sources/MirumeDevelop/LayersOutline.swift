import Foundation
import MirumeCore

/// The rows of the Layers & Masks list: layers topmost first, the selected
/// layer's mask components beneath it, the picture last. Pure, so the
/// panel's order and folding are tested without a window.
public enum LayersOutline {
    public enum Row: Hashable, Identifiable, Sendable {
        case layer(UUID)
        case mask(layer: UUID, component: UUID)
        /// The picture itself, where the global tools apply.
        case image

        public var id: String {
            switch self {
            case .layer(let id): "layer-\(id.uuidString)"
            case .mask(_, let component): "mask-\(component.uuidString)"
            case .image: "image"
            }
        }
    }

    /// Layers as Capture One lists them, the last applied on top, every
    /// layer's components beneath it in the order they apply (always, so
    /// the whole stack reads at a glance; the user asked for that over
    /// unfolding the selected one), and "Image Layer" as the bottom.
    public static func rows(layers: [EditRecipe.Layer]) -> [Row] {
        var rows: [Row] = []
        for layer in layers.reversed() {
            rows.append(.layer(layer.id))
            for component in layer.mask.components {
                rows.append(.mask(layer: layer.id, component: component.id))
            }
        }
        rows.append(.image)
        return rows
    }

    /// "Layer 3": `base` with the first number no existing name uses. The
    /// bare `base` counts as 1, so the second layer is "Layer 2".
    public static func nextName(base: String, taken: Set<String>) -> String {
        var number = 1
        while true {
            let candidate = number == 1 ? base : "\(base) \(number)"
            if !taken.contains(candidate) { return candidate }
            number += 1
        }
    }

    /// The case of a shape, payload aside: what the tool row's buttons mean.
    public static func kindKey(_ shape: EditRecipe.MaskShape) -> String {
        switch shape {
        case .full: "full"
        case .brush: "brush"
        case .linear: "linear"
        case .radial(let gradient): gradient.falloff == .bell ? "controlPoint" : "radial"
        case .subject: "subject"
        case .people: "people"
        case .select: "select"
        case .colorRange: "colorRange"
        case .luminanceRange: "luminanceRange"
        case .face: "face"
        }
    }
}
