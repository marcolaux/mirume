import MirumeCore
import MirumeDevelop
import Observation
import SwiftUI

/// What the Layers & Masks panel and the mask overlay share, beyond the recipe:
/// which mask component is being drawn on, the brush, and Show Mask.
/// UI state only; none of it is stored with the photo.
@MainActor
@Observable
final class LayerEditState {
    /// The component the overlay edits. Falls back to the layer's last one.
    var activeComponentID: UUID?
    /// `M`: a red overlay of the active layer's mask.
    var showMask = false
    /// A brush stroke or a gradient is being dragged on the picture. With
    /// Show Mask off the red shows only then, as Capture One's does.
    var isDrawing = false

    /// Brush radius, a fraction of the frame's long edge.
    var brushRadius: Double {
        didSet {
            guard brushRadius != oldValue else { return }
            scheduleBrushDefaultsSave()
        }
    }
    /// 0…100.
    var brushHardness: Double {
        didSet {
            guard brushHardness != oldValue else { return }
            scheduleBrushDefaultsSave()
        }
    }
    var brushFlow: Double {
        didSet {
            guard brushFlow != oldValue else { return }
            scheduleBrushDefaultsSave()
        }
    }
    @ObservationIgnored private var brushSaveTask: Task<Void, Never>?
    /// The panel's eraser switch; ⌥ erases for one stroke.
    var erases = false
    /// A tablet pen's eraser end is the one near the surface: its strokes
    /// erase, as ⌥ does. Set from proximity events by the mask overlay.
    var penIsEraser = false
    /// What pen (or Force Touch) pressure drives, for the next stroke. Each
    /// stroke keeps the pair it was painted with.
    var pressureSizes: Bool { didSet { UserDefaults.standard.set(pressureSizes, forKey: "layerPressureSizes") } }
    var pressureFlows: Bool { didSet { UserDefaults.standard.set(pressureFlows, forKey: "layerPressureFlows") } }

    /// Which sliders are always on the picture beside a layer's selection:
    /// the defaults, changed by what the user pinned or took off. One set
    /// for every photo.
    var sliderPins: LayerSliderPins {
        didSet {
            guard sliderPins != oldValue, let data = try? JSONEncoder().encode(sliderPins) else { return }
            UserDefaults.standard.set(data, forKey: "layerSliderPins")
        }
    }

    static let radiusRange: ClosedRange<Double> = 0.002...0.25

    init() {
        let d = UserDefaults.standard
        func value(_ key: String, _ fallback: Double) -> Double {
            d.object(forKey: key) as? Double ?? fallback
        }
        brushRadius = min(max(value("layerBrushRadius", 0.04), Self.radiusRange.lowerBound), Self.radiusRange.upperBound)
        brushHardness = value("layerBrushHardness", 50)
        brushFlow = value("layerBrushFlow", 100)
        pressureSizes = d.object(forKey: "layerPressureSizes") as? Bool ?? true
        pressureFlows = d.object(forKey: "layerPressureFlows") as? Bool ?? true
        sliderPins = d.data(forKey: "layerSliderPins")
            .flatMap { try? JSONDecoder().decode(LayerSliderPins.self, from: $0) } ?? .init()
    }

    private func scheduleBrushDefaultsSave() {
        let radius = brushRadius
        let hardness = brushHardness
        let flow = brushFlow
        brushSaveTask?.cancel()
        brushSaveTask = Task {
            try? await Task.sleep(for: .milliseconds(250))
            guard !Task.isCancelled else { return }
            let defaults = UserDefaults.standard
            defaults.set(radius, forKey: "layerBrushRadius")
            defaults.set(hardness, forKey: "layerBrushHardness")
            defaults.set(flow, forKey: "layerBrushFlow")
        }
    }

    /// The component the overlay and the brush settings act on.
    func component(in layer: EditRecipe.Layer?) -> EditRecipe.MaskComponent? {
        guard let layer else { return nil }
        return layer.mask.components.first { $0.id == activeComponentID } ?? layer.mask.components.last
    }
}

extension EditRecipe.MaskShape {
    var title: String {
        switch self {
        case .full: String(localized: "Everything")
        case .brush: String(localized: "Brush")
        case .linear: String(localized: "Linear Gradient")
        case .radial(let gradient):
            gradient.falloff == .bell ? String(localized: "Control Point") : String(localized: "Radial Gradient")
        case .subject: String(localized: "Subject")
        case .people: String(localized: "People")
        case .select: String(localized: "AI Select")
        case .colorRange: String(localized: "Color Range")
        case .luminanceRange: String(localized: "Luminance Range")
        case .face(let region): region.part.title
        }
    }

    var systemImage: String {
        switch self {
        case .full: "rectangle.fill"
        case .brush: "paintbrush"
        case .linear: "square.tophalf.filled"
        case .radial(let gradient): gradient.falloff == .bell ? "scope" : "circle.dashed"
        case .subject: "person.crop.rectangle"
        case .people: "person.2"
        case .select: "wand.and.rays"
        case .colorRange: "paintpalette"
        case .luminanceRange: "circle.lefthalf.filled"
        case .face: "face.smiling"
        }
    }

    /// A shape to start from, for each way of adding one. Gradients begin as
    /// a centred band the user then moves; the brush and the AI selection
    /// begin empty.
    static func starting(_ kind: Kind) -> EditRecipe.MaskShape {
        switch kind {
        case .brush: .brush(.init())
        case .linear: .linear(.init(start: .init(x: 0.5, y: 0.35), end: .init(x: 0.5, y: 0.65)))
        case .radial: .radial(.init(center: .init(x: 0.5, y: 0.5), radiusX: 0.25, radiusY: 0.18))
        // A control point: a round bell that picks the tones and colours
        // like the one under it. Colour finds nothing to tell apart on a
        // picture without any, and does no harm there.
        case .controlPoint: .radial(.init(center: .init(x: 0.5, y: 0.5), radiusX: 0.12, radiusY: 0.12, feather: 100,
                                          falloff: .bell, tone: 50, color: 50))
        case .subject: .subject
        case .people: .people
        case .select: .select(.init())
        case .full: .full
        case .colorRange: .colorRange(.init(hue: 30))
        case .luminanceRange: .luminanceRange(.init(low: 0.6, high: 1, softness: 0.1))
        }
    }

    enum Kind: CaseIterable, Identifiable {
        case brush, linear, radial, controlPoint, subject, people, select, full, colorRange, luminanceRange
        var id: Self { self }
        /// How a layer can begin: with a drawn or AI shape. Ranges refine an
        /// existing mask, so they are only offered as components.
        static let forNewLayer: [Kind] = [.brush, .linear, .radial, .controlPoint, .subject, .people, .select, .full]
        var shape: EditRecipe.MaskShape { EditRecipe.MaskShape.starting(self) }
    }
}

extension EditRecipe.FaceRegion.Part {
    var title: String {
        switch self {
        case .skin: String(localized: "Skin")
        case .eyes: String(localized: "Eyes")
        case .irises: String(localized: "Irises")
        case .teeth: String(localized: "Teeth")
        case .lips: String(localized: "Lips")
        }
    }
}
