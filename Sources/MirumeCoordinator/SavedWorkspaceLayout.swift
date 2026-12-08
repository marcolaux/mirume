import Foundation
import MirumeCore
import MirumeDB
import MirumeDevelop

// One window's tabs and split panes as they are saved (docs/TABS-AND-SPLITS-
// PLAN.md §5.3): in `session.json`, per window (`WindowSnapshot.
// workspaceLayoutData`), and in the `.mirume` document's
// `workspace_layout` row, written by the project's most recently focused
// window. Pure values and pure rules, here rather than in the app because the
// app has no test target.

/// What one tab was showing: the scope it was on, how it was filtered and
/// sorted, where it was in the grid, and the viewer if one was open.
///
/// Holds the sidebar *selection*, never the resolved sets it implies — the
/// same rule as `ProjectViewState`. Decoding is tolerant field by field: a
/// value a later build wrote and this one cannot read costs that value, never
/// the tab, and never the layout.
public struct SavedTabState: Codable, Sendable, Equatable {
    /// The most ids a selection or a viewer confinement keeps — a bookmark,
    /// not a bulk edit. The same number as `WindowSnapshot`'s.
    public static let maxRememberedIDs = WindowSnapshot.maxRememberedIDs

    /// Canonical order (see `canonicalRows`), never empty: no selection is
    /// All Media.
    public var sidebarSelection: [SidebarSnapshotRow]
    public var filter: GridFilter
    public var sort: GridSort
    public var scrollAnchor: AssetID?
    /// Grid order; empty when the selection held more than
    /// `maxRememberedIDs`.
    public var selection: [AssetID]
    /// Non-nil while the tab's viewer was up, on this item.
    public var viewerAssetID: AssetID?
    /// The viewer's confinement to a multi-selection: two or more ids, or nil
    /// for the whole scope.
    public var viewerRestriction: [AssetID]?
    /// The tab's thumbnail size (D4); nil keeps the app's default.
    public var gridCellWidth: Double?

    public init(
        sidebarSelection: [SidebarSnapshotRow] = [.allMedia],
        filter: GridFilter = .none,
        sort: GridSort = .captureDate(ascending: true),
        scrollAnchor: AssetID? = nil,
        selection: [AssetID] = [],
        viewerAssetID: AssetID? = nil,
        viewerRestriction: [AssetID]? = nil,
        gridCellWidth: Double? = nil
    ) {
        self.sidebarSelection = Self.canonicalRows(sidebarSelection)
        self.filter = filter
        self.sort = sort
        self.scrollAnchor = scrollAnchor
        self.selection = Self.capped(selection) ?? []
        self.viewerAssetID = viewerAssetID
        self.viewerRestriction = Self.restriction(viewerRestriction)
        self.gridCellWidth = gridCellWidth.flatMap { $0.isFinite && $0 > 0 ? $0 : nil }
    }

    /// A tab on a camera card: a place outside the project, whose items are
    /// never project members. Its viewer is not checked against the
    /// membership; if the card is gone, the app's own pending-viewer rule
    /// leaves the tab on its (empty) grid.
    public var isOnCard: Bool {
        sidebarSelection.contains { row in
            switch row {
            // The import session is a card in all but the slot: outside the
            // project, its files never members.
            case .card, .importSession: true
            default: false
            }
        }
    }

    // MARK: Normalising

    /// `ids`, or nil when there are more than `maxRememberedIDs`.
    public static func capped(_ ids: [AssetID]) -> [AssetID]? {
        ids.count <= maxRememberedIDs ? ids : nil
    }

    /// A confinement worth keeping: two or more ids, at most
    /// `maxRememberedIDs`, each once, in a stable order.
    static func restriction(_ ids: [AssetID]?) -> [AssetID]? {
        guard let ids else { return nil }
        var seen: Set<AssetID> = []
        let unique = ids.filter { seen.insert($0).inserted }
        guard unique.count > 1, let capped = capped(unique) else { return nil }
        return capped
    }

    /// Rows deduplicated and in one fixed order, so the same selection always
    /// encodes to the same bytes, and an empty one is All Media.
    public static func canonicalRows(_ rows: [SidebarSnapshotRow]) -> [SidebarSnapshotRow] {
        let unique = Array(Set(rows))
        guard !unique.isEmpty else { return [.allMedia] }
        return unique.sorted { sortKey($0) < sortKey($1) }
    }

    private static func sortKey(_ row: SidebarSnapshotRow) -> String {
        switch row {
        case .allMedia: "0"
        case .root(let id): "1:\(id)"
        case .folder(let folder): "2:\(folder.rootID):\(folder.relativePath)"
        case .album(let id): "3:\(id)"
        case .smartAlbum(let id): "3S:\(id)"
        case .immichAlbum(let id): "4:\(id)"
        case .camera(let model): "5:\(model)"
        case .unknownCamera: "6"
        case .missing: "7"
        case .card(let id): "8:\(id)"
        case .localBin: "9"
        case .immichBin: "A"
        case .importSession: "B"
        }
    }

    // MARK: Codable

    private enum CodingKeys: String, CodingKey {
        case sidebarSelection, filter, sort, scrollAnchor, selection
        case viewerAssetID, viewerRestriction, gridCellWidth
    }

    /// Tolerant: nothing is required. A row of a kind this build does not
    /// know drops that row, and any other value that no longer decodes falls
    /// back to its default.
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let rows = (try? c.decodeIfPresent([LossyValue<SidebarSnapshotRow>].self, forKey: .sidebarSelection))?
            .compactMap(\.value) ?? []
        self.init(
            sidebarSelection: rows,
            filter: (try? c.decodeIfPresent(GridFilter.self, forKey: .filter)) ?? GridFilter.none,
            sort: (try? c.decodeIfPresent(GridSort.self, forKey: .sort)) ?? .captureDate(ascending: true),
            scrollAnchor: try? c.decodeIfPresent(AssetID.self, forKey: .scrollAnchor),
            selection: (try? c.decodeIfPresent([LossyValue<AssetID>].self, forKey: .selection))?
                .compactMap(\.value) ?? [],
            viewerAssetID: try? c.decodeIfPresent(AssetID.self, forKey: .viewerAssetID),
            viewerRestriction: (try? c.decodeIfPresent([LossyValue<AssetID>].self, forKey: .viewerRestriction))?
                .map { $0.compactMap(\.value) },
            gridCellWidth: try? c.decodeIfPresent(Double.self, forKey: .gridCellWidth)
        )
    }
}

/// One window's tab and split arrangement, and what each tab showed.
///
/// `tree` holds identifiers and geometry only; `tabs` says what each tab
/// identifier shows. A layout from disk is untrusted: `decode(from:)` repairs
/// what it can and `resolved(membership:)` makes it safe to show.
public struct SavedWorkspaceLayout: Codable, Sendable, Equatable {
    public static let currentSchemaVersion = 1

    public var schemaVersion: Int = SavedWorkspaceLayout.currentSchemaVersion
    public var tree: WorkspaceTree
    public var tabs: [TabID: SavedTabState]

    public init(tree: WorkspaceTree, tabs: [TabID: SavedTabState]) {
        self.tree = tree
        self.tabs = tabs
    }

    /// One pane holding one tab on `tab`.
    public init(singleTab tab: SavedTabState = SavedTabState(), id: TabID = TabID(), leafID: LeafID = LeafID()) {
        self.init(tree: WorkspaceTree(initialTabID: id, leafID: leafID), tabs: [id: tab])
    }

    // MARK: Encoding

    /// JSON with sorted keys, so a layout encodes the same way each time and
    /// an unchanged one is not written again.
    public func encoded() throws -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        return try encoder.encode(self)
    }

    /// A layout from `data`, repaired, or nil when there is nothing usable:
    /// not JSON, a schema version this build does not know, no tree, or no
    /// tab that both the tree and the tab map name. A tab entry that does not
    /// decode is dropped and the tree closed up around it.
    public static func decode(from data: Data) -> SavedWorkspaceLayout? {
        guard let raw = try? JSONDecoder().decode(SavedWorkspaceLayout.self, from: data) else { return nil }
        return raw.repaired()
    }

    private enum CodingKeys: String, CodingKey {
        case schemaVersion, tree, tabs
    }

    /// The tree is required; tab entries are taken one at a time, so one
    /// bad entry — or one key that is not a tab id — costs only that tab.
    /// An unsupported schema version throws, which `decode` turns into nil.
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let version = try c.decode(Int.self, forKey: .schemaVersion)
        guard version == Self.currentSchemaVersion else {
            throw DecodingError.dataCorruptedError(
                forKey: .schemaVersion, in: c,
                debugDescription: "Unsupported workspace layout schema version \(version)"
            )
        }
        let tree = try c.decode(WorkspaceTree.self, forKey: .tree)
        let entries = (try? c.decodeIfPresent([String: LossyValue<SavedTabState>].self, forKey: .tabs)) ?? [:]
        var tabs: [TabID: SavedTabState] = [:]
        for (key, entry) in entries {
            guard let uuid = UUID(uuidString: key), let state = entry.value else { continue }
            tabs[TabID(uuid)] = state
        }
        self.schemaVersion = version
        self.tree = tree
        self.tabs = tabs
    }

    // MARK: Repair and resolution

    /// The tree normalised against the tabs that have a state, and the
    /// states the tree no longer names dropped. Nil when no tab survives.
    func repaired() -> SavedWorkspaceLayout? {
        guard let tree = tree.normalized(validTabIDs: Set(tabs.keys)) else { return nil }
        let kept = Set(tree.allTabIDs)
        return SavedWorkspaceLayout(tree: tree, tabs: tabs.filter { kept.contains($0.key) })
    }

    /// Safe to show against the project as it is now. Never empty: a layout
    /// with nothing left becomes one All Media tab.
    ///
    /// The tree is repaired (`repaired()`), and a tab whose viewer was on a
    /// file that is no longer a project member comes back on its grid rather
    /// than in a viewer with nothing to show (§5.3, rule 4). A confinement
    /// keeps only members, and goes when fewer than two are left. A tab on a
    /// camera card is left alone: a card's files are never members.
    public func resolved(membership: Set<FileID>) -> SavedWorkspaceLayout {
        guard var result = repaired() else { return SavedWorkspaceLayout(singleTab: SavedTabState()) }
        for (id, state) in result.tabs where !state.isOnCard {
            var resolved = state
            if let viewer = state.viewerAssetID, !membership.contains(viewer.fileID) {
                resolved.viewerAssetID = nil
                resolved.viewerRestriction = nil
            } else if let restriction = state.viewerRestriction {
                resolved.viewerRestriction = SavedTabState.restriction(
                    restriction.filter { membership.contains($0.fileID) }
                )
            }
            if resolved != state { result.tabs[id] = resolved }
        }
        return result
    }

    /// The same layout under new tab, pane and split identifiers.
    ///
    /// A restored window mints its own: identifiers saved in the project are
    /// shared by every window that opens it, and a tab identifier is an
    /// app-wide key (thumbnail demand, edit leases), so two windows restoring
    /// one layout must not both use them. Repaired first; never empty.
    public func withFreshIdentifiers() -> SavedWorkspaceLayout {
        guard let source = repaired() else { return SavedWorkspaceLayout(singleTab: SavedTabState()) }
        var tabMap: [TabID: TabID] = [:]
        var leafMap: [LeafID: LeafID] = [:]

        func fresh(_ id: TabID) -> TabID {
            if let mapped = tabMap[id] { return mapped }
            let mapped = TabID()
            tabMap[id] = mapped
            return mapped
        }

        func remap(_ node: WorkspaceNode) -> WorkspaceNode {
            switch node {
            case .leaf(let group):
                let leaf = LeafID()
                leafMap[group.id] = leaf
                return .leaf(TabGroup(id: leaf, tabIDs: group.tabIDs.map { fresh($0) }, activeTabID: fresh(group.activeTabID)))
            case .split(_, let axis, let ratio, let first, let second):
                return .split(id: UUID(), axis: axis, ratio: ratio, first: remap(first), second: remap(second))
            }
        }

        let root = remap(source.tree.root)
        let candidate = WorkspaceTree(root: root, activeLeafID: leafMap[source.tree.activeLeafID] ?? LeafID())
        var tabs: [TabID: SavedTabState] = [:]
        for (id, state) in source.tabs {
            if let mapped = tabMap[id] { tabs[mapped] = state }
        }
        let rekeyed = SavedWorkspaceLayout(tree: candidate, tabs: tabs)
        return rekeyed.repaired() ?? SavedWorkspaceLayout(singleTab: SavedTabState())
    }

    // MARK: Older documents

    /// A v1 document's single view state as a one-pane, one-tab layout.
    public static func wrapping(viewState: ProjectViewState) -> SavedWorkspaceLayout {
        SavedWorkspaceLayout(singleTab: SavedTabState(viewState: viewState))
    }

    /// A v2 document's flat list of tabs, each one pane or two side by side,
    /// as a tree that keeps every pane.
    ///
    /// Every tab's only or leading pane becomes a tab of the first pane, in
    /// order; the trailing panes of the split tabs become the tabs of a
    /// second pane beside it, at the active tab's ratio (or the first
    /// split's). The active tab's panes are the selected ones, and the first
    /// pane has the focus. A pane pinned to one item becomes a tab with its
    /// viewer open on it — `resolved(membership:)` decides whether it still
    /// can be.
    public static func migrating(v2Workspace workspace: Workspace) -> SavedWorkspaceLayout {
        guard !workspace.tabs.isEmpty else { return SavedWorkspaceLayout(singleTab: SavedTabState()) }
        let active = min(max(workspace.activeTabIndex, 0), workspace.tabs.count - 1)

        var states: [TabID: SavedTabState] = [:]
        var leading: [TabID] = []
        var trailing: [TabID] = []
        var leadingActive: TabID?
        var trailingActive: TabID?
        var ratio: Double?

        func add(_ pane: Pane) -> TabID {
            let id = TabID()
            states[id] = SavedTabState(pane: pane)
            return id
        }

        for (index, tab) in workspace.tabs.enumerated() {
            switch tab {
            case .single(let pane):
                let id = add(pane)
                leading.append(id)
                if index == active { leadingActive = id }
            case .split(let first, let second, let splitRatio):
                let firstID = add(first)
                let secondID = add(second)
                leading.append(firstID)
                trailing.append(secondID)
                if index == active {
                    leadingActive = firstID
                    trailingActive = secondID
                    ratio = splitRatio
                } else if ratio == nil {
                    ratio = splitRatio
                }
            }
        }

        let firstLeaf = LeafID()
        let firstGroup = TabGroup(id: firstLeaf, tabIDs: leading, activeTabID: leadingActive ?? leading[0])
        let root: WorkspaceNode
        if trailing.isEmpty {
            root = .leaf(firstGroup)
        } else {
            let secondGroup = TabGroup(id: LeafID(), tabIDs: trailing, activeTabID: trailingActive ?? trailing[0])
            root = .split(
                id: UUID(), axis: .horizontal, ratio: ratio ?? 0.5,
                first: .leaf(firstGroup), second: .leaf(secondGroup)
            )
        }
        let raw = SavedWorkspaceLayout(tree: WorkspaceTree(root: root, activeLeafID: firstLeaf), tabs: states)
        // Ratios clamped and the rest checked, as for anything from disk.
        return raw.repaired() ?? SavedWorkspaceLayout(singleTab: SavedTabState())
    }
}

extension SavedTabState {
    /// A v1 view state, or a v2 pane's, as a tab: its roots, folders and
    /// cameras as sidebar rows (All Media when it had none), its filter, sort,
    /// selection and place. A v1 collection has no sidebar row and is left
    /// out, as the app has always done.
    public init(viewState: ProjectViewState) {
        var rows: [SidebarSnapshotRow] = []
        rows += viewState.selectedRoots.map { .root($0) }
        rows += viewState.selectedFolders.map { .folder($0) }
        rows += viewState.selectedCameraModels.map { .camera($0) }
        if viewState.includesUnknownCamera { rows.append(.unknownCamera) }
        if viewState.filter.missing == .only { rows.append(.missing) }
        self.init(
            sidebarSelection: rows,
            filter: viewState.filter,
            sort: viewState.sort,
            scrollAnchor: viewState.scrollAnchor,
            selection: viewState.selection
        )
    }

    /// A v2 pane: its view state, and its viewer when it was pinned to one
    /// item.
    init(pane: Pane) {
        self.init(viewState: pane.viewState)
        if let pinned = pane.pinnedItem {
            viewerAssetID = pinned
            // The pinned item's selection and place belonged to the grid
            // under it; the viewer selects what it opens on.
            selection = []
            scrollAnchor = nil
        }
    }
}

/// A value decoded on its own, so one that fails costs only itself.
private struct LossyValue<Value: Decodable & Sendable>: Decodable, Sendable {
    let value: Value?

    init(from decoder: any Decoder) throws {
        value = try? Value(from: decoder)
    }
}
