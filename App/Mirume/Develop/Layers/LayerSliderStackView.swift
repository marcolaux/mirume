import AppKit
import MirumeCore
import MirumeDevelop
import Observation
import SwiftUI

/// The active layer's sliders on the picture, beside its selection.
///
/// A short list that is always there (`LayerSliderStack.defaults`, changed by
/// what the user pins), every other slider the layer has been given, and the
/// layer's opacity last. Which rows, and where the stack sits, are the
/// package's rules (`LayerSliders.swift`); this view draws them and turns a
/// drag into the same live edit and undo step the panel's sliders make.
///
/// Sized like the other canvas overlays (the clip view's frame) and
/// transparent to the mouse outside the stack itself.
@MainActor
final class LayerSliderStackView: NSView {
    weak var model: DevelopModel? {
        didSet {
            guard model !== oldValue else { return }
            rebuild()
        }
    }
    weak var state: LayerEditState? {
        didSet {
            guard state !== oldValue else { return }
            rebuild()
        }
    }
    /// A row is being dragged: the mask's handles and its red get out of
    /// the way, so the change is judged on the picture alone.
    var onDragChanged: ((Bool) -> Void)?

    private let stack = LayerSliderStackState()
    private var hosting: NSHostingView<AnyView>?

    override var acceptsFirstResponder: Bool { false }

    /// `point` is in the superview's coordinates. Only the stack takes the
    /// mouse; everywhere else it falls through to the mask overlay beneath.
    override func hitTest(_ point: NSPoint) -> NSView? {
        guard !isHidden, let hosting, !hosting.isHidden else { return nil }
        guard hosting.frame.contains(convert(point, from: superview)) else { return nil }
        return super.hitTest(point)
    }

    /// The mask overlay beneath shows a brush or a move cursor; over the
    /// stack the pointer is an arrow again.
    override func resetCursorRects() {
        guard let hosting, !hosting.isHidden else { return }
        addCursorRect(hosting.frame, cursor: .arrow)
    }

    private func rebuild() {
        hosting?.removeFromSuperview()
        hosting = nil
        guard let model, let state else { return }
        let content = LayerSliderStackContent(stack: stack)
            .environment(model)
            .environment(state)
            .environment(\.colorScheme, .dark)
        let view = NSHostingView(rootView: AnyView(content))
        // The frame is set from the package's metrics; the hosting view
        // must not resize itself around them.
        view.sizingOptions = []
        view.isHidden = true
        addSubview(view)
        hosting = view
        observe()
        update()
    }

    private func observe() {
        guard let model, let state else { return }
        withObservationTracking {
            _ = model.showsLayerSliders
            _ = model.recipe
            _ = model.activeLayerID
            _ = model.documentSize
            _ = state.activeComponentID
            _ = state.isDrawing
            _ = state.sliderPins
            _ = stack.dragging
        } onChange: { [weak self] in
            // The change has not landed yet (willSet): act a turn later.
            Task { @MainActor in
                guard let self else { return }
                self.update()
                self.observe()
            }
        }
    }

    /// The scroll view moved, zoomed or resized.
    func viewportChanged() { update() }

    override func layout() {
        super.layout()
        update()
    }

    private var draggingReported = false

    private func update() {
        guard let model, let state, let hosting else { return }
        let dragging = stack.dragging != nil
        if dragging != draggingReported {
            draggingReported = dragging
            onDragChanged?(dragging)
        }
        let layer = model.activeLayerID.flatMap { id in model.layers.first { $0.id == id } }
        if stack.layerID != layer?.id {
            stack.layerID = layer?.id
            stack.sticky = []
        }
        guard model.showsLayerSliders, let layer, !state.isDrawing else {
            if !hosting.isHidden {
                hosting.isHidden = true
                window?.invalidateCursorRects(for: self)
                Trace.note("layer sliders / hidden")
            }
            return
        }
        let monochrome = model.isMonochromePicture
        let rows = LayerSliderStack.rows(adjustments: layer.adjustments, monochrome: monochrome,
                                         pins: state.sliderPins, sticky: stack.sticky)
        // What shows now beyond the pinned rows stays until the layer is
        // selected again, so a row dragged back to zero does not jump away.
        let extras = Set(rows.sliders).subtracting(LayerSliderStack.pinned(pins: state.sliderPins, monochrome: monochrome))
        if !extras.isSubset(of: stack.sticky) { stack.sticky.formUnion(extras) }

        // A drag changes values, never the selection: the stack stays put
        // under the pointer until the drag is over.
        if dragging, !hosting.isHidden { return }
        let chips = LayerSliderStack.chips(adjustments: layer.adjustments)
        let size = LayerSliderMetrics.size(rows: rows.sliders.count, hasChips: !chips.isEmpty || rows.overflow > 0)
        let origin = LayerSliderPlacement.origin(selection: selectionRect(of: layer, model: model, state: state),
                                                 size: size, bounds: bounds)
        let frame = NSRect(x: origin.x.rounded(), y: origin.y.rounded(), width: size.width, height: size.height)
        if hosting.frame != frame || hosting.isHidden {
            if hosting.isHidden || hosting.frame.size != frame.size {
                Trace.note("layer sliders / shown rows=\(rows.sliders.map(\.rawValue).joined(separator: ",")) "
                    + "overflow=\(rows.overflow) chips=\(chips.count) frame=\(frame) in=\(bounds.size)")
            }
            hosting.frame = frame
            hosting.isHidden = false
            window?.invalidateCursorRects(for: self)
        }
    }

    /// The selection's bounding box in this view, from the mask being
    /// edited, else the layer's first mask that has a shape of its own.
    private func selectionRect(of layer: EditRecipe.Layer, model: DevelopModel, state: LayerEditState) -> CGRect? {
        guard let source = model.source,
              let document = (superview as? NSScrollView)?.documentView,
              document.bounds.width > 0, document.bounds.height > 0 else { return nil }
        let frame = source.orientedSize
        let shapes = [state.component(in: layer)?.shape].compactMap { $0 } + layer.mask.components.map(\.shape)
        guard let outline = shapes.lazy.compactMap({ LayerSliderPlacement.outline(of: $0, frame: frame) }).first else {
            return nil
        }
        let recipe = model.recipe
        let size = document.bounds.size
        let points = outline.map { point -> NSPoint in
            let o = GeometryMath.outputPoint(point, geometry: recipe.geometry, keystone: recipe.keystone, frame: frame)
            return convert(NSPoint(x: o.x * size.width, y: (1 - o.y) * size.height), from: document)
        }
        guard let minX = points.map(\.x).min(), let maxX = points.map(\.x).max(),
              let minY = points.map(\.y).min(), let maxY = points.map(\.y).max() else { return nil }
        return CGRect(x: minX, y: minY, width: maxX - minX, height: maxY - minY)
    }
}

/// What the stack remembers while one layer stays selected.
@MainActor
@Observable
final class LayerSliderStackState {
    var layerID: UUID?
    /// Rows beyond the pinned ones that have shown for this layer.
    var sticky: Set<LayerSlider> = []
    /// The row under a drag; the others fade while it lasts.
    var dragging: String?
}

extension LayerSlider {
    /// The panel's own label for the slider, so both say one word.
    var title: LocalizedStringResource {
        switch self {
        case .exposure: "Exposure"
        case .contrast: "Contrast"
        case .highlights: "Highlights"
        case .shadows: "Shadows"
        case .structure: "Structure"
        case .saturation: "Saturation"
        case .brightness: "Brightness"
        case .whites: "White"
        case .blacks: "Black"
        case .clarity: "Clarity"
        case .dehaze: "Dehaze"
        case .fineStructure: "Fine Structure"
        case .dynamicBrightness: "Dynamic Brightness"
        case .amplifyWhites: "Amplify Whites"
        case .amplifyBlacks: "Amplify Blacks"
        case .softContrast: "Soft Contrast"
        case .structureShadows: "Structure Shadows"
        case .structureMidtones: "Structure Midtones"
        case .structureHighlights: "Structure Highlights"
        case .clarityStructure: "Clarity Structure"
        case .smoothing: "Smoothing"
        }
    }
}

private struct LayerSliderStackContent: View {
    let stack: LayerSliderStackState
    @Environment(DevelopModel.self) private var develop
    @Environment(LayerEditState.self) private var layerState

    var body: some View {
        if let layer = develop.layers.first(where: { $0.id == develop.activeLayerID }) {
            content(layer)
        }
    }

    private func content(_ layer: EditRecipe.Layer) -> some View {
        let monochrome = develop.isMonochromePicture
        let rows = LayerSliderStack.rows(adjustments: layer.adjustments, monochrome: monochrome,
                                         pins: layerState.sliderPins, sticky: stack.sticky)
        let chips = LayerSliderStack.chips(adjustments: layer.adjustments)
        let dragging = stack.dragging
        return VStack(spacing: LayerSliderMetrics.rowSpacing) {
            ForEach(rows.sliders, id: \.self) { slider in
                row(slider, in: layer)
                    .opacity(dragging == nil || dragging == slider.rawValue ? 1 : 0.12)
            }
            if !chips.isEmpty || rows.overflow > 0 {
                chipLine(chips, overflow: rows.overflow)
                    .opacity(dragging == nil ? 1 : 0.12)
            }
            Rectangle()
                .fill(.white.opacity(0.16))
                .frame(height: 1)
                .padding(.vertical, (LayerSliderMetrics.separator - 1 - LayerSliderMetrics.rowSpacing) / 2)
                .opacity(dragging == nil ? 1 : 0.12)
            opacityRow(layer)
                .opacity(dragging == nil || dragging == Self.opacityID ? 1 : 0.12)
        }
        .padding(LayerSliderMetrics.padding)
        .frame(width: LayerSliderMetrics.width, alignment: .top)
        .background {
            RoundedRectangle(cornerRadius: 9, style: .continuous)
                .fill(.ultraThinMaterial)
                .overlay(RoundedRectangle(cornerRadius: 9, style: .continuous).strokeBorder(.white.opacity(0.12)))
                .opacity(dragging == nil ? 1 : 0.25)
        }
        .animation(.easeOut(duration: 0.12), value: dragging)
        .contextMenu { pinMenu(monochrome: monochrome) }
    }

    private static let opacityID = "opacity"

    private func row(_ slider: LayerSlider, in layer: EditRecipe.Layer) -> some View {
        let stored = slider.value(in: layer.adjustments)
        let shown = slider.isNegatedOnScreen && stored != 0 ? -stored : stored
        let id = layer.id
        return CanvasSliderRow(
            title: slider.title, value: shown, range: slider.range, neutral: 0, precision: slider.precision,
            set: { value in
                // Zero stays +0: a −0 would be saved, and shown, as "-0".
                let next = slider.isNegatedOnScreen && value != 0 ? -value : value
                develop.updateLayer(id, live: true) { slider.set(next, in: &$0.adjustments) }
            },
            begin: {
                develop.beginGesture()
                stack.dragging = slider.rawValue
            },
            end: { value in
                develop.nameStep(control: String(localized: slider.title), value: value)
                develop.endGesture(slider.tool.title)
                stack.dragging = nil
            })
    }

    private func opacityRow(_ layer: EditRecipe.Layer) -> some View {
        let id = layer.id
        return CanvasSliderRow(
            title: "Opacity", value: layer.opacity, range: 0...100, neutral: 100, precision: 0,
            set: { value in develop.updateLayer(id, live: true) { $0.opacity = value } },
            begin: {
                develop.beginGesture()
                stack.dragging = Self.opacityID
            },
            end: { value in
                develop.nameStep(control: String(localized: "Opacity"), value: value)
                develop.endGesture(String(localized: "Layer Opacity"))
                stack.dragging = nil
            })
    }

    /// What the layer holds that is not one number, and how many sliders
    /// the cap left out. Both are in the Edit panel.
    private func chipLine(_ chips: [EditRecipe.Tool], overflow: Int) -> some View {
        HStack(spacing: 4) {
            Spacer(minLength: 0)
            ForEach(chips, id: \.self) { tool in
                chip(Text(tool.title))
            }
            if overflow > 0 {
                chip(Text(verbatim: "+\(overflow)"))
            }
        }
        .frame(height: LayerSliderMetrics.rowHeight)
        .help("More in the Edit panel")
    }

    private func chip(_ text: Text) -> some View {
        text
            .font(.caption2)
            .lineLimit(1)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(Capsule().fill(.white.opacity(0.14)))
    }

    /// Every slider that can sit on the picture, ticked when it is always
    /// there. The way to pin one that is not showing yet.
    @ViewBuilder
    private func pinMenu(monochrome: Bool) -> some View {
        Section("Keep on the Picture") {
            ForEach(LayerSlider.allCases.filter { !(monochrome && $0.needsColor) }, id: \.self) { slider in
                Toggle(isOn: Binding(
                    get: { layerState.sliderPins.isPinned(slider, monochrome: monochrome) },
                    set: { layerState.sliderPins.setPinned($0, slider, monochrome: monochrome) }
                )) {
                    Text(slider.title)
                }
            }
        }
    }
}

/// One slider on the picture: label, track, value. Drag anywhere on the
/// row; the value moves with the pointer from where it was, never jumps to
/// it, because a stray click on the picture must not change the picture.
/// ⌥ slows the drag to a tenth; a double-click resets.
private struct CanvasSliderRow: View {
    let title: LocalizedStringResource
    let value: Double
    let range: ClosedRange<Double>
    let neutral: Double
    let precision: Int
    let set: (Double) -> Void
    let begin: () -> Void
    /// Told the value as the History list will show it.
    let end: (String) -> Void

    @State private var start: Double?

    private static let labelWidth: CGFloat = 66
    private static let valueWidth: CGFloat = 30

    var body: some View {
        HStack(spacing: 5) {
            Text(title)
                .font(.caption2)
                .lineLimit(1)
                .minimumScaleFactor(0.75)
                .frame(width: Self.labelWidth, alignment: .trailing)
            GeometryReader { proxy in
                track(width: proxy.size.width)
            }
            Text(formatted(value))
                .font(.caption2.monospacedDigit())
                .foregroundStyle(value == neutral ? .secondary : .primary)
                .frame(width: Self.valueWidth, alignment: .trailing)
        }
        .frame(height: LayerSliderMetrics.rowHeight)
        .contentShape(Rectangle())
        .onTapGesture(count: 2) { reset() }
        .gesture(drag)
        .accessibilityElement()
        .accessibilityLabel(Text(title))
        .accessibilityValue(Text(formatted(value)))
        .accessibilityAdjustableAction { direction in
            let step = (range.upperBound - range.lowerBound) / 100
            begin()
            switch direction {
            case .increment: set(clamped(value + step))
            case .decrement: set(clamped(value - step))
            @unknown default: break
            }
            end(signed(value))
        }
    }

    private func track(width: CGFloat) -> some View {
        let span = range.upperBound - range.lowerBound
        let position = CGFloat((value - range.lowerBound) / span) * width
        let zero = CGFloat((neutral - range.lowerBound) / span) * width
        return ZStack(alignment: .leading) {
            Capsule()
                .fill(.white.opacity(0.22))
                .frame(height: 3)
            // From neutral to the value: how far, and which way, at a glance.
            Capsule()
                .fill(.white.opacity(0.7))
                .frame(width: abs(position - zero), height: 3)
                .offset(x: min(position, zero))
            Circle()
                .fill(.white)
                .shadow(color: .black.opacity(0.4), radius: 1, y: 0.5)
                .frame(width: 8, height: 8)
                .offset(x: min(max(position - 4, -4), width - 4))
        }
        .frame(maxHeight: .infinity)
    }

    /// The track is about this wide; a full drag across it is the range.
    private var travel: CGFloat {
        LayerSliderMetrics.width - 2 * LayerSliderMetrics.padding - Self.labelWidth - Self.valueWidth - 10
    }

    private var drag: some Gesture {
        DragGesture(minimumDistance: 2)
            .onChanged { gesture in
                if start == nil {
                    start = value
                    begin()
                }
                guard let start else { return }
                let fine = NSEvent.modifierFlags.contains(.option) ? 0.1 : 1
                let delta = Double(gesture.translation.width / max(travel, 1)) * (range.upperBound - range.lowerBound) * fine
                set(clamped(start + delta))
            }
            .onEnded { _ in
                guard start != nil else { return }
                start = nil
                end(signed(value))
            }
    }

    private func reset() {
        guard value != neutral else { return }
        begin()
        set(neutral)
        end(signed(neutral))
    }

    private func clamped(_ value: Double) -> Double {
        min(max(value, range.lowerBound), range.upperBound)
    }

    private func formatted(_ value: Double) -> String {
        value.formatted(.number.precision(.fractionLength(precision)))
    }

    /// "+12" where the range has a minus side, as the panel names its steps.
    private func signed(_ value: Double) -> String {
        let shown = formatted(value)
        return range.lowerBound < 0 && value > 0 && shown != formatted(0) ? "+" + shown : shown
    }
}
