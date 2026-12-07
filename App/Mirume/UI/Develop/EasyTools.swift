import AppKit
import MirumeCore
import MirumeDB
import MirumeDevelop
import MirumeMedia
import SwiftUI

/// The Edit face in Easy mode (docs/EDIT-MODES-PLAN.md): the tools most
/// photos need, in one scrolling list — Looks, Light, Color, Effects, Crop &
/// Straighten, and Portrait once a face is found.
///
/// The controls are data (`EasyEdit.Control`, in the package): each section
/// draws what `EasyEdit.shownControls` says, its layout's and every other
/// control in use — a style's Whites appears under Light, marked, with Keep
/// in Easy and its own reset, and goes again at its default. What has no
/// Easy-sized control (a curve, the colour editor, layers) is named in the
/// row above the list instead. Both layouts can be edited (Customize
/// Controls).
///
/// Easy has no model of its own. Every control writes the base recipe
/// (`DevelopModel.edit` / `apply`, never into a layer), so History names its
/// steps like Advanced's and Advanced shows the same values. Easy's layout
/// holds no sharpening or noise reduction: an untouched monochrome file
/// keeps the decoder's output.
struct EasyTools: View {
    @Environment(DevelopModel.self) private var develop
    @Environment(\.inspectorIsShown) private var isShown
    /// Faces in the picture on screen once looked for; nil until then.
    @State private var faceCount: Int?

    var body: some View {
        let sections = drawnSections
        VStack(spacing: 0) {
            UnshowableRow()
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(sections.enumerated()), id: \.element.section) { index, entry in
                        if index > 0 { Divider() }
                        EasySection(section: entry.section, shown: entry.shown)
                    }
                    Divider()
                    CustomizeControlsFooter()
                }
                .padding(.bottom, 20)
                // Room for the scroll bar, as Advanced leaves it.
                .padding(.trailing, 6)
            }
        }
        // Whatever left a layer active while Easy was not up (an undo, a
        // snapshot): Easy edits the base picture.
        .onAppear { if develop.activeLayerID != nil { develop.enterEasy() } }
        .task(id: FaceSearch(source: develop.source.map(ObjectIdentifier.init), lens: develop.recipe.lens,
                             isShown: isShown, isVideo: develop.isVideo)) {
            await findFaces()
        }
    }

    /// The sections with something to draw, and what: a section whose
    /// layout is empty and has nothing in use goes (it stays while the
    /// layouts are being edited, for its Add Control).
    private var drawnSections: [(section: EasyEdit.Section, shown: [EasyEdit.Shown])] {
        let customizing = develop.isCustomizingControls
        return EasyEdit.Section.allCases.compactMap { section in
            // Editing the layout lists every control it holds, drawable now or not.
            let shown = develop.shownControls(in: section).filter { customizing || isDrawn($0) }
            if section == .portrait, develop.isVideo { return nil }
            if section == .color, develop.isMonochromeSensor { return nil }
            guard !shown.isEmpty || customizing else { return nil }
            return (section, shown)
        }
    }

    /// The app's own conditions on top of the catalogue's: Intensity needs a
    /// look, and Skin Smoothing a face (or a skin layer already there).
    private func isDrawn(_ shown: EasyEdit.Shown) -> Bool {
        switch shown.control {
        case .lookIntensity: return develop.recipe.luts?.isEmpty == false
        case .matchStrength: return develop.recipe.lookMatch != nil
        case .skinSmoothing: return shown.isRevealed || (faceCount ?? 0) > 0
        default: return true
        }
    }

    private struct FaceSearch: Equatable {
        var source: ObjectIdentifier?
        var lens: EditRecipe.LensCorrection?
        var isShown: Bool
        var isVideo: Bool
    }

    /// Faces are looked for on stills while Easy is up, on a frame that has
    /// rested: a held arrow key starts nothing, and moving on cancels the
    /// wait. Faces already found for this picture show at once.
    private func findFaces() async {
        guard isShown, !develop.isVideo, let source = develop.source else {
            faceCount = nil
            return
        }
        let lens = develop.recipe.normalized.lens
        if let known = FaceMaskStore.shared.faces(in: source, lens: lens) {
            faceCount = known.count
            return
        }
        faceCount = nil
        try? await Task.sleep(for: .milliseconds(250))
        guard !Task.isCancelled else { return }
        let found = await Self.detect(source: source, lens: lens)
        guard !Task.isCancelled, develop.source === source else { return }
        faceCount = found
        // A portrait layer already on the picture wants its mask drawn now.
        if develop.layers.contains(where: \.isPortrait) { develop.masksChanged() }
    }

    @concurrent
    private static func detect(source: DevelopSource, lens: EditRecipe.LensCorrection?) async -> Int {
        let start = ContinuousClock.now
        defer { Trace.note("develop easy face detection \(Trace.ms(since: start))") }
        await FaceMaskStore.shared.detect(in: source, lens: lens)
        return FaceMaskStore.shared.faces(in: source, lens: lens)?.count ?? 0
    }
}

// MARK: - The row

/// What has no Easy-sized control — the curve, the colour wheels and
/// editor, layers, looks stacked after the first — named in one compact
/// row above the list, with Show in Advanced and Reset (one undo step).
private struct UnshowableRow: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        let items = develop.unshowableItems
        if let first = items.first {
            VStack(alignment: .leading, spacing: 6) {
                Text("In Advanced: \(items.map(name).joined(separator: ", "))")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 6) {
                        Spacer(minLength: 0)
                        buttons(first)
                    }
                    VStack(alignment: .trailing, spacing: 4) {
                        buttons(first)
                    }
                    .frame(maxWidth: .infinity, alignment: .trailing)
                }
                .controlSize(.small)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 8)
            Divider()
        }
    }

    @ViewBuilder
    private func buttons(_ first: EasyEdit.Item) -> some View {
        Button("Show in Advanced") { develop.showAdvanced(first) }
            .help("Switch to Advanced and show these tools")
            .fixedSize()
        Button("Reset") { develop.resetUnshowable() }
            .help("Reset only the adjustments Easy doesn't show")
            .fixedSize()
    }

    private func name(_ item: EasyEdit.Item) -> String {
        switch item {
        case .look(let index):
            let luts = develop.recipe.normalized.luts ?? []
            let lut = luts.indices.contains(index) ? luts[index] : nil
            let name = lut.map { $0.name.isEmpty ? String($0.digest.prefix(8)) : $0.name } ?? ""
            return String(localized: "Look “\(name)”")
        case .layer(let id):
            let name = develop.layers.first { $0.id == id }?.name ?? ""
            return String(localized: "Layer “\(name)”")
        case .tool(let tool):
            return Self.sectionTitle(tool)
        }
    }

    /// Advanced's section titles, for the row's few tools.
    private static func sectionTitle(_ tool: EditRecipe.Tool) -> String {
        switch tool {
        case .levels: String(localized: "Levels")
        case .curves: String(localized: "Curve")
        case .colorBalance: String(localized: "Color Balance")
        case .colorEditor: String(localized: "Color Editor")
        case .burnEdges: String(localized: "Burn Edges")
        case .smoothing: String(localized: "Skin Smoothing")
        case .lut: String(localized: "Applied Looks")
        case .layers: String(localized: "Layers & Masks")
        default: AdvancedToolTitles.title(of: EasyEdit.place(of: .tool(tool), in: EditRecipe()).section ?? "")
        }
    }
}

// MARK: - A section

private struct EasySection: View {
    let section: EasyEdit.Section
    let shown: [EasyEdit.Shown]

    @Environment(DevelopModel.self) private var develop

    var body: some View {
        let recipe = develop.recipe.normalized
        let context = develop.easyContext
        ToolSection(title: section.titleKey, id: "easy.\(section.rawValue)",
                    isModified: shown.contains { $0.control.isInUse(recipe, context) }) {
            if develop.isCustomizingControls {
                customizing
            } else {
                ForEach(Array(shown.enumerated()), id: \.element.control) { index, item in
                    let group = item.control.group
                    let startsGroup = group != nil && (index == 0 || shown[index - 1].control.group != group)
                    VStack(alignment: .leading, spacing: 4) {
                        if startsGroup, let group { GroupCaption(group: group) }
                        EasyControlView(control: item.control, section: section)
                            .modifier(RevealedMark(control: item.control, isRevealed: item.isRevealed))
                    }
                }
            }
        }
    }

    /// The layout being edited: each control with its −, those shown only
    /// because they are in use with Keep, and the Add Control menu.
    @ViewBuilder
    private var customizing: some View {
        ForEach(shown, id: \.control) { item in
            HStack(spacing: 8) {
                if item.isRevealed {
                    Button { develop.keepInEasy(item.control) } label: {
                        Image(systemName: "plus.circle.fill")
                            .foregroundStyle(.green)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .help("Keep in Easy")
                    .accessibilityLabel(Text("Keep in Easy"))
                } else {
                    Button { develop.removeFromEasy(item.control) } label: {
                        Image(systemName: "minus.circle.fill")
                            .foregroundStyle(.red)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .help("Remove from Easy")
                    .accessibilityLabel(Text("Remove from Easy"))
                }
                Text(item.control.fullTitle)
                    .font(.callout)
                    .lineLimit(1)
                    .truncationMode(.tail)
                if item.isRevealed {
                    Text("In use")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer(minLength: 0)
            }
            .accessibilityElement(children: .contain)
        }
        let addable = EasyEdit.addableControls(in: section, develop.recipe, develop.easyContext, develop.easyControls)
            .filter { addable in !shown.contains { $0.control == addable } }
        if !addable.isEmpty {
            Menu {
                ForEach(addable, id: \.self) { control in
                    Button(control.fullTitle) { develop.keepInEasy(control) }
                }
            } label: {
                Label("Add Control", systemImage: "plus")
            }
            .menuStyle(.button)
            .controlSize(.small)
            .fixedSize()
        }
    }
}

/// The Advanced tool a run of controls comes from, above the first of them.
private struct GroupCaption: View {
    let group: EasyEdit.Group

    var body: some View {
        Text(group.title)
            .font(.caption.weight(.semibold))
            .foregroundStyle(.secondary)
            .padding(.top, 2)
    }
}

/// A control shown because it is in use, not because the layout has it: a
/// thin accent bar in the section's margin, and under it "In use" with Keep
/// in Easy and its own reset.
private struct RevealedMark: ViewModifier {
    let control: EasyEdit.Control
    let isRevealed: Bool

    @Environment(DevelopModel.self) private var develop

    func body(content: Content) -> some View {
        if isRevealed {
            VStack(alignment: .trailing, spacing: 2) {
                content
                HStack(spacing: 10) {
                    Text("In use")
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                        .help("Shown because it is in use")
                    Button { develop.keepInEasy(control) } label: {
                        Image(systemName: "pin")
                            .font(.caption)
                            .frame(minWidth: 16, minHeight: 14)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.borderless)
                    .help("Keep in Easy")
                    .accessibilityLabel(Text("Keep in Easy"))
                    Button { develop.resetControl(control, name: control.fullTitle) } label: {
                        Image(systemName: "arrow.uturn.backward")
                            .font(.caption)
                            .frame(minWidth: 16, minHeight: 14)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.borderless)
                    .help("Reset")
                    .accessibilityLabel(Text("Reset"))
                    .accessibilityHint(Text(control.fullTitle))
                }
            }
            // In the section's margin, so the label column stays put.
            .overlay(alignment: .leading) {
                Capsule()
                    .fill(Color.accentColor.opacity(0.55))
                    .frame(width: 2)
                    .offset(x: -8)
                    .allowsHitTesting(false)
            }
        } else {
            content
        }
    }
}

// MARK: - One control

private struct EasyControlView: View {
    let control: EasyEdit.Control
    let section: EasyEdit.Section

    @Environment(DevelopModel.self) private var develop

    var body: some View {
        switch control.kind {
        case .slider: slider
        case .toggle: toggle
        case .picker, .action, .custom: special
        }
    }

    private var gesture: (Bool) -> Void { develop.gesture(section.title) }

    @ViewBuilder
    private var slider: some View {
        let context = develop.easyContext
        if let spec = control.slider(context) {
            EditSlider(label: control.label,
                       value: Binding(
                           get: { spec.get(develop.recipe) },
                           set: { value in develop.edit { recipe in recipe = spec.set(value, recipe) } }),
                       range: spec.range, defaultValue: spec.defaultValue, precision: spec.precision,
                       gradient: control.gradient,
                       isEnabled: control == .warmth || control == .tint ? EasyEdit.canSetWhiteBalance(context) : true,
                       help: control.help, onGesture: gesture)
        }
    }

    @ViewBuilder
    private var toggle: some View {
        if let spec = control.toggle {
            HStack {
                Text(control.label)
                    .font(.callout)
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
                Spacer(minLength: 4)
                Toggle(isOn: Binding(
                    get: { spec.get(develop.recipe) },
                    set: { on in develop.apply(control.fullTitle) { recipe in recipe = spec.set(on, recipe) } })) {
                    Text(control.label)
                }
                .labelsHidden()
                .toggleStyle(.switch)
                .controlSize(.small)
            }
        }
    }

    @ViewBuilder
    private var special: some View {
        switch control {
        case .look: EasyLookPicker()
        case .matchLook: MatchLookWell(mode: .easy)
        case .toningPresets: EasyToning()
        case .cropPresets: EasyCropPresets()
        case .cropTool:
            OverlayToolButton(tool: .crop, systemImage: "crop", title: "Crop",
                              help: "Crop on the picture (C)",
                              disabledHelp: "Open the photo in the viewer to crop it")
        case .rotateFlip: EasyRotateFlip()
        case .autoLight:
            autoRow(help: "Set exposure, contrast, highlights and shadows automatically") { await develop.autoLight() }
        case .autoWhiteBalance:
            autoRow(help: "Auto White Balance") { await develop.autoWhiteBalance() }
        case .skinSmoothing: EasySkinSmoothing()
        case .toneCurve:
            picker(selection: develop.recipe.base?.toneCurve ?? .auto,
                   options: [(.auto, "Auto"), (.linear, "Linear Response")]) { recipe, value in
                var base = recipe.base ?? .init()
                base.toneCurve = value
                recipe.base = base
            }
        case .logInterpretation:
            picker(selection: develop.recipe.base?.logInterpretation ?? .automatic,
                   options: [(.automatic, "As in the Viewer"), (.corrected, "Corrected to Rec. 709"),
                             (.asRecorded, "Log as Recorded")]) { recipe, value in
                var base = recipe.base ?? .init()
                base.logInterpretation = value
                recipe.base = base
            }
        case .clarityMethod:
            picker(selection: develop.recipe.clarity?.method ?? .natural,
                   options: [(.natural, "Natural"), (.punch, "Punch"), (.neutral, "Neutral")]) { recipe, value in
                var clarity = recipe.clarity ?? .init()
                clarity.method = value
                recipe.clarity = clarity
            }
        case .grainKind:
            picker(selection: develop.recipe.grain?.kind ?? EasyEdit.easyGrain.kind,
                   options: [(.fine, "Fine"), (.soft, "Soft"), (.harsh, "Harsh"), (.film, "Film")]) { recipe, value in
                var grain = recipe.grain ?? EasyEdit.easyGrain
                grain.kind = value
                recipe.grain = grain
            }
        default:
            EmptyView()
        }
    }

    /// Auto Light and Auto White Balance: one labelled wand at the trailing
    /// edge, a spinner while it runs. Both read a decoded picture.
    private func autoRow(help: LocalizedStringKey, _ action: @escaping () async -> Void) -> some View {
        HStack {
            Spacer()
            AutoButton(systemImage: "wand.and.stars", help: help, title: "Auto",
                       isEnabled: develop.source != nil, action: action)
        }
    }

    private func picker<Value: Hashable>(selection: Value, options: [(Value, LocalizedStringKey)],
                                         write: @escaping (inout EditRecipe, Value) -> Void) -> some View {
        HStack(spacing: 8) {
            Text(control.label)
                .font(.callout)
                .lineLimit(1)
                .minimumScaleFactor(0.8)
                .frame(width: EditLabelWidth.width, alignment: .trailing)
            Picker(selection: Binding(
                get: { selection },
                set: { value in develop.apply(control.fullTitle) { recipe in write(&recipe, value) } })) {
                ForEach(options.indices, id: \.self) { index in
                    Text(options[index].1).tag(options[index].0)
                }
            } label: {
                Text(control.label)
            }
            .labelsHidden()
            .controlSize(.small)
            .fixedSize()
            Spacer(minLength: 0)
        }
    }
}

// MARK: - Looks

/// A look from saved Reference Looks, film simulations, and the user's LUTs:
/// slot 1 of the stack (or a freshly recalculated Reference Look on color
/// stills). The library's management stays in Advanced.
private struct EasyLookPicker: View {
    @Environment(DevelopModel.self) private var develop
    @State private var grid = LUTGridState()
    /// Settled base recipe (without LUTs) used to key LUT previews so 60 Hz
    /// slider drags never churn preview tasks or sweep the preview cache.
    @State private var settledBase = EditRecipe()

    /// Two and a half rows of cells at the narrowest panel: enough to see
    /// that the grid scrolls.
    private static let gridHeight: CGFloat = 176

    private struct PreviewRefreshKey: Equatable {
        let version: Int
        let source: UInt64?
        let recipeLoaded: Bool
    }

    private var refreshKey: PreviewRefreshKey {
        PreviewRefreshKey(
            version: develop.settledRecipeVersion,
            source: develop.source?.instanceID,
            recipeLoaded: develop.isRecipeLoadedForMatch
        )
    }

    private var canShowReferenceLooks: Bool {
        !develop.isVideo && !develop.isMonochromeSensor
    }

    var body: some View {
        let first = develop.recipe.luts?.first
        let base = settledBase
        ScrollView {
            LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 8), count: 3), spacing: 8) {
                noneCell(selected: first == nil)
                if canShowReferenceLooks {
                    ForEach(grid.referenceLooks) { look in
                        referenceCell(look)
                    }
                }
                // Two lists, as Advanced's grid: an imported copy of a
                // bundled stock has the same digest.
                ForEach(grid.bundled) { film in
                    cell(LUTEntry(digest: film.digest, name: film.name, isBundled: true), first: first, base: base)
                }
                ForEach(grid.customs.map { LUTEntry(digest: $0.digest, name: $0.name, isBundled: false) }) { entry in
                    cell(entry, first: first, base: base)
                }
            }
            .padding(2)
        }
        .frame(height: Self.gridHeight)
        .onAppear {
            grid.reload()
            grid.reloadReferenceLooks(from: develop.referenceLookStore)
        }
        // An export that added itself to the library: show it.
        .onChange(of: develop.lutLibraryVersion) { _, _ in grid.reload() }
        // Saved/renamed/deleted Reference Looks: show them right away.
        .onChange(of: develop.referenceLookLibraryVersion) { _, _ in
            grid.reloadReferenceLooks(from: develop.referenceLookStore)
        }
        // Refresh LUT previews only when the recipe settles or the photo changes,
        // avoiding 60 Hz cache churn during interactive slider drags.
        .task(id: refreshKey) {
            var next = develop.recipe.normalized
            next.luts = nil
            if next != settledBase {
                settledBase = next
            }
            grid.sweepUnshown(keeping: next)
        }
    }

    private func referenceCell(_ look: StoredReferenceLook) -> some View {
        ReferenceLookCell(
            look: look,
            thumbnail: grid.referenceThumbnails[look.id],
            aspect: previewAspect,
            isApplying: develop.applyingReferenceLookID == look.id,
            renaming: false,
            renameText: .constant(""),
            onApply: { develop.applyReferenceLook(look) },
            onCommitRename: {},
            onCancelRename: {}
        )
        .contextMenu {
            Button(String(localized: "Apply")) {
                develop.applyReferenceLook(look)
            }
            .disabled(develop.applyingReferenceLookID != nil)
            if let currentID = develop.target?.id, !develop.syncTargets.isEmpty {
                let total = develop.syncTargets.count + 1
                Button(String(localized: "Apply to \(total) Selected Photos")) {
                    develop.applyReferenceLook(look, to: [currentID] + develop.syncTargets)
                }
                .disabled(develop.applyingReferenceLookID != nil)
            }
            Button(String(localized: "Try All 3 Takes…")) {
                develop.tryAllTakes(for: look)
            }
            .disabled(develop.applyingReferenceLookID != nil)
        }
    }

    /// The photo's own shape for the cells, as Advanced's grid has it.
    private var previewAspect: CGFloat {
        guard let size = develop.source?.orientedSize, size.height > 0 else { return 3 / 2 }
        return min(max(size.width / size.height, 0.6), 2.2)
    }

    private func cell(_ entry: LUTEntry, first: EditRecipe.LUT?, base: EditRecipe) -> some View {
        let isFirst = first?.digest == entry.digest
        let isOff = isFirst && first?.isEnabled == false
        let domain = isFirst ? (first?.inputDomain ?? .displaySRGB)
            : grid.customs.first { $0.digest == entry.digest }?.inputDomain ?? .displaySRGB
        return LUTCell(lut: entry, base: base, source: develop.source,
                       slot: isFirst ? 1 : nil, domain: domain, aspect: previewAspect,
                       renaming: false, renameText: .constant(""), grid: grid,
                       selectable: false, checked: false,
                       onApply: { pick(entry) }, onToggleCheck: {}, onRangeCheck: {},
                       onCommitRename: {}, onCancelRename: {}, onRemove: nil)
            // Slot 1 switched off in Advanced: shown, dimmed, and a pick
            // turns it back on.
            .opacity(isOff ? 0.5 : 1)
            .overlay(alignment: .topTrailing) {
                if isOff {
                    Text("Off")
                        .font(.caption2.weight(.semibold))
                        .padding(.horizontal, 4)
                        .padding(.vertical, 1)
                        .background(.regularMaterial, in: Capsule())
                        .padding(4)
                        .allowsHitTesting(false)
                }
            }
    }

    private func noneCell(selected: Bool) -> some View {
        Button {
            removeFirst()
        } label: {
            VStack(spacing: 4) {
                RoundedRectangle(cornerRadius: 6)
                    .strokeBorder(selected ? Color.accentColor : Color.primary.opacity(0.15),
                                  lineWidth: selected ? 2 : 1)
                    .background(RoundedRectangle(cornerRadius: 6).fill(.quaternary.opacity(0.35)))
                    .aspectRatio(previewAspect, contentMode: .fit)
                    .overlay {
                        Image(systemName: "minus.circle")
                            .font(.system(size: 20))
                            .foregroundStyle(.secondary)
                    }
                Text("None")
                    .font(.caption)
                    .lineLimit(1)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("No LUT")
        .accessibilityLabel(Text("None"))
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    /// A pick replaces slot 1, or starts the stack; the slot keeps its
    /// intensity, as Advanced's does, and is switched on. A look is never in
    /// the stack twice.
    private func pick(_ entry: LUTEntry) {
        let domain = grid.customs.first { $0.digest == entry.digest }?.inputDomain ?? .displaySRGB
        develop.apply(String(localized: "Apply LUT")) { recipe in
            var stack = recipe.luts ?? []
            if stack.first?.digest == entry.digest {
                stack[0].isEnabled = true
            } else {
                stack.removeAll { $0.digest == entry.digest }
                if stack.isEmpty {
                    stack = [EditRecipe.LUT(digest: entry.digest, name: entry.name, inputDomain: domain)]
                } else {
                    stack[0].digest = entry.digest
                    stack[0].name = entry.name
                    stack[0].inputDomain = domain
                    stack[0].isEnabled = true
                }
            }
            recipe.luts = stack
        }
    }

    /// None removes slot 1 only; a look stacked after it in Advanced moves up.
    private func removeFirst() {
        develop.apply(String(localized: "Remove LUT")) { recipe in
            guard var stack = recipe.luts, !stack.isEmpty else { return }
            stack.removeFirst()
            recipe.luts = stack.isEmpty ? nil : stack
        }
    }
}

/// The darkroom tonings as swatches, with the current one's name.
private struct EasyToning: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        let toning = develop.recipe.monochrome?.toning ?? .init()
        let preset = EasyEdit.toningPreset(toning)
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Text("Toning")
                    .font(.callout)
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
                    .frame(width: EditLabelWidth.width, alignment: .trailing)
                Text(preset?.title ?? String(localized: "Custom"))
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                Spacer(minLength: 0)
            }
            // A toning with no strength is the neutral one, whatever its hues.
            ToningSwatches(current: toning.isIdentity ? .init() : toning) { chosen in
                develop.apply(String(localized: "Toning: \(chosen.title)")) { recipe in
                    var group = recipe.monochrome ?? .init()
                    group.toning = chosen.toning
                    recipe.monochrome = group
                }
            }
        }
    }
}

// MARK: - Crop & Straighten

/// One chip per shape and the portrait/landscape toggle that turns 4:5 into
/// 5:4; it starts at the picture's own orientation.
private struct EasyCropPresets: View {
    @Environment(DevelopModel.self) private var develop
    private var lock: CropAspectLock { develop.cropAspectLock }
    /// The toggle as the user set it; nil follows the picture.
    @State private var orientation: Bool?

    var body: some View {
        let portrait = isPortrait
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Text("Orientation")
                    .font(.callout)
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
                    .frame(width: EditLabelWidth.width, alignment: .trailing)
                Picker("Orientation", selection: Binding(get: { portrait }, set: { turn(portrait: $0) })) {
                    Label("Portrait Orientation", systemImage: "rectangle.portrait")
                        .labelStyle(.iconOnly)
                        .tag(true)
                    Label("Landscape Orientation", systemImage: "rectangle")
                        .labelStyle(.iconOnly)
                        .tag(false)
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .controlSize(.small)
                .fixedSize()
                Spacer(minLength: 0)
            }
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 56))], spacing: 6) {
                ForEach(EasyEdit.CropPreset.allCases, id: \.self) { preset in
                    let aspect = preset.aspect(portrait: portrait)
                    let isLocked = aspect != nil && lock.aspect == aspect
                    Button {
                        develop.chooseCropAspect(aspect, live: develop.apply)
                    } label: {
                        if let ratio = preset.ratio(portrait: portrait) {
                            Text(LocalizedStringKey(ratio))
                        } else {
                            Text("Original")
                        }
                    }
                    .buttonStyle(.bordered)
                    .tint(isLocked ? .accentColor : nil)
                    .controlSize(.small)
                }
            }
        }
        // Another photo, or a quarter turn: the toggle follows the picture again.
        .onChange(of: develop.target?.id) { _, _ in orientation = nil }
        .onChange(of: develop.recipe.geometry?.quarterTurns) { _, _ in orientation = nil }
    }

    /// The toggle: as set, else the picture's own orientation after its
    /// quarter turns.
    private var isPortrait: Bool {
        if let orientation { return orientation }
        guard let size = develop.orientedPictureSize else { return false }
        return EasyEdit.isPortrait(size, quarterTurns: develop.recipe.geometry?.quarterTurns ?? 0)
    }

    /// Turning the toggle while a shape is locked crops to it the other way up.
    private func turn(portrait: Bool) {
        let was = isPortrait
        orientation = portrait
        guard was != portrait, let locked = lock.aspect,
              let preset = EasyEdit.CropPreset.allCases.first(where: {
                  $0.followsOrientation && $0.aspect(portrait: was) == locked
              }),
              let aspect = preset.aspect(portrait: portrait)
        else { return }
        develop.chooseCropAspect(aspect, live: develop.apply)
    }
}

/// The quarter turns, Auto Straighten and the flips, as Advanced has them.
private struct EasyRotateFlip: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        HStack(spacing: 4) {
            button(String(localized: "Rotate Left"), "rotate.left") { $0.quarterTurns = ($0.quarterTurns + 3) % 4; $0.crop = nil }
            button(String(localized: "Rotate Right"), "rotate.right") { $0.quarterTurns = ($0.quarterTurns + 1) % 4; $0.crop = nil }
            AutoButton(systemImage: "wand.and.stars", help: "Auto Straighten",
                       isEnabled: develop.source != nil) { await develop.autoStraighten() }
            Spacer()
            button(String(localized: "Flip Horizontal"), "arrow.left.and.right.righttriangle.left.righttriangle.right") { $0.flipHorizontal.toggle() }
            button(String(localized: "Flip Vertical"), "arrow.up.and.down.righttriangle.up.righttriangle.down") { $0.flipVertical.toggle() }
        }
    }

    private func button(_ title: String, _ image: String,
                        _ change: @escaping (inout EditRecipe.Geometry) -> Void) -> some View {
        Button {
            develop.apply(title) { recipe in
                var next = recipe.geometry ?? .init()
                change(&next)
                recipe.geometry = next
            }
        } label: {
            Image(systemName: image)
        }
        .buttonStyle(.bordered)
        .controlSize(.small)
        .help(title)
        .accessibilityLabel(Text(title))
    }
}

// MARK: - Portrait

/// Skin Smoothing on every face: one ordinary layer, "Portrait · Skin", the
/// Portrait tab's own (`setPortrait`). Only smoothing changes here; a
/// texture or even tone set in Advanced is kept, and puts the layer in the
/// row.
private struct EasySkinSmoothing: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        let values = PortraitAdjustments.read(.skin, from: develop.portraitLayer(.skin, face: nil)?.adjustments)
        EditSlider(label: "Skin Smoothing",
                   value: Binding(
                       get: { values["smoothing"] },
                       set: { value in
                           var next = PortraitAdjustments.read(
                               .skin, from: develop.portraitLayer(.skin, face: nil)?.adjustments)
                           next["smoothing"] = value
                           develop.setPortrait(.skin, face: nil, next)
                       }),
                   range: 0...100, help: "Softens blotches and uneven tone, keeping pores",
                   onGesture: develop.gesture(String(localized: "Portrait")))
    }
}

// MARK: - Customize Controls

/// The foot of either mode's list: Customize Controls, and while the
/// layouts are being edited, Reset to Default Controls and Done.
struct CustomizeControlsFooter: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        HStack(spacing: 8) {
            if develop.isCustomizingControls {
                Button("Reset to Default Controls") { develop.resetControlsToDefault() }
                    .disabled(!develop.hasCustomControls)
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
                Spacer(minLength: 4)
                Button("Done") { develop.isCustomizingControls = false }
                    .fixedSize()
            } else {
                Spacer(minLength: 0)
                Button {
                    develop.isCustomizingControls = true
                } label: {
                    Label("Customize Controls", systemImage: "slider.horizontal.below.rectangle")
                }
                .help("Add controls to this list or remove them")
            }
        }
        .controlSize(.small)
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }
}

// MARK: - Titles

extension EasyEdit.Section {
    var titleKey: LocalizedStringKey {
        switch self {
        case .looks: "Looks"
        case .light: "Light"
        case .color: "Color"
        case .effects: "Effects"
        case .crop: "Crop & Straighten"
        case .portrait: "Portrait"
        }
    }

    var title: String {
        switch self {
        case .looks: String(localized: "Looks")
        case .light: String(localized: "Light")
        case .color: String(localized: "Color")
        case .effects: String(localized: "Effects")
        case .crop: String(localized: "Crop & Straighten")
        case .portrait: String(localized: "Portrait")
        }
    }
}

extension EasyEdit.Group {
    /// The Advanced tool's own title.
    var title: String {
        switch self {
        case .blackAndWhite: String(localized: "Black & White")
        case .splitTone: String(localized: "Split Tone")
        case .toning: String(localized: "Toning")
        case .adaptiveTone: String(localized: "Adaptive Tone")
        case .protection: String(localized: "Tonality Protection")
        case .base: String(localized: "Base Characteristics")
        case .log: String(localized: "Log Footage")
        case .clarity: String(localized: "Clarity")
        case .structure: String(localized: "Structure")
        case .vignette: String(localized: "Vignetting")
        case .grain: String(localized: "Film Grain")
        case .sharpening: String(localized: "Sharpening")
        case .noise: String(localized: "Noise Reduction")
        case .keystone: String(localized: "Keystone")
        case .lens: String(localized: "Lens Correction")
        }
    }
}

extension EasyEdit.Control {
    /// The control's label, Advanced's where it has one.
    var label: LocalizedStringResource {
        switch self {
        case .look: "Look"
        case .lookIntensity: "Intensity"
        case .matchLook: "Match a Look"
        case .matchStrength: "Finish Strength"
        case .blackAndWhite: "Black & White"
        case .bwRed: "Red"
        case .bwYellow: "Yellow"
        case .bwGreen: "Green"
        case .bwCyan: "Cyan"
        case .bwBlue: "Blue"
        case .bwMagenta: "Magenta"
        case .splitHighlightHue: "Highlight Hue"
        case .splitHighlightSaturation, .splitShadowSaturation, .saturation: "Saturation"
        case .splitShadowHue: "Shadow Hue"
        case .toningPresets: "Toning"
        case .toningSilverHue: "Silver Hue"
        case .toningSilverStrength: "Silver Strength"
        case .toningPaperHue: "Paper Hue"
        case .toningPaperStrength: "Paper Strength"
        case .toningBalance: "Balance"
        case .autoLight: "Auto Light"
        case .exposure: "Exposure"
        case .contrast: "Contrast"
        case .highlights, .protectionHighlights, .structureHighlights: "Highlights"
        case .shadows, .protectionShadows, .structureShadows: "Shadows"
        case .whites: "White"
        case .blacks: "Black"
        case .brightness: "Brightness"
        case .dynamicBrightness: "Dynamic Brightness"
        case .amplifyWhites: "Amplify Whites"
        case .amplifyBlacks: "Amplify Blacks"
        case .softContrast: "Soft Contrast"
        case .toneCurve: "Curve"
        case .highlightRecovery: "Highlight Recovery"
        case .highDynamicRange: "High Dynamic Range"
        case .logInterpretation: "Edit From"
        case .autoWhiteBalance: "Auto White Balance"
        case .warmth: "Warmth"
        case .tint: "Tint"
        case .fade: "Fade"
        case .clarity: "Clarity"
        case .clarityMethod: "Method"
        case .clarityStructure, .structure: "Structure"
        case .structureMidtones: "Midtones"
        case .fineStructure: "Fine Structure"
        case .dehaze: "Dehaze"
        case .vignette: "Vignette"
        case .vignetteMidpoint: "Midpoint"
        case .vignetteRoundness: "Roundness"
        case .vignetteFeather: "Feather"
        case .vignetteCenterX: "Centre X"
        case .vignetteCenterY: "Centre Y"
        case .grain: "Grain"
        case .grainKind: "Type"
        case .grainSize: "Granularity"
        case .grainHardness: "Hardness"
        case .sharpening: "Amount"
        case .sharpeningRadius: "Radius"
        case .sharpeningThreshold: "Threshold"
        case .sharpeningHalo: "Halo Suppression"
        case .noiseLuminance: "Luminance"
        case .noiseColor: "Color"
        case .noiseDetail: "Details"
        case .purpleFringe: "Purple Fringing"
        case .moire: "Moiré"
        case .cropTool: "Crop"
        case .cropPresets: "Aspect Ratios"
        case .angle: "Angle"
        case .rotateFlip: "Rotation & Flip"
        case .keystoneVertical: "Vertical"
        case .keystoneHorizontal: "Horizontal"
        case .keystoneAspect: "Aspect"
        case .lensDistortion: "Distortion"
        case .lensRedCyan: "Red/Cyan"
        case .lensBlueYellow: "Blue/Yellow"
        case .lensFalloff: "Light Falloff"
        case .cameraLensCorrection: "Lens Correction (Camera Profile)"
        case .skinSmoothing: "Skin Smoothing"
        }
    }

    /// The label with its tool's name where the label alone is ambiguous:
    /// for menus, the layout list and History.
    var fullTitle: String {
        let label = String(localized: label)
        guard let group else { return label }
        return "\(group.title) · \(label)"
    }

    var help: LocalizedStringKey? {
        switch self {
        case .warmth: "Cooler to the left, warmer to the right"
        case .tint: "Greener to the left, more magenta to the right"
        case .fade: "Lifts the blacks, as in a faded print"
        case .structure: "Local contrast at every scale, from fine texture to broad shapes. Strong edges are left alone."
        case .vignette: "Darker corners to the left, lighter to the right"
        case .grain: "How strong the grain is"
        default: nil
        }
    }

    var gradient: Gradient? {
        switch self {
        case .warmth: Gradient(colors: [.blue, .white, .yellow])
        case .tint: Gradient(colors: [.green, .white, .pink])
        case .splitHighlightHue, .splitShadowHue, .toningSilverHue, .toningPaperHue: hueGradient
        default: nil
        }
    }
}
