import MirumeCore
import MirumeDB

/// What the sidebar can have selected.
///
/// One flat identity for every row in every section, because the selection is
/// one set: union within a section, intersect across sections. `All Media` is
/// not a special mode — it is the row that adds no constraint, which is why the
/// empty query and "All Media selected" are the same thing.
enum SidebarRow: Hashable {
    case allMedia
    case root(RootID)
    case folder(FolderScope)
    case camera(String)
    case unknownCamera
    /// Files observed gone while their volume was mounted.
    ///
    /// The one row that moves the *filter* rather than the scope — "missing" is
    /// a state, not a place. It sits here because it is where a photographer
    /// looks for it, and because `MissingFilter.only` composes with the rest of
    /// the scope, so it narrows a selected folder rather than replacing it.
    case missing
    /// A local album — the app's own, not the server's. Its members resolve
    /// from the library the same way an Immich album's resolve from the
    /// mirror; sections intersect, so it composes with every other scope.
    case album(AlbumID)
    /// A saved Smart View (dynamic query) in the global library.
    case smartAlbum(SmartAlbumID)
    /// An Immich album, by the server's id. Its members are whatever of the
    /// album is on this Mac — a scope like a folder, resolved from the mirror.
    case immichAlbum(String)
    /// The Immich bin: the account's own trashed assets, resolved from the
    /// mirror the same way an album's members are. The one scope trashed
    /// files appear in — every other scope hides them by design.
    case immichBin
    /// A camera card in the slot, browsed outside the project: its files are
    /// the library's, but only an import's copies join a project. Composes
    /// with nothing else, and leaves the selection when the card leaves.
    case card(VolumeID)
    /// The import session: photos and folders dropped on "Import Session",
    /// browsed like a card until an import copies them into the library.
    /// Composes with nothing else, and leaves the selection when cleared.
    case importSession
    /// Mirume's own bin: what Delete took from a local folder, still on
    /// disk until Move to Trash. The one scope binned files appear in.
    case localBin
}

extension SidebarRow {
    var isScopeConstraint: Bool {
        if case .allMedia = self { return false }
        return true
    }
}
