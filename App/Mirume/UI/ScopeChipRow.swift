import MirumeCore
import MirumeDB
import MirumeIngest
import SwiftUI

/// Visible whenever something narrows the grid, and only then.
///
/// A silently short grid is the most common way a tool like this loses trust —
/// "where did my photos go" is nearly always an active filter nobody can see.
/// So every constraint currently applied is named here, one click from being
/// removed. The row used to stay up when nothing was filtered, to say so;
/// that empty state was one "All Media" chip and a count, and the user
/// decided on 2026-11-06 that it said nothing worth a band of the grid. The
/// pane now shows it only on
/// `WorkspaceTabModel.showsChipRow` — the same test as the Clear link below —
/// so the row appears exactly when it has a constraint to name, and the count
/// lives in the window's subtitle, where Mail keeps its own. One row per pane,
/// naming that pane's tab.
struct ScopeChipRow: View {
    let tab: WorkspaceTabModel

    var body: some View {
        HStack(spacing: 6) {
            ScrollView(.horizontal) {
                HStack(spacing: 6) {
                    // The ✕ says what it takes away: a scope chip's deselects
                    // its sidebar row, a filter chip's drops that filter.
                    ForEach(scopeChips, id: \.id) { chip in
                        Chip(label: chip.label, spokenLabel: chip.spokenLabel, systemImage: chip.systemImage,
                             removeLabel: String(localized: "Deselect \(chip.spokenLabel ?? chip.label)"),
                             onRemove: chip.remove)
                            .help(chip.help ?? chip.label)
                    }
                    ForEach(filterChips, id: \.id) { chip in
                        Chip(label: chip.label, spokenLabel: chip.spokenLabel, systemImage: chip.systemImage,
                             removeLabel: String(localized: "Remove filter: \(chip.spokenLabel ?? chip.label)"),
                             onRemove: chip.remove)
                    }
                    // Why a selected Immich album is short, beside its chip —
                    // the sentence, and when the files' folder was never
                    // scanned, the one action that fills it.
                    ForEach(selectedAlbumHintIDs, id: \.self) { id in
                        if let hint = tab.albumHints[id] {
                            AlbumHintPill(
                                hint: hint,
                                hintFailure: tab.albumHintFailures[id],
                                addFailure: tab.albumFolderAddFailures[id],
                                addAction: hint.coveredByScannedRoots
                                    ? nil
                                    : { tab.requestAlbumFoldersAdded(id) }
                            )
                        } else if let failure = tab.albumHintFailures[id] {
                            // No facts to show, so the read itself says what
                            // it could not: the pill stays, empty-looking is
                            // not an answer.
                            AlbumHintPill(
                                hint: nil,
                                hintFailure: failure,
                                addFailure: nil,
                                addAction: nil
                            )
                        }
                    }
                }
                .padding(.vertical, 1)
            }
            .scrollIndicators(.never)

            // Always true while the row is on screen (`showsChipRow`); kept
            // so the row stays honest if it is ever hosted without that gate.
            if tab.showsChipRow {
                Button("Clear") {
                    tab.setFilter(.none)
                    tab.select([])
                }
                .buttonStyle(.link)
                .fixedSize()
            }
        }
        .font(.callout)
        .padding(.horizontal, 14)
        .padding(.vertical, 3)
        // No fill here: the pane draws the band behind the row
        // (`LeafContentView`), which lies over the top of the grid.
        //
        // The row's own frame still takes the click — below the toolbar,
        // where it blocks nothing. Without it a click between the chips fell
        // through the bar to whichever thumbnail was scrolled under it.
        .contentShape(.rect)
    }

    // MARK: - Chips

    private struct ChipModel {
        var id: String
        var label: String
        var systemImage: String
        /// What the tooltip says. Usually the label; a folder chip carries its
        /// whole path, because the label is deliberately shortened.
        var help: String?
        /// What VoiceOver says instead of `label`, where the label is drawn
        /// rather than written (the rating's `★★★+`).
        var spokenLabel: String?
        var remove: (() -> Void)?

        init(
            id: String, label: String, systemImage: String, help: String? = nil,
            spokenLabel: String? = nil, remove: (() -> Void)? = nil
        ) {
            self.id = id
            self.label = label
            self.systemImage = systemImage
            self.help = help
            self.spokenLabel = spokenLabel
            self.remove = remove
        }
    }

    private var scopeChips: [ChipModel] {
        guard !tab.sidebarSelection.isEmpty, tab.sidebarSelection != [.allMedia] else {
            return [ChipModel(id: "all", label: String(localized: "All Media"), systemImage: "square.grid.2x2", help: nil)]
        }

        // Folder chips show their last path component — unless that name is
        // ambiguous among what is selected. Two chips both reading "2024"
        // over different folders is how a scope row lies, so colliding names
        // carry their parent: "Trip/2024". The help always says the whole path.
        let selectedFolders = tab.sidebarSelection.compactMap { row -> FolderScope? in
            if case .folder(let folder) = row { return folder } else { return nil }
        }
        var lastComponentCounts: [String: Int] = [:]
        for folder in selectedFolders {
            lastComponentCounts[lastComponent(of: folder), default: 0] += 1
        }

        return tab.sidebarSelection.compactMap { row -> ChipModel? in
            switch row {
            case .allMedia:
                return ChipModel(id: "all", label: String(localized: "All Media"), systemImage: "square.grid.2x2")
            case .root(let id):
                let name = tab.sources.first { $0.id == id }?.displayName ?? String(localized: "Source")
                return ChipModel(id: "root-\(id)", label: name, systemImage: "folder", remove: { deselect(row) })
            case .folder(let folder):
                let last = lastComponent(of: folder)
                let label = (lastComponentCounts[last] ?? 0) > 1
                    ? parentComponent(of: folder).map { "\($0)/\(last)" } ?? last
                    : last
                return ChipModel(id: "folder-\(folder.rootID)-\(folder.relativePath)", label: label,
                                 systemImage: "folder", help: folder.relativePath, remove: { deselect(row) })
            case .camera(let cameraModel):
                return ChipModel(id: "camera-\(cameraModel)", label: cameraModel,
                                 systemImage: "camera", remove: { deselect(row) })
            case .unknownCamera:
                return ChipModel(id: "camera-unknown", label: String(localized: "Unknown Camera"),
                                 systemImage: "camera.badge.ellipsis", remove: { deselect(row) })
            case .missing:
                return ChipModel(id: "missing", label: String(localized: "Missing Files"),
                                 systemImage: "exclamationmark.triangle.fill", remove: { deselect(row) })
            case .album(let id):
                let name = tab.project.localAlbum(id)?.name ?? String(localized: "Album")
                return ChipModel(id: "local-album-\(id)", label: name,
                                 systemImage: "rectangle.stack", remove: { deselect(row) })
            case .smartAlbum(let id):
                let name = tab.project.smartAlbum(id)?.name ?? String(localized: "Smart View")
                return ChipModel(id: "smart-album-\(id)", label: name,
                                 systemImage: "sparkles.rectangle.stack", remove: { deselect(row) })
            case .immichAlbum(let id):
                let name = tab.project.immichAlbum(id)?.name ?? String(localized: "Album")
                return ChipModel(id: "album-\(id)", label: linkedLabel(for: id, name: name),
                                 systemImage: "rectangle.stack", remove: { deselect(row) })
            case .immichBin:
                return ChipModel(id: "immich-bin", label: String(localized: "Immich Bin"),
                                 systemImage: "trash", remove: { deselect(row) })
            case .localBin:
                return ChipModel(id: "local-bin", label: String(localized: "Bin"),
                                 systemImage: "trash", remove: { deselect(row) })
            case .card(let id):
                let name = tab.mountedCards.first { $0.id == id }?.name ?? String(localized: "Card")
                return ChipModel(id: "card-\(id)", label: name, systemImage: "sdcard", remove: { deselect(row) })
            case .importSession:
                return ChipModel(id: "import-session", label: AddMode.importSession.title,
                                 systemImage: AddMode.importSession.systemImage, remove: { deselect(row) })
            }
        }
        .sorted { $0.id < $1.id }
    }

    /// What a folder chip calls the folder: its last path component.
    private func lastComponent(of folder: FolderScope) -> String {
        folder.relativePath.split(separator: "/").last.map(String.init) ?? folder.relativePath
    }

    /// The album's name, and — while this Mac has fewer of its members than
    /// the server does — how many it has. An Immich album is short whenever
    /// its members live in a folder the library has not scanned, which is
    /// exactly when "0 of 55 on this Mac" is the only honest label; the count
    /// climbing as a scan links files is what tells the user it is working.
    private func linkedLabel(for id: String, name: String) -> String {
        guard let linked = tab.albumLinkCounts[id],
              let total = tab.project.immichAlbum(id)?.assetCount,
              linked < total
        else { return name }
        return String(localized: "\(name) — \(linked) of \(total) on this Mac")
    }

    private var selectedAlbumHintIDs: [String] {
        tab.sidebarSelection.compactMap { row -> String? in
            if case .immichAlbum(let id) = row { return id }
            return nil
        }
    }

    /// The component before that — nil for a top-level folder, whose name is
    /// all the label has.
    private func parentComponent(of folder: FolderScope) -> String? {
        let components = folder.relativePath.split(separator: "/")
        guard components.count >= 2 else { return nil }
        return String(components[components.count - 2])
    }

    private var filterChips: [ChipModel] {
        var chips: [ChipModel] = []
        let filter = tab.filter

        switch filter.rating {
        case .any:
            break
        case .atLeast(let stars):
            chips.append(ChipModel(id: "rating", label: String(repeating: "★", count: stars) + "+",
                                   systemImage: "star.fill",
                                   spokenLabel: String(localized: "\(stars) stars and up"),
                                   remove: { clearRating() }))
        case .unrated:
            chips.append(ChipModel(id: "rating", label: String(localized: "Unrated"),
                                   systemImage: "star", remove: { clearRating() }))
        case .rejected:
            chips.append(ChipModel(id: "rating", label: String(localized: "Rejected"),
                                   systemImage: "xmark.circle", remove: { clearRating() }))
        }

        // Named whenever it is not the full set — including when it is empty,
        // which shows nothing and would otherwise be inexplicable.
        let kinds = filter.kinds
        if kinds != Set(FilterBarRules.filterableKinds) {
            let label = kinds.isEmpty
                ? String(localized: "No Types")
                : FilterBarRules.filterableKinds
                    .filter(kinds.contains)
                    .map { FilterBarRules.label(for: $0) }
                    .joined(separator: " · ")
            chips.append(ChipModel(id: "kinds", label: label, systemImage: "photo.on.rectangle",
                                   remove: { clearKinds() }))
        }

        // The tags the filter holds, by name; a deleted tag simply does not
        // name itself, and the rest still show.
        if let tagIDs = filter.tags {
            let names = tagIDs.compactMap { id in tab.allTags.first { $0.id == id }?.name }
            let label = names.isEmpty
                ? String(localized: "Tags")
                : String(localized: "Tags: \(names.joined(separator: " · "))")
            chips.append(ChipModel(id: "tags", label: label, systemImage: "tag", remove: { clearTags() }))
        }

        if let labels = filter.colorLabels {
            let names = ColorLabel.allCases.filter { labels.contains($0) }.map(\.localizedName)
            let label = names.isEmpty
                ? String(localized: "Color Label")
                : String(localized: "Color: \(names.joined(separator: " · "))")
            chips.append(ChipModel(id: "colorLabels", label: label, systemImage: "circle.fill",
                                   remove: { clearColorLabels() }))
        }

        if let search = filter.filenameSearch, !search.isEmpty {
            chips.append(ChipModel(id: "search", label: "“\(search)”", systemImage: "magnifyingglass",
                                   remove: { clearSearch() }))
        }

        return chips
    }

    private func deselect(_ row: SidebarRow) {
        tab.select(tab.sidebarSelection.subtracting([row]))
    }

    private func clearRating() {
        var filter = tab.filter
        filter.rating = .any
        tab.setFilter(filter)
    }

    private func clearKinds() {
        var filter = tab.filter
        filter.kinds = Set(FilterBarRules.filterableKinds)
        tab.setFilter(filter)
    }

    private func clearSearch() {
        var filter = tab.filter
        filter.filenameSearch = nil
        tab.setFilter(filter)
    }

    private func clearTags() {
        var filter = tab.filter
        filter.tags = nil
        tab.setFilter(filter)
    }

    private func clearColorLabels() {
        var filter = tab.filter
        filter.colorLabels = nil
        tab.setFilter(filter)
    }

    private struct Chip: View {
        let label: String
        let spokenLabel: String?
        let systemImage: String
        let removeLabel: String
        let onRemove: (() -> Void)?

        var body: some View {
            HStack(spacing: 4) {
                Image(systemName: systemImage)
                    .accessibilityHidden(true)
                Text(label).lineLimit(1)
                    .accessibilityLabel(Text(verbatim: spokenLabel ?? label))
                if let onRemove {
                    Button(action: onRemove) {
                        Image(systemName: "xmark.circle.fill")
                            .foregroundStyle(.tertiary)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(Text(verbatim: removeLabel))
                }
            }
            .font(.callout)
            .padding(.leading, 8)
            .padding(.trailing, onRemove == nil ? 8 : 5)
            .padding(.vertical, 3)
            .background(.quaternary, in: Capsule())
            .fixedSize()
        }
    }

    /// One Immich album's "why it is short", beside its chip. The count is the
    /// album chip's own (`0 of 6253`); this states the reason — the members'
    /// files sit in a folder the library has never scanned, or one it scanned
    /// without matching — and, only for the unscanned case, offers the fix:
    /// the same relay "Add to Mirume" performs, at its plainest click.
    /// A scanned folder gets no button, because the scan was the fix and it
    /// did not work; offering it again would promise what it just failed to
    /// deliver.
    private struct AlbumHintPill: View {
        /// The facts behind the sentence — nil when the reason could not be
        /// read and the failure text stands alone.
        let hint: LibraryProjectModel.AlbumUnscannedHint?
        /// Why a *read* failed: shown in place of the sentence, no button —
        /// with no facts there is nothing to act on.
        let hintFailure: String?
        /// Why a *click* failed: shown in place of the sentence, button kept —
        /// the click is the fix; it saying nothing was the silent no-op the
        /// app does not do.
        let addFailure: String?
        /// Nil for the scanned-but-unmatched case, which has no action.
        let addAction: (() -> Void)?

        private var sentence: String {
            if let addFailure { return addFailure }
            if let hintFailure { return hintFailure }
            guard let hint else { return "" }
            let count = hint.unlinkedCount.formatted()
            if hint.coveredByScannedRoots {
                return hint.folders.count == 1
                    ? String(localized: "The folder is scanned, but \(count) of the album's files did not match")
                    : String(localized: "The folders are scanned, but \(count) of the album's files did not match")
            }
            if hint.folders.count == 1, let folder = hint.folders.first, !folder.isOwn {
                return String(localized: "\(count) photos are in another person's folder (\(folder.name)) this library has never scanned")
            }
            return hint.folders.count == 1
                ? String(localized: "\(count) photos are in a folder this library has never scanned")
                : String(localized: "\(count) photos are in folders this library has never scanned")
        }

        /// The sentence names at most one or two of these in help text, but
        /// the whole list is what the button adds.
        private var folderNames: String {
            hint?.folders.map(\.name).joined(separator: ", ") ?? ""
        }

        private var systemImageName: String {
            if hintFailure != nil || addFailure != nil { return "exclamationmark.triangle" }
            return hint?.coveredByScannedRoots == true ? "exclamationmark.triangle" : "folder.badge.questionmark"
        }

        var body: some View {
            HStack(spacing: 6) {
                HStack(spacing: 4) {
                    Image(systemName: systemImageName)
                        .accessibilityHidden(true)
                    Text(sentence).lineLimit(1)
                }
                .help(folderNames)
                if let addAction {
                    Button(action: addAction) {
                        HStack(spacing: 4) {
                            Image(systemName: "plus")
                                .accessibilityHidden(true)
                            Text("Add to Mirume")
                        }
                    }
                    .buttonStyle(.link)
                    .help(String(localized: "Adds these folders to the library, the way the Immich settings’ “Add to Mirume” does"))
                }
            }
            .font(.callout)
            .padding(.leading, 8)
            .padding(.trailing, 8)
            .padding(.vertical, 3)
            .background(.quaternary, in: Capsule())
            .fixedSize()
        }
    }
}

extension GridScope {
    /// No constraint at all — the query behind All Media. Membership counts as
    /// a constraint: an album's scope is not everything, whichever kind of
    /// album it is. So does Mirume's bin, which shows only what is in it
    /// (the Immich bin is already a membership, through `collectionMembers`).
    var isEverything: Bool {
        roots.isEmpty && folders.isEmpty && cameraModels.isEmpty && !includesUnknownCamera
            && collectionMembers == nil && albums.isEmpty && !localBin
    }
}
