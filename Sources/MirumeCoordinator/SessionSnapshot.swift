import Foundation
import MirumeCore
import MirumeDB

// Full session restore on relaunch (docs/MULTI-WINDOW-PLAN.md §3.8, D6).
//
// The app writes one `SessionSnapshot` per build flavour — `session.json` in
// the same Application Support folder as the library, so Debug and Release
// never restore each other's windows — and reads it once at launch. Pure
// values with no AppKit in them, so the encoding, the tolerant decoding and
// the screen clamping are all tested under `swift test`.

/// A window frame in screen coordinates. AppKit's coordinate system (origin at
/// the bottom left of the main screen) is the one the app stores, but nothing
/// here depends on which way y points: clamping is rectangle arithmetic.
public struct WindowFrameRect: Codable, Sendable, Equatable {
    public var x: Double
    public var y: Double
    public var width: Double
    public var height: Double

    public init(x: Double, y: Double, width: Double, height: Double) {
        self.x = x
        self.y = y
        self.width = width
        self.height = height
    }

    public var maxX: Double { x + width }
    public var maxY: Double { y + height }

    /// The area shared with `other`; zero when they do not overlap.
    public func intersectionArea(with other: WindowFrameRect) -> Double {
        let w = min(maxX, other.maxX) - max(x, other.x)
        let h = min(maxY, other.maxY) - max(y, other.y)
        guard w > 0, h > 0 else { return 0 }
        return w * h
    }

    /// This frame moved and, if need be, shrunk so all of it lies on one of
    /// `visibleScreens` — the one it overlaps most, or the first (the primary
    /// screen, by `NSScreen.screens`' order) when it overlaps none, which is a
    /// window saved on an external display that is no longer connected.
    ///
    /// - Parameter minSize: the window's own minimum. Honoured unless the
    ///   screen itself is smaller, where the screen wins: a window that cannot
    ///   be seen whole is the failure this exists to prevent.
    public func clamped(
        onto visibleScreens: [WindowFrameRect],
        minSize: (width: Double, height: Double)
    ) -> WindowFrameRect {
        guard let first = visibleScreens.first else {
            var result = self
            result.width = max(width, minSize.width)
            result.height = max(height, minSize.height)
            return result
        }
        var best = first
        var bestArea = 0.0
        for screen in visibleScreens {
            let area = intersectionArea(with: screen)
            if area > bestArea {
                best = screen
                bestArea = area
            }
        }
        let stranded = bestArea == 0

        var result = self
        result.width = Self.clamp(width, lower: min(minSize.width, best.width), upper: best.width)
        result.height = Self.clamp(height, lower: min(minSize.height, best.height), upper: best.height)
        if stranded {
            // Centred: where it was is a place on a display that is gone, and
            // the same offset on another one means nothing.
            result.x = best.x + (best.width - result.width) / 2
            result.y = best.y + (best.height - result.height) / 2
        } else {
            result.x = Self.clamp(x, lower: best.x, upper: best.maxX - result.width)
            result.y = Self.clamp(y, lower: best.y, upper: best.maxY - result.height)
        }
        return result
    }

    private static func clamp(_ value: Double, lower: Double, upper: Double) -> Double {
        min(max(value, lower), max(lower, upper))
    }
}

/// One selected row of a window's sidebar — every case of the app's
/// `SidebarRow`, which lives in the app target and so cannot be stored from
/// here directly. A case the app adds later needs a case here too; the app's
/// conversion is an exhaustive switch, so the compiler says so.
public enum SidebarSnapshotRow: Codable, Sendable, Equatable, Hashable {
    case allMedia
    case root(RootID)
    case folder(FolderScope)
    case album(AlbumID)
    case smartAlbum(SmartAlbumID)
    case immichAlbum(String)
    case camera(String)
    case unknownCamera
    case missing
    case card(VolumeID)
    case localBin
    case immichBin
    /// The import session: dropped photos and folders browsed like a card.
    case importSession
}

/// One library window as it was: where it sat, what it showed, and what it
/// was looking at.
public struct WindowSnapshot: Codable, Sendable, Equatable {
    /// The most ids a selection or a viewer confinement keeps. A selection is
    /// a bookmark, not a bulk edit — the same rule, and the same number, as
    /// the project document's own `view_state`.
    public static let maxRememberedIDs = 64

    public var id: UUID
    /// The `.mirume` file's path, the fallback when the bookmark is
    /// missing or no longer resolves.
    public var projectPath: String
    /// Follows the file through a rename or a move within its volume.
    public var projectBookmark: Data?
    /// The normal frame — for a full-screen window, the frame it returns to.
    public var frame: WindowFrameRect
    public var isMiniaturized: Bool
    public var isFullScreen: Bool
    public var sidebarVisible: Bool
    public var inspectorVisible: Bool
    /// `"info"` or `"edit"`; nil leaves the app's default.
    public var inspectorMode: String?
    public var gridCellWidth: Double?
    public var sidebarSelection: [SidebarSnapshotRow]
    public var filter: GridFilter
    public var sort: GridSort
    public var scrollAnchor: AssetID?
    /// Grid order. Empty when the selection had more than
    /// `maxRememberedIDs` — a ⌘A is not worth restoring a slice of.
    public var selection: [AssetID]
    /// Non-nil while the viewer was up, on this item.
    public var viewerAssetID: AssetID?
    /// The viewer's confinement to a multi-selection, if any; nil (the whole
    /// scope) when it held more than `maxRememberedIDs`.
    public var viewerRestriction: [AssetID]?
    /// Milestone 4's slot: this window's `SavedWorkspaceLayout` as JSON — its
    /// tab and split tree — so two windows on one project keep two layouts.
    /// Always nil in Milestone 3.5, and carried through a round trip intact.
    public var workspaceLayoutData: Data?

    public init(
        id: UUID = UUID(),
        projectPath: String,
        projectBookmark: Data? = nil,
        frame: WindowFrameRect,
        isMiniaturized: Bool = false,
        isFullScreen: Bool = false,
        sidebarVisible: Bool = true,
        inspectorVisible: Bool = false,
        inspectorMode: String? = nil,
        gridCellWidth: Double? = nil,
        sidebarSelection: [SidebarSnapshotRow] = [.allMedia],
        filter: GridFilter = .none,
        sort: GridSort = .captureDate(ascending: true),
        scrollAnchor: AssetID? = nil,
        selection: [AssetID] = [],
        viewerAssetID: AssetID? = nil,
        viewerRestriction: [AssetID]? = nil,
        workspaceLayoutData: Data? = nil
    ) {
        self.id = id
        self.projectPath = projectPath
        self.projectBookmark = projectBookmark
        self.frame = frame
        self.isMiniaturized = isMiniaturized
        self.isFullScreen = isFullScreen
        self.sidebarVisible = sidebarVisible
        self.inspectorVisible = inspectorVisible
        self.inspectorMode = inspectorMode
        self.gridCellWidth = gridCellWidth
        self.sidebarSelection = sidebarSelection
        self.filter = filter
        self.sort = sort
        self.scrollAnchor = scrollAnchor
        self.selection = Self.capped(selection) ?? []
        self.viewerAssetID = viewerAssetID
        self.viewerRestriction = viewerRestriction.flatMap(Self.capped)
        self.workspaceLayoutData = workspaceLayoutData
    }

    /// `ids`, or nil when there are more than `maxRememberedIDs`.
    public static func capped(_ ids: [AssetID]) -> [AssetID]? {
        ids.count <= maxRememberedIDs ? ids : nil
    }

    private enum CodingKeys: String, CodingKey {
        case id, projectPath, projectBookmark, frame, isMiniaturized, isFullScreen
        case sidebarVisible, inspectorVisible, inspectorMode, gridCellWidth
        case sidebarSelection, filter, sort, scrollAnchor, selection
        case viewerAssetID, viewerRestriction, workspaceLayoutData
    }

    /// Tolerant: only the window's identity, project and frame are required.
    /// Everything else falls back to its default, and a value that no longer
    /// decodes — a filter from a later build, say — costs that value, not the
    /// window.
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let selection = (try? c.decodeIfPresent([AssetID].self, forKey: .selection)) ?? []
        let restriction = try? c.decodeIfPresent([AssetID].self, forKey: .viewerRestriction)
        self.init(
            id: try c.decode(UUID.self, forKey: .id),
            projectPath: try c.decode(String.self, forKey: .projectPath),
            projectBookmark: try? c.decodeIfPresent(Data.self, forKey: .projectBookmark),
            frame: try c.decode(WindowFrameRect.self, forKey: .frame),
            isMiniaturized: (try? c.decodeIfPresent(Bool.self, forKey: .isMiniaturized)) ?? false,
            isFullScreen: (try? c.decodeIfPresent(Bool.self, forKey: .isFullScreen)) ?? false,
            sidebarVisible: (try? c.decodeIfPresent(Bool.self, forKey: .sidebarVisible)) ?? true,
            inspectorVisible: (try? c.decodeIfPresent(Bool.self, forKey: .inspectorVisible)) ?? false,
            inspectorMode: try? c.decodeIfPresent(String.self, forKey: .inspectorMode),
            gridCellWidth: try? c.decodeIfPresent(Double.self, forKey: .gridCellWidth),
            sidebarSelection: Self.decodeRows(c) ?? [.allMedia],
            filter: (try? c.decodeIfPresent(GridFilter.self, forKey: .filter)) ?? GridFilter.none,
            sort: (try? c.decodeIfPresent(GridSort.self, forKey: .sort)) ?? .captureDate(ascending: true),
            scrollAnchor: try? c.decodeIfPresent(AssetID.self, forKey: .scrollAnchor),
            selection: selection,
            viewerAssetID: try? c.decodeIfPresent(AssetID.self, forKey: .viewerAssetID),
            viewerRestriction: restriction,
            workspaceLayoutData: try? c.decodeIfPresent(Data.self, forKey: .workspaceLayoutData)
        )
    }

    /// Row by row, so one row of a kind this build does not know drops that
    /// row and keeps the others.
    private static func decodeRows(_ c: KeyedDecodingContainer<CodingKeys>) -> [SidebarSnapshotRow]? {
        guard let lossy = try? c.decodeIfPresent([Lossy<SidebarSnapshotRow>].self, forKey: .sidebarSelection)
        else { return nil }
        let rows = lossy.compactMap(\.value)
        return rows.isEmpty ? nil : rows
    }
}

/// Every open library window, front to back.
public struct SessionSnapshot: Codable, Sendable, Equatable {
    /// The format this build writes, and the only one it reads.
    public static let currentSchemaVersion = 1

    public var schemaVersion: Int = SessionSnapshot.currentSchemaVersion
    /// Front-to-back Z-order: index 0 was frontmost.
    public var windows: [WindowSnapshot]
    /// The window that was key (or last key), as an index into `windows`.
    public var activeWindowIndex: Int?

    public init(windows: [WindowSnapshot], activeWindowIndex: Int? = nil) {
        self.windows = windows
        self.activeWindowIndex = activeWindowIndex
    }

    private enum CodingKeys: String, CodingKey {
        case schemaVersion, windows, activeWindowIndex
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let version = try c.decode(Int.self, forKey: .schemaVersion)
        guard version == Self.currentSchemaVersion else {
            throw DecodingError.dataCorruptedError(
                forKey: .schemaVersion, in: c,
                debugDescription: "Unsupported session schema version \(version)"
            )
        }
        schemaVersion = version
        // A window that does not decode is one window lost, not the session.
        let lossy = try c.decode([Lossy<WindowSnapshot>].self, forKey: .windows)
        windows = lossy.compactMap(\.value)
        let active = try? c.decodeIfPresent(Int.self, forKey: .activeWindowIndex)
        // An index that pointed at a dropped window points at nothing now.
        activeWindowIndex = lossy.count == windows.count ? active : nil
    }

    /// The index `activeWindowIndex` names, when it names one.
    public var validActiveWindowIndex: Int? {
        guard let index = activeWindowIndex, windows.indices.contains(index) else { return nil }
        return index
    }
}

/// Decodes a value or nothing, so one bad element does not fail its array.
private struct Lossy<Value: Decodable>: Decodable {
    let value: Value?

    init(from decoder: any Decoder) throws {
        value = try? Value(from: decoder)
    }
}

/// Reads and writes `session.json`.
///
/// Every failure to read is "no session": the launch falls back to opening
/// the last project, and nothing about a damaged file may stop the app
/// coming up.
public struct SessionSnapshotStore: Sendable {
    public static let fileName = "session.json"

    public let url: URL

    public init(url: URL) {
        self.url = url
    }

    /// `session.json` in `directory` — the library's own folder, per flavour.
    public init(directory: URL) {
        self.url = directory.appending(path: Self.fileName, directoryHint: .notDirectory)
    }

    /// The saved session, or nil when there is none, it cannot be read, it is
    /// not JSON of this shape, or it is from a schema this build does not know.
    public func load() -> SessionSnapshot? {
        guard let data = try? Data(contentsOf: url) else { return nil }
        return try? JSONDecoder().decode(SessionSnapshot.self, from: data)
    }

    /// Replaces the file atomically, creating its folder if need be.
    public func save(_ snapshot: SessionSnapshot) throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        let data = try encoder.encode(snapshot)
        try FileManager.default.createDirectory(
            at: url.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        try data.write(to: url, options: .atomic)
    }

    /// Forgets the session. A file that is already gone is not an error.
    public func clear() throws {
        do {
            try FileManager.default.removeItem(at: url)
        } catch CocoaError.fileNoSuchFile {
            return
        }
    }
}
