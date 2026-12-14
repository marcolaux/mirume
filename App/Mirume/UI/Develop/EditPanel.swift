import MirumeCore
import MirumeDB
import MirumeDevelop
import SwiftUI

/// The inspector's Edit face: Capture One's tool tabs as an icon row, the
/// histogram pinned above them, and the tools of the chosen tab below — or,
/// in Easy mode (`DevelopModel.editMode`), the essential tools in one list
/// (`EasyTools`, docs/EDIT-MODES-PLAN.md).
///
/// Every control writes through `DevelopModel.edit`, which pushes the recipe
/// straight to the canvas; a drag is bracketed by `beginGesture` /
/// `endGesture`, so it is one undo step however many frames it rendered.
struct EditPanel: View {
    let item: Asset?
    let selectionCount: Int
    var onInteraction: () -> Void = {}
    /// The grid's tiles, for the Navigator.
    let provider: ThumbnailProvider
    /// Clear room below the scroll for the floating foot that lies over this
    /// face: the last control scrolls out from under the pill instead of
    /// catching on it (`InspectorPanel.FootHousing`).
    var bottomPadding: CGFloat = 0

    @Environment(DevelopModel.self) private var develop
    @Environment(LayerEditState.self) private var layerState
    @Environment(\.inspectorIsShown) private var isShown
    @AppStorage(AppSettings.Key.collapsedEditTools) private var collapsedTools = ""

    private var tab: EditTab { develop.editTab }

    var body: some View {
        VStack(spacing: 0) {
            // Easy has no tabs.
            if develop.editMode == .advanced {
                tabBar
                Divider()
            }
            if develop.target == nil {
                placeholder
            } else {
                overview
                if let conflict = develop.editConflict { EditConflictNotice(holder: conflict) }
                if let colleague = develop.teamEditor { TeamEditNotice(author: colleague) }
                if !develop.syncTargets.isEmpty {
                    syncBar
                        .disabled(develop.isEditBlocked)
                }
                if develop.hasForeignDevelopSettings { ForeignSettingsNotice() }
                Divider()
                if develop.editMode == .easy {
                    EasyTools()
                        .disabled(develop.isEditBlocked)
                } else {
                    advancedTools
                }
                // Snapshots and History stay put across tabs, at the foot of
                // the column (the user, 2026-11-29: the top was too busy).
                // They hold the room the floating foot lies over, so the
                // tools' scroll ends above them instead of under the pill.
                // The same in Easy.
                Divider()
                HistoryPanel()
                    .disabled(develop.isEditBlocked)
                    .padding(.bottom, bottomPadding)
            }
        }
        .simultaneousGesture(TapGesture().onEnded { onInteraction() })
        // The Lightroom-settings notice's one file read, on demand: only
        // while this face is on screen, and once the frame has rested — a
        // held arrow key in the viewer must not leave a trail of sidecar
        // reads on the NAS behind the picture it is waiting for.
        .task(id: SidecarCheck(target: develop.target?.id, isShown: isShown)) {
            guard isShown else { return }
            try? await Task.sleep(for: .milliseconds(250))
            guard !Task.isCancelled else { return }
            await develop.checkSidecar()
        }
    }

    private struct SidecarCheck: Equatable {
        var target: AssetID?
        var isShown: Bool
    }

    /// Advanced: Layers & Masks pinned, and the chosen tab's tools.
    @ViewBuilder
    private var advancedTools: some View {
        // Layers & Masks stays put across tabs, as the histogram
        // does: pick a layer once, and every tab below edits it.
        if !develop.isVideo {
            LayersPanel()
                .disabled(develop.isEditBlocked)
            Divider()
        }
        ScrollViewReader { scroller in
            ScrollView {
                // Rules merge where a tool taken out of the layout left two
                // adjacent (`RuleCollapsingStack`).
                RuleCollapsingStack {
                    if develop.isVideo {
                        Text("Clips take the global tools: tone, color, grain, crop and rotation. Sharpening, noise reduction and lens tools are for photos.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .padding(.horizontal, 14)
                            .padding(.vertical, 8)
                        Divider()
                    }
                    // On the Portrait tab too: a portrait layer is a layer.
                    if let layer = develop.layers.first(where: { $0.id == develop.activeLayerID }),
                       LayerMaskSection.hasControls(layer: layer, component: layerState.component(in: layer)) {
                        LayerMaskSection(layer: layer)
                            .disabled(develop.isEditBlocked)
                        Divider()
                    }
                    Group {
                        switch tab {
                        case .base: gated(.base) { BaseTools() }
                        case .geometry: gated(.geometry) { GeometryTools() }
                        case .adjust: AdjustTools()
                        case .color: ColorTools()
                        case .looks: gated(.lut) { LUTTool() }
                        case .portrait: PortraitTab()
                        case .detail: gated(.sharpening) { DetailTools() }
                        }
                    }
                    .disabled(develop.isEditBlocked && tab != .base)
                    Divider()
                    AdvancedCustomizeFooter(tab: tab)
                }
                .padding(.bottom, 20)
                // Room for the scroll bar: with a mouse attached it is
                // always there on a tab long enough to scroll, 15 pt
                // wide over the number fields (measured: fields to
                // x 2806, the bar from 2802 in a panel ending at 2820).
                .padding(.trailing, 6)
            }
            // Easy's Show: once this face is up, to the section it asked for.
            .task(id: develop.revealSection) {
                guard let section = develop.revealSection else { return }
                // A beat for the tab's sections to lay out first.
                try? await Task.sleep(for: .milliseconds(60))
                guard !Task.isCancelled else { return }
                withMotion(.snappy(duration: 0.25)) { scroller.scrollTo(section, anchor: .top) }
                develop.revealSection = nil
            }
        }
    }

    /// Tools that only the base edit has say so while a layer is active,
    /// instead of showing controls that would change nothing.
    @ViewBuilder
    private func gated<Content: View>(_ tool: EditRecipe.Tool, @ViewBuilder _ content: () -> Content) -> some View {
        if develop.canUse(tool) {
            content()
        } else {
            PanelHint(text: Text("These tools apply to the whole picture. Choose Image Layer to use them."))
        }
    }

    private var tabBar: some View {
        HStack(spacing: 2) {
            ForEach(EditTab.allCases) { candidate in
                Button {
                    develop.editTab = candidate
                } label: {
                    Image(systemName: candidate.systemImage)
                        .font(.system(size: 15))
                        .frame(maxWidth: .infinity, minHeight: 26)
                        .panelNavigation(candidate == tab)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(candidate.title)
                .accessibilityLabel(Text(candidate.title))
                .accessibilityAddTraits(candidate == tab ? .isSelected : [])
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
    }

    /// Capture One's Focus Mask: a button, and a chevron for its strength.
    @State private var showingPeakingStrength = false

    /// The histogram and the Navigator side by side, each foldable; folded, one
    /// gives its width to the other. The headers stay put either way, since they are
    /// how a folded one comes back.
    private var overview: some View {
        let histogramOpen = !ToolFold.isCollapsed(Self.histogramFold, in: collapsedTools)
        let navigatorOpen = !ToolFold.isCollapsed(Self.navigatorFold, in: collapsedTools)
        let layout = EditOverviewLayout(histogramOpen: histogramOpen, navigatorOpen: navigatorOpen)
        return VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: Self.overviewSpacing) {
                PanelSectionHeader(
                    title: Text("Histogram"),
                    isExpanded: histogramOpen,
                    onToggle: { fold(Self.histogramFold) },
                    // The toggles change the picture, not the histogram, and have
                    // to stay within reach with it folded.
                    trailing: { if !histogramOpen { pictureToggles } }
                )
                // With the toggles beside it, half the row is not enough: it takes
                // what it needs and the Navigator the rest. Open, the headers
                // share the row evenly, to sit over their columns.
                .fixedSize(horizontal: !histogramOpen, vertical: false)
                .frame(maxWidth: histogramOpen ? .infinity : nil, alignment: .leading)
                PanelSectionHeader(
                    title: Text("Navigator"),
                    isExpanded: navigatorOpen,
                    onToggle: { fold(Self.navigatorFold) }
                )
                .frame(maxWidth: .infinity)
            }
            // A title cut short at the narrowest panel, never wrapped a letter at
            // a time and pushing the whole row taller.
            .lineLimit(1)
            // Its usual place is folded away, and a slow read still has to say so.
            if !histogramOpen { SourceReadNote(fillsSpace: false) }
            if histogramOpen || navigatorOpen {
                HStack(alignment: .top, spacing: Self.overviewSpacing) {
                    if let height = layout.histogramHeight {
                        VStack(spacing: EditOverviewLayout.zoneStripGap) {
                            LiveHistogram()
                                .frame(height: height)
                                .overlay(alignment: .topTrailing) { pictureToggles }
                            zoneStrip
                                .frame(height: EditOverviewLayout.zoneStripHeight)
                        }
                        .frame(maxWidth: .infinity)
                    }
                    if let height = layout.navigatorCanvasHeight {
                        NavigatorTool(provider: provider, canvasHeight: height)
                            .frame(maxWidth: .infinity)
                    }
                }
            }
            if develop.showsLoupe { LoupeView() }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
    }

    private static let histogramFold = "histogram"
    private static let navigatorFold = "navigator"
    private static let overviewSpacing: CGFloat = 10

    private func fold(_ id: String) {
        withMotion(.snappy(duration: 0.18)) {
            collapsedTools = ToolFold.toggling(id, in: collapsedTools)
        }
    }

    private var pictureToggles: some View {
        HStack(spacing: 0) {
            loupeToggle
            // Only while a zone is shown: the zones are chosen on the strip
            // under the histogram, and this is how they are put away again
            // (also with the histogram folded).
            if !develop.shownZones.isEmpty { zonesToggle }
            peakingToggle
            clippingToggle
        }
    }

    /// The loupe: a pinned view of the picture at 100% under the pointer.
    private var loupeToggle: some View {
        Button {
            develop.showsLoupe.toggle()
        } label: {
            Image(systemName: "plus.magnifyingglass")
                .font(.caption)
                .panelToggle(develop.showsLoupe)
        }
        .buttonStyle(.plain)
        .padding(4)
        .help("Show the picture at 100% under the pointer, here in the panel")
        .accessibilityLabel(Text("Loupe"))
        .accessibilityAddTraits(develop.showsLoupe ? .isSelected : [])
    }

    /// Puts the zone display away. There while a zone is shown.
    private var zonesToggle: some View {
        Button {
            develop.shownZones = []
        } label: {
            Image(systemName: "square.split.1x2")
                .rotationEffect(.degrees(90))
                .font(.caption)
                .panelToggle(true)
        }
        .buttonStyle(.plain)
        .padding(4)
        .help("Hide the zone display")
        .accessibilityLabel(Text("Zone Display"))
        .accessibilityAddTraits(.isSelected)
    }

    /// The zone display's selector: eleven chips under the histogram, black
    /// to white, each under the part of the histogram that is its zone, each
    /// hatching its tones on the picture while it is on. (Until 2026-11-30 a
    /// popover behind a toggle; the user wanted it under the histogram, where
    /// Silver Efex has its own.)
    ///
    /// Beside the Navigator a chip is about 12 pt wide and takes no numeral;
    /// with the histogram alone there is room for them.
    private var zoneStrip: some View {
        ViewThatFits(in: .horizontal) {
            zoneChips(labelled: true)
            zoneChips(labelled: false)
        }
    }

    private func zoneChips(labelled: Bool) -> some View {
        HStack(spacing: 1) {
            ForEach(0..<DevelopEngine.zoneCount, id: \.self) { zone in
                let on = develop.shownZones.contains(zone)
                let grey = DevelopEngine.displayLuminance(ofZone: zone)
                Button {
                    if on { develop.shownZones.remove(zone) } else { develop.shownZones.insert(zone) }
                } label: {
                    ZStack {
                        Color(white: grey)
                        if labelled {
                            Text(verbatim: DevelopEngine.zoneName(zone))
                                .font(.system(size: 9, weight: .semibold))
                                .foregroundStyle(grey < 0.5 ? Color.white : Color.black)
                        }
                    }
                    .frame(minWidth: labelled ? 20 : 4, maxWidth: .infinity, maxHeight: .infinity)
                    .overlay(Rectangle().strokeBorder(on ? Color.accentColor : Color.primary.opacity(0.25),
                                                      lineWidth: on ? 2 : 0.5))
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Zone \(DevelopEngine.zoneName(zone)): tones from \(Int((Double(zone) / 11 * 100).rounded())) to \(Int((Double(zone + 1) / 11 * 100).rounded())) percent")
                .accessibilityLabel(Text("Zone \(DevelopEngine.zoneName(zone))"))
                .accessibilityAddTraits(on ? .isSelected : [])
            }
        }
    }

    private var peakingToggle: some View {
        HStack(spacing: 0) {
            Button {
                develop.showsFocusPeaking.toggle()
            } label: {
                Image(systemName: "scope")
                    .font(.caption)
                    .panelToggle(develop.showsFocusPeaking)
            }
            .buttonStyle(.plain)
            .help("Mark the sharpest edges (P)")
            .accessibilityLabel(Text("Focus Peaking"))
            .accessibilityAddTraits(develop.showsFocusPeaking ? .isSelected : [])

            Button {
                showingPeakingStrength.toggle()
            } label: {
                Image(systemName: "chevron.down")
                    // The floor, and a control's affordance rather than a
                    // badge: 8 points of chevron was nearly invisible.
                    .font(.system(size: 10, weight: .semibold))
                    .padding(.vertical, 6)
                    .padding(.trailing, 2)
                    .foregroundStyle(.secondary)
            }
            .buttonStyle(.plain)
            .help("Focus peaking strength")
            .accessibilityLabel(Text("Focus Peaking Strength"))
            .popover(isPresented: $showingPeakingStrength, arrowEdge: .bottom) {
                VStack(alignment: .leading, spacing: 8) {
                    Text("Focus Peaking").font(.callout.weight(.semibold))
                    Slider(value: Binding(
                        get: { develop.focusPeakingStrength },
                        set: { develop.focusPeakingStrength = $0 }), in: 0...1) {
                        Text("Strength")
                    }
                    HStack {
                        Text("Fewer").font(.caption).foregroundStyle(.secondary)
                        Spacer()
                        Text("More").font(.caption).foregroundStyle(.secondary)
                    }
                }
                .padding(14)
                .frame(width: 220)
            }
        }
    }

    /// Capture One's exposure warning, in the histogram's corner.
    private var clippingToggle: some View {
        Button {
            develop.showsClipping.toggle()
        } label: {
            Image(systemName: "exclamationmark.triangle")
                .font(.caption)
                .panelToggle(develop.showsClipping)
        }
        .buttonStyle(.plain)
        .padding(4)
        .help("Show clipped highlights and shadows (W)")
        .accessibilityLabel(Text("Exposure Warning"))
        .accessibilityAddTraits(develop.showsClipping ? .isSelected : [])
    }

    /// Over the grid with several photos selected: make them all look like
    /// the one being edited, as Lightroom's Sync does.
    private var syncBar: some View {
        let count = develop.syncTargets.count
        return HStack {
            Button {
                guard let id = develop.target?.id else { return }
                develop.sync(from: id, to: develop.syncTargets, tools: AdjustmentClipboard.shared.pasteTools)
            } label: {
                Label(count == 1 ? String(localized: "Sync to 1 Selected Photo")
                                 : String(localized: "Sync to \(count) Selected Photos"),
                      systemImage: "arrow.triangle.2.circlepath")
                    // "Mit 12 ausgewählten Fotos synchronisieren" is wider than
                    // the narrowest inspector: let it wrap.
                    .multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .controlSize(.small)
            .help("Apply this photo's adjustments (all but crop & rotation, or what Paste Adjustments Selectively last used) to the other selected photos")
        }
        .padding(.horizontal, 14)
        .padding(.bottom, 6)
    }

    @ViewBuilder
    private var placeholder: some View {
        VStack(spacing: 8) {
            Spacer()
            PanelHint(
                systemImage: "slider.horizontal.3",
                icon: .largeTitle,
                text: item?.kind == .video
                    ? Text("Open the clip in the viewer to edit it")
                    : Text("Select a photo to edit")
            )
            if let item, item.kind == .video {
                Button("Open in Viewer") {
                    develop.openInViewer(item.id)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
            }
            Spacer()
        }
        .frame(maxWidth: .infinity)
    }
}

/// Reference-counts histogram visibility on `DevelopModel` while a histogram
/// view is mounted and the inspector is visible. Guarantees every
/// `beginHistogramObservation()` pairs cleanly with `endHistogramObservation()`.
private struct HistogramObservationModifier: ViewModifier {
    @Environment(DevelopModel.self) private var develop
    @Environment(\.inspectorIsShown) private var isShown
    @State private var isObserving = false

    func body(content: Content) -> some View {
        content
            .onAppear { sync(active: isShown) }
            .onChange(of: isShown) { _, shown in sync(active: shown) }
            .onDisappear { sync(active: false) }
    }

    private func sync(active: Bool) {
        guard active != isObserving else { return }
        isObserving = active
        if active {
            develop.beginHistogramObservation()
        } else {
            develop.endHistogramObservation()
        }
    }
}

/// The panel's histogram with the pointer's marker. Its own view, so the
/// histogram's per-frame updates and the marker's per-move updates redraw
/// this and not the whole panel of tools.
private struct LiveHistogram: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        HistogramView(histogram: develop.histogram, marker: develop.pointerSample)
            .overlay { SourceReadNote(fillsSpace: true) }
            // The zone readout: which of the eleven tonal zones the tone
            // under the pointer falls in.
            .overlay(alignment: .bottomLeading) {
                if let sample = develop.pointerSample {
                    let y = Double(0.2126 * sample.x + 0.7152 * sample.y + 0.0722 * sample.z)
                    let zone = DevelopEngine.zone(forDisplayLuminance: y)
                    Text("Zone \(DevelopEngine.zoneName(zone))")
                        .font(.caption2.monospacedDigit())
                        .padding(.horizontal, 4)
                        .padding(.vertical, 1)
                        .background(.black.opacity(0.55), in: RoundedRectangle(cornerRadius: 3))
                        .foregroundStyle(.white)
                        .padding(3)
                        .accessibilityLabel(Text("Zone under the pointer: \(DevelopEngine.zoneName(zone))"))
                }
            }
            .modifier(HistogramObservationModifier())
    }
}

/// The loupe's picture: a square of the developed frame at 100%, one pixel
/// of the picture on one pixel of the display, around where the pointer is.
private struct LoupeView: View {
    @Environment(DevelopModel.self) private var develop
    @Environment(\.displayScale) private var displayScale

    var body: some View {
        GeometryReader { proxy in
            ZStack {
                Rectangle().fill(.black)
                if let image = develop.loupeImage {
                    Image(decorative: image, scale: displayScale)
                        .interpolation(.none)
                } else {
                    Text("Move the pointer over the picture.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            .frame(width: proxy.size.width, height: proxy.size.height)
            .clipped()
            .onChange(of: proxy.size.width, initial: true) { _, width in
                develop.loupeSide = max(Int((width * displayScale).rounded(.up)), 64)
            }
        }
        .aspectRatio(1.6, contentMode: .fit)
        .clipShape(RoundedRectangle(cornerRadius: 4))
        .accessibilityLabel(Text("Loupe"))
    }
}

/// In the empty histogram while a RAW takes more than a moment to read, so a slow
/// network does not look like a dead panel. Its own view, so a chunk arriving
/// redraws this and not the histogram or the tools.
///
/// In the lower left and on two short lines: the 70 pt strip has its toggles in
/// the top right corner, and the panel can be as narrow as 240 pt.
private struct SourceReadNote: View {
    /// Over the histogram it takes the strip; on its own, only what it needs.
    let fillsSpace: Bool

    @Environment(DevelopModel.self) private var develop

    var body: some View {
        if let read = develop.sourceRead {
            VStack(alignment: .leading, spacing: 4) {
                Text("Reading RAW…")
                Text("\(Self.amount.string(fromByteCount: Int64(read.bytes))) of \(Self.total.string(fromByteCount: Int64(read.total)))")
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
                ProgressView(value: Double(read.bytes), total: Double(max(read.total, 1)))
                    .controlSize(.small)
            }
            .font(.caption)
            .lineLimit(1)
            .padding(8)
            .frame(maxWidth: .infinity, maxHeight: fillsSpace ? .infinity : nil, alignment: .bottomLeading)
            .allowsHitTesting(false)
        }
    }

    /// "13.6 of 43.8 MB": the unit once, and always megabytes, so the figure does
    /// not jump from KB to MB as the read starts.
    private static let amount: ByteCountFormatter = {
        let format = ByteCountFormatter()
        format.allowedUnits = .useMB
        format.allowsNonnumericFormatting = false
        format.includesUnit = false
        return format
    }()

    private static let total: ByteCountFormatter = {
        let format = ByteCountFormatter()
        format.allowedUnits = .useMB
        format.allowsNonnumericFormatting = false
        return format
    }()
}

/// Capture One's tool tabs, those built so far. Layers & Masks is not one:
/// it is pinned above them (`LayersPanel`).
enum EditTab: String, CaseIterable, Identifiable {
    /// Looks (2026-11-09): the LUT stack and the film simulations, moved out
    /// of Color into a tab of their own — the grid wants the column's height.
    case base, geometry, adjust, color, looks, portrait, detail
    var id: String { rawValue }

    var title: String {
        switch self {
        case .base: String(localized: "Base Characteristics")
        case .geometry: String(localized: "Crop & Rotation")
        case .adjust: String(localized: "Exposure & Tone")
        case .color: String(localized: "Color")
        case .looks: String(localized: "Looks")
        case .portrait: String(localized: "Portrait")
        case .detail: String(localized: "Detail")
        }
    }

    var systemImage: String {
        switch self {
        case .base: "camera.aperture"
        case .geometry: "crop.rotate"
        case .adjust: "slider.horizontal.3"
        case .color: "paintpalette"
        case .looks: "film.stack"
        case .portrait: "face.smiling"
        case .detail: "circle.grid.cross"
        }
    }
}

// MARK: - Bindings into the recipe

extension DevelopModel {
    /// A binding to one number inside an optional tool group. Writing creates
    /// the group from its default; the recipe normalises an untouched group
    /// away when it is saved.
    func binding<Group>(_ group: WritableKeyPath<EditRecipe, Group?>, default fallback: Group,
                        _ field: WritableKeyPath<Group, Double>) -> Binding<Double> {
        Binding(
            get: { (self.toolRecipe[keyPath: group] ?? fallback)[keyPath: field] },
            set: { value in
                self.editTools { recipe in
                    var current = recipe[keyPath: group] ?? fallback
                    current[keyPath: field] = value
                    recipe[keyPath: group] = current
                }
            }
        )
    }

    func gesture(_ name: String) -> (Bool) -> Void {
        { [weak self] began in
            if began { self?.beginGesture() } else { self?.endGesture(name) }
        }
    }
}

// MARK: - Base characteristics

private struct BaseTools: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        // A clip has no RAW decoder; a log clip has its interpretation.
        if !develop.isVideo {
            baseCharacteristics
                .disabled(develop.isEditBlocked)
            Divider()
        } else if develop.clipIsLog {
            logInterpretation
                .disabled(develop.isEditBlocked)
            Divider()
        }
        StylesTool()
        // The shipped black-and-white looks use tools a clip does not take.
        if !develop.isVideo, develop.activeLayerID == nil {
            Divider()
            MonochromeStylesTool()
                .disabled(develop.isEditBlocked)
        }
    }

    /// What a log clip is edited from: the corrected picture, or the flat
    /// log signal for grading it yourself. Export bakes in the same.
    private var logInterpretation: some View {
        let current = develop.recipe.base?.logInterpretation ?? .automatic
        return ToolSection(title: "Log Footage", id: "logInterpretation", isModified: current != .automatic,
                           onReset: { develop.apply(String(localized: "Log Footage")) { $0.base = nil } }) {
            Picker("Edit From", selection: Binding(
                get: { current },
                set: { choice in develop.apply(String(localized: "Log Footage")) { recipe in
                    var base = recipe.base ?? .init()
                    base.logInterpretation = choice
                    recipe.base = base
                } }
            )) {
                Text("As in the Viewer").tag(EditRecipe.BaseCharacteristics.LogInterpretation.automatic)
                Text("Corrected to Rec. 709").tag(EditRecipe.BaseCharacteristics.LogInterpretation.corrected)
                Text("Log as Recorded").tag(EditRecipe.BaseCharacteristics.LogInterpretation.asRecorded)
            }
            Text("Log as Recorded edits the flat signal, for grading it yourself. Export bakes in what you see.")
                .font(.caption)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    @ViewBuilder
    private var baseCharacteristics: some View {
        let base = develop.toolRecipe.base ?? .init()
        ToolSection(title: "Base Characteristics", id: "base", isModified: develop.toolRecipe.normalized.base != nil,
                    onReset: { develop.applyTools(String(localized: "Reset Base Characteristics")) { $0.base = nil } }) {
            if develop.isRAW {
                Picker("Curve", selection: Binding(
                    get: { base.toneCurve },
                    set: { curve in develop.applyTools(String(localized: "Curve")) { recipe in
                        var next = recipe.base ?? .init()
                        next.toneCurve = curve
                        recipe.base = next
                    } }
                )) {
                    Text("Auto").tag(EditRecipe.BaseCharacteristics.ToneCurve.auto)
                    Text("Linear Response").tag(EditRecipe.BaseCharacteristics.ToneCurve.linear)
                }
                // Quick settings: each also appears in the tool it decides
                // for (`BaseCharacteristicToggle`).
                BaseCharacteristicToggle("Highlight Recovery", \.highlightRecovery)
                BaseCharacteristicToggle("Lens Correction (Camera Profile)", \.vendorLensCorrection)
                BaseCharacteristicToggle("High Dynamic Range", \.highDynamicRange,
                                         help: "Keep highlights brighter than white from the RAW: shown on an HDR display, kept by HDR HEIF export")
            } else {
                Text("Base characteristics apply to RAW files.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
        }
    }

}

// MARK: - Exposure and tone

private struct AdjustTools: View {
    @Environment(DevelopModel.self) private var develop
    @State private var curveChannel = ToneChannel.rgb
    @State private var levelsChannel = ToneChannel.rgb

    var body: some View {
        // A monochrome sensor has no white balance to set.
        if !develop.isMonochromeSensor {
            whiteBalance
            Divider()
        }
        exposure
        Divider()
        hdr
        if develop.canUse(.adaptiveTone), !develop.isVideo {
            Divider()
            adaptiveTone
        }
        Divider()
        levels
        Divider()
        curves
        // The ends of the whole print's scale: not inside a layer.
        if develop.canUse(.protection), !develop.isVideo {
            Divider()
            protection
        }
        Divider()
        ToneDetailTools()
    }

    // Tone by surroundings: the same slider does different things in a dark
    // corner and in an open sky. Works inside a layer too.
    private var adaptiveTone: some View {
        let gesture = develop.gesture(String(localized: "Adaptive Tone"))
        return ToolSection(title: "Adaptive Tone", id: "adaptiveTone",
                           isModified: develop.toolRecipe.normalized.adaptiveTone != nil,
                           onReset: { develop.applyTools(String(localized: "Reset Adaptive Tone")) {
                               $0.adaptiveTone = nil
                           } }) {
            EditSlider(label: "Dynamic Brightness",
                       value: develop.binding(\.adaptiveTone, default: .init(), \.dynamicBrightness),
                       range: EditRecipe.AdaptiveTone.signedRange,
                       help: "Brightens or darkens each area by what surrounds it, and keeps its texture where a plain brightness curve would flatten it",
                       onGesture: gesture)
            EditSlider(label: "Amplify Whites",
                       value: develop.binding(\.adaptiveTone, default: .init(), \.amplifyWhites),
                       range: EditRecipe.AdaptiveTone.amountRange,
                       help: "Pushes the lighter tones of each area towards white",
                       onGesture: gesture)
            EditSlider(label: "Amplify Blacks",
                       value: develop.binding(\.adaptiveTone, default: .init(), \.amplifyBlacks),
                       range: EditRecipe.AdaptiveTone.amountRange,
                       help: "Pushes the darker tones of each area towards black",
                       onGesture: gesture)
            EditSlider(label: "Soft Contrast",
                       value: develop.binding(\.adaptiveTone, default: .init(), \.softContrast),
                       range: EditRecipe.AdaptiveTone.signedRange,
                       help: "More contrast between large areas, with soft transitions. To the left, the tonal scale is compressed and every area keeps its texture.",
                       onGesture: gesture)
        }
    }

    private var protection: some View {
        let gesture = develop.gesture(String(localized: "Tonality Protection"))
        return ToolSection(title: "Tonality Protection", id: "protection",
                           isModified: develop.toolRecipe.normalized.protection != nil,
                           onReset: { develop.applyTools(String(localized: "Reset Tonality Protection")) {
                               $0.protection = nil
                           } }) {
            EditSlider(label: "Shadows", value: develop.binding(\.protection, default: .init(), \.shadows),
                       range: EditRecipe.TonalityProtection.range,
                       help: "Brings tones that an edit pushed below black back into the shadows instead of clipping them",
                       onGesture: gesture)
            EditSlider(label: "Highlights", value: develop.binding(\.protection, default: .init(), \.highlights),
                       range: EditRecipe.TonalityProtection.range,
                       help: "Brings tones above white back into the highlights instead of clipping them",
                       onGesture: gesture)
        }
    }

    // White balance: Kelvin and tint, from the camera's own as-shot values.
    private var whiteBalance: some View {
        let balance = develop.toolRecipe.whiteBalance
        let asShot = develop.asShot
        let isCustom = balance?.temperature != nil || balance?.tint != nil
        return ToolSection(title: "White Balance", id: "wb", isModified: isCustom,
                           onReset: { develop.applyTools(String(localized: "White Balance: As Shot")) { $0.whiteBalance = nil } }) {
            HStack {
                Text("Mode").font(.callout).frame(width: EditLabelWidth.width, alignment: .trailing)
                Text(isCustom ? "Custom" : "As Shot")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
                Spacer(minLength: 4)
                OverlayToolButton(tool: .whiteBalance, systemImage: "eyedropper",
                                  help: "Click a neutral grey on the picture to set the white balance",
                                  disabledHelp: "Open the photo in the viewer to pick a white balance")
                AutoButton(systemImage: "wand.and.stars", help: "Auto White Balance",
                           isEnabled: develop.source != nil) { await develop.autoWhiteBalance() }
            }
            let gesture = develop.gesture(String(localized: "White Balance"))
            if develop.isRAW, develop.activeLayerID == nil {
                EditSlider(
                    label: "Kelvin",
                    value: Binding(
                        get: { balance?.temperature ?? asShot?.temperature ?? 5500 },
                        set: { value in develop.editTools { recipe in
                            var next = recipe.whiteBalance ?? .init()
                            next.temperature = value
                            if next.tint == nil { next.tint = asShot?.tint }
                            recipe.whiteBalance = next
                        } }
                    ),
                    range: 2000...15000,
                    defaultValue: asShot?.temperature ?? 5500,
                    scale: .mired,
                    gradient: Gradient(colors: [.blue, .white, .yellow]),
                    isEnabled: asShot != nil,
                    onGesture: gesture
                )
                EditSlider(
                    label: "Tint",
                    value: Binding(
                        get: { balance?.tint ?? asShot?.tint ?? 0 },
                        set: { value in develop.editTools { recipe in
                            var next = recipe.whiteBalance ?? .init()
                            next.tint = value
                            if next.temperature == nil { next.temperature = asShot?.temperature }
                            recipe.whiteBalance = next
                        } }
                    ),
                    range: -150...150,
                    defaultValue: asShot?.tint ?? 0,
                    precision: 1,
                    gradient: Gradient(colors: [.green, .white, .pink]),
                    isEnabled: asShot != nil,
                    onGesture: gesture
                )
            } else {
                // A still has no as-shot to return to: shift from neutral.
                EditSlider(
                    label: "Kelvin",
                    value: Binding(
                        get: { balance?.temperature ?? 6500 },
                        set: { value in develop.editTools { recipe in
                            var next = recipe.whiteBalance ?? .init()
                            next.temperature = value
                            recipe.whiteBalance = next
                        } }
                    ),
                    range: 2000...15000, defaultValue: 6500, scale: .mired,
                    gradient: Gradient(colors: [.blue, .white, .yellow]),
                    onGesture: gesture
                )
                EditSlider(
                    label: "Tint",
                    value: Binding(
                        get: { balance?.tint ?? 0 },
                        set: { value in develop.editTools { recipe in
                            var next = recipe.whiteBalance ?? .init()
                            next.tint = value
                            recipe.whiteBalance = next
                        } }
                    ),
                    range: -150...150, precision: 1,
                    gradient: Gradient(colors: [.green, .white, .pink]),
                    onGesture: gesture
                )
            }
        }
    }

    private var exposure: some View {
        let gesture = develop.gesture(String(localized: "Exposure"))
        return ToolSection(title: "Exposure", id: "exposure", isModified: develop.toolRecipe.normalized.exposure != nil,
                           onReset: { develop.applyTools(String(localized: "Reset Exposure")) { $0.exposure = nil } }) {
            EditSlider(label: "Exposure", value: develop.binding(\.exposure, default: .init(), \.exposure),
                       range: -4...4, precision: 2, onGesture: gesture)
            EditSlider(label: "Contrast", value: develop.binding(\.exposure, default: .init(), \.contrast),
                       range: -100...100, onGesture: gesture)
            EditSlider(label: "Brightness", value: develop.binding(\.exposure, default: .init(), \.brightness),
                       range: -100...100, onGesture: gesture)
            EditSlider(label: "Saturation", value: develop.binding(\.exposure, default: .init(), \.saturation),
                       range: -100...100, onGesture: gesture)
        }
    }

    private var hdr: some View {
        let gesture = develop.gesture(String(localized: "High Dynamic Range"))
        // The decoder's highlight recovery and HDR flag are Base
        // Characteristics values, but they decide what these sliders have to
        // work with, so a RAW shows them here too. The section's reset covers
        // them.
        let base = develop.toolRecipe.base
        let switchesMoved = develop.isRAW && (base?.highlightRecovery == false || base?.highDynamicRange == true)
        return ToolSection(title: "High Dynamic Range", id: "hdr",
                           isModified: develop.toolRecipe.normalized.highDynamicRange != nil || switchesMoved,
                           onReset: { develop.applyTools(String(localized: "Reset High Dynamic Range")) {
                               $0.highDynamicRange = nil
                               $0.base?.highlightRecovery = true
                               $0.base?.highDynamicRange = false
                           } }) {
            // Right is brighter, as on the other three. The recipe keeps its
            // own sign (positive recovers), so saved edits and the crs: mapping
            // are unchanged and only the slider's direction and number flip.
            EditSlider(label: "Highlights", value: develop.binding(\.highDynamicRange, default: .init(), \.highlights).negated,
                       range: -100...100, onGesture: gesture)
            EditSlider(label: "Shadows", value: develop.binding(\.highDynamicRange, default: .init(), \.shadows),
                       range: -100...100, onGesture: gesture)
            EditSlider(label: "White", value: develop.binding(\.highDynamicRange, default: .init(), \.whites),
                       range: -100...100, onGesture: gesture)
            EditSlider(label: "Black", value: develop.binding(\.highDynamicRange, default: .init(), \.blacks),
                       range: -100...100, onGesture: gesture)
            if develop.isRAW {
                BaseCharacteristicToggle("Highlight Recovery", \.highlightRecovery)
                BaseCharacteristicToggle("High Dynamic Range", \.highDynamicRange,
                                         help: "Keep highlights brighter than white from the RAW: shown on an HDR display, kept by HDR HEIF export")
            }
        }
    }

    private var levels: some View {
        let channels = ToneChannel.allCases.filter { $0.levels != nil }
        return ToolSection(title: "Levels", id: "levels", isModified: develop.toolRecipe.normalized.levels != nil,
                           onReset: { develop.applyTools(String(localized: "Reset Levels")) { $0.levels = nil } }) {
            channelPicker(channels, selection: $levelsChannel)
            if let path = levelsChannel.levels {
                LevelsEditor(
                    channel: Binding(
                        get: { (develop.toolRecipe.levels ?? .init())[keyPath: path] },
                        set: { value in develop.editTools { recipe in
                            var next = recipe.levels ?? .init()
                            next[keyPath: path] = value
                            recipe.levels = next
                        } }
                    ),
                    tint: levelsChannel.tint,
                    onGesture: develop.gesture(String(localized: "Levels"))
                )
                .modifier(HistogramObservationModifier())
            }
        }
    }

    private var curves: some View {
        ToolSection(title: "Curve", id: "curve", isModified: develop.toolRecipe.normalized.curves != nil,
                    onReset: { develop.applyTools(String(localized: "Reset Curve")) { $0.curves = nil } }) {
            channelPicker(ToneChannel.allCases, selection: $curveChannel)
            CurveEditor(
                points: Binding(
                    get: { (develop.toolRecipe.curves ?? .init())[keyPath: curveChannel.curve] },
                    set: { value in develop.editTools { recipe in
                        var next = recipe.curves ?? .init()
                        next[keyPath: curveChannel.curve] = value
                        recipe.curves = next
                    } }
                ),
                channel: curveChannel,
                onGesture: develop.gesture(String(localized: "Curve"))
            )
            .modifier(HistogramObservationModifier())
        }
    }

    private func channelPicker(_ channels: [ToneChannel], selection: Binding<ToneChannel>) -> some View {
        CompactSegments(selection: selection, options: channels.map { ($0, $0.title) }, groupLabel: "Channel")
    }
}

// MARK: - Crop and rotation

private struct GeometryTools: View {
    @Environment(DevelopModel.self) private var develop
    private var lock: CropAspectLock { develop.cropAspectLock }

    /// Aspect presets; the crop is the largest centred rectangle of that shape.
    /// 3:4 and 4:3 since 2026-11-30, so Easy's chips and these never disagree.
    private static let aspects: [(LocalizedStringKey, Double?)] = [
        ("Original", nil), ("1:1", 1), ("4:5", 4.0 / 5), ("5:4", 5.0 / 4),
        ("3:4", 3.0 / 4), ("4:3", 4.0 / 3),
        ("3:2", 3.0 / 2), ("2:3", 2.0 / 3), ("16:9", 16.0 / 9), ("9:16", 9.0 / 16),
    ]

    var body: some View {
        let geometry = develop.toolRecipe.geometry ?? .init()
        ToolSection(title: "Rotation & Flip", id: "rotation", isModified: develop.toolRecipe.normalized.geometry != nil,
                    onReset: { develop.applyTools(String(localized: "Reset Crop & Rotation")) { $0.geometry = nil } }) {
            // Five bordered icons: tight spacing keeps them on one row at the
            // grid inspector's narrowest (240 pt).
            HStack(spacing: 4) {
                button(String(localized: "Rotate Left"), "rotate.left") { $0.quarterTurns = ($0.quarterTurns + 3) % 4; $0.crop = nil }
                button(String(localized: "Rotate Right"), "rotate.right") { $0.quarterTurns = ($0.quarterTurns + 1) % 4; $0.crop = nil }
                AutoButton(systemImage: "wand.and.stars", help: "Auto Straighten",
                           isEnabled: develop.source != nil) { await develop.autoStraighten() }
                Spacer()
                button(String(localized: "Flip Horizontal"), "arrow.left.and.right.righttriangle.left.righttriangle.right") { $0.flipHorizontal.toggle() }
                button(String(localized: "Flip Vertical"), "arrow.up.and.down.righttriangle.up.righttriangle.down") { $0.flipVertical.toggle() }
            }
            EditSlider(label: "Angle", value: develop.binding(\.geometry, default: .init(), \.angle),
                       range: -45...45, precision: 1,
                       onGesture: develop.gesture(String(localized: "Straighten")))
        }
        Divider()
        ToolSection(title: "Crop", id: "crop", isModified: geometry.crop != nil,
                    onReset: { develop.applyTools(String(localized: "Reset Crop")) { recipe in
                        develop.cropAspectLock.aspect = nil
                        var next = recipe.geometry ?? .init()
                        next.crop = nil
                        recipe.geometry = next
                    } }) {
            OverlayToolButton(tool: .crop, systemImage: "crop", title: "Crop",
                              help: "Crop on the picture (C)",
                              disabledHelp: "Open the photo in the viewer to crop it")
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 56))], spacing: 6) {
                ForEach(Array(Self.aspects.enumerated()), id: \.offset) { _, aspect in
                    let isLocked = aspect.1 != nil && lock.aspect == aspect.1
                    Button(aspect.0) { chooseAspect(aspect.1) }
                        .buttonStyle(.bordered)
                        .tint(isLocked ? .accentColor : nil)
                        .controlSize(.small)
                }
            }
        }
        OpticsTools()
    }

    private func button(_ title: String, _ image: String, _ change: @escaping (inout EditRecipe.Geometry) -> Void) -> some View {
        Button {
            develop.applyTools(title) { recipe in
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

    /// A preset locks the frame to its shape while it is dragged; choosing
    /// the active one again unlocks it and leaves the crop as it is.
    private func chooseAspect(_ aspect: Double?) {
        develop.chooseCropAspect(aspect, live: develop.applyTools)
    }
}

extension DevelopModel {
    /// A crop preset, in Easy or Advanced: the frame locks to its shape while
    /// it is dragged and the crop becomes the largest centred rectangle of
    /// it (`EasyEdit.centredCrop`); choosing the locked one again unlocks it
    /// and leaves the crop as it is. `apply` is how the step is written:
    /// `applyTools` from Advanced, `apply` (the base, always) from Easy.
    func chooseCropAspect(_ aspect: Double?, live apply: (String, (inout EditRecipe) -> Void) -> Void) {
        let lock = cropAspectLock
        if let aspect, lock.aspect == aspect {
            lock.aspect = nil
            return
        }
        lock.aspect = aspect
        let size = orientedPictureSize
        apply(String(localized: "Crop")) { recipe in
            var next = recipe.geometry ?? .init()
            guard let aspect, let size else {
                next.crop = nil
                recipe.geometry = next
                return
            }
            next.crop = EasyEdit.centredCrop(aspect: aspect, size: size, geometry: next)
            recipe.geometry = next
        }
    }

    /// The picture's size as oriented, before the recipe's quarter turns:
    /// the decoded source's, or for a clip or a photo not yet decoded, the
    /// library's.
    var orientedPictureSize: CGSize? {
        if let size = source?.orientedSize { return size }
        guard let item = target, let w = item.pixelWidth, let h = item.pixelHeight else { return nil }
        return (5...8).contains(item.orientation ?? 1) ? CGSize(width: h, height: w) : CGSize(width: w, height: h)
    }
}

// MARK: - On-canvas tool buttons

/// Switches an on-canvas tool on or off; highlighted while it is active, and
/// disabled while the photo isn't open in the viewer, where the tools live.
struct OverlayToolButton: View {
    let tool: OverlayTool
    let systemImage: String
    var title: LocalizedStringKey? = nil
    let help: LocalizedStringKey
    let disabledHelp: LocalizedStringKey

    @Environment(DevelopModel.self) private var develop

    var body: some View {
        let isActive = develop.overlayTool == tool
        let enabled = develop.canUseOverlay
        let button = Button {
            develop.overlayTool = isActive ? .none : tool
        } label: {
            if let title {
                Label(title, systemImage: systemImage).frame(maxWidth: .infinity)
            } else {
                Image(systemName: systemImage)
            }
        }
        .controlSize(.small)
        .disabled(!enabled)
        .help(enabled ? help : (develop.isVideo ? "On-picture tools aren't available for video yet" : disabledHelp))
        .accessibilityLabel(Text(help))
        .accessibilityAddTraits(isActive ? .isSelected : [])
        // The tool's handles are drawn on the picture, where VoiceOver
        // cannot reach them; this button is the tool's labelled way out,
        // and says so while the tool is up.
        .accessibilityHint(isActive ? Text("Ends the tool on the picture") : Text(verbatim: ""))
        if isActive {
            button.buttonStyle(.borderedProminent)
        } else {
            button.buttonStyle(.bordered)
        }
    }
}

/// A one-shot "auto" action: a wand that shows a spinner while it runs, so a
/// second click can't start another.
struct AutoButton: View {
    let systemImage: String
    let help: LocalizedStringKey
    /// A word beside the wand (Easy's "Auto"); the wand alone otherwise.
    var title: LocalizedStringKey? = nil
    var isEnabled = true
    let action: () async -> Void

    @State private var isRunning = false

    var body: some View {
        Button {
            guard !isRunning else { return }
            isRunning = true
            Task {
                await action()
                isRunning = false
            }
        } label: {
            if isRunning {
                ProgressView().controlSize(.small)
            } else if let title {
                Label(title, systemImage: systemImage)
            } else {
                Image(systemName: systemImage)
            }
        }
        .buttonStyle(.bordered)
        .controlSize(.small)
        .disabled(isRunning || !isEnabled)
        .help(help)
        .accessibilityLabel(Text(help))
    }
}
