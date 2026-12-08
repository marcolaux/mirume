import Foundation
import MirumeCore

/// What the sidebar has selected: *where* the user is looking.
///
/// Union within a section, intersect across sections — ordinary faceted
/// browsing. Selecting two sources shows both; selecting a source *and* a
/// camera shows their intersection. An empty section places no constraint at
/// all, which is what makes "All Media" simply the query with nothing selected
/// rather than a special case.
public struct GridScope: Sendable, Hashable {
    /// Whole dropped roots.
    public var roots: Set<RootID>
    /// Subtrees within a root, from the expandable folder tree.
    public var folders: Set<FolderScope>
    /// Camera bodies, by model — the label the user actually chose against.
    public var cameraModels: Set<String>
    /// Files with no camera model: exports, screenshots, and many cinema-camera
    /// clips, which frequently carry no QuickTime make/model.
    public var includesUnknownCamera: Bool
    /// The project's own membership: the universe every query inside a project
    /// is restricted to. Bound once by the project layer with
    /// `bindMembership(_:)`, and read from the library's `scope_member` table
    /// by every fetch. Nil outside a project.
    public var projectMembership: MembershipScope?
    /// File-level membership, supplied by the layer that resolved it — an
    /// Immich album, which knows files and not versions. A file's virtual
    /// copies come with it.
    ///
    /// Nil means "nothing selected"; an empty set means "something is selected
    /// and it is empty", which must show nothing rather than everything.
    public var collectionMembers: Set<FileID>?
    /// Version-exact membership: a project collection, which can hold a virtual
    /// copy without its original or the other way round.
    ///
    /// Collections live in the project document, not the library, so this
    /// module cannot resolve them itself. Same nil/empty rule as
    /// `collectionMembers`, and both apply when both are set.
    public var collectionAssets: Set<AssetID>?
    /// The local albums being browsed, union within the section. Empty places
    /// no constraint, like `roots`. They live in this database, so the query
    /// reads their members itself and nothing above has to resolve them.
    /// Separate from `collectionMembers` because local albums and Immich albums
    /// are different sidebar sections, and sections intersect: an album browsed
    /// while an Immich album is selected shows what the two share.
    public var albums: Set<AlbumID>
    /// Smart views (smart albums) being browsed, union within the section.
    /// Empty places no constraint. Composes with folders, cameras, and albums.
    public var smartAlbums: Set<SmartAlbumID>
    /// The Immich bin being browsed, when one is: it lifts the visibility
    /// gate's trash half for that account's own files, letting the bin's
    /// `collectionMembers` through where every other scope stays behind the
    /// normal gates. It is a selection, not the universe — the predicates drop
    /// it together with `.collections`, so "All Media" keeps meaning the
    /// library. Nil everywhere else.
    public var immichBin: ImmichBinScope?
    /// Leave out every file on a card volume (`volume.is_card`). The library
    /// model sets it whenever the scope names no root or folder — All Media,
    /// the camera rows — so a mounted card is browsed from its own row and
    /// never mixed into the library (the user, 2026-11-05). A card root's own
    /// badge still counts its files: see `counts(for:)`.
    public var excludesCardVolumes: Bool
    /// Mirume's own bin (`file_bin`): true shows only what is in it,
    /// false — every other scope — leaves it out. A binned file vanishes
    /// everywhere else, the way the Immich bin's members do.
    public var localBin: Bool

    public init(
        roots: Set<RootID> = [],
        folders: Set<FolderScope> = [],
        cameraModels: Set<String> = [],
        includesUnknownCamera: Bool = false,
        projectMembership: MembershipScope? = nil,
        collectionMembers: Set<FileID>? = nil,
        collectionAssets: Set<AssetID>? = nil,
        albums: Set<AlbumID> = [],
        smartAlbums: Set<SmartAlbumID> = [],
        immichBin: ImmichBinScope? = nil,
        excludesCardVolumes: Bool = false,
        localBin: Bool = false
    ) {
        self.roots = roots
        self.folders = folders
        self.cameraModels = cameraModels
        self.includesUnknownCamera = includesUnknownCamera
        self.projectMembership = projectMembership
        self.collectionMembers = collectionMembers
        self.collectionAssets = collectionAssets
        self.albums = albums
        self.smartAlbums = smartAlbums
        self.immichBin = immichBin
        self.excludesCardVolumes = excludesCardVolumes
        self.localBin = localBin
    }

    public static let all = GridScope()

    var hasSourceConstraint: Bool { !roots.isEmpty || !folders.isEmpty }
    var hasCameraConstraint: Bool { !cameraModels.isEmpty || includesUnknownCamera }
}

/// The bin of one Immich account, as the grid's context.
///
/// Set on `GridScope.immichBin` only while the sidebar's Bin row is being
/// browsed, and always paired with `collectionMembers` resolved through
/// `fileIDs(inImmichBin:)` — the bin selects, the members constrain.
public struct ImmichBinScope: Sendable, Hashable {
    public var accountID: String
    /// The account's own user id: Immich's trash is per-owner, so "own" reads
    /// owner as well as account. A partner's trashed asset is not this
    /// account's to restore, and stays out of the bin.
    public var userID: String

    public init(accountID: String, userID: String) {
        self.accountID = accountID
        self.userID = userID
    }
}

/// A subtree of one root, identified by the path prefix its files share.
public struct FolderScope: Sendable, Hashable, Codable {
    public var rootID: RootID
    /// Relative to the root, without a trailing separator. `"100CANON"`.
    public var relativePath: String

    public init(rootID: RootID, relativePath: String) {
        self.rootID = rootID
        self.relativePath = relativePath
    }
}

/// Which subset of the scope: the toolbar's filters.
///
/// Deliberately separate from `GridScope` because they compose differently —
/// filters persist across scope changes, which is precisely why the chip row
/// above the grid has to keep showing them. A silently hidden item is the most
/// common source of "where did my photos go".
public struct GridFilter: Sendable, Hashable, Codable {
    public var rating: RatingFilter
    /// Which kinds to show. Defaults to the displayable ones.
    ///
    /// An empty set means *no* items rather than all of them — deliberately.
    /// Companions (`.xmp` sidecars, Sony XML, `.LRV` proxies, `.THM` posters)
    /// get `file` rows because we read ratings and log gammas out of them, so
    /// an empty set meaning "unconstrained" would quietly put sidecars in the
    /// grid. Same rule as `GridScope.collectionMembers`: empty is an answer,
    /// not the absence of one.
    public var kinds: Set<MediaKind>
    /// Case-insensitive substring of the filename.
    public var filenameSearch: String?
    /// The tags a shown item carries, Any semantics (union, Lightroom's
    /// default): every selected tag counts, and one match is enough. Nil = no
    /// filter; an empty set means *no* items, same rule as `kinds` — the
    /// filter menu never sends an empty selection, but a saved document could.
    public var tags: Set<TagID>?
    /// Color labels to show, Any semantics (union). Nil = no filter; empty = no items.
    public var colorLabels: Set<ColorLabel>?
    /// What to do about files observed gone. Included by default.
    public var missing: MissingFilter

    public init(
        rating: RatingFilter = .any,
        kinds: Set<MediaKind> = [.photo, .raw, .video],
        filenameSearch: String? = nil,
        tags: Set<TagID>? = nil,
        colorLabels: Set<ColorLabel>? = nil,
        missing: MissingFilter = .included
    ) {
        self.rating = rating
        self.kinds = kinds
        self.filenameSearch = filenameSearch
        self.tags = tags
        self.colorLabels = colorLabels
        self.missing = missing
    }

    public static let none = GridFilter()
}

extension GridFilter {
    private enum CodingKeys: String, CodingKey {
        case rating, kinds, filenameSearch, tags, colorLabels, missing
        /// The pre-`MissingFilter` spelling, read so a project document written
        /// by an older build keeps the setting it saved.
        case includesMissing
    }

    /// Decoded field by field, each falling back to its default rather than
    /// failing the whole value.
    ///
    /// A filter is persisted inside the workspace blob, which is restored with
    /// `try?` — so one unreadable or newly added field would cost the user every
    /// tab, split and scroll position rather than one toolbar setting. Defaults
    /// are taken from `.none` rather than restated, so they cannot drift.
    public init(from decoder: any Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        func value<T: Decodable>(_ type: T.Type, _ key: CodingKeys, or fallback: T) -> T {
            ((try? container.decodeIfPresent(type, forKey: key)) ?? nil) ?? fallback
        }

        var result = GridFilter.none
        result.rating = value(RatingFilter.self, .rating, or: result.rating)
        result.kinds = value(Set<MediaKind>.self, .kinds, or: result.kinds)
        result.filenameSearch = (try? container.decodeIfPresent(String.self, forKey: .filenameSearch)) ?? nil
        result.tags = (try? container.decodeIfPresent(Set<TagID>.self, forKey: .tags)) ?? nil
        result.colorLabels = (try? container.decodeIfPresent(Set<ColorLabel>.self, forKey: .colorLabels)) ?? nil
        let legacy = value(Bool.self, .includesMissing, or: true) ? MissingFilter.included : .excluded
        result.missing = value(MissingFilter.self, .missing, or: legacy)
        self = result
    }

    public func encode(to encoder: any Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(rating, forKey: .rating)
        try container.encode(kinds.sorted { $0.rawValue < $1.rawValue }, forKey: .kinds)
        try container.encodeIfPresent(filenameSearch, forKey: .filenameSearch)
        try container.encodeIfPresent(tags?.sorted { $0.rawValue.uuidString < $1.rawValue.uuidString }, forKey: .tags)
        try container.encodeIfPresent(colorLabels?.sorted { $0.rawValue < $1.rawValue }, forKey: .colorLabels)
        try container.encode(missing, forKey: .missing)
    }
}

/// How the query treats files observed gone while their volume was mounted.
public enum MissingFilter: Sendable, Hashable, Codable {
    /// The default. Missing files stay in the grid, badged — hiding them would
    /// make an offline volume look like data loss, and a file the user can see
    /// is a file they can relink.
    case included
    case excluded
    /// **Only** the missing ones: the relink workflow, and what the sidebar's
    /// conditional "Missing files" row selects. Composes with the rest of the
    /// scope, so "the missing files in this folder, from this camera" is a
    /// question the grid can answer.
    case only
}

public enum RatingFilter: Sendable, Hashable, Codable {
    case any
    /// At least this many stars, rejects excluded — a reject is a state of its
    /// own, not a low score, so a rejected five-star shot is not "≥ 3".
    case atLeast(Int)
    case rejected
    /// No stars and not rejected. Distinct from zero stars, which someone chose.
    case unrated
}

public enum GridSort: Sendable, Hashable, Codable {
    /// The default and the point of the app.
    case captureDate(ascending: Bool = true)
    case filename(ascending: Bool = true)
    case size(ascending: Bool = true)
}

public struct GridQuery: Sendable, Hashable {
    public var scope: GridScope
    public var filter: GridFilter
    public var sort: GridSort

    public init(
        scope: GridScope = .all,
        filter: GridFilter = .none,
        sort: GridSort = .captureDate()
    ) {
        self.scope = scope
        self.filter = filter
        self.sort = sort
    }
}

/// One cell's worth of data, joined and ready to render.
public struct GridItem: Sendable, Hashable, Identifiable {
    /// The file and, for a virtual copy, which copy. Everything about the
    /// bytes — thumbnails, metadata, location — is keyed by `fileID`.
    public var id: AssetID
    /// "Copy 1", "Copy 2": the label of a virtual copy. Nil for an original.
    public var copyNumber: Int? = nil

    public var fileID: FileID { id.fileID }
    public var isVirtualCopy: Bool { id.isVirtualCopy }

    /// The original file. Handed to Finder and Resolve on drag-out unchanged.
    ///
    /// Built on access from the two stored halves, not stored itself: the
    /// grid fetch builds an item for every file in scope, and 300,000 `URL`s
    /// cost 1.1 s of it (measured 2026-10-16) for a value only the handful of
    /// items being thumbnailed, opened or dragged ever read.
    public var url: URL {
        URL(filePath: rootPath, directoryHint: .isDirectory)
            .appending(path: relativePath, directoryHint: .notDirectory)
    }
    /// The root's absolute path — one shared string per root across the
    /// whole fetch — and the file's path below it.
    public var rootPath: String
    public var relativePath: String
    public var filename: String
    public var kind: MediaKind
    public var size: Int64

    /// When it was shot, and how sure we are.
    ///
    /// Never nil once the filesystem gave us a modification date, because that
    /// is a close proxy — cameras write mtime at capture, and Finder and rsync
    /// copies preserve it. `isProvisional` says whether EXIF has confirmed it,
    /// which is what lets the grid be correctly ordered seconds after a drop
    /// instead of minutes.
    public var captureDate: CaptureDate?

    public var cameraMake: String?
    public var cameraModel: String?
    public var rating: Rating

    public var pixelWidth: Int?
    public var pixelHeight: Int?
    public var orientation: Int?
    public var durationSeconds: Double?

    /// Observed gone while its volume was mounted. Badged, never dropped.
    public var isMissing: Bool

    /// Everything `ThumbnailStore.fetch` needs, so the grid can ask for tiles
    /// without a second trip to the library.
    public var thumbnailSource: ThumbnailSource

    /// Groups a RAW and its JPEG sibling: root, directory and basename, without
    /// the extension, lowercased. `IMG_0001.CR3` and `IMG_0001.JPG` in one
    /// folder share it; the same names in a different folder do not.
    ///
    /// Derived in SQL so the grouping is consistent and costs nothing —
    /// re-parsing 10,000 paths on every snapshot would not be. The grouping
    /// itself belongs above this layer; this is only the key it groups on.
    ///
    /// Includes the root, which the plan's "basename + directory" leaves
    /// implicit: two roots can hold the same relative directory, and those are
    /// different physical folders that must not pair with each other.
    public var pairKey: String

    /// What Immich says about this file, when it is one of an Immich account's
    /// assets: its `visibility` — `timeline` or `archive` for anything the grid
    /// shows — and whether it is a favourite there. Nil and false otherwise.
    public var immichVisibility: String? = nil
    public var isImmichFavorite: Bool = false

    public var isImmichArchived: Bool { immichVisibility == "archive" }
}

/// Counts for the sidebar badges.
///
/// Each facet is counted with the *other* facets applied but not its own —
/// standard faceted-search behaviour. Counting a source row with the source
/// selection already applied would show that row's own count as the total and
/// every sibling as zero, which is useless for deciding where to click next.
public struct ScopeCounts: Sendable, Hashable {
    /// Matching the full query, both scope and filter.
    public var total: Int
    /// The All Media row: the filter applied, the scope ignored.
    ///
    /// Not the same number as `total` the moment anything is selected, and the
    /// distinction is the whole point — a sidebar that puts `total` next to
    /// All Media shows the selected subfolder's count on the row that is
    /// supposed to be the way out of it.
    ///
    /// Project membership is *kept*: it is the universe a project is, not a
    /// selection within it, so inside a project this counts all of the
    /// project's media rather than all of the library's.
    ///
    /// `missing: .only` is cleared with the scope, since selecting the missing
    /// files is a selection; `missing: .excluded` is honoured, since hiding
    /// them is a filter.
    public var unscoped: Int
    public var byRoot: [RootID: Int]
    public var byCameraModel: [String: Int]
    public var unknownCamera: Int
    /// Drives the conditional "Missing files" row, which is hidden at zero.
    public var missing: Int
}

/// A node of a source's subfolder tree.
///
/// Read from the library, never from the filesystem, so expanding a source
/// costs nothing even when its volume is unmounted.
public struct FolderNode: Sendable, Hashable {
    /// Relative to the root. Empty for the root node itself.
    public var relativePath: String
    /// Last path component, for display.
    public var name: String
    /// Recursive: every matching file at or below this node.
    public var fileCount: Int
    public var children: [FolderNode]
}
