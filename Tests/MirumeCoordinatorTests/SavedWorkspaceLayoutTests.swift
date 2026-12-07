import Foundation
import Testing
import MirumeCore
import MirumeDB
import MirumeDevelop
@testable import MirumeCoordinator

// MARK: - Fixtures

/// Three panes: a vertical split on the left (top and bottom), one pane on the
/// right; the bottom-left pane focused, with two tabs.
private struct NestedLayout {
    let grid = TabID(), viewer = TabID(), album = TabID(), card = TabID()
    let left = LeafID(), right = LeafID(), bottom = LeafID()
    let outerSplit = UUID(), innerSplit = UUID()
    let member = FileID(), otherMember = FileID(), gone = FileID()
    let volume = VolumeID(rawValue: "CARD-1")
    let cardFile = FileID()
    let root = RootID(), albumID = AlbumID()

    var tree: WorkspaceTree {
        var tree = WorkspaceTree(initialTabID: grid, leafID: left)
        tree.split(
            targetLeafID: left, direction: .right, with: album, movingFromSource: false,
            ratio: 0.62, newLeafID: right, splitID: outerSplit
        )
        tree.split(
            targetLeafID: left, direction: .bottom, with: viewer, movingFromSource: false,
            ratio: 0.3, newLeafID: bottom, splitID: innerSplit
        )
        tree.openTab(card, in: bottom, atIndex: nil, activate: false)
        return tree
    }

    var layout: SavedWorkspaceLayout {
        SavedWorkspaceLayout(tree: tree, tabs: [
            grid: SavedTabState(
                sidebarSelection: [.folder(FolderScope(rootID: root, relativePath: "100CANON"))],
                filter: GridFilter(rating: .atLeast(3)),
                sort: .filename(ascending: false),
                scrollAnchor: AssetID(member),
                selection: [AssetID(member), AssetID(otherMember)],
                gridCellWidth: 128
            ),
            viewer: SavedTabState(
                viewerAssetID: AssetID(member),
                viewerRestriction: [AssetID(member), AssetID(otherMember)],
                gridCellWidth: 300
            ),
            album: SavedTabState(sidebarSelection: [.album(albumID), .immichBin]),
            card: SavedTabState(sidebarSelection: [.card(volume)], viewerAssetID: AssetID(cardFile)),
        ])
    }
}

// MARK: - Encoding

@Test func aLayoutRoundTripsThroughJSON() throws {
    let fixture = NestedLayout()
    let layout = fixture.layout
    let data = try layout.encoded()
    let decoded = try #require(SavedWorkspaceLayout.decode(from: data))
    #expect(decoded == layout)
    #expect(decoded.schemaVersion == SavedWorkspaceLayout.currentSchemaVersion)
}

@Test func tabsEncodeAsAnObjectKeyedByTabID() throws {
    let fixture = NestedLayout()
    let data = try fixture.layout.encoded()
    let object = try #require(try JSONSerialization.jsonObject(with: data) as? [String: Any])
    let tabs = try #require(object["tabs"] as? [String: Any], "CodingKeyRepresentable: an object, not a pair array")
    #expect(Set(tabs.keys) == Set([fixture.grid, fixture.viewer, fixture.album, fixture.card].map(\.rawValue.uuidString)))
    #expect(object["schemaVersion"] as? Int == 1)
}

@Test func anUnchangedLayoutEncodesToTheSameBytes() throws {
    let layout = NestedLayout().layout
    #expect(try layout.encoded() == layout.encoded())
    let reencoded = try #require(SavedWorkspaceLayout.decode(from: layout.encoded()))
    #expect(try reencoded.encoded() == layout.encoded())
}

@Test func aNestedSplitKeepsItsShapeRatiosFocusAndPerTabState() throws {
    let fixture = NestedLayout()
    let decoded = try #require(SavedWorkspaceLayout.decode(from: fixture.layout.encoded()))

    #expect(decoded.tree.leafCount == 3)
    #expect(decoded.tree.allLeaves.map(\.id) == [fixture.left, fixture.bottom, fixture.right])
    #expect(decoded.tree.splitRatio(for: fixture.outerSplit) == 0.62)
    #expect(decoded.tree.splitRatio(for: fixture.innerSplit) == 0.3)
    #expect(decoded.tree.activeLeafID == fixture.bottom)
    #expect(decoded.tree.activeTabID == fixture.viewer)
    #expect(decoded.tree.leaf(id: fixture.bottom)?.tabIDs == [fixture.viewer, fixture.card])
    guard case .split(_, let outerAxis, _, let first, _) = decoded.tree.root,
          case .split(_, let innerAxis, _, _, _) = first
    else {
        Issue.record("expected a split inside a split")
        return
    }
    #expect(outerAxis == .horizontal)
    #expect(innerAxis == .vertical)

    #expect(decoded.tabs[fixture.grid]?.gridCellWidth == 128)
    #expect(decoded.tabs[fixture.viewer]?.gridCellWidth == 300)
    #expect(decoded.tabs[fixture.viewer]?.viewerAssetID == AssetID(fixture.member))
    #expect(decoded.tabs[fixture.viewer]?.viewerRestriction == [AssetID(fixture.member), AssetID(fixture.otherMember)])
    #expect(decoded.tabs[fixture.grid]?.filter.rating == .atLeast(3))
    #expect(decoded.tabs[fixture.grid]?.sort == .filename(ascending: false))
    #expect(decoded.tabs[fixture.album]?.sidebarSelection.count == 2)
}

// MARK: - Tolerant decoding

@Test func anUnsupportedSchemaVersionDecodesToNil() throws {
    var layout = NestedLayout().layout
    layout.schemaVersion = SavedWorkspaceLayout.currentSchemaVersion + 1
    #expect(SavedWorkspaceLayout.decode(from: try layout.encoded()) == nil)
    #expect(SavedWorkspaceLayout.decode(from: Data("not json".utf8)) == nil)
    #expect(SavedWorkspaceLayout.decode(from: Data(#"{"schemaVersion":1,"tabs":{}}"#.utf8)) == nil, "no tree")
}

@Test func aBadTabEntryIsDroppedAndTheTreeClosesUpAroundIt() throws {
    let fixture = NestedLayout()
    let data = try fixture.layout.encoded()
    var object = try #require(try JSONSerialization.jsonObject(with: data) as? [String: Any])
    var tabs = try #require(object["tabs"] as? [String: Any])
    // The right pane's only tab no longer decodes, and a stray key is not a tab id.
    tabs[fixture.album.rawValue.uuidString] = "not a tab"
    tabs["not-a-uuid"] = [String: Any]()
    object["tabs"] = tabs
    let corrupted = try JSONSerialization.data(withJSONObject: object)

    let decoded = try #require(SavedWorkspaceLayout.decode(from: corrupted))
    #expect(decoded.tabs[fixture.album] == nil)
    #expect(!decoded.tree.contains(tabID: fixture.album))
    #expect(!decoded.tree.contains(leafID: fixture.right), "the emptied pane collapsed")
    #expect(decoded.tree.leafCount == 2)
    #expect(decoded.tree.invariantsHold)
    #expect(Set(decoded.tabs.keys) == Set(decoded.tree.allTabIDs))
}

@Test func anUnknownFieldOrValueCostsOnlyThatValue() throws {
    let id = TabID()
    let treeJSON = String(decoding: try JSONEncoder().encode(WorkspaceTree(initialTabID: id)), as: UTF8.self)
    let json = """
        {"schemaVersion":1,
         "tree":\(treeJSON),
         "tabs":{"\(id.rawValue.uuidString)":{
            "sidebarSelection":[{"futureRow":{}},{"localBin":{}}],
            "filter":"from a later build",
            "gridCellWidth":222,
            "inspectorFace":"someday"}}}
        """
    let decoded = try #require(SavedWorkspaceLayout.decode(from: Data(json.utf8)))
    let tab = try #require(decoded.tabs[id])
    #expect(tab.sidebarSelection == [.localBin])
    #expect(tab.filter == .none)
    #expect(tab.gridCellWidth == 222)
}

@Test func orphanTabIDsAreRepairedAgainstTheTabMap() throws {
    let kept = TabID(), orphan = TabID()
    var tree = WorkspaceTree(initialTabID: kept)
    tree.openTab(orphan)
    // The tree names a tab the map has no state for; the map has one the
    // tree does not name.
    let stray = TabID()
    let layout = SavedWorkspaceLayout(tree: tree, tabs: [kept: SavedTabState(), stray: SavedTabState()])
    let decoded = try #require(SavedWorkspaceLayout.decode(from: try layout.encoded()))
    #expect(decoded.tree.allTabIDs == [kept])
    #expect(decoded.tree.activeTabID == kept)
    #expect(Set(decoded.tabs.keys) == [kept])
}

// MARK: - Resolving against the membership

@Test func aViewerOnAFileThatLeftFallsBackToTheGridAndItsSiblingsStay() {
    let fixture = NestedLayout()
    // `member` left the project; `otherMember` is still in it.
    let resolved = fixture.layout.resolved(membership: [fixture.otherMember])

    #expect(resolved.tree == fixture.layout.tree, "no pane or tab is lost")
    let viewer = resolved.tabs[fixture.viewer]
    #expect(viewer?.viewerAssetID == nil)
    #expect(viewer?.viewerRestriction == nil)
    #expect(viewer?.gridCellWidth == 300, "the rest of the tab is kept")
    #expect(resolved.tabs[fixture.grid] == fixture.layout.tabs[fixture.grid])
    #expect(resolved.tabs[fixture.album] == fixture.layout.tabs[fixture.album])
}

@Test func aConfinementKeepsOnlyMembersAndGoesBelowTwo() {
    let a = FileID(), b = FileID(), c = FileID()
    let tab = TabID()
    let layout = SavedWorkspaceLayout(singleTab: SavedTabState(
        viewerAssetID: AssetID(a),
        viewerRestriction: [AssetID(a), AssetID(b), AssetID(c)]
    ), id: tab)

    let twoLeft = layout.resolved(membership: [a, c])
    #expect(twoLeft.tabs[tab]?.viewerAssetID == AssetID(a))
    #expect(twoLeft.tabs[tab]?.viewerRestriction == [AssetID(a), AssetID(c)])

    let oneLeft = layout.resolved(membership: [a])
    #expect(oneLeft.tabs[tab]?.viewerAssetID == AssetID(a))
    #expect(oneLeft.tabs[tab]?.viewerRestriction == nil)
}

@Test func aCardTabKeepsItsViewerThoughCardFilesAreNeverMembers() {
    let fixture = NestedLayout()
    let resolved = fixture.layout.resolved(membership: [fixture.member, fixture.otherMember])
    #expect(resolved.tabs[fixture.card]?.viewerAssetID == AssetID(fixture.cardFile))
    #expect(resolved.tabs[fixture.card]?.isOnCard == true)
}

@Test func aVirtualCopyViewerResolvesThroughItsFile() {
    let file = FileID()
    let copy = AssetID(file, copy: VirtualCopyID(UUID()))
    let tab = TabID()
    let layout = SavedWorkspaceLayout(singleTab: SavedTabState(viewerAssetID: copy), id: tab)
    #expect(layout.resolved(membership: [file]).tabs[tab]?.viewerAssetID == copy)
    #expect(layout.resolved(membership: []).tabs[tab]?.viewerAssetID == nil)
}

@Test func aLayoutWithNothingLeftResolvesToOneAllMediaTab() {
    let layout = SavedWorkspaceLayout(tree: WorkspaceTree(initialTabID: TabID()), tabs: [:])
    let resolved = layout.resolved(membership: [])
    #expect(resolved.tree.tabCount == 1)
    #expect(resolved.tabs.count == 1)
    #expect(resolved.tabs[resolved.tree.activeTabID]?.sidebarSelection == [.allMedia])
    #expect(resolved.tree.invariantsHold)
}

// MARK: - Fresh identifiers

@Test func freshIdentifiersKeepTheShapeAndStateUnderNewIDs() throws {
    let fixture = NestedLayout()
    let layout = fixture.layout
    let fresh = layout.withFreshIdentifiers()

    #expect(fresh.tree.invariantsHold)
    #expect(Set(fresh.tree.allTabIDs).isDisjoint(with: layout.tree.allTabIDs))
    #expect(Set(fresh.tree.allLeaves.map(\.id)).isDisjoint(with: layout.tree.allLeaves.map(\.id)))
    #expect(fresh.tree.splitRatio(for: fixture.outerSplit) == nil, "split ids are new too")
    #expect(Set(fresh.tabs.keys) == Set(fresh.tree.allTabIDs))

    // Same shape: pane by pane, the same tabs in the same order, the same
    // selected tab, the same focused pane.
    let old = layout.tree.allLeaves
    let new = fresh.tree.allLeaves
    #expect(old.count == new.count)
    for (before, after) in zip(old, new) {
        #expect(before.tabIDs.map { layout.tabs[$0] } == after.tabIDs.map { fresh.tabs[$0] })
        #expect(layout.tabs[before.activeTabID] == fresh.tabs[after.activeTabID])
        #expect(before.tabIDs.firstIndex(of: before.activeTabID) == after.tabIDs.firstIndex(of: after.activeTabID))
    }
    let focusedBefore = old.firstIndex { $0.id == layout.tree.activeLeafID }
    let focusedAfter = new.firstIndex { $0.id == fresh.tree.activeLeafID }
    #expect(focusedBefore == focusedAfter)
    guard case .split(_, _, let outerRatio, let first, _) = fresh.tree.root,
          case .split(_, _, let innerRatio, _, _) = first
    else {
        Issue.record("expected the nested split to survive")
        return
    }
    #expect(outerRatio == 0.62)
    #expect(innerRatio == 0.3)

    // Two windows restoring one layout share no tab id.
    #expect(Set(layout.withFreshIdentifiers().tabs.keys).isDisjoint(with: fresh.tabs.keys))
}

// MARK: - Normalising a tab's state

@Test func aTabStateCapsItsSelectionAndCanonicalisesItsRows() {
    let many = (0..<(SavedTabState.maxRememberedIDs + 1)).map { _ in AssetID(FileID()) }
    let root = RootID()
    let state = SavedTabState(
        sidebarSelection: [.camera("X100"), .root(root), .camera("X100")],
        selection: many,
        viewerRestriction: many
    )
    #expect(state.selection.isEmpty, "a ⌘A is not worth restoring a slice of")
    #expect(state.viewerRestriction == nil)
    #expect(state.sidebarSelection == [.root(root), .camera("X100")])
    #expect(SavedTabState(sidebarSelection: []).sidebarSelection == [.allMedia])
    #expect(SavedTabState(gridCellWidth: .nan).gridCellWidth == nil)
}

// MARK: - Older documents

@Test func aV1ViewStateIsWrappedAsOneTab() throws {
    let root = RootID()
    let folder = FolderScope(rootID: root, relativePath: "DCIM")
    let anchor = AssetID(FileID())
    let state = ProjectViewState(
        sort: .size(ascending: false),
        filter: GridFilter(rating: .rejected, missing: .only),
        selectedRoots: [root],
        selectedFolders: [folder],
        selectedCameraModels: ["GR IV"],
        includesUnknownCamera: true,
        scrollAnchor: anchor,
        selection: [anchor]
    )
    let layout = SavedWorkspaceLayout.wrapping(viewState: state)
    #expect(layout.tree.tabCount == 1)
    let tab = try #require(layout.tabs[layout.tree.activeTabID])
    #expect(Set(tab.sidebarSelection) == [.root(root), .folder(folder), .camera("GR IV"), .unknownCamera, .missing])
    #expect(tab.sort == .size(ascending: false))
    #expect(tab.filter.rating == .rejected)
    #expect(tab.scrollAnchor == anchor)
    #expect(tab.selection == [anchor])
    #expect(tab.viewerAssetID == nil)

    let empty = SavedWorkspaceLayout.wrapping(viewState: ProjectViewState())
    #expect(empty.tabs[empty.tree.activeTabID]?.sidebarSelection == [.allMedia])
}

@Test func aV2WorkspaceMigratesToATreeKeepingEveryPane() throws {
    let pinnedFile = FileID()
    let root = RootID()
    let workspace = Workspace(
        tabs: [
            .single(Pane(viewState: ProjectViewState(sort: .filename()))),
            .split(
                leading: Pane(viewState: ProjectViewState(selectedRoots: [root])),
                trailing: Pane(kind: .item(AssetID(pinnedFile))),
                ratio: 0.3
            ),
            .single(Pane(viewState: ProjectViewState(selectedCameraModels: ["A7 IV"]))),
        ],
        activeTabIndex: 1
    )
    let layout = SavedWorkspaceLayout.migrating(v2Workspace: workspace)

    #expect(layout.tree.invariantsHold)
    #expect(layout.tree.leafCount == 2)
    #expect(layout.tree.tabCount == 4)
    guard case .split(let splitID, let axis, let ratio, _, _) = layout.tree.root else {
        Issue.record("expected the split tab to become two panes")
        return
    }
    #expect(axis == .horizontal)
    #expect(ratio == 0.3)
    #expect(layout.tree.splitRatio(for: splitID) == 0.3)

    let leaves = layout.tree.allLeaves
    #expect(leaves[0].tabIDs.count == 3)
    #expect(leaves[1].tabIDs.count == 1)
    #expect(layout.tree.activeLeafID == leaves[0].id)
    let activeLeading = try #require(layout.tabs[leaves[0].activeTabID])
    #expect(activeLeading.sidebarSelection == [.root(root)], "the active v2 tab is the selected one")
    let trailing = try #require(layout.tabs[leaves[1].activeTabID])
    #expect(trailing.viewerAssetID == AssetID(pinnedFile))
    #expect(layout.tabs[leaves[0].tabIDs[0]]?.sort == .filename())
    #expect(layout.tabs[leaves[0].tabIDs[2]]?.sidebarSelection == [.camera("A7 IV")])

    // A pinned item that left the project: its pane stays, on its grid.
    let resolved = layout.resolved(membership: [])
    #expect(resolved.tree.tabCount == 4)
    #expect(resolved.tabs[leaves[1].activeTabID]?.viewerAssetID == nil)
}

@Test func aV2WorkspaceOfSingleTabsIsOnePane() {
    let workspace = Workspace(tabs: [.single(Pane()), .single(Pane())], activeTabIndex: 7)
    let layout = SavedWorkspaceLayout.migrating(v2Workspace: workspace)
    #expect(layout.tree.leafCount == 1)
    #expect(layout.tree.tabCount == 2)
    #expect(layout.tree.activeTabID == layout.tree.allTabIDs[1], "an out-of-range index clamps to the last tab")
}

@Test func anEmptyV2WorkspaceMigratesToAllMedia() {
    let layout = SavedWorkspaceLayout.migrating(v2Workspace: Workspace(tabs: [], activeTabIndex: 0))
    #expect(layout.tree.tabCount == 1)
    #expect(layout.tabs[layout.tree.activeTabID]?.sidebarSelection == [.allMedia])
}

// MARK: - SharedProject: loading, debounced saving, flushing

private func withLayoutRegistry(
    _ body: @MainActor (ProjectRegistry, URL) async throws -> Void
) async throws {
    let dir = FileManager.default.temporaryDirectory
        .appending(path: "mirume-layout-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: dir) }
    let location = DatabaseLocation(directory: dir)
    try location.prepare()
    let library = try LibraryDatabase(location: location)
    let registry = await MainActor.run { ProjectRegistry(location: location, library: library) }
    try await body(registry, dir)
    await MainActor.run { registry.shutdownAll() }
}

/// The layout row as another open of the file sees it. Read-only, since this
/// process holds the file.
private func storedLayout(at url: URL) async throws -> Data? {
    try await ProjectDocument(contentsOf: url).workspaceLayoutJSON()
}

@Test @MainActor func aFreshProjectStartsFromItsViewStateWrappedAsOneTab() async throws {
    try await withLayoutRegistry { registry, dir in
        let url = dir.appending(path: "Fresh.mirume", directoryHint: .notDirectory)
        let project = try await registry.acquire(url: url)
        let data = try #require(project.workspaceLayoutData)
        let layout = try #require(SavedWorkspaceLayout.decode(from: data))
        #expect(layout.tree.tabCount == 1)
        #expect(layout.tabs[layout.tree.activeTabID]?.sidebarSelection == [.allMedia])
        #expect(try await storedLayout(at: url) == nil, "a fallback is never written back by itself")
        await registry.release(project)
    }
}

@Test @MainActor func aProjectPrefersItsV4LayoutThenItsV2Workspace() async throws {
    try await withLayoutRegistry { registry, dir in
        let v4URL = dir.appending(path: "V4.mirume", directoryHint: .notDirectory)
        let v2URL = dir.appending(path: "V2.mirume", directoryHint: .notDirectory)
        let saved = NestedLayout().layout
        do {
            let v4 = try ProjectDocument(contentsOf: v4URL)
            try await v4.saveWorkspaceLayoutJSON(try saved.encoded())
            try await v4.saveWorkspace(Workspace(tabs: [.single(Pane()), .single(Pane())]))
            try await v4.releaseLock()
            let v2 = try ProjectDocument(contentsOf: v2URL)
            try await v2.saveWorkspace(Workspace(tabs: [.single(Pane()), .single(Pane()), .single(Pane())]))
            try await v2.releaseLock()
        }

        let fromV4 = try await registry.acquire(url: v4URL)
        #expect(fromV4.workspaceLayoutData.flatMap(SavedWorkspaceLayout.decode(from:)) == saved)
        let fromV2 = try await registry.acquire(url: v2URL)
        #expect(fromV2.workspaceLayoutData.flatMap(SavedWorkspaceLayout.decode(from:))?.tree.tabCount == 3)
        await registry.release(fromV4)
        await registry.release(fromV2)
    }
}

@Test @MainActor func aLayoutIsWrittenOnlyOnceTheChangesSettleOrOnFlush() async throws {
    try await withLayoutRegistry { registry, dir in
        let url = dir.appending(path: "Debounce.mirume", directoryHint: .notDirectory)
        let project = try await registry.acquire(url: url)
        let first = try SavedWorkspaceLayout(singleTab: SavedTabState(gridCellWidth: 120)).encoded()
        let last = try SavedWorkspaceLayout(singleTab: SavedTabState(gridCellWidth: 240)).encoded()

        project.saveWorkspaceLayout(first)
        project.saveWorkspaceLayout(last)
        #expect(project.workspaceLayoutData == last, "in memory at once, for windows opening it next")
        #expect(try await storedLayout(at: url) == nil, "not per change")

        await project.flushWorkspaceLayout()
        #expect(try await storedLayout(at: url) == last)

        // Settles on its own after the debounce.
        project.saveWorkspaceLayout(first)
        try await Task.sleep(for: SharedProject.workspaceLayoutSaveDelay + .milliseconds(400))
        #expect(try await storedLayout(at: url) == first)
        await registry.release(project)
    }
}

@Test @MainActor func releasingTheLastHolderFlushesAPendingLayout() async throws {
    try await withLayoutRegistry { registry, dir in
        let url = dir.appending(path: "Release.mirume", directoryHint: .notDirectory)
        let project = try await registry.acquire(url: url)
        let data = try NestedLayout().layout.encoded()
        project.saveWorkspaceLayout(data)
        await registry.release(project)
        let reopened = try ProjectDocument(contentsOf: url)
        #expect(!reopened.isReadOnly)
        #expect(try await reopened.workspaceLayoutJSON() == data)
        try await reopened.releaseLock()
    }
}

@Test @MainActor func shutdownWritesAPendingLayout() async throws {
    let dir = FileManager.default.temporaryDirectory
        .appending(path: "mirume-layout-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: dir) }
    let location = DatabaseLocation(directory: dir)
    try location.prepare()
    let library = try LibraryDatabase(location: location)
    let registry = ProjectRegistry(location: location, library: library)
    let url = dir.appending(path: "Quit.mirume", directoryHint: .notDirectory)

    let project = try await registry.acquire(url: url)
    let data = try NestedLayout().layout.encoded()
    project.saveWorkspaceLayout(data)
    registry.shutdownAll()

    let reopened = try ProjectDocument(contentsOf: url)
    #expect(try await reopened.workspaceLayoutJSON() == data)
    try await reopened.releaseLock()
}

@Test @MainActor func aReadOnlyProjectKeepsTheLayoutInMemoryAndWritesNothing() async throws {
    try await withLayoutRegistry { registry, dir in
        let url = dir.appending(path: "Held.mirume", directoryHint: .notDirectory)
        let holder = try ProjectDocument(contentsOf: url)
        let project = try await registry.acquire(url: url)
        #expect(project.isReadOnly)

        let data = try NestedLayout().layout.encoded()
        project.saveWorkspaceLayout(data)
        #expect(project.workspaceLayoutData == data)
        await project.flushWorkspaceLayout()
        #expect(try await holder.workspaceLayoutJSON() == nil)
        await registry.release(project)
        try await holder.releaseLock()
    }
}
