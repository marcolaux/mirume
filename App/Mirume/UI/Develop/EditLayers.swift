import MirumeCore
import MirumeDevelop
import SwiftUI

/// The selected mask's own controls: the brush's, an AI mask's status, a
/// range's, and heal or clone's. The layer's masks are rows in the Layers
/// & Masks list, and opacity and feather sit under that list; this is at
/// the top of every tab, only while the selected mask has something here.
struct LayerMaskSection: View {
    let layer: EditRecipe.Layer
    @Environment(DevelopModel.self) private var develop
    @Environment(LayerEditState.self) private var state

    /// Whether the section has anything to show for a layer's selected
    /// mask: a gradient has none (its handles are on the picture), and an
    /// empty section would be a header over nothing.
    static func hasControls(layer: EditRecipe.Layer, component: EditRecipe.MaskComponent?) -> Bool {
        if layer.retouch != nil { return true }
        guard let component else { return layer.mask.components.isEmpty }
        switch component.shape {
        // A gradient's handles are on the picture; its selectivity is here.
        case .brush, .select, .subject, .people, .colorRange, .luminanceRange, .linear, .radial: return true
        case .full, .face: return false
        }
    }

    var body: some View {
        ToolSection(title: "Mask: \(layer.name)", id: "mask") {
            if let retouch = layer.retouch {
                retouchControls(retouch)
            }

            if let component = state.component(in: layer) {
                // Which of the layer's masks this is about.
                Label(component.shape.title, systemImage: component.shape.systemImage)
                    .font(.callout)
                    .foregroundStyle(.secondary)

                switch component.shape {
                case .brush: brushControls
                case .select: selectHints(component)
                case .subject, .people: aiStatus(component)
                case .colorRange(let range): colorRangeControls(component, range)
                case .luminanceRange(let range): luminanceControls(component, range)
                case .radial(let gradient): radialControls(component, gradient)
                case .linear(let gradient): linearControls(component, gradient)
                default: EmptyView()
                }
            } else {
                Text("This layer has no mask yet. Pick a tool above.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
        }
    }

    /// What Vision made of the picture: still looking, found nothing, or
    /// failed. A found mask says nothing here; it shows in red with Show
    /// Mask, which adding the layer turns on.
    @ViewBuilder
    private func aiStatus(_ component: EditRecipe.MaskComponent) -> some View {
        let outcome = develop.aiMaskOutcome(for: component)
        // Read here so the body re-evaluates each second while waiting.
        let _ = waitTick
        let text: Text? = switch outcome {
        case nil:
            // Vision runs on a render of the picture, so first the file has
            // to arrive; then, once per Mac, Apple's model (the store flags
            // that, which is not observable); then it looks.
            develop.isLoadingSource
                ? Text("Waiting for the picture to finish loading.")
                : AIMaskStore.isDownloadingAssets
                    ? downloadNotice
                    : Text("Looking…")
        case .ready:
            nil
        case .empty:
            switch component.shape {
            case .people: Text("No people were found in this picture.")
            case .select: Text("Nothing was found at these points. Click elsewhere.")
            default: Text("No subject was found in this picture.")
            }
        case .failed(let reason):
            Text("The selection could not be made: \(reason)")
        }
        if let text {
            Divider().padding(.vertical, 2)
            text
                .font(.caption)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
                // While nothing has finished, look again each second: the
                // download flag is not observable, and a wait that never
                // changes its words reads as a hang.
                .task(id: component.id) {
                    while !Task.isCancelled, develop.aiMaskOutcome(for: component) == nil {
                        try? await Task.sleep(for: .seconds(1))
                        waitTick += 1
                    }
                }
        }
    }

    @State private var waitTick = 0

    /// What to say while macOS fetches the model: on a hotspot or in Low
    /// Data Mode it will not, by policy, and saying so saves an hour of
    /// waiting (it cost one on 2026-11-05).
    private var downloadNotice: Text {
        NetworkPathWatch.shared.refusesModelDownloads
            ? Text("macOS does not fetch the selection model (48 MB) over a personal hotspot or in Low Data Mode. On a regular Wi-Fi it downloads in a minute, once.")
            : Text("macOS is fetching the selection model (48 MB) in the background, once.")
    }

    @ViewBuilder
    private func retouchControls(_ retouch: EditRecipe.Retouch) -> some View {
        CompactSegments(
            selection: Binding(
                get: { retouch.mode },
                set: { mode in
                    develop.updateLayer(layer.id, name: String(localized: "Retouch Mode")) { $0.retouch?.mode = mode }
                }),
            options: EditRecipe.Retouch.Mode.allCases.map { ($0, LocalizedStringKey($0.title)) },
            groupLabel: "Retouch Mode")
        Text(retouch.mode == .heal
             ? "Paint over the blemish, then ⌥-click where the replacement should come from. Drag the marker to move the source."
             : "Paint where the copy should go, then ⌥-click what to copy. Drag the marker to move the source.")
            .font(.caption)
            .foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true)
    }

    @ViewBuilder
    private var brushControls: some View {
        Divider().padding(.vertical, 2)
        EditSlider(
            label: "Size",
            value: Binding(get: { state.brushRadius * 100 }, set: { state.brushRadius = $0 / 100 }),
            range: (LayerEditState.radiusRange.lowerBound * 100)...(LayerEditState.radiusRange.upperBound * 100),
            defaultValue: 4, precision: 1, help: "Brush size, as a share of the picture's long edge. [ and ] change it while drawing.", onGesture: { _ in }
        )
        EditSlider(label: "Hardness", value: Binding(get: { state.brushHardness }, set: { state.brushHardness = $0 }),
                   range: 0...100, defaultValue: 50, help: "How hard the brush's edge is", onGesture: { _ in })
        EditSlider(label: "Flow", value: Binding(get: { state.brushFlow }, set: { state.brushFlow = $0 }),
                   range: 1...100, defaultValue: 100, help: "How much one pass of the brush deposits", onGesture: { _ in })
        Toggle("Erase", isOn: Binding(get: { state.erases }, set: { state.erases = $0 }))
            .help("Paint away from the mask. Hold ⌥ to erase for one stroke; [ and ] change the size.")
        // A pen's pressure, or a Force Touch trackpad's. A mouse has none
        // and paints at the set size and flow whatever these say.
        HStack(spacing: 12) {
            Toggle("Size by Pressure", isOn: Binding(get: { state.pressureSizes }, set: { state.pressureSizes = $0 }))
                .help("A light touch paints a smaller dab, down to a fifth of the size")
            Toggle("Flow by Pressure", isOn: Binding(get: { state.pressureFlows }, set: { state.pressureFlows = $0 }))
                .help("A light touch deposits less")
        }
    }

    /// Writes the component's shape, live (a drag) or as one undo step.
    private func setShape(_ component: EditRecipe.MaskComponent, _ shape: EditRecipe.MaskShape,
                          live: Bool = true, name: String = String(localized: "Range")) {
        develop.updateLayer(layer.id, name: name, live: live) { layer in
            guard let index = layer.mask.components.firstIndex(where: { $0.id == component.id }) else { return }
            layer.mask.components[index].shape = shape
        }
    }

    private func pickerButton() -> some View {
        let active = develop.overlayTool == .pickRange
        let button = Button {
            develop.overlayTool = active ? .mask : .pickRange
        } label: {
            Label("Pick from Picture", systemImage: "eyedropper")
        }
        .controlSize(.small)
        .disabled(!develop.canUseOverlay)
        .help(develop.canUseOverlay ? "Click the picture to set the range from what is there"
                                    : "Open the photo in the viewer to pick from it")
        return Group {
            if active {
                button.buttonStyle(.borderedProminent)
            } else {
                button.buttonStyle(.bordered)
            }
        }
    }

    @ViewBuilder
    private func colorRangeControls(_ component: EditRecipe.MaskComponent, _ range: EditRecipe.ColorRange) -> some View {
        Divider().padding(.vertical, 2)
        HueBandStrip(hue: range.hue, width: range.width)
            .frame(height: 16)
        let gesture = develop.gesture(String(localized: "Color Range"))
        EditSlider(
            label: "Hue",
            value: Binding(get: { range.hue }, set: { value in
                var next = range
                next.hue = value
                setShape(component, .colorRange(next))
            }),
            range: 0...360, defaultValue: 30, gradient: hueGradient, onGesture: gesture)
        EditSlider(
            label: "Width",
            value: Binding(get: { range.width }, set: { value in
                var next = range
                next.width = value
                setShape(component, .colorRange(next))
            }),
            range: 1...180, defaultValue: 30, help: "How wide a band of hues is picked, in degrees", onGesture: gesture)
        EditSlider(
            label: "Smoothness",
            value: Binding(get: { range.smoothness }, set: { value in
                var next = range
                next.smoothness = value
                setShape(component, .colorRange(next))
            }),
            range: 0...100, defaultValue: 20, help: "How softly the band's edges fade", onGesture: gesture)
        pickerButton()
        Text("Picks the pixels near this hue.")
            .font(.caption)
            .foregroundStyle(.secondary)
    }

    /// A radial gradient's falloff and what it selects by tone and colour.
    /// With the bell it is a control point.
    @ViewBuilder
    private func radialControls(_ component: EditRecipe.MaskComponent, _ gradient: EditRecipe.RadialGradient) -> some View {
        Divider().padding(.vertical, 2)
        let name = component.shape.title
        Picker("Falloff", selection: Binding(get: { gradient.falloff }, set: { falloff in
            var next = gradient
            next.falloff = falloff
            setShape(component, .radial(next), live: false, name: name)
        })) {
            Text("Even").tag(EditRecipe.RadialGradient.Falloff.plain)
            Text("Bell").tag(EditRecipe.RadialGradient.Falloff.bell)
        }
        .pickerStyle(.segmented)
        .controlSize(.small)
        .help("Even: full inside, fading to nothing at the outline. Bell: strongest at the centre and fading far beyond the outline, as a control point does.")
        selectivityControls(tone: gradient.tone, color: gradient.color, name: name) { tone, color in
            var next = gradient
            next.tone = tone
            next.color = color
            setShape(component, .radial(next), name: name)
        }
        Text("Drag the shape on the picture. With selectivity above 0, only tones and colours like the one under its centre are selected.")
            .font(.caption)
            .foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true)
    }

    @ViewBuilder
    private func linearControls(_ component: EditRecipe.MaskComponent, _ gradient: EditRecipe.LinearGradient) -> some View {
        Divider().padding(.vertical, 2)
        let name = component.shape.title
        selectivityControls(tone: gradient.tone, color: gradient.color, name: name) { tone, color in
            var next = gradient
            next.tone = tone
            next.color = color
            setShape(component, .linear(next), name: name)
        }
        Text("With selectivity above 0, only tones and colours like the one under the gradient's start are selected.")
            .font(.caption)
            .foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true)
    }

    @ViewBuilder
    private func selectivityControls(tone: Double, color: Double, name: String,
                                     set: @escaping (Double, Double) -> Void) -> some View {
        let gesture = develop.gesture(name)
        EditSlider(label: "Tone Selectivity", value: Binding(get: { tone }, set: { set($0, color) }),
                   range: EditRecipe.RadialGradient.selectivityRange,
                   help: "0 selects every tone. Higher values keep only tones close to the one under the point.",
                   onGesture: gesture)
        // Nothing to compare on a file without colour.
        if !develop.isMonochromeSensor {
            EditSlider(label: "Color Selectivity", value: Binding(get: { color }, set: { set(tone, $0) }),
                       range: EditRecipe.RadialGradient.selectivityRange,
                       help: "0 selects every colour. Higher values keep only colours close to the one under the point, whatever their brightness. It compares the picture's own colours, also after it has been turned black and white.",
                       onGesture: gesture)
        }
    }

    @ViewBuilder
    private func luminanceControls(_ component: EditRecipe.MaskComponent, _ range: EditRecipe.LuminanceRange) -> some View {
        Divider().padding(.vertical, 2)
        let gesture = develop.gesture(String(localized: "Luminance Range"))
        LuminanceRangeBar(
            low: range.low, high: range.high,
            onChange: { low, high in
                var next = range
                next.low = low
                next.high = high
                setShape(component, .luminanceRange(next))
            },
            onGesture: gesture
        )
        .frame(height: 22)
        HStack {
            Text("Low \(Int((range.low * 100).rounded()))")
            Spacer()
            Text("High \(Int((range.high * 100).rounded()))")
        }
        .font(.caption.monospacedDigit())
        .foregroundStyle(.secondary)
        EditSlider(
            label: "Softness",
            value: Binding(get: { range.softness * 100 }, set: { value in
                var next = range
                next.softness = value / 100
                setShape(component, .luminanceRange(next))
            }),
            range: 0...50, defaultValue: 10, help: "How softly the brightness band's edges fade", onGesture: gesture)
        pickerButton()
        Text("Picks the pixels in this brightness band.")
            .font(.caption)
            .foregroundStyle(.secondary)
    }

    @ViewBuilder
    private func selectHints(_ component: EditRecipe.MaskComponent) -> some View {
        Divider().padding(.vertical, 2)
        Text("Click the picture to select what is there. Hold ⌥ and click to leave something out.")
            .font(.callout)
            .foregroundStyle(.secondary)
        if case .select(let selection) = component.shape, !selection.include.isEmpty {
            aiStatus(component)
        }
        if case .select(let selection) = component.shape, !selection.include.isEmpty || !selection.exclude.isEmpty {
            Button("Clear Points") {
                develop.updateLayer(layer.id, name: String(localized: "Clear Selection Points")) { layer in
                    guard let index = layer.mask.components.firstIndex(where: { $0.id == component.id }) else { return }
                    layer.mask.components[index].shape = .select(.init())
                }
            }
            .controlSize(.small)
        }
    }
}

// MARK: - Range visuals

/// The hue ramp with the selected band lit and the rest dimmed.
private struct HueBandStrip: View {
    let hue: Double
    let width: Double

    var body: some View {
        GeometryReader { proxy in
            let w = proxy.size.width
            let half = max(width, 1) / 2
            // The band, as fractions of the strip; it may wrap round 0°/360°.
            let lo = hue - half, hi = hue + half
            let spans: [(Double, Double)] = {
                if lo < 0 { return [(0, hi / 360), ((lo + 360) / 360, 1)] }
                if hi > 360 { return [(0, (hi - 360) / 360), (lo / 360, 1)] }
                return [(lo / 360, hi / 360)]
            }()
            ZStack(alignment: .leading) {
                RoundedRectangle(cornerRadius: 4)
                    .fill(LinearGradient(gradient: hueGradient, startPoint: .leading, endPoint: .trailing))
                Canvas { context, size in
                    var dim = Path()
                    dim.addRect(CGRect(origin: .zero, size: size))
                    for span in spans {
                        dim.addRect(CGRect(x: span.0 * size.width, y: 0,
                                           width: max((span.1 - span.0) * size.width, 1), height: size.height))
                    }
                    context.fill(dim, with: .color(.black.opacity(0.55)), style: FillStyle(eoFill: true))
                    for span in spans {
                        let rect = CGRect(x: span.0 * size.width, y: 0,
                                          width: max((span.1 - span.0) * size.width, 1), height: size.height)
                        context.stroke(Path(rect), with: .color(.white), lineWidth: 1.5)
                    }
                }
            }
            .frame(width: w)
        }
    }
}

/// Two thumbs on a black-to-white track: the band of luminance a range picks.
private struct LuminanceRangeBar: View {
    let low: Double
    let high: Double
    let onChange: (Double, Double) -> Void
    let onGesture: (Bool) -> Void

    @State private var dragging: Thumb?
    private enum Thumb { case low, high }

    var body: some View {
        GeometryReader { proxy in
            let w = max(proxy.size.width, 1)
            ZStack(alignment: .leading) {
                RoundedRectangle(cornerRadius: 4)
                    .fill(LinearGradient(colors: [.black, .white], startPoint: .leading, endPoint: .trailing))
                Rectangle()
                    .stroke(.tint, lineWidth: 2)
                    .frame(width: max((high - low) * w, 2))
                    .offset(x: low * w)
                thumb.offset(x: low * w - 4)
                thumb.offset(x: high * w - 4)
            }
            .contentShape(Rectangle())
            .gesture(DragGesture(minimumDistance: 0)
                .onChanged { drag in
                    let value = min(max(drag.location.x / w, 0), 1)
                    if dragging == nil {
                        onGesture(true)
                        dragging = abs(value - low) <= abs(value - high) ? .low : .high
                    }
                    switch dragging {
                    case .low: onChange(min(value, high), high)
                    case .high: onChange(low, max(value, low))
                    case nil: break
                    }
                }
                .onEnded { _ in
                    dragging = nil
                    onGesture(false)
                })
        }
    }

    private var thumb: some View {
        RoundedRectangle(cornerRadius: 3)
            .fill(.white)
            .shadow(color: .black.opacity(0.4), radius: 1, y: 0.5)
            .frame(width: 8, height: 20)
    }
}

// MARK: - Heal and clone

extension EditRecipe.Retouch.Mode {
    var title: String {
        switch self {
        case .heal: String(localized: "Heal")
        case .clone: String(localized: "Clone")
        }
    }

    var systemImage: String {
        switch self {
        case .heal: "bandage"
        case .clone: "square.on.square.dashed"
        }
    }
}

extension DevelopModel {
    /// A layer whose mask starts as one `kind` component (inverted, for
    /// "Background"). Named for what it does when that is known (Subject,
    /// People, a given title), else "Layer 2", "Layer 3": a layer named
    /// after its first mask misleads once it holds others. One undo step,
    /// and it becomes the layer being edited.
    func addMaskLayer(_ kind: EditRecipe.MaskShape.Kind, inverted: Bool = false, title: String? = nil) {
        let base = title ?? (kind.shape.isAI && kind != .select ? kind.shape.title : String(localized: "Layer"))
        let name = LayersOutline.nextName(base: base, taken: Set(layers.map(\.name)))
        let component = EditRecipe.MaskComponent(kind.shape, isInverted: inverted)
        let layer = EditRecipe.Layer(name: name, mask: .init(components: [component]))
        apply(String(localized: "Add Layer")) { recipe in
            recipe.layers = (recipe.layers ?? []) + [layer]
        }
        activeLayerID = layer.id
        if component.shape.isAI { masksChanged() }
    }

    /// Adds a `kind` component to a layer's mask (one undo step) and returns
    /// its id, for `LayerEditState.activeComponentID`.
    @discardableResult
    func addMaskComponent(_ kind: EditRecipe.MaskShape.Kind, mode: EditRecipe.MaskComponent.Mode = .add,
                          inverted: Bool = false, to layerID: UUID) -> UUID {
        let component = EditRecipe.MaskComponent(kind.shape, mode: mode, isInverted: inverted)
        updateLayer(layerID, name: String(localized: "Add Mask Component")) {
            $0.mask.components.append(component)
        }
        if component.shape.isAI { masksChanged() }
        return component.id
    }

    /// A heal or clone layer: an empty brush target and a source displaced a
    /// little to the right (the user then paints, and ⌥-clicks the real
    /// source). One undo step, and it becomes the layer being edited.
    func addRetouchLayer(_ mode: EditRecipe.Retouch.Mode) {
        var name = mode.title
        let taken = Set(layers.map(\.name))
        var number = 2
        while taken.contains(name) {
            name = "\(mode.title) \(number)"
            number += 1
        }
        var layer = EditRecipe.Layer(name: name, mask: .init(components: [.init(.brush(.init()))]))
        layer.retouch = .init(mode: mode, offset: .init(x: 0.03, y: 0))
        apply(String(localized: "Add Layer")) { recipe in
            recipe.layers = (recipe.layers ?? []) + [layer]
        }
        activeLayerID = layer.id
    }
}
