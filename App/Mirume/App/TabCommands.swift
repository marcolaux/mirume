import AppKit
import MirumeDevelop
import SwiftUI

// The tab commands (docs/TABS-AND-SPLITS-PLAN.md §4.3). All of them read the
// key window's workspace through `CommandSource`, like every other menu
// command, and grey out when a secondary window is in front.

/// `File ▸ New Tab` and `Reopen Closed Tab`.
struct NewTabCommands: View {
    let commands: CommandSource
    private var workspace: WorkspaceController? { commands.workspace }

    var body: some View {
        Button("New Tab") {
            let controller = commands.activeKeyController
            controller?.workspace?.openNewTab()
        }
            .keyboardShortcut("t", modifiers: .command)
            .disabled(workspace == nil || !commands.libraryWindowIsKey)
        Button("Reopen Closed Tab") {
            commands.activeKeyController?.workspace?.reopenClosedTab()
        }
            .keyboardShortcut("t", modifiers: [.command, .shift])
            .disabled((workspace?.closedTabsHistory.isEmpty ?? true) || !commands.libraryWindowIsKey)
    }
}

/// `File ▸ Close Tab` and `Close Window`.
///
/// They sit in the group that replaces `.saveItem`, which is also where the
/// stock Close item lives, so `⌘W` has exactly one owner. In any other window
/// (Settings, Activity, Keyboard Shortcuts) the first item is plain Close and
/// closes that window, as `⌘W` did before.
struct CloseTabCommands: View {
    let commands: CommandSource

    var body: some View {
        Button(commands.libraryWindowIsKey && commands.workspace != nil
            ? String(localized: "Close Tab")
            : String(localized: "Close")) {
            closeTab()
        }
        .keyboardShortcut("w", modifiers: .command)

        Button("Close Window") {
            (commands.keyController?.window ?? NSApp.keyWindow)?.performClose(nil)
        }
        .keyboardShortcut("w", modifiers: [.command, .shift])
    }

    private func closeTab() {
        guard let controller = commands.activeKeyController else {
            NSApp.keyWindow?.performClose(nil)
            return
        }
        guard let workspace = controller.workspace else {
            controller.window?.performClose(nil)
            return
        }
        // A sheet is asking something about what is behind it; closing the tab
        // under it would take the question's subject away.
        guard controller.window?.attachedSheet == nil else {
            NSSound.beep()
            return
        }
        // The window's last tab closes the window (`onCloseWindow`).
        workspace.closeTab(workspace.activeTab.id)
    }
}

/// `View ▸ Always Show Tab Bar` (D1). Off, the strip hides while the window
/// has a single tab.
struct TabBarVisibilityCommand: View {
    let commands: CommandSource
    @AppStorage(AppSettings.Key.alwaysShowTabBar) private var alwaysShowTabBar = false

    var body: some View {
        Toggle("Always Show Tab Bar", isOn: $alwaysShowTabBar)
            .disabled(!commands.libraryWindowIsKey)
    }
}

/// `View ▸ Enter / Exit Full-Window Focus` (⇧F, §3.5): the active tab's
/// viewer lifted out of its pane over the whole window, or put back.
///
/// The one menu key in this app without ⌘. A key equivalent is matched before
/// the responder chain, so it would take a capital F from every text field in
/// the window — and with the viewer in a pane the toolbar's filename search,
/// the sidebar's filter and the inspector's fields are all live beside it. So
/// the item is off while text has the keyboard, and if a field took the keys
/// in the moment before the menu heard about it, the F goes on to the field
/// rather than being eaten.
struct FocusModeCommand: View {
    let commands: CommandSource
    private var workspace: WorkspaceController? { commands.workspace }

    var body: some View {
        Button(workspace?.focusedOverlayTabID != nil
            ? String(localized: "Exit Full-Window Focus")
            : String(localized: "Enter Full-Window Focus")) {
            if let text = NSApp.keyWindow?.firstResponder as? NSTextView, text.isEditable {
                text.insertText("F", replacementRange: text.selectedRange())
                return
            }
            workspace?.toggleFocusMode()
        }
        .keyboardShortcut("f", modifiers: .shift)
        .disabled(
            workspace?.canToggleFocusMode != true
                || !commands.libraryWindowIsKey
                || commands.isEditingText
        )
    }
}

/// `View ▸ Link Full View to Grid` (⌥⌘L): the focused full-view pane follows
/// the grid pane beside it — a click there opens the photo here — or lets go.
/// From a focused grid it acts on the full view linked to it, or the only
/// one that could be.
struct LinkFullViewCommand: View {
    let commands: CommandSource
    private var workspace: WorkspaceController? { commands.workspace }

    private var target: TabID? { workspace?.linkCommandTarget }

    var body: some View {
        Button(target.flatMap { workspace?.linkedGrid(forViewer: $0) } != nil
            ? String(localized: "Unlink Full View from Grid")
            : String(localized: "Link Full View to Grid")) {
            workspace?.toggleLink()
        }
        .keyboardShortcut("l", modifiers: [.option, .command])
        .disabled(target == nil || !commands.libraryWindowIsKey)
    }
}

/// `View ▸ Split Right`, `Split Down` and `Focus Pane …` (§4.3).
struct SplitCommands: View {
    let commands: CommandSource
    private var workspace: WorkspaceController? { commands.workspace }

    private var cannotSplit: Bool {
        workspace == nil || !commands.libraryWindowIsKey
    }

    private var cannotMoveFocus: Bool {
        (workspace?.tree.leafCount ?? 0) <= 1 || !commands.libraryWindowIsKey
    }

    var body: some View {
        Button("Split Right") { workspace?.splitActiveTab(direction: .right) }
            .keyboardShortcut("\\", modifiers: .command)
            .disabled(cannotSplit)
        Button("Split Down") { workspace?.splitActiveTab(direction: .bottom) }
            .keyboardShortcut("\\", modifiers: [.command, .shift])
            .disabled(cannotSplit)
        Divider()
        Button("Focus Pane Left") { commands.focusAdjacentPane?(.left) }
            .keyboardShortcut(.leftArrow, modifiers: [.option, .command])
            .disabled(cannotMoveFocus)
        Button("Focus Pane Right") { commands.focusAdjacentPane?(.right) }
            .keyboardShortcut(.rightArrow, modifiers: [.option, .command])
            .disabled(cannotMoveFocus)
        Button("Focus Pane Up") { commands.focusAdjacentPane?(.up) }
            .keyboardShortcut(.upArrow, modifiers: [.option, .command])
            .disabled(cannotMoveFocus)
        Button("Focus Pane Down") { commands.focusAdjacentPane?(.down) }
            .keyboardShortcut(.downArrow, modifiers: [.option, .command])
            .disabled(cannotMoveFocus)
    }
}

/// `Window ▸ Show Next Tab`, `Show Previous Tab` and `Select Tab`.
struct TabNavigationCommands: View {
    let commands: CommandSource
    private var workspace: WorkspaceController? { commands.workspace }

    private var hasSeveralTabs: Bool {
        (workspace?.tree.activeLeaf.tabIDs.count ?? 0) > 1
    }

    var body: some View {
        Button("Show Next Tab") { workspace?.selectNextTab() }
            .keyboardShortcut(.tab, modifiers: .control)
            .disabled(!hasSeveralTabs || !commands.libraryWindowIsKey)
        Button("Show Previous Tab") { workspace?.selectPreviousTab() }
            .keyboardShortcut(.tab, modifiers: [.control, .shift])
            .disabled(!hasSeveralTabs || !commands.libraryWindowIsKey)
        Menu("Select Tab") {
            ForEach(1...8, id: \.self) { number in
                Button("Select Tab \(number)") { workspace?.selectTab(atShortcutNumber: number) }
                    .keyboardShortcut(KeyEquivalent(Character("\(number)")), modifiers: .command)
                    .disabled(workspace == nil || !commands.libraryWindowIsKey)
            }
            Button("Select Last Tab") { workspace?.selectTab(atShortcutNumber: 9) }
                .keyboardShortcut("9", modifiers: .command)
                .disabled(workspace == nil || !commands.libraryWindowIsKey)
        }
    }
}
