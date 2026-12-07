import MirumeDevelop
import SwiftUI

/// `View ▸ Compare Before/After`, the menu's way into what `Y` does in the
/// viewer.
///
/// In its own file rather than in `MirumeApp.swift`, for the same reason
/// as `CopyCommands`: one line at the call site is a smaller merge than a
/// shared file in a worktree three sessions commit into.
///
/// The menu carries ⌘Y, not the bare `Y` the viewer answers to. A menu key
/// equivalent is matched before the responder chain ever runs, so a bare
/// letter here would take `Y` away from every text field in the app — the
/// note editor sits over the very picture compare belongs to. `Y` stays the
/// key; ⌘Y is the menu's way in, exactly as ⌘I is for the panel the bare `I`
/// opens.
///
/// The title names what clicking does next, the `Show Info` precedent: the
/// cycle is off → split → wipe → off, and the item says which step is coming,
/// so it can both start compare and end it. The viewer's segmented pill is
/// the mode-by-name control; this and `Y` share the cycle.
struct CompareCommands: View {
    let commands: CommandSource
    private var develop: DevelopModel? { commands.develop }

    var body: some View {
        Button(nextTitle) { develop?.cycleCompare() }
            .keyboardShortcut("y", modifiers: .command)
            // Disabled exactly when the cycle would do nothing, which
            // `cycleCompare` itself guards: no compare available, and none
            // on screen to end.
            .disabled((!(develop?.canCompare ?? false) && (develop?.compareMode ?? .off) == .off)
                      || !commands.libraryWindowIsKey)
    }

    private var nextTitle: LocalizedStringKey {
        guard let develop else { return "Compare Before/After" }
        switch develop.compareMode {
        case .off:
            return "Compare Before/After"
        case .split:
            // Compare can outlive the edit that earned it — undo back to an
            // identity recipe — and there the cycle's only move is off.
            return develop.canCompare ? "Compare as Wipe" : "Turn Off Compare"
        case .wipe:
            return "Turn Off Compare"
        }
    }
}