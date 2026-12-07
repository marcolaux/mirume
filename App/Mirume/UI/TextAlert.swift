import AppKit

/// The stock alert with one text field in it: the name of a new or a renamed
/// album, local or Immich (`SidebarView`'s album commands, the grid's
/// "New Album…" in `LibraryDetailView`).
///
/// A question with one answer, asked modally like the app's other alerts —
/// there is nothing worth keeping as view state after it returns.
@MainActor
enum TextAlert {
    /// Returns the entered text, or nil when it was empty or the alert was
    /// cancelled. The caller treats both the same and does nothing.
    static func ask(
        title: String,
        message: String? = nil,
        placeholder: String,
        initial: String = "",
        button: String
    ) -> String? {
        let alert = NSAlert()
        alert.messageText = title
        if let message { alert.informativeText = message }
        alert.addButton(withTitle: button)
        alert.addButton(withTitle: String(localized: "Cancel"))
        let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 260, height: 24))
        field.stringValue = initial
        field.placeholderString = placeholder
        alert.accessoryView = field
        alert.window.initialFirstResponder = field
        guard alert.runModal() == .alertFirstButtonReturn else { return nil }
        let text = field.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        return text.isEmpty ? nil : text
    }
}