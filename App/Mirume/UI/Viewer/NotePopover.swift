import AppKit
import MirumeCore
import MirumeDB
import SwiftUI

/// A note, written over the picture, without opening the panel.
///
/// The inspector's `NoteEditor` is the place to *read* a note and to work on a
/// long one. This is the place to put a thought down while looking at the
/// frame: one key, type, Return, gone — the sidebar never opens, and the
/// photograph keeps the window.
///
/// A card in the viewer's own chrome layer rather than an `NSPopover`. The
/// system popover would not present from this window at all — the key arrived,
/// the state flipped, nothing appeared — and chasing that was worth less than
/// the thing it would have bought, since a card is what the rest of the
/// viewer's chrome already is: glass over the picture, positioned against the
/// frame rather than against a window edge.
///
/// Return saves and closes, which is the whole point and is also why this
/// cannot reuse `NoteEditor`: that one lets `TextEditor` treat Return as a
/// newline, and taking a binding away from a SwiftUI text view is not
/// something SwiftUI offers. Hence the `NSTextView` underneath.
struct NotePopover: View {
    let model: LibraryProjectModel
    let assetID: AssetID
    /// Closes the popover. Saving is not the caller's problem — this view
    /// writes before it asks to be dismissed, on every path out.
    let close: () -> Void

    @State private var draft = ""
    /// What the library last confirmed, and the flag that says the read has
    /// landed. Until it has, an empty `draft` is "not loaded yet" rather than
    /// "the user cleared the note", and writing it would delete what they came
    /// here to add to.
    @State private var saved: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            NoteField(
                text: $draft,
                isEnabled: saved != nil,
                onCommit: commitAndClose
            )
            .frame(width: 320, height: 116)

            // Both bindings, said once. Return-to-save is not a convention
            // anyone can guess in a text field, and a note that swallowed a
            // deliberate line break would be worse than one that never offered
            // them.
            Text("Return saves · Shift-Return for a new line · Markdown supported")
                .font(.caption2)
                .foregroundStyle(.secondary)
        }
        .padding(12)
        // The viewer's one card, in the one shape that is not a capsule: this
        // holds a paragraph, and a capsule around a block of text reads as a
        // pill that has been stretched rather than as a panel.
        .glassCard()
        .task { await load() }
        .onDisappear {
            // Light dismiss — a click outside, or Escape. Nobody expects to
            // have to press anything to keep what they just wrote, so this
            // commits rather than discarding, the way clicking away out of the
            // inspector's editor already does.
            save()
            model.isEditingText = false
        }
    }

    private func load() async {
        // The viewer's key map is bare letters — `x` rejects, `5` rates, space
        // steps to the next frame — so it has to be off immediately while this
        // card is up, including during the async read before the text view
        // takes first responder.
        model.isEditingText = true
        let note = await model.note(for: assetID)
        let body = note?.body ?? ""
        draft = body
        saved = body
    }

    private func commitAndClose() {
        save()
        close()
    }

    private func save() {
        guard let saved, draft != saved else { return }
        // Empty means no note, not an empty note — `setNote(nil:)` removes the
        // row rather than leaving a blank one behind for the grid to badge.
        model.setNote(draft.isEmpty ? nil : draft, for: assetID)
        self.saved = draft
    }
}

/// The text view, with Return taken away from it.
///
/// An `NSTextView` rather than a `TextEditor` for one reason: `insertNewline:`
/// has to mean "save and close" and Shift-Return has to keep meaning "new
/// line". Which is which is decided by reading the event's modifiers rather
/// than by trusting the key-binding tables to route Shift-Return to
/// `insertNewlineIgnoringFieldEditor:` — they usually do, but that mapping is
/// a text-system default a layout or a user's DefaultKeyBinding.dict can move,
/// and the shortcut the user asked for should not depend on it.
private struct NoteField: NSViewRepresentable {
    @Binding var text: String
    /// False until the note has been read. A field that accepted typing before
    /// the read landed would have its first words overwritten by it.
    let isEnabled: Bool
    let onCommit: () -> Void

    func makeNSView(context: Context) -> NSScrollView {
        let scroll = NSTextView.scrollableTextView()
        guard let textView = scroll.documentView as? NSTextView else { return scroll }
        textView.delegate = context.coordinator
        textView.string = text
        textView.font = .preferredFont(forTextStyle: .body)
        textView.isRichText = false
        textView.allowsUndo = true
        textView.textContainerInset = NSSize(width: 4, height: 6)
        // Markdown source, typed by hand. Every one of these turns a quote or a
        // dash into something the parser does not recognise, and would silently
        // rewrite a list the user typed correctly.
        textView.isAutomaticQuoteSubstitutionEnabled = false
        textView.isAutomaticDashSubstitutionEnabled = false
        textView.isAutomaticTextReplacementEnabled = false
        scroll.borderType = .bezelBorder
        scroll.hasVerticalScroller = true
        context.coordinator.textView = textView
        return scroll
    }

    func updateNSView(_ scroll: NSScrollView, context: Context) {
        guard let textView = scroll.documentView as? NSTextView else { return }
        context.coordinator.onCommit = onCommit
        textView.isEditable = isEnabled
        // Only when it actually differs. Assigning `string` unconditionally
        // resets the insertion point on every re-render, which on a view bound
        // to what is being typed means every keystroke.
        if textView.string != text { textView.string = text }

        guard isEnabled, !context.coordinator.hasFocused, let window = textView.window else { return }
        context.coordinator.hasFocused = true
        // At the end, not the start: opening a note that already says something
        // is almost always about adding to it, and a cursor parked in front of
        // what you wrote yesterday is one more thing to fix before you can type.
        let end = (textView.string as NSString).length
        textView.setSelectedRange(NSRange(location: end, length: 0))
        window.makeFirstResponder(textView)
    }

    func makeCoordinator() -> Coordinator { Coordinator(text: $text, onCommit: onCommit) }

    @MainActor
    final class Coordinator: NSObject, NSTextViewDelegate {
        private let text: Binding<String>
        var onCommit: () -> Void
        weak var textView: NSTextView?
        /// Focus and the end-of-text cursor are a one-time arrangement; redoing
        /// them on every update would fight the user for the insertion point.
        var hasFocused = false

        init(text: Binding<String>, onCommit: @escaping () -> Void) {
            self.text = text
            self.onCommit = onCommit
        }

        func textDidChange(_ notification: Notification) {
            guard let textView = notification.object as? NSTextView else { return }
            text.wrappedValue = textView.string
        }

        func textView(_ textView: NSTextView, doCommandBy selector: Selector) -> Bool {
            switch selector {
            case #selector(NSResponder.insertNewline(_:)):
                // Shift-Return is a line break; a bare Return is done. Read off
                // the event rather than off which selector arrived, so this
                // holds whatever the key-binding tables say.
                if NSApp.currentEvent?.modifierFlags.contains(.shift) == true {
                    textView.insertNewlineIgnoringFieldEditor(nil)
                } else {
                    onCommit()
                }
                return true
            // Already a line break by every binding table; handled here so it
            // cannot fall through to the case above and close the popover.
            case #selector(NSResponder.insertNewlineIgnoringFieldEditor(_:)):
                textView.insertNewlineIgnoringFieldEditor(nil)
                return true
            case #selector(NSResponder.cancelOperation(_:)):
                // Escape closes, and `onDisappear` commits on the way out. It
                // does not discard: the app autosaves a note as it is typed
                // everywhere else, and one exit that silently throws the
                // writing away would be a trap rather than a shortcut.
                onCommit()
                return true
            default:
                return false
            }
        }
    }
}
