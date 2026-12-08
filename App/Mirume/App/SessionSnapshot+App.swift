import AppKit
import MirumeCoordinator
import MirumeCore
import MirumeDB

// The app's side of `SessionSnapshot` (docs/MULTI-WINDOW-PLAN.md §3.8): the
// conversions between the pure snapshot values and the app's own types,
// which the coordinator target cannot see.

extension SidebarSnapshotRow {
    init(_ row: SidebarRow) {
        switch row {
        case .allMedia: self = .allMedia
        case .root(let id): self = .root(id)
        case .folder(let scope): self = .folder(scope)
        case .camera(let model): self = .camera(model)
        case .unknownCamera: self = .unknownCamera
        case .missing: self = .missing
        case .album(let id): self = .album(id)
        case .smartAlbum(let id): self = .smartAlbum(id)
        case .immichAlbum(let id): self = .immichAlbum(id)
        case .immichBin: self = .immichBin
        case .card(let id): self = .card(id)
        case .importSession: self = .importSession
        case .localBin: self = .localBin
        }
    }

    var sidebarRow: SidebarRow {
        switch self {
        case .allMedia: .allMedia
        case .root(let id): .root(id)
        case .folder(let scope): .folder(scope)
        case .album(let id): .album(id)
        case .smartAlbum(let id): .smartAlbum(id)
        case .immichAlbum(let id): .immichAlbum(id)
        case .camera(let model): .camera(model)
        case .unknownCamera: .unknownCamera
        case .missing: .missing
        case .card(let id): .card(id)
        case .importSession: .importSession
        case .localBin: .localBin
        case .immichBin: .immichBin
        }
    }
}

extension WindowFrameRect {
    init(_ rect: NSRect) {
        self.init(
            x: Double(rect.origin.x), y: Double(rect.origin.y),
            width: Double(rect.size.width), height: Double(rect.size.height)
        )
    }

    var nsRect: NSRect {
        NSRect(x: x, y: y, width: width, height: height)
    }
}

extension InitialViewConfig {
    /// A restored window's starting point: everything the snapshot says it
    /// was showing and how its chrome stood.
    init(_ snapshot: WindowSnapshot) {
        let viewer = snapshot.viewerAssetID.map { id in
            Viewer(primaryID: id, restriction: Set(snapshot.viewerRestriction ?? []))
        }
        self.init(
            sidebarSelection: Set(snapshot.sidebarSelection.map(\.sidebarRow)),
            filter: snapshot.filter,
            sort: snapshot.sort,
            viewer: viewer,
            selection: Set(snapshot.selection),
            scrollAnchor: snapshot.scrollAnchor,
            sidebarVisible: snapshot.sidebarVisible,
            inspectorVisible: snapshot.inspectorVisible,
            inspectorMode: snapshot.inspectorMode,
            gridCellWidth: snapshot.gridCellWidth
        )
    }
}

extension InitialViewConfig {
    /// A saved tab's starting point (`SavedWorkspaceLayout`). Tab state
    /// only: the window's chrome comes from the window's own snapshot.
    init(_ saved: SavedTabState) {
        let viewer = saved.viewerAssetID.map { id in
            Viewer(primaryID: id, restriction: Set(saved.viewerRestriction ?? []))
        }
        self.init(
            sidebarSelection: Set(saved.sidebarSelection.map(\.sidebarRow)),
            filter: saved.filter,
            sort: saved.sort,
            viewer: viewer,
            selection: Set(saved.selection),
            scrollAnchor: saved.scrollAnchor,
            gridCellWidth: saved.gridCellWidth
        )
    }
}

extension SessionSnapshotStore {
    /// `session.json` beside this flavour's library — `Mirume` or
    /// `Mirume Debug` in Application Support, or a diagnostic run's own
    /// `MIRUME_LIBRARY_DIR` — so Debug and Release each restore their
    /// own windows and never each other's.
    static func forThisFlavour() -> SessionSnapshotStore {
        let directory = (try? AppServices.libraryLocation().directory) ?? BuildFlavor.supportFolder
        return SessionSnapshotStore(directory: directory)
    }
}
