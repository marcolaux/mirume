import AppKit
import MirumeCore
import MirumeDevelop
import SwiftUI

/// Capture One's Layers & Masks, pinned under the histogram so it stays on
/// screen in every tab: pick a layer here once, and the tab below edits it.
/// Top to bottom: one-click AI layers, the mask tools, the list, and the
/// selected layer's opacity.
///
/// The list is an outline: a layer is an adjustment, and beneath the
/// selected one sit its masks, the parts that add to, subtract from or
/// intersect each other (`EditRecipe.MaskComponent`; "mask" is the word on
/// screen, since one layer holds several). The selected mask's own controls
/// (feather, the brush, a range) are `LayerMaskSection`, at the top of
/// each tab.
struct LayersPanel: View {
    @Environment(DevelopModel.self) private var develop
    @Environment(LayerEditState.self) private var state
    @State private var renaming: UUID?

    var body: some View {
        ToolSection(title: "Layers & Masks", id: "layersPanel") {
            toolRow
            layersLine
            layerList
            opacityRow
            featherRow
        }
        // On the section, not its content: folding the panel doesn't drop
        // the on-picture tool.
        .onAppear(perform: syncOverlay)
        .onChange(of: develop.activeLayerID) { _, id in
            // A mask row in another layer sets the layer and then the mask;
            // this runs after both, so it must keep a mask that belongs to
            // the new layer or every such click would land on the last one.
            let layer = develop.layers.first { $0.id == id }
            if !(layer?.mask.components.contains { $0.id == state.activeComponentID } ?? false) {
                state.activeComponentID = nil
            }
            if id == nil { state.erases = false }
            syncOverlay()
        }
        .onChange(of: develop.canUseOverlay) { _, _ in syncOverlay() }
    }

    private var activeLayer: EditRecipe.Layer? {
        develop.layers.first { $0.id == develop.activeLayerID }
    }

    private var hasSource: Bool { develop.source != nil }

    /// A layer is drawn on in the viewer while one is selected; other
    /// on-canvas tools (crop, range picker with no layer) are left alone.
    private func syncOverlay() {
        if develop.activeLayerID != nil, develop.canUseOverlay {
            if develop.overlayTool == .none { develop.overlayTool = .mask }
        } else if develop.activeLayerID == nil,
                  develop.overlayTool == .mask || develop.overlayTool == .pickRange {
            develop.overlayTool = .none
        }
    }

    private func add(_ kind: EditRecipe.MaskShape.Kind, inverted: Bool = false, title: String? = nil) {
        develop.addMaskLayer(kind, inverted: inverted, title: title)
        state.activeComponentID = nil
        showMaskIfAI(kind)
    }

    /// An AI mask is never drawn by hand, so with Show Mask off nothing
    /// would say what Vision selected: a new layer starts with no
    /// adjustments. Turn it on, as Capture One does when a mask is made.
    private func showMaskIfAI(_ kind: EditRecipe.MaskShape.Kind) {
        if kind.shape.isAI { state.showMask = true }
    }

    // MARK: - Tools

    /// The tools with a gesture on the picture. The two ranges have none
    /// beyond their eyedropper and come from the layer's "+"; heal and
    /// clone make layers and sit in the add-layer menu. The AI masks are
    /// one menu button after these.
    private static let paletteKinds: [EditRecipe.MaskShape.Kind] = [.brush, .linear, .radial, .controlPoint]

    /// Each button takes an equal share of the width rather than a fixed
    /// 26 pt, so the row never overflows the narrowest inspector and
    /// nothing measures the container.
    private var toolRow: some View {
        let current = state.component(in: activeLayer).map { LayersOutline.kindKey($0.shape) }
        return HStack(spacing: 2) {
            ForEach(Self.paletteKinds) { kind in
                toolButton(title: kind.shape.title, systemImage: kind.shape.systemImage,
                           selected: current == LayersOutline.kindKey(kind.shape),
                           help: String(localized: "\(kind.shape.title): click to edit this layer's mask of this kind, or add one. ⌥-click always adds another.")) {
                    useTool(kind)
                }
            }
            aiMenu
            Divider().frame(height: 16).padding(.horizontal, 2)
            toolButton(title: String(localized: "Erase"), systemImage: "eraser",
                       selected: isErasing, help: String(localized: "Paint away from the mask. Hold ⌥ to erase for one stroke; [ and ] change the size."),
                       enabled: activeLayer != nil, action: toggleErase)
        }
        .disabled(!hasSource)
    }

    private func toolButton(title: String, systemImage: String, selected: Bool,
                            help: String? = nil, enabled: Bool = true,
                            action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: systemImage)
                .font(.system(size: 14))
                .frame(maxWidth: .infinity, minHeight: 26)
                .panelNavigation(selected)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .help(Text(verbatim: help ?? title))
        .accessibilityLabel(Text(title))
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    /// Every mask Vision makes, in one place: Subject, Background and
    /// People need no click on the picture, AI Select is drawn by clicking.
    /// Lit while the selected mask is one of them.
    private var aiMenu: some View {
        let selected = state.component(in: activeLayer)?.shape.isAI == true
        return Menu {
            Button {
                useAI(.subject)
            } label: {
                Label(EditRecipe.MaskShape.subject.title, systemImage: "person.crop.rectangle")
            }
            Button {
                useAI(.subject, inverted: true, title: String(localized: "Background"))
            } label: {
                Label("Background", systemImage: "photo")
            }
            Button {
                useAI(.people)
            } label: {
                Label(EditRecipe.MaskShape.people.title, systemImage: "person.2")
            }
            Divider()
            Button {
                useTool(.select)
            } label: {
                Label(EditRecipe.MaskShape.select(.init()).title, systemImage: EditRecipe.MaskShape.select(.init()).systemImage)
            }
        } label: {
            Image(systemName: "wand.and.stars")
                .font(.system(size: 14))
                .frame(maxWidth: .infinity, minHeight: 26)
                .panelNavigation(selected)
                .contentShape(Rectangle())
        }
        .menuIndicator(.hidden)
        .buttonStyle(.plain)
        .help("AI masks: Subject, Background, People, or AI Select by clicking the picture")
        .accessibilityLabel(Text("AI Masks"))
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    /// Subject, Background or People, by the palette's rule: into the
    /// selected layer, or a new layer named for it when none is selected.
    private func useAI(_ kind: EditRecipe.MaskShape.Kind, inverted: Bool = false, title: String? = nil) {
        if let layer = activeLayer {
            state.activeComponentID = develop.addMaskComponent(kind, inverted: inverted, to: layer.id)
            showMaskIfAI(kind)
        } else {
            add(kind, inverted: inverted, title: title)
        }
    }

    /// A palette: with no layer, the tool starts one. With a layer, it
    /// edits the layer's mask of that kind if there is one (the adding
    /// brush, for the brush) and adds one otherwise; ⌥ adds regardless.
    private func useTool(_ kind: EditRecipe.MaskShape.Kind) {
        let addsAnother = NSEvent.modifierFlags.contains(.option)
        if let layer = activeLayer {
            if kind == .brush { state.erases = false }
            let key = LayersOutline.kindKey(kind.shape)
            let existing = layer.mask.components.first {
                LayersOutline.kindKey($0.shape) == key && (kind != .brush || $0.mode == .add)
            }
            if !addsAnother, let existing {
                state.activeComponentID = existing.id
            } else {
                state.activeComponentID = develop.addMaskComponent(kind, to: layer.id)
            }
        } else {
            develop.addMaskLayer(kind)
            state.activeComponentID = nil
        }
        showMaskIfAI(kind)
        if develop.canUseOverlay { develop.overlayTool = .mask }
    }

    /// Erasing is painting into a subtracting brush component, or erase
    /// strokes in a brush-only mask's own component.
    private var isErasing: Bool {
        guard let component = state.component(in: activeLayer), case .brush = component.shape else { return false }
        return state.erases || component.mode == .subtract
    }

    /// Erase strokes only take away the brush component's own paint, so on
    /// a mask that isn't brush alone (a subject, a gradient) they would cut
    /// nothing: paint into a subtracting brush component there instead.
    private func toggleErase() {
        guard let layer = activeLayer else { return }
        func isBrush(_ c: EditRecipe.MaskComponent) -> Bool { if case .brush = c.shape { true } else { false } }
        if isErasing {
            state.erases = false
            // Back to the adding brush, or else any component that isn't
            // the subtracting one (nil would fall back to the last: it).
            state.activeComponentID = layer.mask.components.first { isBrush($0) && $0.mode == .add }?.id
                ?? layer.mask.components.first { !(isBrush($0) && $0.mode == .subtract) }?.id
            return
        }
        let brushOnly = !layer.mask.components.isEmpty && layer.mask.components.allSatisfy(isBrush)
        if brushOnly, let brush = layer.mask.components.first(where: { $0.mode == .add }) {
            state.erases = true
            state.activeComponentID = brush.id
        } else {
            state.erases = false
            state.activeComponentID = layer.mask.components.first { isBrush($0) && $0.mode == .subtract }?.id
                ?? develop.addMaskComponent(.brush, mode: .subtract, to: layer.id)
        }
        if develop.canUseOverlay { develop.overlayTool = .mask }
    }

    // MARK: - Layers line

    private var layersLine: some View {
        HStack(spacing: 6) {
            Text("Layers").font(.callout)
            addMenu
            Button {
                if let id = develop.activeLayerID { develop.deleteLayer(id) }
            } label: {
                Image(systemName: "minus").frame(width: 18, height: 18).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(activeLayer == nil)
            .help("Delete layer")
            .accessibilityLabel(Text("Delete layer"))

            Spacer(minLength: 4)

            Button { state.showMask.toggle() } label: {
                statusIcon("eye.trianglebadge.exclamationmark", on: state.showMask)
            }
            .buttonStyle(.plain)
            .disabled(activeLayer == nil)
            .help("Show the mask in red (M)")
            .accessibilityLabel(Text("Show Mask"))
            .accessibilityAddTraits(state.showMask ? .isSelected : [])

            let editing = develop.overlayTool == .mask
            Button { develop.overlayTool = editing ? .none : .mask } label: {
                statusIcon("scribble.variable", on: editing)
            }
            .buttonStyle(.plain)
            // Return and Escape end on-picture editing; this is the way back
            // without leaving the layer.
            .disabled(activeLayer == nil || !develop.canUseOverlay)
            .help(develop.canUseOverlay ? "Draw and adjust this mask on the picture. Return or Esc ends."
                                        : "Open the photo in the viewer to draw on it")
            .accessibilityLabel(Text("Edit on Picture"))
            .accessibilityAddTraits(editing ? .isSelected : [])
        }
    }

    private func statusIcon(_ name: String, on: Bool) -> some View {
        Image(systemName: name)
            .panelToggle(on)
    }

    private var addMenu: some View {
        Menu {
            ForEach(EditRecipe.MaskShape.Kind.forNewLayer) { kind in
                Button {
                    add(kind)
                } label: {
                    Label(kind.shape.title, systemImage: kind.shape.systemImage)
                }
            }
            Divider()
            ForEach(EditRecipe.Retouch.Mode.allCases, id: \.self) { mode in
                Button {
                    develop.addRetouchLayer(mode)
                    state.activeComponentID = nil
                } label: {
                    Label(mode.title, systemImage: mode.systemImage)
                }
            }
        } label: {
            Image(systemName: "plus")
        }
        .menuIndicator(.hidden)
        .fixedSize()
        .disabled(!hasSource)
        .help("Add Layer")
        .accessibilityLabel(Text("Add Layer"))
    }

    // MARK: - List

    /// Capped so the list scrolls past a few layers, and derived strictly from
    /// row count rather than measured text so the inspector's layout never loops.
    private static let listHeight: CGFloat = 160

    private var layerList: some View {
        let rows = LayersOutline.rows(layers: develop.layers)
        let height = min(Self.listHeight, max(30, CGFloat(rows.count) * 24 + 6))
        return ScrollViewReader { proxy in
            ScrollView {
                VStack(spacing: 2) {
                    ForEach(rows) { row in
                        switch row {
                        case .layer(let id):
                            if let layer = develop.layers.first(where: { $0.id == id }) {
                                LayerRow(layer: layer, renaming: $renaming).id(row.id)
                            }
                        case .mask(let layerID, let componentID):
                            if let layer = develop.layers.first(where: { $0.id == layerID }),
                               let component = layer.mask.components.first(where: { $0.id == componentID }) {
                                MaskRow(layer: layer, component: component).id(row.id)
                            }
                        case .image:
                            imageLayerRow.id(row.id)
                        }
                    }
                }
                .padding(3)
            }
            .frame(height: height)
            .background(.quaternary.opacity(0.5), in: RoundedRectangle(cornerRadius: 6))
            .onChange(of: develop.activeLayerID) { _, id in
                let target: LayersOutline.Row = id.map { .layer($0) } ?? .image
                withMotion(.snappy(duration: 0.18)) { proxy.scrollTo(target.id, anchor: .top) }
            }
        }
    }

    /// The picture itself: where the global tools apply. Last, as the
    /// bottom of the stack.
    private var imageLayerRow: some View {
        let selected = develop.activeLayerID == nil
        return HStack(spacing: 6) {
            Image(systemName: "photo").frame(width: 18).foregroundStyle(.secondary)
            Text("Image Layer").font(.callout).lineLimit(1)
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 5)
        .frame(height: 22)
        .background(selected ? AnyShapeStyle(.tint.opacity(0.18)) : AnyShapeStyle(.clear),
                    in: RoundedRectangle(cornerRadius: 5))
        .contentShape(Rectangle())
        .onTapGesture { develop.activeLayerID = nil }
        // A tap-gesture row reads as text to VoiceOver: it is the button
        // that selects the picture's own layer.
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text("Image Layer"))
        .accessibilityAddTraits(selected ? [.isButton, .isSelected] : .isButton)
        .accessibilityAction { develop.activeLayerID = nil }
    }

    // MARK: - Opacity

    private var opacityRow: some View {
        let layer = activeLayer
        return EditSlider(
            label: "Opacity",
            value: Binding(
                get: { layer?.opacity ?? 100 },
                set: { value in
                    guard let id = layer?.id else { return }
                    develop.updateLayer(id, live: true) { $0.opacity = value }
                }
            ),
            range: 0...100, defaultValue: 100,
            isEnabled: layer != nil,
            onGesture: develop.gesture(String(localized: "Layer Opacity"))
        )
    }

    /// The selected mask's feather, under the layer's opacity: the two
    /// numbers a layer is adjusted by, in one place. Each mask has its own,
    /// softened before the masks combine.
    private var featherRow: some View {
        let layer = activeLayer
        let component = state.component(in: layer)
        return EditSlider(
            label: "Feather",
            value: Binding(
                get: { component?.feather ?? 0 },
                set: { value in
                    guard let id = layer?.id, let componentID = component?.id else { return }
                    develop.updateLayer(id, live: true) { layer in
                        guard let i = layer.mask.components.firstIndex(where: { $0.id == componentID }) else { return }
                        layer.mask.components[i].feather = value
                    }
                }
            ),
            range: 0...100, defaultValue: 0,
            isEnabled: component != nil,
            help: "Softens the selected mask's edge",
            onGesture: develop.gesture(String(localized: "Mask Feather"))
        )
    }
}

// MARK: - Layer row

private struct LayerRow: View {
    let layer: EditRecipe.Layer
    @Binding var renaming: UUID?
    @Environment(DevelopModel.self) private var develop
    @Environment(LayerEditState.self) private var state
    @State private var draft = ""
    @FocusState private var focused: Bool

    var body: some View {
        let selected = develop.activeLayerID == layer.id
        HStack(spacing: 6) {
            Button {
                develop.updateLayer(layer.id, name: String(localized: "Toggle Layer")) { $0.isEnabled.toggle() }
            } label: {
                Image(systemName: layer.isEnabled ? "eye" : "eye.slash")
                    .frame(width: 18)
                    .foregroundStyle(layer.isEnabled ? .primary : .tertiary)
            }
            .buttonStyle(.plain)
            .help("Show or hide this layer")
            .accessibilityLabel(Text("Show or hide this layer"))
            .accessibilityValue(Text(layer.isEnabled ? "Visible" : "Hidden"))

            if renaming == layer.id {
                TextField("Name", text: $draft)
                    .textFieldStyle(.roundedBorder)
                    .controlSize(.small)
                    .focused($focused)
                    .onSubmit(commitRename)
                    .onExitCommand { renaming = nil }
                    .onAppear {
                        draft = layer.name
                        focused = true
                    }
            } else {
                HStack(spacing: 6) {
                    Text(layer.name)
                        .font(.callout)
                        .lineLimit(1)
                        .foregroundStyle(layer.isEnabled ? .primary : .secondary)
                    if let retouch = layer.retouch {
                        Image(systemName: retouch.mode.systemImage)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .help(retouch.mode.title)
                            .accessibilityLabel(Text(retouch.mode.title))
                    }
                    if layer.isPortrait {
                        Image(systemName: "face.smiling")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .help("Made by the Portrait tools")
                            .accessibilityLabel(Text("Made by the Portrait tools"))
                    }
                    Spacer(minLength: 0)
                    // Its masks are the rows beneath; the "+" adds one.
                    addMaskMenu
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
                .onTapGesture(count: 2) {
                    develop.activeLayerID = layer.id
                    renaming = layer.id
                }
                .onTapGesture { develop.activeLayerID = layer.id }
            }
        }
        .padding(.horizontal, 5)
        .frame(height: 22)
        .background(selected ? AnyShapeStyle(.tint.opacity(0.18)) : AnyShapeStyle(.clear),
                    in: RoundedRectangle(cornerRadius: 5))
        .accessibilityAddTraits(selected ? .isSelected : [])
        .draggable(layer.id.uuidString)
        .dropDestination(for: String.self) { items, _ in
            guard let text = items.first, let moving = UUID(uuidString: text), moving != layer.id,
                  let from = develop.layers.firstIndex(where: { $0.id == moving }),
                  let to = develop.layers.firstIndex(where: { $0.id == layer.id }) else { return false }
            // Dropped on a row: the layer takes that row's place.
            develop.moveLayers(from: IndexSet(integer: from), to: from < to ? to + 1 : to)
            return true
        }
    }

    private var addMaskMenu: some View {
        Menu {
            ForEach(EditRecipe.MaskShape.Kind.allCases) { kind in
                Button {
                    // The new mask is the one being edited, in its layer.
                    develop.activeLayerID = layer.id
                    state.activeComponentID = develop.addMaskComponent(kind, to: layer.id)
                    if kind.shape.isAI { state.showMask = true }
                    if develop.canUseOverlay { develop.overlayTool = .mask }
                } label: {
                    Label(kind.shape.title, systemImage: kind.shape.systemImage)
                }
            }
        } label: {
            Image(systemName: "plus.circle")
                .font(.caption)
                .foregroundStyle(.secondary)
                .frame(width: 18, height: 18)
                .contentShape(Rectangle())
        }
        .menuIndicator(.hidden)
        .buttonStyle(.plain)
        .fixedSize()
        .help("Add a mask to this layer")
        .accessibilityLabel(Text("Add Mask"))
    }

    private func commitRename() {
        let name = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        renaming = nil
        guard !name.isEmpty, name != layer.name else { return }
        develop.updateLayer(layer.id, name: String(localized: "Rename Layer")) { $0.name = name }
    }
}

// MARK: - Mask row

/// One of the selected layer's masks, indented beneath it: its kind, its
/// mode as a badge that is always on show (a subtracting brush must look
/// like one), invert, and delete. Selecting it makes it the one the
/// picture's tools and the mask section act on.
private struct MaskRow: View {
    let layer: EditRecipe.Layer
    let component: EditRecipe.MaskComponent
    @Environment(DevelopModel.self) private var develop
    @Environment(LayerEditState.self) private var state

    var body: some View {
        // Every layer's masks are listed; only the active layer's active one
        // is lit (`component(in:)` falls back to a layer's last mask).
        let selected = develop.activeLayerID == layer.id && state.component(in: layer)?.id == component.id
        HStack(spacing: 6) {
            Image(systemName: component.shape.systemImage)
                .font(.callout)
                .frame(width: 18)
                .foregroundStyle(.secondary)
                // The title beside it names the same kind.
                .accessibilityHidden(true)
            Text(component.shape.title).font(.callout).lineLimit(1)
            Spacer(minLength: 4)

            Menu {
                Picker("Mode", selection: Binding(
                    get: { component.mode },
                    set: { mode in update(String(localized: "Mask Mode")) { $0.mode = mode } }
                )) {
                    Text("Add").tag(EditRecipe.MaskComponent.Mode.add)
                    Text("Subtract").tag(EditRecipe.MaskComponent.Mode.subtract)
                    Text("Intersect").tag(EditRecipe.MaskComponent.Mode.intersect)
                }
                .pickerStyle(.inline)
            } label: {
                // An icon, not the word: the row has to hold a title, this,
                // invert and delete at 212 pt, in German. Subtract and
                // intersect stand out; add is the quiet default.
                Image(systemName: modeIcon)
                    .foregroundStyle(component.mode == .add ? AnyShapeStyle(.secondary) : AnyShapeStyle(.orange))
                    .frame(width: 18, height: 18)
                    .contentShape(Rectangle())
            }
            .menuIndicator(.hidden)
            // Bare, like invert and delete beside it: a bordered menu button
            // was the one boxed thing in the row, and wider than the others.
            .buttonStyle(.plain)
            .fixedSize()
            .help(modeTitle)
            .accessibilityLabel(Text("Mode"))
            .accessibilityValue(Text(modeTitle))

            Button {
                update(String(localized: "Invert Mask")) { $0.isInverted.toggle() }
            } label: {
                Image(systemName: "circle.lefthalf.filled.inverse")
                    .panelToggle(component.isInverted)
            }
            .buttonStyle(.plain)
            .help("Invert this mask")
            .accessibilityLabel(Text("Invert this mask"))
            .accessibilityAddTraits(component.isInverted ? .isSelected : [])

            Button {
                develop.updateLayer(layer.id, name: String(localized: "Delete Mask Component")) {
                    $0.mask.components.removeAll { $0.id == component.id }
                }
            } label: {
                Image(systemName: "xmark")
            }
            .buttonStyle(.borderless)
            .help("Delete this mask")
            .accessibilityLabel(Text("Delete this mask"))
        }
        .padding(.leading, 23)
        .padding(.trailing, 5)
        .frame(height: 22)
        .background(selected ? AnyShapeStyle(.tint.opacity(0.18)) : AnyShapeStyle(.clear),
                    in: RoundedRectangle(cornerRadius: 5))
        .contentShape(Rectangle())
        .onTapGesture {
            develop.activeLayerID = layer.id
            state.activeComponentID = component.id
        }
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private var modeIcon: String {
        switch component.mode {
        case .add: "plus.circle"
        case .subtract: "minus.circle"
        case .intersect: "square.on.square.intersection.dashed"
        }
    }

    private var modeTitle: String {
        switch component.mode {
        case .add: String(localized: "Add")
        case .subtract: String(localized: "Subtract")
        case .intersect: String(localized: "Intersect")
        }
    }

    private func update(_ name: String, _ change: @escaping (inout EditRecipe.MaskComponent) -> Void) {
        develop.updateLayer(layer.id, name: name) { layer in
            guard let index = layer.mask.components.firstIndex(where: { $0.id == component.id }) else { return }
            change(&layer.mask.components[index])
        }
    }
}
