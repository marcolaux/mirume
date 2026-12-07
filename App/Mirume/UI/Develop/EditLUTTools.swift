import AppKit
import CoreGraphics
import CoreImage
import Foundation
import MirumeCore
import MirumeDB
import MirumeDevelop
import MirumeMedia
import SwiftUI
import UniformTypeIdentifiers

/// The Edit panel's Looks tab (COMPARE-LUT-PLAN C5; a section of Color until
/// 2026-11-09, its own tab since): the applied stack of up to `LUT.maxStack`
/// LUTs as rows with the intensity inline, a library grid of live previews
/// of the current photo in the photo's own aspect, and the library's
/// management (import, rename, remove, restore, export).
///
/// Everything resolves through `LUTCatalog.shared` — the same digest path the
/// canvas, tiles, video and export use — so a preview, a slot and a frame can
/// never disagree about which look is applied or why it is skipped. A
/// preview warms its digest before rendering, so a cell never shows a
/// passthrough that a moment later is not (the catalog pre-warms the library
/// on `list()` anyway).
///
/// Picking a cell replaces the selected slot (or starts the stack); the Add
/// button arms the next pick to append instead. Previews show each LUT alone
/// over the un-LUTed edit, not the stack it would join: the stack's result
/// is on the canvas.
///
/// The film-sim group reads the bundle's `FilmLuts/manifest.json` and is
/// hidden while it has no entries; bundled and imported LUTs otherwise take
/// the identical path (see `BundledFilmLUT`).
struct LUTTool: View {
    @Environment(DevelopModel.self) private var develop
    @State private var grid = LUTGridState()
    @State private var renaming: String? = nil
    @State private var renameDraft = ""
    @State private var renamingReferenceLook: UUID? = nil
    @State private var referenceRenameDraft = ""
    @State private var deletingReferenceLook: StoredReferenceLook? = nil
    /// Custom LUTs checked with ⌘-click (⇧-click ranges); the library row
    /// then offers to remove them at once. A plain click clears the set.
    @State private var checked: Set<String> = []
    /// The library grid's filter and search, and the preview size, which is
    /// a preference: the column is the same width on every photo.
    @State private var filter: LibraryFilter = .all
    @State private var search = ""
    @AppStorage("looksLargePreviews") private var largePreviews = false
    /// A remove in progress: what each LUT will meet, worked out before the
    /// dialog asks, so the dialog can say it.
    @State private var removal: LUTRemoval? = nil
    @State private var importError: String? = nil
    /// The slot whose controls are open — nil when none is (always while the
    /// stack is empty). Held as the slot's LUT and place, never its index
    /// alone: an index kept naming "slot 2" when a move or removal above it
    /// put another look there, and on the next photo's slot 2.
    @State private var selectedSlot: SlotKey? = nil
    /// Armed by the Add button: the next pick appends a slot instead of
    /// replacing the selected one.
    @State private var adding = false
    /// Slots whose input-domain picker the user opened with "Change…". The
    /// domain is detected per LUT (`StoredLUT.inputDomain`), so the picker
    /// stays folded unless the table could not say which log curve it
    /// expects, or the user asks. Keyed like `selectedSlot`.
    @State private var domainEditing: Set<SlotKey> = []

    /// A slot as it was when its controls were opened: its LUT and its
    /// place. A stack never holds one LUT twice (`append`, `apply`), so the
    /// pair names one slot; a change this view did not make — an undo, a
    /// paste, another photo — leaves the key naming nothing, which closes it.
    private struct SlotKey: Hashable {
        let digest: String
        let index: Int
    }

    private func key(_ index: Int) -> SlotKey? {
        stack.indices.contains(index) ? SlotKey(digest: stack[index].digest, index: index) : nil
    }

    /// The open slot's index, while the key still names a slot.
    private var selectedIndex: Int? {
        guard let selectedSlot, key(selectedSlot.index) == selectedSlot else { return nil }
        return selectedSlot.index
    }

    /// The recipe with its LUTs stripped: what every preview renders on top
    /// of, and the identity previews are cached by.
    private var base: EditRecipe {
        var base = develop.toolRecipe.normalized
        base.luts = nil
        return base
    }
    private var stack: [EditRecipe.LUT] { develop.toolRecipe.luts ?? [] }
    private var isFull: Bool { stack.count >= EditRecipe.LUT.maxStack }

    /// The photo's own shape for the preview cells: a portrait gets tall
    /// cells, a panorama wide ones. Clamped so an extreme crop cannot
    /// collapse the grid; 3:2 until a picture is known.
    private var previewAspect: CGFloat {
        guard let size = develop.source?.orientedSize, size.height > 0 else { return 3 / 2 }
        return min(max(size.width / size.height, 0.6), 2.2)
    }

    private var canShowReferenceLooks: Bool {
        !develop.isVideo && !develop.isMonochromeSensor
    }

    private var availableReferenceLooks: [StoredReferenceLook] {
        canShowReferenceLooks ? grid.referenceLooks : []
    }

    enum LibraryFilter: String, CaseIterable, Identifiable {
        case all, film, custom, reference
        var id: String { rawValue }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if !develop.isVideo, !develop.isMonochromeSensor {
                ToolSection(title: "Match a Look", id: "matchLook",
                            isModified: develop.recipe.lookMatch != nil,
                            onReset: { develop.removeLookMatch() }) {
                    MatchLookWell(mode: .advanced)
                }
                Divider()
            }
            ToolSection(title: "Applied Looks", id: "lutStack",
                        isModified: develop.toolRecipe.normalized.luts != nil,
                        onReset: { develop.applyTools(String(localized: "Reset LUT")) { $0.luts = nil } }) {
                applied
            }
            Divider()
            ToolSection(title: "Library", id: "lutLibrary") {
                VStack(alignment: .leading, spacing: 10) {
                    catalog
                    footer
                }
            }
        }
        .onAppear {
            grid.reload()
            grid.reloadReferenceLooks(from: develop.referenceLookStore)
            syncSelection()
        }
        // Any change to which LUT sits where — count, order, a swap — not
        // only the count: a key the stack no longer matches is re-decided.
        .onChange(of: stack.map(\.digest)) { _, _ in syncSelection() }
        // Another photo, or another layer's stack: what was open was open on
        // that one. Starts the new stack the way a first look at it does.
        .onChange(of: develop.target?.id) { _, _ in resetSelection() }
        .onChange(of: develop.activeLayerID) { _, _ in resetSelection() }
        // An export that added itself to the library: show it.
        .onChange(of: develop.lutLibraryVersion) { _, _ in grid.reload() }
        // Saved/renamed/deleted Reference Looks: refresh the Looks Mediathek.
        .onChange(of: develop.referenceLookLibraryVersion) { _, _ in
            grid.reloadReferenceLooks(from: develop.referenceLookStore)
        }
        .onChange(of: availableReferenceLooks.isEmpty) { _, isEmpty in
            if isEmpty && filter == .reference { filter = .all }
        }
        .onChange(of: grid.customs.isEmpty) { _, isEmpty in
            if isEmpty && filter == .custom { filter = .all }
        }
        // A new edit or photo invalidates every preview; drop what no cell on
        // screen will ask for again.
        .onChange(of: base) { _, _ in grid.sweepUnshown(keeping: base) }
        .alert(String(localized: "Couldn't Import LUT"), isPresented: Binding(
            get: { importError != nil }, set: { if !$0 { importError = nil } })) {
            Button(String(localized: "OK")) {}
        } message: {
            Text(verbatim: importError ?? "")
        }
        .confirmationDialog(removal.map { $0.items.count == 1
                                ? String(localized: "Remove LUT from Library")
                                : String(localized: "Remove \($0.items.count) LUTs from Library") }
                            ?? String(localized: "Remove LUT from Library"),
                            isPresented: Binding(
                                get: { removal != nil },
                                set: { if !$0 { removal = nil } }),
                            titleVisibility: .visible,
                            presenting: removal) { pending in
            Button(String(localized: "Remove"), role: .destructive) {
                performRemoval(pending)
                removal = nil
            }
            Button(String(localized: "Cancel"), role: .cancel) { removal = nil }
        } message: { pending in
            Text(verbatim: pending.summary)
        }
        .confirmationDialog(
            String(localized: "Delete Reference Look"),
            isPresented: Binding(
                get: { deletingReferenceLook != nil },
                set: { if !$0 { deletingReferenceLook = nil } }
            ),
            titleVisibility: .visible,
            presenting: deletingReferenceLook
        ) { look in
            Button(String(localized: "Delete"), role: .destructive) {
                develop.deleteReferenceLook(look.id)
                deletingReferenceLook = nil
            }
            Button(String(localized: "Cancel"), role: .cancel) { deletingReferenceLook = nil }
        } message: { look in
            Text("Delete “\(look.name)” from the Looks library? Photos already edited with it keep their edits.")
        }
    }

    /// Keeps the open slot a real one: a key the stack no longer matches —
    /// changed under the view, by an undo or a paste — moves it to the last
    /// slot; an empty stack has none. Domain pickers left open on slots that
    /// are gone or moved close.
    private func syncSelection() {
        if stack.isEmpty {
            selectedSlot = nil
            adding = false
        } else if selectedSlot != nil, selectedIndex == nil {
            selectedSlot = key(stack.count - 1)
        }
        domainEditing = domainEditing.filter { key($0.index) == $0 }
        if isFull { adding = false }
    }

    /// A new photo (or layer): nothing carried over from the last one — no
    /// open picker, no armed Add, and an open slot moves to the new stack's
    /// last slot (where a pick lands anyway); closed stays closed.
    private func resetSelection() {
        domainEditing = []
        adding = false
        selectedSlot = selectedSlot == nil || stack.isEmpty ? nil : key(stack.count - 1)
    }

    // MARK: - The stack

    /// The applied looks as rows — thumbnail, name, intensity inline, the
    /// switch, a menu — with the open row carrying the rest (status, the
    /// stock's note, the input domain). Then the "Add look" row, which arms
    /// the next pick to append instead of replacing the open row.
    @ViewBuilder
    private var applied: some View {
        VStack(alignment: .leading, spacing: 4) {
            if stack.isEmpty {
                Text("No look applied. Choose one from the library below.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .padding(.vertical, 4)
            } else {
                ForEach(Array(stack.enumerated()), id: \.offset) { index, lut in
                    slotRow(index, lut)
                }
            }
            if !stack.isEmpty && !isFull {
                Toggle(isOn: $adding) {
                    if adding {
                        Label("Choose a look below to add it as slot \(stack.count + 1)", systemImage: "plus.circle")
                            .font(.callout)
                    } else {
                        Label("Add Look", systemImage: "plus.circle")
                            .font(.callout)
                    }
                }
                .toggleStyle(.button)
                .buttonStyle(.borderless)
                .controlSize(.small)
                .help("Stack another look after the last one")
                .padding(.top, 2)
            } else if isFull {
                Text("The stack holds up to \(EditRecipe.LUT.maxStack) looks.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
    }

    @ViewBuilder
    private func slotRow(_ index: Int, _ lut: EditRecipe.LUT) -> some View {
        let slotKey = SlotKey(digest: lut.digest, index: index)
        let isSelected = selectedSlot == slotKey
        let name = grid.displayName(for: lut)
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .center, spacing: 8) {
                LUTThumbnail(key: previewKey(for: lut.digest, domain: lut.inputDomain),
                             digest: lut.digest, domain: lut.inputDomain, source: develop.source,
                             grid: grid, aspect: previewAspect, cornerRadius: 4)
                    .frame(width: 44)
                    .overlay(alignment: .topLeading) { slotBadge(index + 1, filled: isSelected).padding(2) }
                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(verbatim: name)
                            .font(.callout.weight(isSelected ? .semibold : .regular))
                            .foregroundStyle(lut.isEnabled ? .primary : .secondary)
                            .lineLimit(1)
                            .help(Text(verbatim: name))
                        if !grid.isBundled(lut.digest) {
                            Text("Custom")
                                .font(.caption2.weight(.semibold))
                                .padding(.horizontal, 5)
                                .padding(.vertical, 1)
                                .background(.quaternary.opacity(0.6), in: Capsule())
                                .foregroundStyle(.secondary)
                        }
                    }
                    HStack(spacing: 6) {
                        Slider(value: intensity(of: index), in: EditRecipe.LUT.intensityRange,
                               onEditingChanged: develop.gesture(String(localized: "LUT")))
                            .controlSize(.mini)
                            .disabled(!lut.isEnabled)
                            .accessibilityLabel(Text("Intensity"))
                            .accessibilityValue(Text(verbatim: Self.percent(lut.intensity)))
                        // The locale's percent: German writes "50 %".
                        Text(verbatim: Self.percent(lut.intensity))
                            .font(.caption.monospacedDigit())
                            .foregroundStyle(.secondary)
                            .frame(width: 36, alignment: .trailing)
                            // The slider beside it says the same.
                            .accessibilityHidden(true)
                    }
                }
                Toggle("Enabled", isOn: Binding(
                    get: { lut.isEnabled },
                    set: { on in develop.applyTools(String(localized: "Toggle LUT")) { recipe in
                        recipe.luts?[slot: index]?.isEnabled = on
                    } }))
                    .toggleStyle(.checkbox)
                    .labelsHidden()
                    .help("Enabled")
                Menu {
                    if stack.count > 1 {
                        Button(String(localized: "Move Up")) { move(index, by: -1) }
                            .disabled(index == 0)
                        Button(String(localized: "Move Down")) { move(index, by: 1) }
                            .disabled(index == stack.count - 1)
                        Divider()
                    }
                    Button(String(localized: "Input Domain…")) {
                        selectedSlot = slotKey
                        domainEditing.insert(slotKey)
                    }
                    Divider()
                    Button(String(localized: "Remove from Stack"), role: .destructive) { removeSlot(index) }
                } label: {
                    Image(systemName: "ellipsis.circle")
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .controlSize(.small)
                .help("Slot options")
                .accessibilityLabel(Text("Slot options"))
            }
            .contentShape(Rectangle())
            .onTapGesture {
                selectedSlot = isSelected ? nil : slotKey
                adding = false
            }
            .accessibilityElement(children: .contain)
            .accessibilityLabel(Text("Slot \(index + 1)"))

            if isSelected {
                status(for: lut)
                if let note = grid.note(for: lut.digest) {
                    Text(note)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                domainRow(for: lut, at: index)
            }
        }
        .padding(6)
        .background(isSelected ? AnyShapeStyle(.quaternary.opacity(0.35)) : AnyShapeStyle(.clear),
                    in: RoundedRectangle(cornerRadius: 8))
    }

    /// The slot's number, as the grid badges it on the cell it names.
    /// A slot's intensity (0–100) as the locale writes a percentage.
    static func percent(_ intensity: Double) -> String {
        (intensity / 100).formatted(.percent.precision(.fractionLength(0)))
    }

    private func slotBadge(_ number: Int, filled: Bool) -> some View {
        Text(verbatim: "\(number)")
            .font(.caption2.weight(.bold).monospacedDigit())
            .foregroundStyle(.white)
            .frame(width: 16, height: 16)
            .background(filled ? AnyShapeStyle(Color.accentColor) : AnyShapeStyle(.black.opacity(0.55)),
                        in: Circle())
            .accessibilityHidden(true)
    }

    private func previewKey(for digest: String, domain: EditRecipe.LUTDomain) -> LUTPreviewKey {
        LUTPreviewKey(base: base, digest: digest, domain: domain, source: develop.source?.instanceID)
    }

    private func intensity(of index: Int) -> Binding<Double> {
        Binding(
            get: { develop.toolRecipe.luts?[slot: index]?.intensity ?? 100 },
            set: { value in develop.editTools { $0.luts?[slot: index]?.intensity = value } }
        )
    }

    private func move(_ index: Int, by offset: Int) {
        let target = index + offset
        guard stack.indices.contains(index), stack.indices.contains(target) else { return }
        let pickerWasOpen = key(index).map(domainEditing.contains) ?? false
        develop.applyTools(String(localized: "Reorder LUTs")) { recipe in
            recipe.luts?.swapAt(index, target)
        }
        // The moved slot is the one being worked: it stays open at its new
        // place. Its own domain picker follows it; any other closes.
        selectedSlot = key(target)
        domainEditing = pickerWasOpen ? Set([key(target)].compactMap { $0 }) : []
    }

    private func removeSlot(_ index: Int) {
        guard stack.indices.contains(index) else { return }
        // Where the open slot will be once this one is gone — read before
        // the stack shrinks, by identity: removing a slot above it moves it
        // up one; removing the open slot itself opens its upper neighbour
        // (or the new first) rather than jumping to the end.
        let open = selectedIndex
        develop.applyTools(String(localized: "Remove LUT")) { recipe in
            recipe.luts?.remove(at: index)
            if recipe.luts?.isEmpty == true { recipe.luts = nil }
        }
        // Slots that moved up close their pickers, as a reorder does; those
        // above the removal keep theirs.
        domainEditing = domainEditing.filter { key($0.index) == $0 }
        if let open {
            let after = open > index ? open - 1 : (open == index ? max(open - 1, 0) : open)
            selectedSlot = key(after)
        }
    }

    /// A LUT the catalog cannot serve renders as passthrough — never silent,
    /// the plan's rule. A missing one says so; a failed one explains what its
    /// bake refused; a retired one still renders and offers its way back.
    @ViewBuilder
    private func status(for lut: EditRecipe.LUT) -> some View {
        switch grid.status(lut.digest, domain: lut.inputDomain) {
        case .notInLibrary?:
            Text("Missing — the LUT file is not in the library, so the look is skipped until you import it again.")
                .font(.caption)
                .foregroundStyle(.orange)
        case .failed(let reason)?:
            Text("This LUT can't be applied: \(reason)")
                .font(.caption)
                .foregroundStyle(.orange)
        default:
            if grid.isRetired(lut.digest) {
                HStack(spacing: 8) {
                    Text("Removed from the library — this photo keeps the look.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    Button(String(localized: "Restore to Library")) { grid.restore(lut.digest) }
                        .controlSize(.small)
                }
            }
        }
    }

    // MARK: - The grid

    /// The library: a filter between film simulations, custom LUTs, and saved
    /// Reference Looks when more than one exists, a search once the shelf is
    /// long, and the grid — three across (two when the previews are large),
    /// every cell in the photo's own aspect, "None" first as the picker's off
    /// position.
    @ViewBuilder
    private var catalog: some View {
        let hasFilm = !grid.bundled.isEmpty
        let hasCustom = !grid.customs.isEmpty
        let hasReference = !availableReferenceLooks.isEmpty
        if !hasCustom && !hasFilm && !hasReference && stack.isEmpty {
            emptyState
        } else {
            VStack(alignment: .leading, spacing: 8) {
                let categoryCount = [hasFilm, hasCustom, hasReference].filter { $0 }.count
                if categoryCount >= 2 {
                    Picker(String(localized: "Show"), selection: $filter) {
                        Text("All").tag(LibraryFilter.all)
                        if hasFilm { Text("Film").tag(LibraryFilter.film) }
                        if hasCustom { Text("Custom").tag(LibraryFilter.custom) }
                        if hasReference { Text("Reference").tag(LibraryFilter.reference) }
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .controlSize(.small)
                }
                if grid.bundled.count + grid.customs.count + availableReferenceLooks.count > 8 {
                    TextField(String(localized: "Search"), text: $search)
                        .textFieldStyle(.roundedBorder)
                        .controlSize(.small)
                }
                let films = (filter == .all || filter == .film) ? grid.bundled.filter(matchesSearch) : []
                let customs = (filter == .all || filter == .custom) ? grid.customs.filter { matchesSearch($0.name) } : []
                let references = (filter == .all || filter == .reference)
                    ? availableReferenceLooks.filter { matchesSearch($0.name) }
                    : []
                LazyVGrid(columns: columns, spacing: 10) {
                    if search.isEmpty && filter != .reference { noneCell }
                    ForEach(references) { look in
                        referenceCell(look)
                    }
                    ForEach(films) { entry in
                        cell(.init(digest: entry.digest, name: entry.name, isBundled: true), removable: false)
                    }
                    ForEach(customs.map { $0.entry }) { cellEntry in
                        cell(cellEntry, removable: true)
                    }
                }
                if films.isEmpty && customs.isEmpty && references.isEmpty && !search.isEmpty {
                    Text("No look matches “\(search)”.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
    }

    private var columns: [SwiftUI.GridItem] {
        Array(repeating: SwiftUI.GridItem(.flexible(), spacing: 10), count: largePreviews ? 2 : 3)
    }

    private func matchesSearch(_ entry: BundledFilmLUT) -> Bool { matchesSearch(entry.name) }

    private func matchesSearch(_ name: String) -> Bool {
        let needle = search.trimmingCharacters(in: .whitespaces)
        return needle.isEmpty || name.localizedCaseInsensitiveContains(needle)
    }

    /// Clears the whole stack, as the section's reset does — kept in the
    /// grid so it reads like a picker with an off position.
    @ViewBuilder
    private var noneCell: some View {
        let selected = stack.isEmpty
        Button {
            develop.applyTools(String(localized: "Remove LUT")) { $0.luts = nil }
        } label: {
            VStack(spacing: 4) {
                RoundedRectangle(cornerRadius: 6)
                    .strokeBorder(selected ? Color.accentColor : Color.primary.opacity(0.15),
                                  lineWidth: selected ? 2 : 1)
                    .background(RoundedRectangle(cornerRadius: 6).fill(.quaternary.opacity(0.35)))
                    .aspectRatio(previewAspect, contentMode: .fit)
                    .overlay {
                        Image(systemName: "minus.circle")
                            .font(.system(size: 22))
                            .foregroundStyle(.secondary)
                    }
                Text("None")
                    .font(.caption)
                    .lineLimit(1)
            }
        }
        .buttonStyle(.plain)
        .help("No LUT")
        .accessibilityLabel(Text("None"))
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private func cell(_ entry: LUTEntry, removable: Bool) -> some View {
        let stored = grid.customs.first { $0.digest == entry.digest }
        let slot = stack.firstIndex { $0.digest == entry.digest }
        // A LUT in the stack previews in the domain its slot chose; any
        // other in the domain detected for it (display for film simulations
        // and undecided tables), so a camera LUT's preview is not a mis-grade.
        let domain = slot.map { stack[$0].inputDomain } ?? stored?.inputDomain ?? .displaySRGB
        return LUTCell(lut: entry, base: base, source: develop.source,
                       slot: slot.map { $0 + 1 },
                       domain: domain,
                       aspect: previewAspect,
                       renaming: renaming == entry.digest,
                       renameText: $renameDraft,
                       grid: grid,
                       selectable: removable,
                       checked: checked.contains(entry.digest),
                       onApply: { checked.removeAll(); apply(entry) },
                       onToggleCheck: { toggleCheck(entry.digest) },
                       onRangeCheck: { rangeCheck(to: entry.digest) },
                       onCommitRename: commitRename,
                       onCancelRename: { renaming = nil },
                       onRemove: removable ? { startRemoval([entry.digest]) } : nil)
            .contextMenu {
                if slot == nil {
                    Button(String(localized: "Add to Stack")) { append(entry) }
                        .disabled(isFull)
                }
                if removable {
                    Button(String(localized: "Rename…")) {
                        renamingReferenceLook = nil
                        renameDraft = entry.name
                        renaming = entry.digest
                    }
                    if checked.count > 1, checked.contains(entry.digest) {
                        Button(String(localized: "Remove \(checked.count) LUTs from Library…"), role: .destructive) { startRemoval(Array(checked)) }
                    } else {
                        Button(String(localized: "Remove LUT from Library…"), role: .destructive) { startRemoval([entry.digest]) }
                    }
                }
            }
    }

    private func referenceCell(_ look: StoredReferenceLook) -> some View {
        ReferenceLookCell(
            look: look,
            thumbnail: grid.referenceThumbnails[look.id],
            aspect: previewAspect,
            isApplying: develop.applyingReferenceLookID == look.id,
            renaming: renamingReferenceLook == look.id,
            renameText: $referenceRenameDraft,
            onApply: {
                checked.removeAll()
                develop.applyReferenceLook(look)
            },
            onCommitRename: commitReferenceRename,
            onCancelRename: { renamingReferenceLook = nil }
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
            Menu(String(localized: "Default Take")) {
                ForEach(LookMatchTakeKind.allCases) { kind in
                    Button {
                        develop.setReferenceLookTake(look.id, to: kind)
                    } label: {
                        if look.take == kind {
                            Label(kind.title, systemImage: "checkmark")
                        } else {
                            Text(kind.title)
                        }
                    }
                }
            }
            Divider()
            Button(String(localized: "Rename…")) {
                renaming = nil
                referenceRenameDraft = look.name
                renamingReferenceLook = look.id
            }
            Button(String(localized: "Delete Reference Look…"), role: .destructive) {
                deletingReferenceLook = look
            }
        }
    }

    /// ⌘-click: toggles one custom LUT's check and makes it the anchor a
    /// following ⇧-click ranges from.
    private func toggleCheck(_ digest: String) {
        if checked.contains(digest) { checked.remove(digest) } else { checked.insert(digest) }
        anchor = digest
    }

    /// ⇧-click: checks every custom LUT between the anchor and this one, in
    /// the grid's order. Without an anchor it behaves like a toggle.
    private func rangeCheck(to digest: String) {
        let order = grid.customs.map(\.digest)
        guard let end = order.firstIndex(of: digest) else { return }
        guard let anchor, let start = order.firstIndex(of: anchor) else {
            toggleCheck(digest)
            return
        }
        checked.formUnion(order[min(start, end)...max(start, end)])
    }
    /// The last LUT a click checked; ⇧-click ranges from it.
    @State private var anchor: String? = nil

    // MARK: - Removing

    /// Works out what each LUT meets — delete, or retire because other photos
    /// or a style depend on it — then asks. The usage question is the
    /// library's, so the dialog waits for its answer rather than guessing.
    private func startRemoval(_ digests: [String]) {
        let entries = digests.compactMap { digest in grid.customs.first { $0.digest == digest } }
        guard !entries.isEmpty else { return }
        Task {
            var items: [LUTRemoval.Item] = []
            for entry in entries {
                // No answer means "assume it is used": retiring on a guess
                // costs a few kilobytes; deleting on one costs a look.
                let others = await develop.otherUsers(ofLUT: entry.digest) ?? (photos: 1, styles: 0)
                items.append(.init(lut: entry, otherPhotos: others.photos, styles: others.styles))
            }
            removal = LUTRemoval(items: items)
        }
    }

    /// The remove itself. A LUT that only this photo uses leaves the recipe
    /// (no LUT in its place) and is deleted for good — once an undo can no
    /// longer bring it back (`LUTGridState.remove`); one that others use is
    /// retired and this photo keeps it, like every other photo that has it.
    private func performRemoval(_ removal: LUTRemoval) {
        let deleting = Set(removal.items.filter(\.deletes).map(\.lut.digest))
        if stack.contains(where: { deleting.contains($0.digest) }) {
            develop.applyTools(String(localized: "Remove LUT")) { recipe in
                recipe.luts?.removeAll { deleting.contains($0.digest) }
                if recipe.luts?.isEmpty == true { recipe.luts = nil }
            }
        }
        grid.remove(removal.items)
        checked.subtract(removal.items.map(\.lut.digest))
    }

    private var emptyState: some View {
        VStack(spacing: 8) {
            PanelHint(
                systemImage: "square.grid.3x3",
                icon: .largeTitle,
                text: Text("Import a look-up table (.cube) to apply film looks and color grades to this photo.")
            )
            importButton
        }
        .frame(maxWidth: .infinity)
    }

    @ViewBuilder
    private var footer: some View {
        if !stack.isEmpty || !grid.customs.isEmpty || !grid.bundled.isEmpty || !availableReferenceLooks.isEmpty {
            VStack(alignment: .leading, spacing: 6) {
                // The checked set's bar: ⌘-click and ⇧-click build it, and it
                // only shows while something is checked.
                if !checked.isEmpty {
                    HStack(spacing: 8) {
                        Text(checked.count == 1 ? String(localized: "1 selected") : String(localized: "\(checked.count) selected"))
                            .font(.caption)
                            .foregroundStyle(.secondary)
                        Button(role: .destructive) {
                            startRemoval(Array(checked))
                        } label: {
                            Text(checked.count == 1
                                 ? String(localized: "Remove LUT…")
                                 : String(localized: "Remove \(checked.count) LUTs…"))
                        }
                        .controlSize(.small)
                        Button(String(localized: "Clear")) { checked.removeAll() }
                            .controlSize(.small)
                        Spacer()
                    }
                    Text("A LUT only this photo uses is deleted; one other photos use stays available to them.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                // Wraps: the sidebar is narrow and the German labels are long,
                // and a truncated "LUT i…" is no button at all.
                FlowLayout(spacing: 8) {
                    importButton
                    Button(String(localized: "Export Look as LUT…")) { develop.exportingLUT = true }
                        .controlSize(.small)
                        .disabled(!develop.canExportLook)
                        .help("Bake this edit's colour tools into a .cube file")
                    Menu {
                        Toggle(String(localized: "Large Previews"), isOn: $largePreviews)
                        if !grid.customs.isEmpty {
                            Divider()
                            Text("⌘-click chooses several custom LUTs, ⇧-click a range.")
                        }
                    } label: {
                        Image(systemName: "ellipsis.circle")
                    }
                    .menuStyle(.borderlessButton)
                    .menuIndicator(.hidden)
                    .fixedSize()
                    .controlSize(.small)
                    .help("Library options")
                    .accessibilityLabel(Text("Library options"))
                }
            }
        }
    }

    /// The slot's input domain: detected per LUT and shown as a fact, with
    /// the picker folded behind "Change…" — unless the table is a log
    /// conversion whose curve nothing named, in which case the picker is open
    /// and the caption says why (the user, 2026-11-09: hidden unless needed,
    /// overridable). A change is remembered for the LUT in the library, so
    /// the next photo that picks it starts right.
    @ViewBuilder
    private func domainRow(for lut: EditRecipe.LUT, at index: Int) -> some View {
        let stored = grid.customs.first { $0.digest == lut.digest }
        let bundled = grid.bundled.contains { $0.digest == lut.digest }
        let needsChoice = stored?.domainNeedsChoice ?? false
        let slotKey = SlotKey(digest: lut.digest, index: index)
        let open = needsChoice || domainEditing.contains(slotKey)
        HStack(spacing: 8) {
            Text("Input")
                .font(.callout)
                .frame(width: EditLabelWidth.width, alignment: .trailing)
            if open {
                Picker(String(localized: "Input Domain"), selection: Binding(
                    get: { lut.inputDomain },
                    set: { domain in
                        // A menu held open across a change to the stack must
                        // not write its choice onto whatever slot now sits
                        // at this index.
                        guard key(index) == slotKey else { return }
                        develop.applyTools(String(localized: "LUT Input Domain")) { recipe in
                            recipe.luts?[slot: index]?.inputDomain = domain
                        }
                        // The recipe's warmer (its didSet) covers the bake;
                        // this one answers the row's status, now, not later.
                        grid.warm(lut.digest, domain: domain)
                        if stored != nil { grid.setDomain(lut.digest, to: domain) }
                        domainEditing.remove(slotKey)
                    }
                )) {
                    ForEach(EditRecipe.LUTDomain.allCases, id: \.self) { domain in
                        Text(domain.title).tag(domain)
                    }
                }
                .labelsHidden()
                .pickerStyle(.menu)
                .fixedSize()
                .disabled(!lut.isEnabled)
            } else {
                Text(lut.inputDomain.title)
                    .font(.callout)
                Button(String(localized: "Change…")) { domainEditing.insert(slotKey) }
                    .buttonStyle(.link)
                    .controlSize(.small)
                    .disabled(!lut.isEnabled)
            }
            Spacer()
        }
        Text(domainCaption(evidence: bundled ? nil : stored?.domainEvidence, bundled: bundled))
            .font(.caption)
            .foregroundStyle(needsChoice ? AnyShapeStyle(.orange) : AnyShapeStyle(.secondary))
            .fixedSize(horizontal: false, vertical: true)
    }

    private func domainCaption(evidence: LUTDomainEvidence?, bundled: Bool) -> String {
        if bundled { return String(localized: "Film simulation: takes standard display input.") }
        switch evidence {
        case .header: return String(localized: "Read from the file's header.")
        case .lumixHeader: return String(localized: "Lumix camera LUT: takes V-Log input.")
        case .filename: return String(localized: "Detected from the file name.")
        case .title: return String(localized: "Detected from the LUT's title.")
        case .display: return String(localized: "The table reads as a display look: standard input.")
        case .logUnknown: return String(localized: "This LUT expects camera log input. Choose the format it was made for.")
        case .user: return String(localized: "Set by you for this LUT.")
        case nil: return String(localized: "The color encoding the LUT's input assumes.")
        }
    }

    private var importButton: some View {
        Button(String(localized: "Import LUT…")) { importWithPanel() }
            .controlSize(.small)
            .help("Add .cube files to the LUT library")
            .accessibilityLabel(Text("Import LUT…"))
    }

    // MARK: - Library actions

    /// A pick: a LUT already in the stack opens its slot; otherwise it
    /// appends while the stack is empty or Add is armed, and replaces the
    /// open slot the rest of the time.
    private func apply(_ entry: LUTEntry) {
        if let slot = stack.firstIndex(where: { $0.digest == entry.digest }) {
            selectedSlot = key(slot)
            adding = false
            return
        }
        if stack.isEmpty || adding {
            append(entry)
            return
        }
        // The open row, or the last one when none is open: a pick swaps the
        // current look, as a picker would; only "Add Look" grows the stack.
        let wasOpen = selectedIndex
        let slot = wasOpen ?? stack.count - 1
        let replaced = key(slot)
        // The slot keeps its intensity and its switch — the user is swapping
        // the look, not the mix — but the domain is the file's, so it takes
        // the new LUT's detected (or chosen) domain.
        let domain = domain(for: entry)
        develop.applyTools(String(localized: "Apply LUT")) { recipe in
            guard var current = recipe.luts?[slot: slot] else { return }
            current.digest = entry.digest
            current.name = entry.name
            current.inputDomain = domain
            recipe.luts?[slot] = current
        }
        // The slot now holds another LUT: re-keyed, so it stays the open
        // one if it was; the old LUT's picker closes with it.
        if let replaced { domainEditing.remove(replaced) }
        if wasOpen != nil { selectedSlot = key(slot) }
    }

    /// What a slot picking this LUT starts from: the library's detected or
    /// user-set domain; film simulations and undecided log tables start as
    /// display, the latter with the picker open to say so.
    private func domain(for entry: LUTEntry) -> EditRecipe.LUTDomain {
        grid.customs.first { $0.digest == entry.digest }?.inputDomain ?? .displaySRGB
    }

    /// The preview shows the look at full strength, so a new slot keeps the
    /// two honest: intensity starts at 100 and only the slider moves it.
    private func append(_ entry: LUTEntry) {
        guard !isFull, !stack.contains(where: { $0.digest == entry.digest }) else { return }
        // The new slot's index, read before the recipe grows under `stack`.
        let newSlot = stack.count
        let domain = domain(for: entry)
        develop.applyTools(String(localized: stack.isEmpty ? "Apply LUT" : "Add LUT")) { recipe in
            var luts = recipe.luts ?? []
            luts.append(EditRecipe.LUT(digest: entry.digest, name: entry.name, inputDomain: domain))
            recipe.luts = luts
        }
        selectedSlot = key(newSlot)
        adding = false
    }

    private func commitRename() {
        guard let digest = renaming else { return }
        renaming = nil
        let name = renameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else { return }
        grid.rename(digest, to: name)
    }

    private func commitReferenceRename() {
        guard let id = renamingReferenceLook else { return }
        renamingReferenceLook = nil
        let name = referenceRenameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else { return }
        develop.renameReferenceLook(id, to: name)
    }

    private func importWithPanel() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [UTType(filenameExtension: "cube") ?? .data]
        panel.allowsMultipleSelection = true
        panel.canChooseDirectories = false
        panel.prompt = String(localized: "Import")
        panel.message = String(localized: "Choose LUT cube files (.cube) to add to the library.")
        guard panel.runModal() == .OK, !panel.urls.isEmpty else { return }
        Task {
            importError = await grid.importFiles(panel.urls)
        }
    }
}

private extension Array {
    /// An element by index, nil out of range — a slot a stale view still
    /// names after the stack shrank writes nowhere instead of trapping.
    subscript(slot index: Int) -> Element? {
        get { indices.contains(index) ? self[index] : nil }
        set {
            guard indices.contains(index), let newValue else { return }
            self[index] = newValue
        }
    }
}

/// One entry of the grid, from the store's index or the bundle's manifest.
struct LUTEntry: Identifiable {
    let digest: String
    let name: String
    let isBundled: Bool
    var id: String { digest }
}

private extension StoredLUT {
    var entry: LUTEntry { LUTEntry(digest: digest, name: name, isBundled: false) }
}

/// A remove the panel is about to ask for: each LUT with what will happen to
/// it, decided from who else applies it.
struct LUTRemoval {
    struct Item {
        let lut: StoredLUT
        /// Versions other than the open photo whose stack names it.
        let otherPhotos: Int
        /// Saved styles that name it.
        let styles: Int
        /// Only the open photo (or nobody) uses it: the table goes for good.
        var deletes: Bool { otherPhotos == 0 && styles == 0 }
    }
    let items: [Item]

    /// The dialog's message: which LUTs are deleted and which are kept for
    /// the photos that use them, by name.
    var summary: String {
        var lines: [String] = []
        let deleted = items.filter(\.deletes).map(\.lut.name)
        let kept = items.filter { !$0.deletes }
        if !deleted.isEmpty {
            let names = deleted.map { "“\($0)”" }.formatted(.list(type: .and))
            lines.append(deleted.count == 1
                ? String(localized: "\(names) is used by no other photo and will be deleted for good. This photo falls back to no LUT.")
                : String(localized: "\(names) are used by no other photo and will be deleted for good. This photo falls back to no LUT."))
        }
        for item in kept {
            let who: String
            switch (item.otherPhotos, item.styles) {
            case (let photos, 0):
                who = photos == 1 ? String(localized: "one other photo") : String(localized: "\(photos) other photos")
            case (0, let styles):
                who = styles == 1 ? String(localized: "a saved style") : String(localized: "\(styles) saved styles")
            case (let photos, let styles):
                who = String(localized: "\(photos) other photos and \(styles) saved styles")
            }
            lines.append(String(localized: "“\(item.lut.name)” is used by \(who) and leaves the picker only; they keep the look, and this photo too."))
        }
        return lines.joined(separator: "\n")
    }
}

/// One bundled film simulation, read from `FilmLuts/manifest.json` in the app
/// bundle. While the manifest does not ship, the film-sim group stays hidden;
/// the digest is content identity, exactly like an imported cube's, and the
/// group's entries resolve through the shared catalog like imported ones —
/// nothing here special-cases them.
struct BundledFilmLUT: Identifiable, Sendable {
    let digest: String
    let name: String
    /// spektrafilm's stock slug, the key `FilmSimNotes` speaks.
    let film: String
    var id: String { digest }
}

/// What a cell shows in its thumbnail's place when the LUT will not render.
enum LUTPreviewState {
    case image(CGImage)
    /// The catalog tombstoned this digest: `.notInLibrary`, or a failed bake.
    case unavailable(LUTCatalogStatus)
}

/// What a preview is cached by: the recipe without its LUTs (any edit
/// invalidates the previews), plus digest and input domain.
struct LUTPreviewKey: Hashable {
    let base: EditRecipe
    let digest: String
    let domain: EditRecipe.LUTDomain
    /// Which photo the preview belongs to — two unedited photos share a base
    /// recipe but not a picture. Uses monotonic `instanceID` so a freed
    /// source's memory address can never collide with a new photo.
    let source: UInt64?
}

/// The LUT grid's state: the stored library, the bundle's manifest, saved
/// Reference Looks, rendered previews and the catalog's tombstones, all for
/// `LUTTool` and `EasyLookPicker` to show.
@MainActor
@Observable
final class LUTGridState {
    /// Listed custom LUTs: the picker's cells.
    var customs: [StoredLUT] = []
    /// Removed from the picker, tables kept: named in a slot's row, never a cell.
    var retired: [StoredLUT] = []
    var bundled: [BundledFilmLUT] = []
    /// Saved Match a Look reference presets (recalculated per target photo).
    var referenceLooks: [StoredReferenceLook] = []
    /// Decoded reference thumbnails cached by preset ID (zero per-photo re-rendering).
    var referenceThumbnails: [UUID: CGImage] = [:]
    var previews: [LUTPreviewKey: LUTPreviewState] = [:]
    /// Catalog statuses a `warm` has answered, for the slot rows. Statuses
    /// the previews' warms filled in land here too: a bake's truth depends on
    /// the digest and domain, not on who asked.
    var statuses: [LUTStatusKey: LUTCatalogStatus] = [:]
    struct LUTStatusKey: Hashable {
        let digest: String
        let domain: EditRecipe.LUTDomain
    }

    @ObservationIgnored private var referenceReloadTask: Task<Void, Never>?
    private var order: [LUTPreviewKey] = []
    /// Sixty previews at the stored size (~256 KB each): the visible set with
    /// room to scroll back, bounded against the app's OOM history.
    private static let capacity = 60

    /// The stored library, and the catalog's pre-warm of it (its `list()`
    /// does), so a LUT is warm by the time it is picked.
    func reload() {
        Task {
            let stored = (try? await LUTCatalog.shared.list()) ?? []
            customs = stored.filter { !$0.isRetired }
            retired = stored.filter { $0.isRetired }
        }
        Task {
            bundled = await Self.loadBundled()
        }
    }

    /// Loads saved Reference Looks and caches their reference thumbnails off
    /// the main actor.
    func reloadReferenceLooks(from store: ReferenceLookStore) {
        referenceReloadTask?.cancel()
        referenceReloadTask = Task {
            let looks = await Self.listReferenceLooks(from: store)
            guard !Task.isCancelled else { return }
            referenceLooks = looks
            let validIDs = Set(looks.map(\.id))
            referenceThumbnails = referenceThumbnails.filter { validIDs.contains($0.key) }
            for look in looks where referenceThumbnails[look.id] == nil {
                guard !Task.isCancelled else { return }
                if let thumb = await Self.loadReferenceThumbnail(id: look.id, from: store) {
                    guard !Task.isCancelled else { return }
                    if referenceLooks.contains(where: { $0.id == look.id }) {
                        referenceThumbnails[look.id] = thumb
                    }
                }
            }
        }
    }

    /// The LUT's display name: the library's current one when it is there, so
    /// a rename shows without the recipe re-applying; the snapshot otherwise.
    func displayName(for lut: EditRecipe.LUT) -> String {
        if let named = customs.first(where: { $0.digest == lut.digest })
            ?? retired.first(where: { $0.digest == lut.digest }) {
            return named.name
        }
        if let named = bundled.first(where: { $0.digest == lut.digest }) {
            return named.name
        }
        return lut.name.isEmpty ? String(lut.digest.prefix(8)) : lut.name
    }

    func isBundled(_ digest: String) -> Bool {
        bundled.contains { $0.digest == digest }
    }

    /// What to know before using a built-in film simulation — the tungsten
    /// stocks, the pushes, the slide films. Nil for a custom LUT or a stock
    /// whose name says it all.
    func note(for digest: String) -> LocalizedStringResource? {
        bundled.first { $0.digest == digest }.flatMap { FilmSimNotes.note(forFilm: $0.film) }
    }

    func isRetired(_ digest: String) -> Bool {
        retired.contains { $0.digest == digest }
    }

    /// The catalog's answer for a digest, last known first. The synchronous
    /// `status(for:)` is not observable — this stays a question for renders,
    /// and `statuses` is how the view learns an answer landed.
    func status(_ digest: String, domain: EditRecipe.LUTDomain) -> LUTCatalogStatus? {
        statuses[.init(digest: digest, domain: domain)] ?? LUTCatalog.shared.status(for: digest, domain: domain)
    }

    /// Warms a digest and records the answer — the row's status, immediately
    /// rather than on the recipe's own fire-and-forget warm.
    func warm(_ digest: String, domain: EditRecipe.LUTDomain) {
        Task {
            let status = await LUTCatalog.shared.warm(digest: digest, domain: domain)
            self.statuses[.init(digest: digest, domain: domain)] = status
        }
    }

    /// Out of the picker, table kept: the catalog's bake stays valid, so a
    /// photo using the LUT keeps rendering it — nothing to forget.
    func retire(_ entry: StoredLUT) {
        Task {
            let digest = entry.digest
            if let failed = await Self.retireLUT(digest) {
                Trace.note("develop lut retire \(digest.prefix(8)) failed: \(failed)")
                return
            }
            reload()
        }
    }

    /// The panel's remove (2026-11-09): every LUT is retired, out of the
    /// picker with its table kept. One nobody else applies is also marked for
    /// purge — deleting it now broke ⌘Z, which restored a slot naming bytes
    /// already gone, and the adjustments clipboard can name it too; neither
    /// can be asked. The catalog spends the bytes at a later launch, once
    /// the library says no version or style names it (`purgeRemovedLUTs`).
    /// The bake stays warm meanwhile, so an undo shows the look at once.
    func remove(_ items: [LUTRemoval.Item]) {
        Task {
            for item in items {
                let digest = item.lut.digest
                if let failed = await Self.retireLUT(digest) {
                    Trace.note("develop lut retire \(digest.prefix(8)) failed: \(failed)")
                    continue
                }
                if item.deletes { await LUTCatalog.shared.markForPurge(digest) }
            }
            reload()
        }
    }

    func restore(_ digest: String) {
        Task {
            if let failed = await Self.restoreLUT(digest) {
                Trace.note("develop lut restore \(digest.prefix(8)) failed: \(failed)")
                return
            }
            await LUTCatalog.shared.unmarkPurge(digest)
            reload()
        }
    }

    func rename(_ digest: String, to name: String) {
        Task {
            if let failed = await Self.renameLUT(digest, to: name) {
                Trace.note("develop lut rename \(digest.prefix(8)) failed: \(failed)")
                return
            }
            reload()
        }
    }

    /// Remembers the user's input-domain choice for a library LUT.
    func setDomain(_ digest: String, to domain: EditRecipe.LUTDomain) {
        Task {
            if let failed = await Self.setLUTDomain(digest, to: domain) {
                Trace.note("develop lut domain \(digest.prefix(8)) failed: \(failed)")
                return
            }
            reload()
        }
    }

    /// Imports files; the first failure returns for the alert, as the parser's
    /// own explanation — a corrupt file must be explained, not just named.
    func importFiles(_ urls: [URL]) async -> String? {
        let failed = await Self.importLUTs(urls)
        reload()
        return failed
    }

    /// Drops previews the current edit or photo has outlived: keys that
    /// nothing on screen will ask for again.
    func sweepUnshown(keeping base: EditRecipe) {
        previews = previews.filter { $0.key.base == base }
        order = order.filter { previews[$0] != nil }
        proxies = proxies.filter { $0.key.base == base }
    }

    /// Renders a cell's preview when it is not held: warms through the shared
    /// catalog first, so the cell's image is the look the canvas would show,
    /// never a look the engine would skip.
    func requestPreview(_ key: LUTPreviewKey, digest: String, domain: EditRecipe.LUTDomain,
                        source: DevelopSource) async {
        guard previews[key] == nil else { return }
        // Settle, like a tile render waits out the selection: cells appear a
        // row at a time, and a drag re-keys the grid at every tick.
        try? await Task.sleep(for: .milliseconds(200))
        guard !Task.isCancelled, previews[key] == nil else { return }
        let status = await LUTCatalog.shared.warm(digest: digest, domain: domain)
        guard !Task.isCancelled else { return }
        statuses[.init(digest: digest, domain: domain)] = status
        guard case .ready = status else {
            previews[key] = .unavailable(status)
            return
        }
        // The base edit is rendered once, small, and every LUT previews over
        // that proxy: twenty film simulations are twenty 512 px lookups, not
        // twenty demosaics of the RAW racing the canvas (2026-11-08, the
        // stall). The LUT lands on top of the finished base rather than in
        // its stage slot before sharpening and grain — invisible at 90 pt.
        guard let proxy = await proxySource(for: key.base, of: source) else { return }
        guard !Task.isCancelled, previews[key] == nil else { return }
        var lutOnly = EditRecipe()
        lutOnly.luts = [EditRecipe.LUT(digest: digest, inputDomain: domain)]
        if let image = await Self.render(source: proxy, recipe: lutOnly) {
            previews[key] = .image(image)
            order.append(key)
            trim()
        }
    }

    /// The un-LUTed edit, rendered once at preview size, shared by every
    /// cell: keyed by the recipe and the picture, deduplicated while it is in
    /// flight, and dropped with the previews when the edit moves on.
    private func proxySource(for base: EditRecipe, of source: DevelopSource) async -> DevelopSource? {
        let key = ProxyKey(base: base, source: source.instanceID)
        if let task = proxies[key] { return await task.value }
        let task = Task<DevelopSource?, Never> { await Self.renderProxy(source: source, recipe: base) }
        proxies[key] = task
        let proxy = await task.value
        if proxy == nil { proxies[key] = nil }
        return proxy
    }

    private struct ProxyKey: Hashable {
        let base: EditRecipe
        let source: UInt64
    }
    private var proxies: [ProxyKey: Task<DevelopSource?, Never>] = [:]

    /// Keeps the newest previews, evicting the coldest. A visible cell can
    /// lose its image only past the cap, and its `.task(id:)` re-runs the
    /// next time it appears.
    private func trim() {
        while order.count > Self.capacity, let oldest = order.first {
            order.removeFirst()
            previews[oldest] = nil
        }
    }

    // MARK: - Off the main actor

    nonisolated private static let sRGB = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()

    @concurrent
    private static func retireLUT(_ digest: String) async -> String? {
        do {
            try LUTCatalog.store.retire(digest)
            return nil
        } catch {
            return String(describing: error)
        }
    }

    @concurrent
    private static func restoreLUT(_ digest: String) async -> String? {
        do {
            try LUTCatalog.store.restore(digest)
            return nil
        } catch {
            return String(describing: error)
        }
    }

    @concurrent
    private static func renameLUT(_ digest: String, to name: String) async -> String? {
        do {
            try LUTCatalog.store.rename(digest, to: name)
            return nil
        } catch {
            return String(describing: error)
        }
    }

    @concurrent
    private static func setLUTDomain(_ digest: String, to domain: EditRecipe.LUTDomain) async -> String? {
        do {
            try LUTCatalog.store.setInputDomain(digest, to: domain)
            return nil
        } catch {
            return String(describing: error)
        }
    }

    @concurrent
    private static func importLUTs(_ urls: [URL]) async -> String? {
        // The catalog's store, never a bare LUTStore(): its package default
        // is flavor-blind, and a Debug panel's imports and deletions must
        // stay in Debug's library.
        let store = LUTCatalog.store
        for url in urls {
            do {
                _ = try store.importLUT(at: url)
            } catch {
                return error.localizedDescription
            }
        }
        return nil
    }

    /// The previews' own Core Image context, on its own Metal command queue:
    /// a preview never queues behind the canvas's frame, and the canvas never
    /// waits behind twenty previews (the 2026-11-08 stall had both sharing
    /// one interactive queue). No intermediate caching — each render is a
    /// one-off, and the canvas's 512 MB cache stays the canvas's.
    nonisolated private static let previewContext: CIContext? = DevelopRenderWorker.device.map {
        CIContext(mtlDevice: $0, options: [
            .cacheIntermediates: false,
            .workingFormat: CIFormat.RGBAh,
            .name: "mirume.develop.lut-previews",
        ])
    }

    /// At most two preview renders in flight. The cooperative pool has one
    /// thread per core; twenty renders waiting on the GPU at once left no
    /// thread for the RAW read the viewer was asking for.
    nonisolated private static let gate = RenderGate(limit: 2)

    @concurrent
    private static func listReferenceLooks(from store: ReferenceLookStore) async -> [StoredReferenceLook] {
        store.list()
    }

    @concurrent
    private static func loadReferenceThumbnail(id: UUID, from store: ReferenceLookStore) async -> CGImage? {
        store.thumbnail(for: id)
    }

    /// The base edit at preview size (≤ 256 px), as a picture the LUT previews
    /// develop in turn: rendered in the engine's working space (extended linear
    /// sRGB, the lattice bake's convention) using `preferLoadedScale: true` and
    /// `cacheIntermediates: false` so LUT previews reuse the viewer's loaded
    /// RAW decoder without evicting it.
    @concurrent
    private static func renderProxy(source: DevelopSource, recipe: EditRecipe) async -> DevelopSource? {
        await gate.wait()
        defer { Task { await gate.signal() } }
        guard let context = previewContext,
              let linear = CGColorSpace(name: CGColorSpace.extendedLinearSRGB) else { return nil }
        let long = max(source.orientedSize.width, source.orientedSize.height, 1)
        let developed = DevelopEngine(luts: LUTCatalog.shared).render(
            source,
            recipe: recipe,
            scale: min(256.0 / Double(long), 1),
            cacheIntermediates: false,
            preferLoadedScale: true
        )
        let extent = developed.image.extent
        let ew = extent.width, eh = extent.height
        guard ew > 0, eh > 0 else { return nil }
        let fit = min(256.0 / max(ew, eh), 1.0)
        let imageToRender: CIImage
        let renderRect: CGRect
        if fit < 1.0 {
            let width = max((ew * fit).rounded(.down), 1)
            let height = max((eh * fit).rounded(.down), 1)
            renderRect = CGRect(x: 0, y: 0, width: width, height: height)
            imageToRender = developed.image
                .transformed(by: CGAffineTransform(translationX: -extent.minX, y: -extent.minY))
                .clampedToExtent()
                .transformed(by: CGAffineTransform(scaleX: width / ew, y: height / eh),
                             highQualityDownsample: true)
                .cropped(to: renderRect)
        } else {
            imageToRender = developed.image
            renderRect = extent.integral
        }
        guard let rendered = context.createCGImage(imageToRender, from: renderRect,
                                                   format: .RGBAh, colorSpace: linear) else { return nil }
        return DevelopSource(stillImage: CIImage(cgImage: rendered))
    }

    /// One LUT over the base proxy, rendered directly at ≤ 256 px in a single
    /// `createCGImage` pass. The shared catalog resolves the cube, so this is
    /// the canvas's own look.
    @concurrent
    private static func render(source: DevelopSource, recipe: EditRecipe) async -> CGImage? {
        await gate.wait()
        defer { Task { await gate.signal() } }
        guard let context = previewContext else { return nil }
        let developed = DevelopEngine(luts: LUTCatalog.shared).render(
            source,
            recipe: recipe,
            scale: 1,
            cacheIntermediates: false
        )
        let extent = developed.image.extent
        let long = max(extent.width, extent.height)
        guard long > 0 else { return nil }
        if long > 256 {
            let scale = 256.0 / long
            let width = max((extent.width * scale).rounded(.down), 1)
            let height = max((extent.height * scale).rounded(.down), 1)
            let targetRect = CGRect(x: 0, y: 0, width: width, height: height)
            let small = developed.image
                .transformed(by: CGAffineTransform(translationX: -extent.minX, y: -extent.minY))
                .clampedToExtent()
                .transformed(by: CGAffineTransform(scaleX: width / extent.width, y: height / extent.height),
                             highQualityDownsample: true)
                .cropped(to: targetRect)
            return context.createCGImage(small, from: targetRect, format: .RGBA8, colorSpace: sRGB)
        }
        return context.createCGImage(developed.image, from: extent.integral,
                                     format: .RGBA8, colorSpace: sRGB)
    }

    /// The bundle's film-sim manifest, when it ships.
    @concurrent
    private static func loadBundled() async -> [BundledFilmLUT] {
        let url = Bundle.main.url(forResource: "manifest", withExtension: "json", subdirectory: "FilmLuts")
            ?? Bundle.main.url(forResource: "manifest", withExtension: "json")
        guard let url,
              let data = try? Data(contentsOf: url),
              let manifest = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
              let luts = manifest["luts"] as? [[String: Any]]
        else { return [] }
        return luts.compactMap { entry in
            guard let digest = entry["digest"] as? String, !digest.isEmpty,
                  let name = entry["name"] as? String
            else { return nil }
            return BundledFilmLUT(digest: digest, name: name, film: entry["film"] as? String ?? "")
        }
    }
}

// MARK: - The cell

/// One LUT's cell: a live preview of the current photo through it, its name,
/// its slot number when it is in the stack, and — for imported LUTs — rename
/// and remove.
/// One preview in the photo's own aspect: the LUT over the un-LUTed edit,
/// rendered through the grid's cache on demand. The grid's cells and the
/// stack's rows share it, so a look previews the same in both places.
struct LUTThumbnail: View {
    let key: LUTPreviewKey
    let digest: String
    let domain: EditRecipe.LUTDomain
    let source: DevelopSource?
    let grid: LUTGridState
    let aspect: CGFloat
    var cornerRadius: CGFloat = 6

    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: cornerRadius)
                .fill(.quaternary.opacity(0.35))
            switch grid.previews[key] {
            case .image(let image)?:
                Image(decorative: image, scale: 1)
                    .resizable()
                    .scaledToFill()
                    .clipShape(RoundedRectangle(cornerRadius: cornerRadius))
            case .unavailable?:
                Image(systemName: "exclamationmark.triangle")
                    .font(.system(size: 16))
                    .foregroundStyle(.orange)
            case nil:
                if source != nil {
                    // Rendering — a small spinner while nothing has answered
                    // this key yet.
                    ProgressView().controlSize(.mini)
                } else {
                    // No picture to preview over — the panel edits a clip
                    // before anything is decoded for it.
                    Image(systemName: "film")
                        .font(.system(size: 16))
                        .foregroundStyle(.tertiary)
                }
            }
        }
        .aspectRatio(aspect, contentMode: .fit)
        .clipped()
        // A picture of the look, beside the look's name: decoration to
        // VoiceOver, which reads the name from the cell or the slot row.
        .accessibilityHidden(true)
        .task(id: key) { await loadPreview() }
    }

    private func loadPreview() async {
        guard let source, case nil = grid.previews[key] else { return }
        await grid.requestPreview(key, digest: digest, domain: domain, source: source)
    }
}

struct LUTCell: View {
    let lut: LUTEntry
    /// The recipe without its LUTs: the preview's foundation.
    let base: EditRecipe
    let source: DevelopSource?
    /// 1-based position in the stack, nil when the LUT is not applied.
    let slot: Int?
    let domain: EditRecipe.LUTDomain
    /// The photo's aspect, so the cell is the picture's shape.
    let aspect: CGFloat
    let renaming: Bool
    @Binding var renameText: String
    let grid: LUTGridState
    /// Whether the cell can be checked at all — custom LUTs; a bundled film
    /// simulation applies on any click.
    let selectable: Bool
    let checked: Bool
    let onApply: () -> Void
    let onToggleCheck: () -> Void
    let onRangeCheck: () -> Void
    let onCommitRename: () -> Void
    let onCancelRename: () -> Void
    /// Remove from the library — nil for a bundled film simulation, which
    /// has no remove and shows no button.
    let onRemove: (() -> Void)?

    @State private var hovering = false

    private var selected: Bool { slot != nil }

    private var key: LUTPreviewKey {
        LUTPreviewKey(base: base, digest: lut.digest, domain: domain, source: source?.instanceID)
    }

    var body: some View {
        VStack(spacing: 4) {
            thumbnail
            if renaming {
                TextField(String(localized: "Rename"), text: $renameText)
                    .textFieldStyle(.roundedBorder)
                    .controlSize(.small)
                    .onSubmit(onCommitRename)
                    .onExitCommand { onCancelRename() }
            } else {
                Text(verbatim: lut.name)
                    .font(.caption)
                    .foregroundStyle(selected ? .primary : .secondary)
                    .lineLimit(1)
                    .minimumScaleFactor(0.85)
            }
        }
        // The tooltip carries the stock's note before the pick, so the
        // tungsten warning is read where the choice is made.
        .help(grid.note(for: lut.digest).map { "\(lut.name) — \(String(localized: $0))" } ?? lut.name)
        .contentShape(Rectangle())
        .onTapGesture {
            guard !renaming else { return }
            // ⇧ ranges, ⌘ toggles — the grid's own selection idiom, read off
            // the event because a SwiftUI tap carries no modifiers.
            let flags = NSApp.currentEvent?.modifierFlags ?? []
            if selectable, flags.contains(.shift) {
                onRangeCheck()
            } else if selectable, flags.contains(.command) {
                onToggleCheck()
            } else {
                onApply()
            }
        }
        .onHover { hovering = $0 }
        .accessibilityElement()
        .accessibilityLabel(slot.map { Text("\(lut.name), slot \($0)") } ?? Text(verbatim: lut.name))
        // A tap-gesture cell reads as nothing to VoiceOver: it is the button
        // that applies this LUT.
        .accessibilityAddTraits(selected || checked ? [.isButton, .isSelected] : .isButton)
        .accessibilityAction { onApply() }
        // The remove button only shows under the pointer; VoiceOver reaches
        // it as the cell's named action instead.
        .accessibilityActions {
            if let onRemove {
                Button(String(localized: "Remove LUT from Library…"), action: onRemove)
            }
        }
    }

    /// Top-right of the thumbnail: the check while chosen, the remove button
    /// on hover otherwise — custom LUTs only, both of them.
    @ViewBuilder
    private var corner: some View {
        if checked {
            Image(systemName: "checkmark.circle.fill")
                .font(.system(size: 16, weight: .semibold))
                .symbolRenderingMode(.palette)
                .foregroundStyle(.white, Color.accentColor)
                .shadow(radius: 1)
                .padding(4)
                .accessibilityHidden(true)
        } else if hovering, let onRemove {
            Button(action: onRemove) {
                Image(systemName: "minus.circle.fill")
                    .font(.system(size: 16, weight: .semibold))
                    .symbolRenderingMode(.palette)
                    .foregroundStyle(.white, .red)
                    .shadow(radius: 1)
            }
            .buttonStyle(.plain)
            .padding(4)
            .help("Remove LUT from Library…")
            .accessibilityLabel(Text("Remove LUT from Library…"))
        }
    }

    private var thumbnail: some View {
        LUTThumbnail(key: key, digest: lut.digest, domain: domain, source: source, grid: grid, aspect: aspect)
            .overlay {
                RoundedRectangle(cornerRadius: 6)
                    .strokeBorder(selected || checked ? Color.accentColor : Color.clear, lineWidth: 2)
            }
            .overlay(alignment: .topLeading) {
                if let slot {
                    Text(verbatim: "\(slot)")
                        .font(.caption2.weight(.bold).monospacedDigit())
                        .foregroundStyle(.white)
                        .frame(width: 16, height: 16)
                        .background(Color.accentColor, in: Circle())
                        .padding(4)
                }
            }
            .overlay(alignment: .topTrailing) { corner }
    }
}

/// One saved Match a Look reference preset in the Looks Mediathek (shared by
/// Advanced `LUTTool` and Easy `EasyLookPicker`). Shows the saved reference
/// image thumbnail with a subtle `sparkles` badge to distinguish recalculating
/// Reference Looks from static `.cube` LUTs.
struct ReferenceLookCell: View {
    let look: StoredReferenceLook
    let thumbnail: CGImage?
    let aspect: CGFloat
    let isApplying: Bool
    let renaming: Bool
    @Binding var renameText: String
    let onApply: () -> Void
    let onCommitRename: () -> Void
    let onCancelRename: () -> Void

    var body: some View {
        VStack(spacing: 4) {
            RoundedRectangle(cornerRadius: 6)
                .fill(.quaternary.opacity(0.35))
                .aspectRatio(aspect, contentMode: .fit)
                .overlay {
                    if let thumbnail {
                        Image(decorative: thumbnail, scale: 1)
                            .resizable()
                            .scaledToFill()
                    } else {
                        Image(systemName: "sparkles")
                            .font(.system(size: 16))
                            .foregroundStyle(.secondary)
                    }
                }
                .clipShape(RoundedRectangle(cornerRadius: 6))
                .overlay(alignment: .topTrailing) {
                    Image(systemName: "sparkles")
                        .font(.system(size: 9, weight: .semibold))
                        .foregroundStyle(.white)
                        .padding(.horizontal, 4)
                        .padding(.vertical, 2)
                        .background(.black.opacity(0.55), in: Capsule())
                        .padding(4)
                        .accessibilityHidden(true)
                }
                .overlay {
                    if isApplying {
                        RoundedRectangle(cornerRadius: 6)
                            .fill(.black.opacity(0.35))
                            .overlay {
                                ProgressView()
                                    .controlSize(.small)
                                    .colorScheme(.dark)
                            }
                    }
                }
                .accessibilityHidden(true)

            if renaming {
                TextField(String(localized: "Rename"), text: $renameText)
                    .textFieldStyle(.roundedBorder)
                    .controlSize(.small)
                    .onSubmit(onCommitRename)
                    .onExitCommand { onCancelRename() }
            } else {
                Text(verbatim: look.name)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .minimumScaleFactor(0.85)
            }
        }
        .help(String(localized: "\(look.name) — \(look.take.localizedTitle) (recalculated per photo)"))
        .contentShape(Rectangle())
        .onTapGesture {
            guard !renaming, !isApplying else { return }
            onApply()
        }
        .accessibilityElement()
        .accessibilityLabel(Text("\(look.name), \(look.take.localizedTitle)"))
        .accessibilityAddTraits(.isButton)
        .accessibilityAction {
            guard !isApplying else { return }
            onApply()
        }
    }
}

extension EditRecipe.LUTDomain {
    var title: LocalizedStringKey {
        switch self {
        case .displaySRGB: "Standard (sRGB)"
        case .appleLog: "Apple Log"
        case .sonySLog3: "Sony S-Log3"
        case .sonySLog2: "Sony S-Log2"
        case .panasonicVLog: "Panasonic V-Log"
        case .canonCLog3: "Canon C-Log3"
        case .nikonNLog: "Nikon N-Log"
        case .fujiFLog2: "Fujifilm F-Log2"
        case .djiDLogM: "DJI D-Log M"
        }
    }
}

/// A counting semaphore for async work: `wait` suspends past `limit`
/// holders, `signal` wakes the longest waiter. Keeps the preview renders
/// from filling the cooperative pool.
actor RenderGate {
    private let limit: Int
    private var holders = 0
    private var waiters: [CheckedContinuation<Void, Never>] = []

    init(limit: Int) { self.limit = max(limit, 1) }

    func wait() async {
        if holders < limit {
            holders += 1
            return
        }
        await withCheckedContinuation { waiters.append($0) }
    }

    func signal() {
        if let next = waiters.first {
            waiters.removeFirst()
            next.resume()
        } else {
            holders = max(holders - 1, 0)
        }
    }
}
