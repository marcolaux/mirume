import AppKit
import MirumeCoordinator
import MirumeCore
import MirumeDB
import MirumeDevelop
import MirumeIngest
import SwiftUI

/// The sidebar: All Media / Sources as the folder tree it is on disk /
/// Albums / Immich albums / Cameras / the bin, standing alone at the foot.
///
/// The sidebar sets *scope* only — rating, type and search live in the
/// toolbar, because putting them here would wrongly imply they are mutually
/// exclusive locations rather than things that compose with wherever you are.
///
/// **The Sources tree opens one level at a time**, the way Finder's sidebar
/// does (PLAN.md). A flattened subtree was one click away from a
/// year-per-day library flooding the sidebar; a disclosure per folder means
/// one click opens one level, and the tree stays a tree.
///
/// **Source rows are not drop targets.** The list as a whole accepts a folder
/// from Finder and adds it as a source, but no row does: a sidebar that accepts
/// drops *onto* folders teaches people to expect file moves, and one accidental
/// move on a NAS is an unrecoverable support incident. This app never moves a
/// file, so it must never look like it might.
///
/// One sidebar per window: its selection, badges and counts are the selected
/// tab's (`tab`), everything it lists is the project's (`model`).
struct SidebarView: View {
    private let model: LibraryProjectModel
    private let workspace: WorkspaceController
    private var tab: WorkspaceTabModel { workspace.activeTab }

    /// The album a "Delete Album…" is waiting to be confirmed for.
    @State private var albumToDelete: ImmichAlbumRecord?
    /// The same slot for a local album's "Delete Album…".
    @State private var localAlbumToDelete: LibraryAlbum?
    @State private var smartAlbumToDelete: SmartAlbum?
    @State private var groupToDelete: AlbumGroup?
    @State private var smartEditorRequest: SmartEditorRequest?
    @State private var collapsedAlbumGroups: Set<AlbumGroupID> = []

    struct SmartEditorRequest: Identifiable {
        let id = UUID()
        let existing: SmartAlbum?
        let parentID: AlbumGroupID?
    }

    init(project: LibraryProjectModel, workspace: WorkspaceController) {
        self.model = project
        self.workspace = workspace
    }

    var body: some View {
        List(selection: selection) {
            Section {
                row(
                    title: Text("All Media"),
                    systemImage: "square.grid.2x2",
                    // `unscoped` neutralises every scope facet *and* the
                    // missing row's `.only`, which is a selection wearing a
                    // filter's clothes. What clicking this row would give.
                    count: tab.counts?.unscoped
                )
                .tag(SidebarRow.allMedia)
                .opensTabOnMiddleClick(.allMedia, in: workspace)
            }

            // The cards in the slot, and only those: Photos' device rows. A
            // card is browsed here and joins the library only by import, so
            // an ejected one has nothing to show and leaves no row behind.
            // The import session sits with them: a card in all but the slot.
            if !model.mountedCards.isEmpty || model.importSession.isActive {
                // Its own key: "Import" alone is the verb on Open panels'
                // buttons, and German says the two differently.
                Section("SidebarSection.Import") {
                    ForEach(model.mountedCards.filter { matchesSearch($0.name) }) { card in
                        CardRow(model: model, workspace: workspace, card: card)
                    }
                    if model.importSession.isActive, matchesSearch(AddMode.importSession.title) {
                        ImportSessionRow(model: model, workspace: workspace)
                    }
                }
            }

            if !model.sources.isEmpty || (tab.counts?.missing ?? 0) > 0 {
                Section("Sources") {
                    SourceEntries(
                        model: model,
                        workspace: workspace,
                        entries: arrangement,
                        search: model.sidebarSearch)

                    // Conditional, and hidden at zero: an app that permanently
                    // advertises a "missing files" row teaches people to expect
                    // loss. `counts.missing` is computed with the missing filter
                    // neutralised, so the row survives being selected.
                    if !model.isSearching, let missing = tab.counts?.missing, missing > 0 {
                        row(
                            title: Text("Missing Files"),
                            systemImage: "exclamationmark.triangle.fill",
                            count: missing
                        )
                        .tag(SidebarRow.missing)
                        .opensTabOnMiddleClick(.missing, in: workspace)
                    }
                }
            }

            // The app's own albums, always there — the point of them is that
            // an album should not need a server. The section shows even when
            // empty: its + is the one-click way to the first album, and a
            // household with none yet sees the thing it would have. Search
            // applies to the names like it does to everything else.
            Section {
                ForEach(model.smartAlbums.filter { $0.parentID == nil && matchesSearch($0.name) }) { smart in
                    smartAlbumRow(smart)
                }
                ForEach(model.albumGroups.filter { $0.parentID == nil }) { group in
                    albumGroupNode(group)
                }
                ForEach(model.localAlbums.filter { $0.parentID == nil && matchesSearch($0.name) }) { album in
                    localAlbumRow(album)
                }
            } header: {
                HStack {
                    Text("Albums")
                    Spacer()
                    Menu {
                        Button("New Album…") { newLocalAlbum(parentID: nil) }
                        Button("New Smart View…") {
                            smartEditorRequest = SmartEditorRequest(existing: nil, parentID: nil)
                        }
                        Divider()
                        Button("New Group…") { newAlbumGroup(parentID: nil) }
                    } label: {
                        Image(systemName: "plus")
                    }
                    .menuStyle(.borderlessButton)
                    .menuIndicator(.hidden)
                    .fixedSize()
                    .help("New Album, Smart View, or Group…")
                    .accessibilityLabel(Text("New Album, Smart View, or Group…"))
                }
            }

            // Albums come from the Immich mirror, so they list even when the
            // server and the mount are both away. The count is the server's —
            // what is on this Mac is said in the chip row once one is picked.
            if model.showsImmich {
                Section {
                    ForEach(model.immichAlbums.filter { matchesSearch($0.name) }) { album in
                        albumRow(album)
                    }
                } header: {
                    HStack {
                        Text("Immich Albums")
                        Spacer()
                        Button { newAlbum() } label: { Image(systemName: "plus") }
                            .buttonStyle(.borderless)
                            .help("New Album…")
                            // Two "+" in one sidebar: VoiceOver has no
                            // section header beside it to tell them apart.
                            .accessibilityLabel(Text("New Immich Album…"))
                    }
                }
            }

            if let cameras = cameraRows, !cameras.isEmpty {
                Section("Cameras") {
                    ForEach(cameras, id: \.model) { camera in
                        row(
                            title: Text(camera.model),
                            systemImage: "camera",
                            count: camera.count
                        )
                        .tag(SidebarRow.camera(camera.model))
                        .opensTabOnMiddleClick(.camera(camera.model), in: workspace)
                        .contextMenu {
                            OpenElsewhereButtons(workspace: workspace, row: .camera(camera.model))
                        }
                    }
                    if let unknown = tab.counts?.unknownCamera, unknown > 0 {
                        row(
                            title: Text("Unknown"),
                            systemImage: "camera.badge.ellipsis",
                            count: unknown
                        )
                        .tag(SidebarRow.unknownCamera)
                        .opensTabOnMiddleClick(.unknownCamera, in: workspace)
                        .contextMenu {
                            OpenElsewhereButtons(workspace: workspace, row: .unknownCamera)
                        }
                    }
                }
            }

            // The bin stands alone at the foot of the sidebar, in its own
            // section: the last row, below the albums it is otherwise easy to
            // read as part of. It is always there — a photo moved to the bin
            // vanishes from every other scope, and this row is the one place
            // that says where it went (PLAN.md, the bin's UI).
            // Mirume's own bin is always there, for the same reason; the
            // Immich bin joins it while an account is set up. Two rows, so it
            // is always clear whether the server is involved.
            Section {
                localBinRow()
                if model.showsImmich {
                    binRow()
                }
            }
        }
        .listStyle(.sidebar)
        // The only way to keep the list's legacy scroller track — the phantom
        // strip — off the sidebar: `.never` is the one visibility for which
        // SwiftUI itself configures an overlay scroller (harness-measured
        // 2026-10-15; `.automatic`, `.visible` and `.hidden` all chose
        // `.legacy`). Forcing `.overlay` from AppKit instead crashed the app,
        // because SwiftUI puts `.legacy` back mid-update — see
        // `assertOverlayScrollers`. Scrolling is unaffected; the cost is no
        // indicator while scrolling.
        .scrollIndicators(.never)
        // Blank space is inert, the way Finder's and Mail's sidebars treat it.
        .background(BlankSpaceGuard())
        // The sidebar's filter live in a top-aligned accessory on the sidebar
        // split item now (`LibraryWindowController`): an `NSSearchField` on
        // top of the list, as in Mail's sidebar, instead of a `.searchable`
        // field the AppKit shell has to route. Typing a folder's name narrows
        // the tree to it, across every source — the fastest way to a known
        // folder in a year/day library (PLAN.md).
        // Dropping a folder anywhere in the sidebar adds a source. On the list,
        // never on a source row — see the note above.
        // In place: the sidebar is where sources live. The import session's
        // row takes its own drops, and the grid's overlay offers both.
        .dropDestination(for: URL.self) { urls, _ in
            model.add(urls, mode: .inPlace)
            return true
        }
        // Worded as deletion of the *album* because that is all it is: the
        // server keeps every photo, and the message is where that has to be
        // said before the button is pressed.
        .confirmationDialog(
            albumToDelete.map { String(localized: "Delete the album “\($0.name)”?") } ?? "",
            isPresented: Binding(
                get: { albumToDelete != nil },
                set: { if !$0 { albumToDelete = nil } }
            ),
            titleVisibility: .visible,
            presenting: albumToDelete
        ) { album in
            Button("Delete Album", role: .destructive) {
                model.deleteAlbum(album)
                albumToDelete = nil
            }
            Button("Cancel", role: .cancel) { albumToDelete = nil }
        } message: { album in
            Text(album.assetCount == 1
                 ? "It holds one photo, which stays in Immich — only the album is removed."
                 : "It holds \(album.assetCount) photos, which stay in Immich — only the album is removed.")
        }
        // The local twin of the same dialog. "Not affected" rather than
        // "stay in Immich": there is no Immich here, and the photos' next
        // question — where are they now? — is answered by the grid they are
        // still in.
        .confirmationDialog(
            localAlbumToDelete.map { String(localized: "Delete the album “\($0.name)”?") } ?? "",
            isPresented: Binding(
                get: { localAlbumToDelete != nil },
                set: { if !$0 { localAlbumToDelete = nil } }
            ),
            titleVisibility: .visible,
            presenting: localAlbumToDelete
        ) { album in
            Button("Delete Album", role: .destructive) {
                model.deleteLocalAlbum(album)
                localAlbumToDelete = nil
            }
            Button("Cancel", role: .cancel) { localAlbumToDelete = nil }
        } message: { album in
            Text(album.memberCount == 1
                 ? "It holds one photo, which is not affected — only the album is removed."
                 : "It holds \(album.memberCount) photos, which are not affected — only the album is removed.")
        }
        .modifier(SmartAlbumDialogsModifier(
            model: model,
            smartAlbumToDelete: $smartAlbumToDelete,
            groupToDelete: $groupToDelete,
            smartEditorRequest: $smartEditorRequest
        ))
    }

    /// The selected tab's, read as the binding is used, so a click lands on
    /// the tab in front at that moment.
    private var selection: Binding<Set<SidebarRow>> {
        let workspace = workspace
        return Binding(
            get: { workspace.activeTab.sidebarSelection },
            set: { workspace.activeTab.select($0) }
        )
    }

    /// Sources sharing a parent folder, grouped under it. From the source
    /// URLs alone, so it costs no disk access.
    private var arrangement: [SourceGrouping.Entry] {
        SourceGrouping.arrange(model.sources.map {
            SourceGrouping.Input(id: $0.id, url: $0.url, displayName: $0.displayName)
        })
    }

    private func matchesSearch(_ name: String) -> Bool {
        !model.isSearching || name.localizedStandardContains(model.sidebarSearch)
    }

    // MARK: - Rows

    /// The album commands are those the role offers — a viewer's album shows
    /// none of them rather than greyed ones, and no divider above nothing.
    private func albumRow(_ album: ImmichAlbumRecord) -> some View {
        albumRowBody(album)
            .contextMenu {
                OpenElsewhereButtons(workspace: workspace, row: .immichAlbum(album.id))
                if model.canManageAlbum(album) || model.canDeleteAlbum(album) {
                    Divider()
                }
                if model.canManageAlbum(album) {
                    Button("Rename…") { rename(album) }
                }
                if model.canDeleteAlbum(album) {
                    Button("Delete Album…", role: .destructive) { albumToDelete = album }
                }
            }
    }

    private func albumRowBody(_ album: ImmichAlbumRecord) -> some View {
        HStack(spacing: 4) {
            Label {
                Text(album.name).lineLimit(1)
            } icon: {
                Image(systemName: album.isShared ? "rectangle.stack.badge.person.crop" : "rectangle.stack")
            }
            Spacer(minLength: 4)
            if album.isShared, album.role != "owner" {
                Text(album.role == "editor" ? "editor" : "viewer")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }
            count(album.assetCount)
        }
        .tag(SidebarRow.immichAlbum(album.id))
        .opensTabOnMiddleClick(.immichAlbum(album.id), in: workspace)
        // `String(localized:)` for the shared case: a bare literal beside a
        // String makes the whole ternary a verbatim String, never looked up.
        .help(album.isShared ? String(localized: "Shared by \(album.ownerName)") : album.name)
    }

    /// A local album's row: the same shape as an Immich album's, and always
    /// with a menu — there is no permission model to hide commands behind,
    /// only the database's refusal of a bad name. The count is every member;
    /// what of it this project shows is the chip row's answer once picked.
    private func localAlbumRow(_ album: LibraryAlbum) -> some View {
        HStack(spacing: 4) {
            Label {
                Text(album.name).lineLimit(1)
            } icon: {
                Image(systemName: "rectangle.stack")
            }
            Spacer(minLength: 4)
            count(album.memberCount)
        }
        .tag(SidebarRow.album(album.id))
        .opensTabOnMiddleClick(.album(album.id), in: workspace)
        .help(album.name)
        .contextMenu {
            OpenElsewhereButtons(workspace: workspace, row: .album(album.id))
            Divider()
            Button("Rename…") { rename(album) }
            Button("Delete Album…", role: .destructive) { localAlbumToDelete = album }
        }
    }

    private func smartAlbumRow(_ smart: SmartAlbum) -> some View {
        HStack(spacing: 4) {
            Label {
                Text(smart.name).lineLimit(1)
            } icon: {
                Image(systemName: "sparkles.rectangle.stack")
            }
            Spacer(minLength: 4)
            if let matched = model.smartAlbumCounts[smart.id] {
                count(matched)
            }
        }
        .tag(SidebarRow.smartAlbum(smart.id))
        .opensTabOnMiddleClick(.smartAlbum(smart.id), in: workspace)
        .help(smart.name)
        .contextMenu {
            OpenElsewhereButtons(workspace: workspace, row: .smartAlbum(smart.id))
            Divider()
            Button("Edit Smart View…") {
                smartEditorRequest = SmartEditorRequest(existing: smart, parentID: smart.parentID)
            }
            Button("Delete Smart View…", role: .destructive) { smartAlbumToDelete = smart }
        }
    }

    @ViewBuilder
    private func albumGroupNode(_ group: AlbumGroup) -> some View {
        let childSmarts = model.smartAlbums.filter { $0.parentID == group.id && matchesSearch($0.name) }
        let childAlbums = model.localAlbums.filter { $0.parentID == group.id && matchesSearch($0.name) }
        let childGroups = model.albumGroups.filter { $0.parentID == group.id }
        let visible = !model.isSearching || matchesSearch(group.name) || !childSmarts.isEmpty || !childAlbums.isEmpty || !childGroups.isEmpty
        if visible {
            DisclosureGroup(isExpanded: Binding(
                get: { !collapsedAlbumGroups.contains(group.id) },
                set: { expanded in
                    if expanded { collapsedAlbumGroups.remove(group.id) } else { collapsedAlbumGroups.insert(group.id) }
                }
            )) {
                ForEach(childSmarts) { smart in
                    smartAlbumRow(smart)
                }
                ForEach(childGroups) { sub in
                    AnyView(albumGroupNode(sub))
                }
                ForEach(childAlbums) { album in
                    localAlbumRow(album)
                }
            } label: {
                Label {
                    Text(group.name).lineLimit(1)
                } icon: {
                    Image(systemName: "folder")
                }
                .contextMenu {
                    Button("New Album…") { newLocalAlbum(parentID: group.id) }
                    Button("New Smart View…") {
                        smartEditorRequest = SmartEditorRequest(existing: nil, parentID: group.id)
                    }
                    Divider()
                    Button("Rename Group…") { renameAlbumGroup(group) }
                    Button("Delete Group…", role: .destructive) { groupToDelete = group }
                }
            }
        }
    }

    /// The account's own trashed assets, resolved from the mirror like an
    /// album's members. Always present — even at zero, this row is where a
    /// trashed photo went, and the one scope it can still be seen in; a bin
    /// that appears only when full is a hidden reason the grid is short
    /// (PLAN.md, the bin's UI).
    private func binRow() -> some View {
        HStack(spacing: 4) {
            Label {
                Text("Immich Bin").lineLimit(1)
            } icon: {
                Image(systemName: "trash")
            }
            Spacer(minLength: 4)
            count(model.binCount)
        }
        .tag(SidebarRow.immichBin)
        .opensTabOnMiddleClick(.immichBin, in: workspace)
        .help(String(localized: "Immich’s bin — photos moved there can be restored from its scope"))
        .contextMenu {
            OpenElsewhereButtons(workspace: workspace, row: .immichBin)
        }
    }

    /// What Delete took from a local folder: hidden everywhere else, still on
    /// disk. Move to Trash is the one way out of the library from here.
    private func localBinRow() -> some View {
        HStack(spacing: 4) {
            Label {
                Text("Bin").lineLimit(1)
            } icon: {
                Image(systemName: "trash")
            }
            Spacer(minLength: 4)
            count(tab.localBinCount)
        }
        .tag(SidebarRow.localBin)
        .opensTabOnMiddleClick(.localBin, in: workspace)
        .help(String(localized: "Photos you deleted. They stay on disk until you move them to the Trash from here."))
        .contextMenu {
            OpenElsewhereButtons(workspace: workspace, row: .localBin)
            Divider()
            Button("Empty Bin…") { tab.requestMoveToTrash(nil) }
                .disabled(tab.localBinCount == 0)
        }
    }

    // MARK: - Album commands

    private func newAlbum() {
        guard let name = TextAlert.ask(
            title: String(localized: "New Album"),
            placeholder: String(localized: "Album name"),
            button: String(localized: "Create")
        ) else { return }
        model.newAlbum(name: name)
    }

    private func rename(_ album: ImmichAlbumRecord) {
        guard let name = TextAlert.ask(
            title: String(localized: "Rename Album"),
            placeholder: String(localized: "Album name"),
            initial: album.name,
            button: String(localized: "Rename")
        ) else { return }
        model.renameAlbum(album, to: name)
    }

    private func newLocalAlbum(parentID: AlbumGroupID? = nil) {
        guard let name = TextAlert.ask(
            title: String(localized: "New Album"),
            placeholder: String(localized: "Album name"),
            button: String(localized: "Create")
        ) else { return }
        model.newLocalAlbum(name: name, parentID: parentID)
    }

    private func newAlbumGroup(parentID: AlbumGroupID? = nil) {
        guard let name = TextAlert.ask(
            title: String(localized: "New Group"),
            placeholder: String(localized: "Group name"),
            button: String(localized: "Create")
        ) else { return }
        model.createAlbumGroup(name: name, parentID: parentID)
    }

    private func renameAlbumGroup(_ group: AlbumGroup) {
        guard let name = TextAlert.ask(
            title: String(localized: "Rename Group"),
            placeholder: String(localized: "Group name"),
            initial: group.name,
            button: String(localized: "Rename")
        ) else { return }
        model.renameAlbumGroup(group, to: name)
    }

    private func rename(_ album: LibraryAlbum) {
        guard let name = TextAlert.ask(
            title: String(localized: "Rename Album"),
            placeholder: String(localized: "Album name"),
            initial: album.name,
            button: String(localized: "Rename")
        ) else { return }
        model.renameLocalAlbum(album, to: name)
    }

    private func row(
        title: Text,
        systemImage: String,
        count value: Int?
    ) -> some View {
        HStack(spacing: 4) {
            Label { title.lineLimit(1) } icon: { Image(systemName: systemImage) }
            Spacer(minLength: 4)
            if let value { count(value) }
        }
    }

    private func count(_ value: Int) -> some View {
        Text(value, format: .number)
            .font(.caption)
            .monospacedDigit()
            .foregroundStyle(.secondary)
    }

    // MARK: - Derived rows

    /// Cameras come straight from the faceted counts: each facet is counted with
    /// the *other* facets applied but not its own, so an unselected camera still
    /// reports what clicking it would give you. A model with nothing matching
    /// disappears rather than showing zero — standard faceted behaviour, and
    /// the chip row is what keeps that from being mysterious.
    private var cameraRows: [(model: String, count: Int)]? {
        guard let counts = tab.counts else { return nil }
        return counts.byCameraModel
            .filter { matchesSearch($0.key) }
            .map { (model: $0.key, count: $0.value) }
            .sorted { $0.count == $1.count ? $0.model < $1.model : $0.count > $1.count }
    }
}

/// The first items of a row's context menu: the same project in another tab,
/// pane or window, scoped to this row alone — whatever else is selected.
private struct OpenElsewhereButtons: View {
    let workspace: WorkspaceController
    let row: SidebarRow

    var body: some View {
        Button("Open in New Tab") { workspace.openTab(on: row) }
        Button("Open in Split Right") { workspace.openSplit(on: row, direction: .right) }
        Button("Open in Split Down") { workspace.openSplit(on: row, direction: .bottom) }
        Button("Open in New Window") { workspace.activeTab.openInNewWindow(row: row) }
    }
}

private extension WorkspaceController {
    /// A tab on this row alone, unfiltered, in the current sort.
    func openTab(on row: SidebarRow) {
        openTab(config: config(on: row))
    }

    /// The same tab in a new pane beside the focused one.
    func openSplit(on row: SidebarRow, direction: SplitDirection) {
        openInSplit(config: config(on: row), direction: direction)
    }

    private func config(on row: SidebarRow) -> InitialViewConfig {
        InitialViewConfig(sidebarSelection: [row], filter: .none, sort: activeTab.sort)
    }
}

private extension View {
    /// A middle click on a sidebar row opens it in a new tab.
    func opensTabOnMiddleClick(_ row: SidebarRow, in workspace: WorkspaceController) -> some View {
        overlay { MiddleClickCatcher { workspace.openTab(on: row) } }
    }
}

/// The Sources section's top level: sources, and the groups that gather
/// sources sharing a parent. A group is a header only — a disclosure with a
/// folder icon and its members' total — and a click on it selects them all.
private struct SourceEntries: View {
    let model: LibraryProjectModel
    let workspace: WorkspaceController
    let entries: [SourceGrouping.Entry]
    let search: String

    var body: some View {
        ForEach(entries, id: \.key) { entry in
            switch entry {
            case .source(let id, let label):
                if let source = model.sources.first(where: { $0.id == id }) {
                    SourceNode(model: model, workspace: workspace, source: source, label: label, search: search)
                }
            case .group(let group):
                if survives(group) {
                    DisclosureGroup(isExpanded: Binding(
                        get: { !model.collapsedSourceGroups.contains(group.path) },
                        set: { model.setSourceGroup(group.path, expanded: $0) }
                    )) {
                        SourceEntries(model: model, workspace: workspace, entries: group.entries, search: search)
                    } label: {
                        groupLabel(group)
                    }
                }
            }
        }
    }

    private func groupLabel(_ group: SourceGrouping.Group) -> some View {
        let members = Set(group.memberIDs)
        let total = model.sources.filter { members.contains($0.id) }.reduce(0) { $0 + workspace.activeTab.fileCount(for: $1) }
        return HStack(spacing: 4) {
            Label(group.name, systemImage: "folder")
                .lineLimit(1)
            Spacer(minLength: 4)
            count(total)
        }
        .contentShape(Rectangle())
        .onTapGesture { selectMembers(of: group) }
        .help(group.path)
        // The row has no tag, so the list's own selection never reaches it:
        // VoiceOver's press is the tap's twin, and the trait says there is one.
        .accessibilityAddTraits(.isButton)
        .accessibilityAction { selectMembers(of: group) }
    }

    private func selectMembers(of group: SourceGrouping.Group) {
        workspace.activeTab.select(Set(group.memberIDs.map(SidebarRow.root)))
    }

    /// A group survives a search the way anything containing matches does:
    /// through them, not in its own name.
    private func survives(_ group: SourceGrouping.Group) -> Bool {
        guard model.isSearching else { return true }
        let surviving = Set(model.sources.filter { sourceSurvives($0) }.map(\.id))
        return group.memberIDs.contains { surviving.contains($0) }
    }

    private func sourceSurvives(_ source: LibrarySource) -> Bool {
        guard model.isSearching else { return true }
        if source.displayName.localizedStandardContains(search) { return true }
        guard let tree = model.folderTrees[source.id] else { return false }
        return tree.filtered(by: search) != nil
    }

    private func count(_ value: Int) -> some View {
        Text(value, format: .number)
            .font(.caption)
            .monospacedDigit()
            .foregroundStyle(.secondary)
    }
}

/// A tree pruned to what the search found: nodes whose own name matches, and
/// the ancestors that contain one. Counts are not recomputed — they stay each
/// folder's true total, which reads honestly beside a narrowed list.
private extension FolderNode {
    func filtered(by term: String) -> FolderNode? {
        let matchingChildren = children.compactMap { $0.filtered(by: term) }
        guard name.localizedStandardContains(term) || !matchingChildren.isEmpty else {
            return nil
        }
        // FolderNode has no public initializer, so prune a copy — the counts
        // it keeps are each folder's true totals, which read honestly beside
        // a narrowed list.
        var pruned = self
        pruned.children = matchingChildren
        return pruned
    }
}

private extension SourceGrouping.Entry {
    var key: String {
        switch self {
        case .source(let id, _): id.description
        case .group(let group): "group:" + group.path
        }
    }
}

/// A source and, once opened, its folders one level at a time.
private struct SourceNode: View {
    let model: LibraryProjectModel
    let workspace: WorkspaceController
    let source: LibrarySource
    let label: String
    let search: String

    var body: some View {
        let scope = FolderScope(rootID: source.id, relativePath: "")
        let children = visibleChildren
        // A loaded leaf is a plain row — a triangle that opens onto nothing is
        // a promise the row cannot keep. But before the tree is loaded, offer
        // the disclosure to anything that could have one: the alternative is
        // a triangle that pops into existence after the user has already
        // looked for it. While searching, everything opens too, so matches
        // inside are on screen without a second click per level.
        if children.isEmpty && !model.isSearching && !expectsChildren {
            sourceLabel(scope)
        } else {
            DisclosureGroup(isExpanded: expansion(scope)) {
                ForEach(children, id: \.relativePath) { node in
                    FolderNodeRow(
                        model: model, workspace: workspace, rootID: source.id, rootURL: source.url,
                        node: node, search: search)
                }
            } label: {
                sourceLabel(scope)
            }
        }
    }

    private var visibleChildren: [FolderNode] {
        guard let tree = model.folderTrees[source.id] else { return [] }
        return search.isEmpty ? tree.children : (tree.filtered(by: search)?.children ?? [])
    }

    private var expectsChildren: Bool {
        model.folderTrees[source.id] == nil && source.fileCount > 0
    }

    private func expansion(_ folder: FolderScope) -> Binding<Bool> {
        Binding(
            get: { model.isExpanded(folder) || model.isSearching },
            set: { model.setExpanded(folder, $0) }
        )
    }

    /// The row the Library face always had: name, offline and scan state,
    /// missing count, and the whole context menu — the tree changed, and the
    /// management verbs did not.
    private func sourceLabel(_ scope: FolderScope) -> some View {
        let offline = model.isOffline(source)
        return HStack(spacing: 4) {
            Label(label, systemImage: offline ? "externaldrive.badge.xmark" : "folder")
                .lineLimit(1)
            Spacer(minLength: 4)
            TeamClaimBadge(team: model.services.team, folderURL: source.url)
            if model.scanningRoots.contains(source.id) {
                ProgressView().controlSize(.mini)
            } else if offline {
                // No missing count here, deliberately: while the volume is
                // unmounted "missing" is just the last thing we knew, and
                // showing it as a number is how a disconnected NAS comes to
                // look like data loss.
                Text("offline")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            } else {
                if source.missingCount > 0 {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .foregroundStyle(.orange)
                        .help("\(source.missingCount) missing")
                        .accessibilityLabel(Text("\(source.missingCount) missing"))
                }
                count(workspace.activeTab.fileCount(for: source))
            }
        }
        .opacity(offline ? 0.75 : 1)
        .tag(SidebarRow.root(source.id))
        .opensTabOnMiddleClick(.root(source.id), in: workspace)
        .help(source.url.path(percentEncoded: false))
        .contextMenu {
            OpenElsewhereButtons(workspace: workspace, row: .root(source.id))
            Divider()
            Button("Show in Finder") {
                NSWorkspace.shared.activateFileViewerSelecting([source.url])
            }
            // For a folder that moved, or a share mounted somewhere new. Its
            // files keep their ratings, notes and dates.
            Button("Relink Folder…") { model.relinkSource(source) }
            // Files added outside the app (Finder, rsync, Immich) appear only
            // after a walk — nothing watches the folder.
            if model.canOfferRescan(source) {
                Button("Rescan Folder") { model.rescanSource(source) }
                    .disabled(!model.canRescan(source))
            }
            TeamReviewMenuItems(team: model.services.team, folderURL: source.url)
            Divider()
            // Two removals, and the order is the safety mechanism. The first
            // takes the folder out of this project and is what people mean
            // almost always. The second takes it out of the *library*, which is
            // shared by every project — so it reaches into projects that are
            // not even open — and it keeps the ellipsis and the confirmation.
            //
            // Neither says `Delete`, and neither touches a file on disk
            // (PLAN.md, invariant 1). This row is a folder full of someone's
            // originals; a menu item reading "Delete" next to it would be
            // terrifying whatever it actually did.
            //
            // Immich's folders offer neither removal — absent, not greyed,
            // like a viewer's album row. They reflect the account, and taking
            // one out of the library is Immich-settings territory (PLAN.md,
            // "Immich's folders are Immich's"). `Show in Finder` and
            // `Relink Folder…` stay: a mount that moved is a local fact, not
            // an Immich setting.
            if !model.immichSourceRootIDs.contains(source.id) {
                Button("Remove from Project") { model.removeSourceFromProject(source) }
                Button("Remove from Library…") { model.requestRemove(source) }
            }
        }
    }

    private func count(_ value: Int) -> some View {
        Text(value, format: .number)
            .font(.caption)
            .monospacedDigit()
            .foregroundStyle(.secondary)
    }
}

/// A card in the slot: one flat row, however the camera filed its folders.
///
/// The number is what is not imported yet, so a card read on insert says at
/// once whether it holds new shots. The eject button sits on the row, as in
/// Finder's sidebar.
private struct CardRow: View {
    let model: LibraryProjectModel
    let workspace: WorkspaceController
    let card: CameraCard

    var body: some View {
        HStack(spacing: 4) {
            Label(card.name, systemImage: "sdcard")
                .lineLimit(1)
            Spacer(minLength: 4)
            if model.isReading(card.id) || model.ejectingCards.contains(card.id) {
                ProgressView().controlSize(.mini)
            } else if let new = model.newFileCount(card.id) {
                Text(new, format: .number)
                    .font(.caption)
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
                    .help(new == 1
                        ? String(localized: "1 photo not imported yet")
                        : String(localized: "\(new) photos not imported yet"))
            }
            Button {
                model.ejectCard(card.id)
            } label: {
                Image(systemName: "eject.fill")
                    .foregroundStyle(.secondary)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.borderless)
            .disabled(!canEject)
            .help(ejectHelp)
            .accessibilityLabel(Text("Eject \(card.name)"))
        }
        .tag(SidebarRow.card(card.id))
        // Under the eject button's own clicks: only the middle button lands.
        .overlay {
            MiddleClickCatcher {
                guard !model.ejectingCards.contains(card.id) else { return }
                workspace.openTab(on: .card(card.id))
            }
        }
        .help(card.url.path(percentEncoded: false))
        .contextMenu {
            OpenElsewhereButtons(workspace: workspace, row: .card(card.id))
                .disabled(model.ejectingCards.contains(card.id))
            Divider()
            Button("Show in Finder") {
                NSWorkspace.shared.activateFileViewerSelecting([card.url])
            }
            Divider()
            Button("Eject") { model.ejectCard(card.id) }
                .disabled(!canEject)
        }
    }

    private var canEject: Bool {
        !model.isImporting(card.id) && !model.ejectingCards.contains(card.id)
    }

    private var ejectHelp: String {
        model.isImporting(card.id)
            ? String(localized: "Stop the import first")
            : String(localized: "Eject “\(card.name)”")
    }
}

/// The import session, in the card's family: what it still holds to import,
/// and a clear button where a card has its eject. Clearing forgets the list;
/// every file stays where it is.
///
/// The one row that takes a drop: photos and folders dropped on it join the
/// session. Nothing moves — the drop only adds to what is browsed here.
private struct ImportSessionRow: View {
    let model: LibraryProjectModel
    let workspace: WorkspaceController

    @State private var isTargeted = false

    private var session: ImportSessionService { model.importSession }

    var body: some View {
        HStack(spacing: 4) {
            Label(AddMode.importSession.title, systemImage: AddMode.importSession.systemImage)
                .lineLimit(1)
            Spacer(minLength: 4)
            if session.isReading {
                ProgressView().controlSize(.mini)
            } else {
                let new = session.contents.newCount
                Text(new, format: .number)
                    .font(.caption)
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
                    .help(new == 1
                        ? String(localized: "1 photo not imported yet")
                        : String(localized: "\(new) photos not imported yet"))
            }
            Button {
                session.clear()
            } label: {
                Image(systemName: "xmark.circle.fill")
                    .foregroundStyle(.secondary)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.borderless)
            .disabled(session.isImporting)
            .help(session.isImporting
                ? String(localized: "Stop the import first")
                : String(localized: "Clear Import Session"))
            .accessibilityLabel(Text("Clear Import Session"))
        }
        .tag(SidebarRow.importSession)
        .overlay {
            MiddleClickCatcher { workspace.openTab(on: .importSession) }
        }
        .background {
            if isTargeted {
                RoundedRectangle(cornerRadius: 6)
                    .strokeBorder(Color.accentColor, lineWidth: 2)
                    .padding(-3)
            }
        }
        .dropDestination(for: URL.self) { urls, _ in
            model.add(urls, mode: .importSession)
            return true
        } isTargeted: { isTargeted = $0 }
        .help(session.entries.map(\.path).joined(separator: "\n"))
        .contextMenu {
            OpenElsewhereButtons(workspace: workspace, row: .importSession)
            Divider()
            Button(AddMode.importSession.menuTitle) { model.chooseMedia(.importSession) }
            Button("Show in Finder") {
                NSWorkspace.shared.activateFileViewerSelecting(session.entries.map(\.url))
            }
            Divider()
            Button("Clear Import Session") { session.clear() }
                .disabled(session.isImporting)
        }
    }
}

/// One folder and, once opened, the folders inside it.
///
/// A leaf is a plain row: a disclosure triangle that opens onto nothing is a
/// promise the row cannot keep. The list asks for a group's children only
/// when it is open, so a library thousands of folders deep costs what is
/// visible.
private struct FolderNodeRow: View {
    let model: LibraryProjectModel
    let workspace: WorkspaceController
    let rootID: RootID
    let rootURL: URL
    let node: FolderNode
    let search: String

    var body: some View {
        let scope = FolderScope(rootID: rootID, relativePath: node.relativePath)
        let children = search.isEmpty
            ? node.children
            : (node.filtered(by: search)?.children ?? [])
        if children.isEmpty && !model.isSearching {
            label(scope)
        } else {
            DisclosureGroup(
                isExpanded: Binding(
                    get: { model.isExpanded(scope) || model.isSearching },
                    set: { model.setExpanded(scope, $0) }
                )
            ) {
                ForEach(children, id: \.relativePath) { child in
                    FolderNodeRow(
                        model: model, workspace: workspace, rootID: rootID, rootURL: rootURL,
                        node: child, search: search)
                }
            } label: {
                label(scope)
            }
        }
    }

    private func label(_ scope: FolderScope) -> some View {
        HStack(spacing: 4) {
            Label(node.name, systemImage: "folder")
                .lineLimit(1)
            Spacer(minLength: 4)
            TeamClaimBadge(team: model.services.team,
                           folderURL: rootURL.appending(path: node.relativePath, directoryHint: .isDirectory))
            count(node.fileCount)
        }
        .tag(SidebarRow.folder(scope))
        .opensTabOnMiddleClick(.folder(scope), in: workspace)
        .help(node.relativePath)
        .contextMenu {
            OpenElsewhereButtons(workspace: workspace, row: .folder(scope))
            Divider()
            // Reveals, never opens or moves: the one Finder verb a viewer has
            // any business offering on someone's originals.
            Button("Show in Finder") {
                NSWorkspace.shared.activateFileViewerSelecting([
                    rootURL.appending(path: node.relativePath, directoryHint: .isDirectory)
                ])
            }
            TeamReviewMenuItems(team: model.services.team,
                                folderURL: rootURL.appending(path: node.relativePath, directoryHint: .isDirectory))
        }
    }

    private func count(_ value: Int) -> some View {
        Text(value, format: .number)
            .font(.caption)
            .monospacedDigit()
            .foregroundStyle(.secondary)
    }
}
/// Keeps the sidebar's blank space from touching the selection.
///
/// A sidebar always has a selection, and the space below its rows never
/// changes it — Finder's and Mail's sidebars both work that way, and Mail's
/// allows several mailboxes at once, as this one allows several scopes. The
/// list's table did not: it allows multiple selection, so a press in the blank
/// space that moved at all became a drag-selection and swept rows in — the
/// last row, the Bin, at first, and every row once a blank last row was added
/// to catch it (the user's reports, 2026-10-14). A dead-still click there
/// cleared the selection instead, which the model quietly read as All Media.
///
/// So a left press that lands on the table itself rather than on a row is
/// swallowed before the table can start tracking it. Measured: below the last
/// row the window's hit test answers the outline view itself with no row
/// under the point; on a row it answers the row's cell view, which this never
/// touches. Clicks on rows, Cmd- and Shift-clicks, right-clicks and folder
/// drops onto the list are unaffected.
private struct BlankSpaceGuard: NSViewRepresentable {
    func makeNSView(context: Context) -> GuardView { GuardView() }
    func updateNSView(_ view: GuardView, context: Context) {}

    final class GuardView: NSView {
        private var monitor: Any?

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            if let monitor { NSEvent.removeMonitor(monitor) }
            monitor = nil
            guard window != nil else { return }
            monitor = NSEvent.addLocalMonitorForEvents(matching: .leftMouseDown) { [weak self] event in
                MainActor.assumeIsolated { self?.consumeBlankSpaceClick(event) == true } ? nil : event
            }
        }

        private func consumeBlankSpaceClick(_ event: NSEvent) -> Bool {
            guard swallows(event) else { return false }
            // Swallowing `.leftMouseDown` prevents `NSApplication.sendEvent` /
            // `NSWindow.sendEvent` from running for this click. Explicitly
            // activate the app and bring the window to front so clicking empty
            // sidebar space when the app is in the background (or behind
            // another window) still foregrounds it, and resign text-field focus
            // the way Finder's and Mail's sidebars do.
            if !NSApp.isActive {
                NSApp.activate()
            }
            if let window {
                if !window.isKeyWindow {
                    window.makeKeyAndOrderFront(nil)
                }
                if window.firstResponder is NSText {
                    window.makeFirstResponder(nil)
                }
            }
            return true
        }

        private func swallows(_ event: NSEvent) -> Bool {
            guard let window, event.window === window,
                  let frame = window.contentView?.superview,
                  let table = frame.hitTest(frame.convert(event.locationInWindow, from: nil)) as? NSOutlineView,
                  table.style == .sourceList
            else { return false }
            return table.row(at: table.convert(event.locationInWindow, from: nil)) == -1
        }
    }
}

private struct SmartAlbumDialogsModifier: ViewModifier {
    let model: LibraryProjectModel
    @Binding var smartAlbumToDelete: SmartAlbum?
    @Binding var groupToDelete: AlbumGroup?
    @Binding var smartEditorRequest: SidebarView.SmartEditorRequest?

    func body(content: Content) -> some View {
        content
            .confirmationDialog(
                smartAlbumToDelete.map { String(localized: "Delete the smart view “\($0.name)”?") } ?? "",
                isPresented: Binding(
                    get: { smartAlbumToDelete != nil },
                    set: { if !$0 { smartAlbumToDelete = nil } }
                ),
                titleVisibility: .visible,
                presenting: smartAlbumToDelete
            ) { smart in
                Button("Delete Smart View", role: .destructive) {
                    model.deleteSmartAlbum(smart)
                    smartAlbumToDelete = nil
                }
                Button("Cancel", role: .cancel) { smartAlbumToDelete = nil }
            } message: { _ in
                Text("No photos are affected — only the smart view is removed.")
            }
            .confirmationDialog(
                groupToDelete.map { String(localized: "Delete the group “\($0.name)”?") } ?? "",
                isPresented: Binding(
                    get: { groupToDelete != nil },
                    set: { if !$0 { groupToDelete = nil } }
                ),
                titleVisibility: .visible,
                presenting: groupToDelete
            ) { group in
                Button("Delete Group", role: .destructive) {
                    model.deleteAlbumGroup(group)
                    groupToDelete = nil
                }
                Button("Cancel", role: .cancel) { groupToDelete = nil }
            } message: { _ in
                Text("Albums and smart views inside this group are moved to the top level; no photos are affected.")
            }
            .sheet(item: $smartEditorRequest) { request in
                SmartAlbumEditorSheet(
                    existing: request.existing,
                    initialParentID: request.parentID,
                    groups: model.albumGroups,
                    library: model.services.library,
                    projectMembership: model.currentMembershipScope
                ) { name, predicate, parentID in
                    if let existing = request.existing {
                        model.updateSmartAlbum(existing.id, name: name, predicate: predicate, parentID: parentID)
                    } else {
                        model.createSmartAlbum(name: name, predicate: predicate, parentID: parentID)
                    }
                }
            }
    }
}
