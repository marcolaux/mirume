import Foundation
import MirumeCore

// What a tab strip says about each tab (docs/TABS-AND-SPLITS-PLAN.md §4.1).
// Pure: the app resolves names and passes localized `Labels`; the rules for
// titles, icons, badges and folder disambiguation are here where `swift test`
// reaches them.

/// One selected sidebar row, with its name already resolved.
public enum TabScopeDescriptor: Equatable, Hashable, Sendable {
    case allMedia
    case root(name: String)
    /// `relativePath` is relative to its root, `/`-separated.
    case folder(relativePath: String, rootName: String?)
    case album(name: String)
    case immichAlbum(name: String)
    case camera(String)
    case unknownCamera
    case missing
    case card(name: String)
    /// The import session; the app passes its localized name.
    case importSession(name: String)
    case localBin
    case immichBin
}

/// As much of a tab's filter as its title can show.
public struct TabFilterSummary: Equatable, Sendable {
    /// The "at least this many stars" filter.
    public var ratingStars: Int?
    public var isUnrated: Bool
    public var isRejected: Bool
    /// Kinds, tags, filename search and the like: shown as a filter glyph.
    public var hasOtherFilters: Bool

    public init(
        ratingStars: Int? = nil, isUnrated: Bool = false, isRejected: Bool = false, hasOtherFilters: Bool = false
    ) {
        self.ratingStars = ratingStars
        self.isUnrated = isUnrated
        self.isRejected = isRejected
        self.hasOtherFilters = hasOtherFilters
    }

    public var hasActiveFilter: Bool {
        (ratingStars ?? 0) > 0 || isUnrated || isRejected || hasOtherFilters
    }

    /// The short text for the rating filter, such as `★4+`. Nil when there is
    /// no rating filter, even if other filters are on.
    public func compactBadge(labels: TabTitleFormatter.Labels = .init()) -> String? {
        if isRejected { return labels.rejected }
        if isUnrated { return labels.unrated }
        if let ratingStars, ratingStars > 0 { return "★\(ratingStars)+" }
        return nil
    }
}

/// The asset a tab's open viewer is showing.
public struct TabViewerDescriptor: Equatable, Sendable {
    public var filename: String
    public var mediaKind: MediaKind
    public var isEdited: Bool

    public init(filename: String, mediaKind: MediaKind, isEdited: Bool = false) {
        self.filename = filename
        self.mediaKind = mediaKind
        self.isEdited = isEdited
    }
}

public struct TabTitleInput: Equatable, Sendable {
    public var id: TabID
    /// The first is the primary scope, which names the tab, so the caller
    /// passes a stable order. Empty means All Media.
    public var scopes: [TabScopeDescriptor]
    public var filter: TabFilterSummary
    /// Nil while the tab shows its grid.
    public var viewer: TabViewerDescriptor?

    public init(
        id: TabID,
        scopes: [TabScopeDescriptor] = [],
        filter: TabFilterSummary = TabFilterSummary(),
        viewer: TabViewerDescriptor? = nil
    ) {
        self.id = id
        self.scopes = scopes
        self.filter = filter
        self.viewer = viewer
    }
}

public struct TabTitlePresentation: Equatable, Sendable {
    public var title: String
    public var systemImage: String
    /// Drawn beside the title, not part of it.
    public var filterBadge: String?
    public var hasActiveFilter: Bool
    public var isEdited: Bool
    public var tooltip: String

    public init(
        title: String,
        systemImage: String,
        filterBadge: String? = nil,
        hasActiveFilter: Bool = false,
        isEdited: Bool = false,
        tooltip: String
    ) {
        self.title = title
        self.systemImage = systemImage
        self.filterBadge = filterBadge
        self.hasActiveFilter = hasActiveFilter
        self.isEdited = isEdited
        self.tooltip = tooltip
    }
}

public enum TabTitleFormatter {
    /// The words the formatter supplies itself. English by default; the app
    /// passes its localized strings.
    public struct Labels: Equatable, Sendable {
        public var allMedia: String
        public var unknownCamera: String
        public var missingFiles: String
        public var localBin: String
        public var immichBin: String
        public var unrated: String
        public var rejected: String

        public init(
            allMedia: String = "All Media",
            unknownCamera: String = "Unknown Camera",
            missingFiles: String = "Missing Files",
            localBin: String = "Bin",
            immichBin: String = "Immich Bin",
            unrated: String = "Unrated",
            rejected: String = "Rejected"
        ) {
            self.allMedia = allMedia
            self.unknownCamera = unknownCamera
            self.missingFiles = missingFiles
            self.localBin = localBin
            self.immichBin = immichBin
            self.unrated = unrated
            self.rejected = rejected
        }
    }

    /// Every open tab at once, since a folder's title depends on what the
    /// other tabs are called.
    public static func format(
        tabs: [TabTitleInput], labels: Labels = .init()
    ) -> [TabID: TabTitlePresentation] {
        let ambiguous = ambiguousFolderNames(in: tabs)
        var presentations: [TabID: TabTitlePresentation] = [:]
        for tab in tabs {
            presentations[tab.id] = presentation(of: tab, ambiguousFolderNames: ambiguous, labels: labels)
        }
        return presentations
    }

    /// One tab among `siblingTabs`, which may include the tab itself.
    public static func format(
        _ tab: TabTitleInput, siblingTabs: [TabTitleInput] = [], labels: Labels = .init()
    ) -> TabTitlePresentation {
        let all = siblingTabs.filter { $0.id != tab.id } + [tab]
        return presentation(of: tab, ambiguousFolderNames: ambiguousFolderNames(in: all), labels: labels)
    }

    private static func presentation(
        of tab: TabTitleInput, ambiguousFolderNames: Set<String>, labels: Labels
    ) -> TabTitlePresentation {
        if let viewer = tab.viewer {
            return TabTitlePresentation(
                title: viewer.filename,
                systemImage: systemImage(for: viewer.mediaKind),
                isEdited: viewer.isEdited,
                tooltip: viewer.filename
            )
        }

        let primary = tab.scopes.first ?? .allMedia
        var title = name(of: primary, ambiguousFolderNames: ambiguousFolderNames, labels: labels)
        if tab.scopes.count > 1 { title += " + \(tab.scopes.count - 1)" }

        let scopes = tab.scopes.isEmpty ? [primary] : tab.scopes
        return TabTitlePresentation(
            title: title,
            systemImage: systemImage(for: primary),
            filterBadge: tab.filter.compactBadge(labels: labels),
            hasActiveFilter: tab.filter.hasActiveFilter,
            tooltip: scopes.map { fullName(of: $0, labels: labels) }.joined(separator: ", ")
        )
    }

    /// The folder names that two or more *different* folders among the grid
    /// tabs' primary scopes go by — `ScopeChipRow`'s rule, across tabs. Two
    /// tabs on one folder do not count: a parent would tell them no further
    /// apart.
    private static func ambiguousFolderNames(in tabs: [TabTitleInput]) -> Set<String> {
        var foldersByName: [String: Set<TabScopeDescriptor>] = [:]
        for tab in tabs where tab.viewer == nil {
            guard let primary = tab.scopes.first, case .folder(let path, let rootName) = primary else { continue }
            let last = components(of: path).last ?? rootName ?? path
            foldersByName[last, default: []].insert(primary)
        }
        return Set(foldersByName.filter { $0.value.count > 1 }.keys)
    }

    private static func components(of path: String) -> [String] {
        path.split(separator: "/").map(String.init)
    }

    private static func name(
        of scope: TabScopeDescriptor, ambiguousFolderNames: Set<String>, labels: Labels
    ) -> String {
        guard case .folder(let path, let rootName) = scope else { return fullName(of: scope, labels: labels) }
        let parts = components(of: path)
        // An empty path is the root itself, which has no parent to add.
        guard let last = parts.last else { return rootName ?? path }
        guard ambiguousFolderNames.contains(last) else { return last }
        let parent = parts.count >= 2 ? parts[parts.count - 2] : rootName
        return parent.map { "\($0)/\(last)" } ?? last
    }

    /// The scope's name with nothing shortened: a folder's whole relative path.
    private static func fullName(of scope: TabScopeDescriptor, labels: Labels) -> String {
        switch scope {
        case .allMedia: return labels.allMedia
        case .root(let name), .album(let name), .immichAlbum(let name), .camera(let name), .card(let name),
             .importSession(let name):
            return name
        case .folder(let path, let rootName): return path.isEmpty ? rootName ?? path : path
        case .unknownCamera: return labels.unknownCamera
        case .missing: return labels.missingFiles
        case .localBin: return labels.localBin
        case .immichBin: return labels.immichBin
        }
    }

    private static func systemImage(for scope: TabScopeDescriptor) -> String {
        switch scope {
        case .allMedia: return "square.grid.2x2"
        case .root, .folder: return "folder"
        case .album, .immichAlbum: return "rectangle.stack"
        case .camera: return "camera"
        case .unknownCamera: return "camera.badge.ellipsis"
        case .missing: return "exclamationmark.triangle.fill"
        case .card: return "sdcard"
        case .importSession: return "tray.and.arrow.down"
        case .localBin, .immichBin: return "trash"
        }
    }

    private static func systemImage(for kind: MediaKind) -> String {
        switch kind {
        case .raw: return "camera.aperture"
        case .video: return "film"
        case .photo, .companion, .unsupported: return "photo"
        }
    }
}
