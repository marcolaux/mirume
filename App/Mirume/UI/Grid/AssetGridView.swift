import MirumeCore
import MirumeDB
import MirumeDevelop
import SwiftUI

/// What Delete and the grid's bin items do, handed in by the window.
struct GridBinCommands {
    /// Mirume's bin is the scope on screen.
    var inLocalBin = false
    /// Delete can bin something here. False on a card and in the Immich bin,
    /// where `LibraryProjectModel.requestDelete` only beeps — so the context menu
    /// leaves "Move to Bin…" out rather than offering a command that does
    /// nothing.
    var canDelete = true
    /// Asked when the context menu opens: Delete would send every selected
    /// item to the Immich bin, so the Immich group's own "Move to Immich
    /// Bin…" would be the same command twice. A closure so the selection is
    /// only walked when a menu opens, not on every pass of the window.
    var deleteIsImmichBin: () -> Bool = { false }
    var delete: () -> Void = {}
    var putBack: () -> Void = {}
    var moveToTrash: () -> Void = {}
}

/// A way to call *into* the grid, for the one control that drives it rather
/// than reading it.
@MainActor
final class GridScrubber {
    var scrub: ((Double) -> Void)?
}

/// `NSCollectionView`, not `LazyVGrid`.
///
/// LazyVGrid does not recycle its views: at ten thousand items it builds ten
/// thousand of them and the scroll stutters long before the thumbnails are the
/// bottleneck. Everything that makes this grid fast — view recycling, reloads
/// that ask only about what is on screen, prefetch *and cancellation* — lives
/// on the AppKit side.
struct AssetGridView: NSViewControllerRepresentable {
    /// Built off the main actor by the model; see `GridContents`.
    let contents: GridContents
    /// Changes exactly when `contents` does, so the controller can skip the
    /// comparison of two long arrays on every pass.
    let itemsVersion: Int
    let provider: ThumbnailProvider
    /// The tab whose grid this is.
    let ownerID: TabID
    @Binding var selection: Set<AssetID>
    let cellWidth: Double
    /// Items somebody has written a note about, for the second badge.
    let notedIDs: Set<AssetID>
    /// Card files already safe in the library, marked while looking at the card.
    let importedFiles: Set<FileID>
    /// Tiles showing an edit, and its recipe hash: a changed hash redraws the tile.
    var editedTiles: [AssetID: String] = [:]
    /// Ratings just pressed that the library has not answered with yet.
    let ratingOverrides: [AssetID: Rating]
    let scrollTarget: AssetID?
    let scrollPlacement: LibraryProjectModel.ScrollPlacement
    /// True while the date axis is up, so the system scroller stands down.
    let showsTimeline: Bool
    let onAnchorChange: (AssetID?) -> Void
    let onPrefetch: ([AssetID]) -> Void
    let onOpen: (AssetID) -> Void
    /// Context menu ▸ Open in New Window: the item and the selection.
    let onOpenInNewWindow: (AssetID, Set<AssetID>) -> Void
    /// Context menu ▸ Open in New Tab, and a middle click: the same.
    let onOpenInNewTab: (AssetID, Set<AssetID>) -> Void
    /// Where each tab's grid stood, and what this one shows — see
    /// `GridPlaceStore`.
    let places: GridPlaceStore
    let rows: Set<SidebarRow>
    /// The height of the bars lying over the top of the grid.
    var overlaidTopHeight: CGFloat = 0
    let onToggleInspector: () -> Void
    /// `E`: the inspector's Edit face, and back.
    var onToggleEdit: () -> Void = {}
    /// `T` on a single selection: write a note on that frame.
    let onWriteNote: (AssetID) -> Void
    /// `0`–`5`: this rating on everything selected.
    let onRate: (Rating, Set<AssetID>) -> Void
    /// Context menu ▸ Color Label.
    var onSetColorLabel: (ColorLabel?, Set<AssetID>) -> Void = { _, _ in }
    /// ⌘C, or the context menu: copy the selected media.
    let onCopyMedia: (Set<AssetID>) -> Void
    /// The date axis's inputs, reported as the grid scrolls and relays out.
    let onTimeline: ([TimelineDay], ClosedRange<Double>) -> Void
    /// Handed the controller so the axis can scrub it. A box rather than a
    /// closure parameter because the call goes the other way: SwiftUI holds
    /// this and the representable fills it in.
    let scrubber: GridScrubber
    /// True while a note is being typed, so the grid's bare-letter keys and
    /// its Delete stand down.
    let isEditingText: Bool
    /// Context menu ▸ Remove from Library…, not Delete (that bins).
    let onRemove: () -> Void
    let onRevealInFinder: () -> Void
    let onCreateVirtualCopy: () -> Void
    let onScrollTargetConsumed: () -> Void
    /// The album context menu's state; see `GridAlbumCommands`.
    let albumCommands: GridAlbumCommands
    /// The Immich album ids are the server's; the model resolves them to
    /// records.
    let onAddToAlbum: (String) -> Void
    let onRemoveFromAlbum: (String) -> Void
    /// Asks for a name and creates the album with the selection in it.
    let onNewAlbum: () -> Void
    /// The local album ids are the library's own.
    let onAddToLocalAlbum: (AlbumID) -> Void
    let onRemoveFromLocalAlbum: (AlbumID) -> Void
    /// Asks for a name and creates a library album with the selection in it.
    let onNewLocalAlbum: () -> Void
    /// Move to Bin — the model presents the confirmation. Restore is its
    /// inverse, in the bin's own scope.
    let onMoveToBin: () -> Void
    let onRestoreFromBin: () -> Void
    /// The viewer is over the grid: its geometry freezes until it closes.
    var isCovered = false
    /// The grid's pane is the focused one. A grid in another split pane
    /// never takes the window's keys on its own.
    var isActivePane = true
    /// Delete and the two bins' commands; see `GridBinCommands`.
    var binCommands = GridBinCommands()

    func makeNSViewController(context: Context) -> AssetGridController {
        let controller = AssetGridController(
            provider: provider, ownerID: ownerID,
            place: places.anchor(for: ownerID, showing: rows)
        )
        controller.onSelectionChange = { selection = $0 }
        controller.onOpen = onOpen
        controller.onOpenInNewWindow = onOpenInNewWindow
        controller.onOpenInNewTab = onOpenInNewTab
        controller.onRemove = onRemove
        controller.onRevealInFinder = onRevealInFinder
        controller.onCreateVirtualCopy = onCreateVirtualCopy
        controller.onAddToAlbum = onAddToAlbum
        controller.onRemoveFromAlbum = onRemoveFromAlbum
        controller.onNewAlbum = onNewAlbum
        controller.onAddToLocalAlbum = onAddToLocalAlbum
        controller.onRemoveFromLocalAlbum = onRemoveFromLocalAlbum
        controller.onNewLocalAlbum = onNewLocalAlbum
        controller.onMoveToBin = onMoveToBin
        controller.onRestoreFromBin = onRestoreFromBin
        controller.albumCommands = albumCommands
        controller.binCommands = binCommands
        controller.onAnchorChange = onAnchorChange
        controller.onPrefetch = onPrefetch
        controller.onToggleInspector = onToggleInspector
        controller.onToggleEdit = onToggleEdit
        controller.onWriteNote = onWriteNote
        controller.onRate = onRate
        controller.onSetColorLabel = onSetColorLabel
        controller.onCopyMedia = onCopyMedia
        controller.onTimeline = onTimeline
        controller.isActivePane = isActivePane
        scrubber.scrub = { [weak controller] in controller?.scrub(to: $0) }
        return controller
    }

    func updateNSViewController(_ controller: AssetGridController, context: Context) {
        controller.onSelectionChange = { selection = $0 }
        controller.onOpen = onOpen
        controller.onOpenInNewWindow = onOpenInNewWindow
        controller.onOpenInNewTab = onOpenInNewTab
        controller.onRemove = onRemove
        controller.onRevealInFinder = onRevealInFinder
        controller.onCreateVirtualCopy = onCreateVirtualCopy
        controller.onAddToAlbum = onAddToAlbum
        controller.onRemoveFromAlbum = onRemoveFromAlbum
        controller.onNewAlbum = onNewAlbum
        controller.onAddToLocalAlbum = onAddToLocalAlbum
        controller.onRemoveFromLocalAlbum = onRemoveFromLocalAlbum
        controller.onNewLocalAlbum = onNewLocalAlbum
        controller.onMoveToBin = onMoveToBin
        controller.onRestoreFromBin = onRestoreFromBin
        controller.albumCommands = albumCommands
        controller.binCommands = binCommands
        controller.onAnchorChange = onAnchorChange
        controller.onPrefetch = onPrefetch
        controller.onToggleInspector = onToggleInspector
        controller.onToggleEdit = onToggleEdit
        controller.onWriteNote = onWriteNote
        controller.onRate = onRate
        controller.onSetColorLabel = onSetColorLabel
        controller.onCopyMedia = onCopyMedia
        controller.onTimeline = onTimeline
        scrubber.scrub = { [weak controller] in controller?.scrub(to: $0) }
        // Before `update`, which would otherwise apply the insets of a pane
        // the viewer is covering until it isn't.
        controller.setCovered(isCovered)
        controller.isActivePane = isActivePane
        controller.onPlaceChange = { [places, ownerID, rows] in places.record($0, for: ownerID, showing: rows) }
        controller.setOverlaidTopHeight(overlaidTopHeight)
        controller.update(
            contents: contents, version: itemsVersion, cellWidth: cellWidth,
            selection: selection,
            isEditingText: isEditingText,
            notedIDs: notedIDs,
            importedFiles: importedFiles,
            editedTiles: editedTiles,
            ratingOverrides: ratingOverrides,
            showsTimeline: showsTimeline
        )
        if let scrollTarget {
            controller.scroll(to: scrollTarget, placement: scrollPlacement)
            // Consumed after this pass, not during it: clearing observable
            // state from inside `updateNSViewController` is a mutation during
            // view update, which SwiftUI flags and answers with another pass.
            let consume = onScrollTargetConsumed
            Task { @MainActor in consume() }
        }
    }
}
