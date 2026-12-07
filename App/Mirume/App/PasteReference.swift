import AppKit

/// ⌘V while the Edit face is up: the picture on the clipboard becomes Match a
/// Look's reference for the photo being edited (docs/MATCH-LOOK-PLAN.md).
///
/// A responder-chain action (never a global key equivalent) so text fields take
/// ⌘V first, and only unhandled Paste reaches the app delegate.
extension AppDelegate: NSMenuItemValidation {
    @objc func paste(_ sender: Any?) {
        guard let develop = pasteTarget else {
            NSSound.beep()
            return
        }
        develop.pasteReference()
    }

    func validateMenuItem(_ menuItem: NSMenuItem) -> Bool {
        guard menuItem.action == #selector(paste(_:)) else { return true }
        return pasteTarget != nil
    }

    private var pasteTarget: DevelopModel? {
        guard launch.commands.libraryWindowIsKey, let develop = launch.commands.develop,
              develop.canPasteReference else { return nil }
        return develop
    }
}
