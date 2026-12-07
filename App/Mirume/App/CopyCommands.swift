import MirumeCore
import MirumeDB
import SwiftUI

/// `Edit ▸ Copy Filename` and `Edit ▸ Copy Path`.
///
/// In its own file rather than in `MirumeApp.swift`, which another
/// session owns: a new file plus one line at the call site is a smaller ask
/// than a merge in a worktree three sessions commit into.
///
/// Separate from the inspector's `Copy`, which puts the whole metadata panel
/// on the pasteboard. That answers "what do I paste into a shot log"; these
/// answer "what do I paste into a terminal", and one command cannot be both.
struct CopyCommands: View {
    let commands: CommandSource
    private var tab: WorkspaceTabModel? { commands.activeTab }
    private var viewer: ViewerModel? { commands.viewer }

    var body: some View {
        // ⌃⌥⌘C: ⇧⌘C is Copy Adjustments, as in Lightroom and Capture One,
        // and filenames sit beside paths on the next-nearest chord.
        Button(filenameTitle) { copy(.filename) }
            .keyboardShortcut("c", modifiers: [.command, .option, .control])
            .disabled(target.isEmpty || !commands.libraryWindowIsKey)
        // ⌘⌥C, the same as Finder's "Copy as Pathname" — the one muscle
        // memory a photographer already has for this.
        Button(pathTitle) { copy(.path) }
            .keyboardShortcut("c", modifiers: [.command, .option])
            .disabled(target.isEmpty || !commands.libraryWindowIsKey)
    }

    /// The frame in front of you when the viewer is up, the grid's selection
    /// otherwise.
    ///
    /// The distinction is load-bearing. The viewer does not write its position
    /// back to the selection as you arrow — it syncs once, on close — so
    /// reading the selection while it is open would quietly copy the frame you
    /// opened *from*, three hundred frames ago. Wrong text on the pasteboard is
    /// worse than a disabled menu item, because nothing on screen says so.
    private var target: Set<AssetID> {
        // With the app-level source there is no "scene is not publishing a
        // viewer" case any more: `commands.viewer` is nil only before the
        // library is open, which leaves the grid empty and these greyed out
        // anyway. So `viewer` nil simply means library not ready; the isOpen
        // distinction below is the load-bearing half, and keeps its original
        // reasoning.
        guard let viewer else { return [] }
        if viewer.isOpen {
            // No fallback to the selection here either: if the viewer is open
            // and somehow has no frame, there is nothing the user is looking at
            // and the commands should be disabled rather than creative.
            return viewer.currentID.map { [$0] } ?? []
        }
        return tab?.selection ?? []
    }

    /// Counted, the way the grid's context menu words the same commands.
    private var filenameTitle: String {
        let count = target.count
        return count > 1 ? String(localized: "Copy \(count) Filenames") : String(localized: "Copy Filename")
    }

    private var pathTitle: String {
        let count = target.count
        return count > 1 ? String(localized: "Copy \(count) Paths") : String(localized: "Copy Path")
    }

    private func copy(_ field: LibraryProjectModel.CopyField) {
        tab?.copy(field, for: target)
    }
}
