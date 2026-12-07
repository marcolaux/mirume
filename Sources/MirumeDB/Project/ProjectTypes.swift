import Foundation
import MirumeCore

/// A dropped folder as the project remembers it.
///
/// The bookmark is plain and non-security-scoped, stored per root and never per
/// file: one bookmark to find a moved folder again, rather than ten thousand.
public struct ProjectRoot: Sendable, Hashable {
    public var id: RootID
    public var path: String
    public var displayName: String?
    public var bookmark: Data?
    public var addedAt: Date

    public init(id: RootID, path: String, displayName: String? = nil, bookmark: Data? = nil, addedAt: Date = Date()) {
        self.id = id
        self.path = path
        self.displayName = displayName
        self.bookmark = bookmark
        self.addedAt = addedAt
    }
}

/// How a scope is displayed.
///
/// One type for collections and for panes, deliberately: canvas is a display
/// mode of a scope rather than an object of its own, which is why it needs no
/// sidebar section and no second enum.
public enum ViewMode: String, Sendable, Hashable, Codable {
    case grid
    case canvas
}

public struct ProjectCollection: Sendable, Hashable {
    public var id: CollectionID
    public var name: String
    public var viewMode: ViewMode
    public var createdAt: Date
}

/// One item's placement on an infinite canvas.
public struct CanvasItem: Sendable, Hashable {
    public var fileID: FileID
    public var x: Double
    public var y: Double
    public var width: Double
    public var height: Double
    /// Stacking order. An integer because the canvas reorders by swapping
    /// neighbours, not by interpolating between them.
    public var z: Int
    public var rotation: Double

    public init(
        fileID: FileID,
        x: Double, y: Double,
        width: Double, height: Double,
        z: Int = 0, rotation: Double = 0
    ) {
        self.fileID = fileID
        self.x = x
        self.y = y
        self.width = width
        self.height = height
        self.z = z
        self.rotation = rotation
    }
}

/// Where the user was: what they had selected, filtered and scrolled to.
///
/// Deliberately holds the *selection*, never the resolved sets it implies.
/// Storing a `GridScope` directly would serialise every member of the project
/// and of the selected collection into this row — ten thousand identities
/// duplicated beside the membership table that already holds them, and stale
/// the moment either changes. The resolved sets are rebuilt on load by
/// `gridQuery(membership:collectionAssets:)`.
public struct ProjectViewState: Sendable, Hashable, Codable {
    public var sort: GridSort
    public var filter: GridFilter
    public var selectedRoots: Set<RootID>
    public var selectedFolders: Set<FolderScope>
    public var selectedCameraModels: Set<String>
    public var includesUnknownCamera: Bool
    public var selectedCollection: CollectionID?
    /// The item the grid should scroll back to — an identity, not an offset, so
    /// it survives the list changing length underneath it.
    /// Original or virtual copy; an anchor written before copies existed
    /// decodes as the original.
    public var scrollAnchor: AssetID?
    public var selection: [AssetID]

    public init(
        sort: GridSort = .captureDate(),
        filter: GridFilter = .none,
        selectedRoots: Set<RootID> = [],
        selectedFolders: Set<FolderScope> = [],
        selectedCameraModels: Set<String> = [],
        includesUnknownCamera: Bool = false,
        selectedCollection: CollectionID? = nil,
        scrollAnchor: AssetID? = nil,
        selection: [AssetID] = []
    ) {
        self.sort = sort
        self.filter = filter
        self.selectedRoots = selectedRoots
        self.selectedFolders = selectedFolders
        self.selectedCameraModels = selectedCameraModels
        self.includesUnknownCamera = includesUnknownCamera
        self.selectedCollection = selectedCollection
        self.scrollAnchor = scrollAnchor
        self.selection = selection
    }

    /// Rebuilds the query, given the sets the document resolved.
    public func gridQuery(membership: MembershipScope, collectionAssets: Set<AssetID>? = nil) -> GridQuery {
        GridQuery(
            scope: GridScope(
                roots: selectedRoots,
                folders: selectedFolders,
                cameraModels: selectedCameraModels,
                includesUnknownCamera: includesUnknownCamera,
                projectMembership: membership,
                collectionAssets: collectionAssets
            ),
            filter: filter,
            sort: sort
        )
    }
}

/// Everything one call needs to paint a saved project.
public struct RestoredProject: Sendable {
    public var items: [GridItem]
    public var viewState: ProjectViewState
    public var roots: [ProjectRoot]
    public var collections: [ProjectCollection]
    /// Members of the selected collection, if one was selected.
    public var selectedCollectionMembers: Set<AssetID>?
    /// Open tabs and splits, with unresolvable panes already dropped.
    public var workspace: Workspace
    /// Non-nil when the document is open elsewhere and this instance is
    /// read-only.
    public var blockedBy: ProjectLockHolder?
}

// MARK: - Workspace

/// One view within a tab.
///
/// Holds its own `ProjectViewState`, per pane rather than per project: a split
/// showing the grid beside a bucket is two independent scopes, and collapsing
/// them onto one shared state is what makes split views feel broken.
public struct Pane: Sendable, Hashable, Codable, Identifiable {
    public enum Kind: Sendable, Hashable, Codable {
        /// A grid or canvas over a scope selection.
        case scope
        /// A single image or video opened into its own tab — an original or a
        /// virtual copy.
        case item(AssetID)
    }

    public var id: UUID
    public var kind: Kind
    public var viewState: ProjectViewState
    /// Canvas is a display mode of this pane's scope, never a separate object.
    public var viewMode: ViewMode

    public init(
        id: UUID = UUID(),
        kind: Kind = .scope,
        viewState: ProjectViewState = ProjectViewState(),
        viewMode: ViewMode = .grid
    ) {
        self.id = id
        self.kind = kind
        self.viewState = viewState
        self.viewMode = viewMode
    }

    /// The item this pane is pinned to, if it is a single-item view.
    public var pinnedItem: AssetID? {
        if case let .item(id) = kind { return id }
        return nil
    }
}

/// A tab: one pane, or exactly two side by side.
///
/// Deliberately not a tree. Arbitrary nesting buys nothing for the grid‖bucket
/// split the plan actually calls for, and costs a recursive structure that every
/// consumer then has to walk.
public enum Tab: Sendable, Hashable, Codable {
    case single(Pane)
    case split(leading: Pane, trailing: Pane, ratio: Double)

    public var panes: [Pane] {
        switch self {
        case let .single(pane): return [pane]
        case let .split(leading, trailing, _): return [leading, trailing]
        }
    }
}

/// The project's saved workspace: which tabs were open and which was in front.
///
/// Native window tabs mean the *window* owns the tab bar, but persistence is per
/// project — that is what makes reopening restore the arrangement rather than a
/// single default window.
public struct Workspace: Sendable, Hashable, Codable {
    public var tabs: [Tab]
    public var activeTabIndex: Int

    public init(tabs: [Tab] = [.single(Pane())], activeTabIndex: Int = 0) {
        self.tabs = tabs
        self.activeTabIndex = activeTabIndex
    }

    /// A single grid over All Media — the default, and the floor.
    public static let allMedia = Workspace()

    /// Drops what can no longer be shown, and guarantees something is left.
    ///
    /// Two rules, both enforced here rather than left to the UI:
    ///
    /// A pane pinned to a file that is no longer a project member is dropped
    /// instead of restored, because restoring it produces a tab that renders
    /// nothing and cannot explain itself. A split that loses one side collapses
    /// to the surviving pane rather than becoming a half-empty split.
    ///
    /// And a project always opens with at least one pane. If everything resolves
    /// away, the fallback is All Media — a window with no content is not a state
    /// the user can recover from by clicking.
    public func resolved(membership: Set<FileID>) -> Workspace {
        func survives(_ pane: Pane) -> Bool {
            guard let pinned = pane.pinnedItem else { return true }
            return membership.contains(pinned.fileID)
        }

        let surviving: [Tab] = tabs.compactMap { tab in
            switch tab {
            case let .single(pane):
                return survives(pane) ? .single(pane) : nil
            case let .split(leading, trailing, ratio):
                switch (survives(leading), survives(trailing)) {
                case (true, true): return .split(leading: leading, trailing: trailing, ratio: ratio)
                case (true, false): return .single(leading)
                case (false, true): return .single(trailing)
                case (false, false): return nil
                }
            }
        }

        guard !surviving.isEmpty else { return .allMedia }
        return Workspace(
            tabs: surviving,
            activeTabIndex: min(max(activeTabIndex, 0), surviving.count - 1)
        )
    }
}

/// Who currently holds a project open.
public struct ProjectLockHolder: Sendable, Hashable, Codable {
    public var host: String
    public var processID: Int32
    public var takenAt: Date
    public var heartbeatAt: Date
    /// Which open of the file holds it. Meaningful only to the process that
    /// minted it.
    public var ownerToken: String = ""

    /// True when the holder is this very process.
    public var isCurrentProcess: Bool {
        host == ProcessInfo.processInfo.hostName
            && processID == ProcessInfo.processInfo.processIdentifier
    }
}

public enum ProjectDocumentError: Error, CustomStringConvertible, Sendable {
    /// The document is open elsewhere, so this instance is read-only.
    case readOnly(holder: ProjectLockHolder)
    /// Held by another process *and* its schema predates this build, so it can
    /// be neither migrated nor safely read.
    case lockedAndNeedsMigration(holder: ProjectLockHolder)

    public var description: String {
        switch self {
        case let .readOnly(holder):
            return """
                This project is open on \(holder.host) (process \(holder.processID)) and was opened read-only here. \
                Close it there, or wait for the lock to expire, before making changes.
                """
        case let .lockedAndNeedsMigration(holder):
            return """
                This project was created by an older version and needs updating, but it is currently open on \
                \(holder.host) (process \(holder.processID)). Close it there and reopen.
                """
        }
    }
}
