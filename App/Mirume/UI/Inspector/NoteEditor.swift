// `noteChanges` hands back GRDB's `AsyncValueObservation`; iterating it needs
// the module that defines the iterator. Same reason `LibraryProjectModel` imports it.
import GRDB
import MirumeCore
import MirumeDB
import SwiftUI

/// The user's own writing about one frame, in the inspector.
///
/// Everything else in this panel is read from the file or the library and is
/// the same for everyone who opens that file. This is the one part the user
/// authors, which sets the rules it has to keep:
///
/// - **It autosaves.** There is no save button and no "unsaved" state, because
///   the panel closes on `i`, on `Esc`, and on arrowing to the next frame, and
///   any of those losing a paragraph would be unforgivable. Typing is debounced;
///   losing focus, changing frame and closing the panel each flush immediately.
/// - **It writes to the library, not the file.** Invariant 1: the app never
///   modifies a source file. A note has no XMP field other tools agree on, so
///   there is nowhere honest to put it on disk even if invariant 3 allowed it.
/// - **It takes the keyboard, and says so.** `model.isEditingText` is what
///   stops the viewer reading "3 stops under" as three stars.
///
/// Presented per file via `.id(assetID)` from the inspector, so arrowing to the
/// next frame builds a new editor with its own draft rather than reusing one
/// and briefly showing the previous frame's note.
struct NoteEditor: View {
    let model: LibraryProjectModel
    let assetID: AssetID

    /// What is in the editor. Markdown source as typed, never rendered back
    /// into itself — a round trip through an attributed string would quietly
    /// reformat someone's list.
    @State private var draft = ""
    /// What the library last confirmed. `nil` until the first read lands, which
    /// is also what stops the load itself from being mistaken for an edit and
    /// scheduling a pointless write.
    @State private var saved: String?
    @State private var isEditing = false
    @State private var saveTask: Task<Void, Never>?
    /// Owned by the inspector, not by this view, so a click anywhere else in
    /// the panel can put the editor away. A `@FocusState` declared here would
    /// be reachable only from inside it, and "click outside to finish" is a
    /// thing the surrounding panel has to be able to say.
    @FocusState.Binding var isFocused: Bool

    /// Long enough that a normal typing rhythm writes once per pause rather
    /// than once per word, short enough that the gap between the last keystroke
    /// and the note being durable is not something anyone notices. Every exit
    /// path flushes anyway, so this is only about write volume, never safety.
    private static let autosaveDelay: Duration = .milliseconds(500)

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            header
            content
        }
        .task { await follow() }
        .onChange(of: draft) { _, _ in scheduleSave() }
        .onChange(of: isFocused) { _, focused in
            model.isEditingText = focused
            guard !focused else { return }
            // Clicking away commits, and puts the editor away with it. Nobody
            // expects to press anything to keep what they just wrote, and a
            // field that keeps its border after the user has plainly moved on
            // reads as still waiting for them.
            flush()
            isEditing = false
        }
        .onDisappear {
            // Only clear the global flag when this editor owned focus —
            // otherwise switching away while TagEditor is focused would turn
            // bare-letter viewer shortcuts back on under its caret.
            if isFocused { model.isEditingText = false }
            flush()
        }
    }

    // MARK: - Chrome

    private var header: some View {
        PanelSectionHeader(title: Text("Notes")) {
            if isEditing {
                Button("Done") { stopEditing() }
                    .buttonStyle(.plain)
                    .font(.caption)
                    .foregroundStyle(Color.accentColor)
            } else if !draft.isEmpty {
                Button {
                    startEditing()
                } label: {
                    Label("Edit Note", systemImage: "pencil")
                        .labelStyle(.iconOnly)
                }
                .buttonStyle(.plain)
                .font(.caption)
                .foregroundStyle(.secondary)
                .help(Text("Edit Note"))
            }
        }
    }

    @ViewBuilder
    private var content: some View {
        if isEditing {
            editor
        } else if draft.isEmpty {
            Button {
                startEditing()
            } label: {
                Label("Add a Note", systemImage: "square.and.pencil")
                    .font(.caption)
            }
            .buttonStyle(.plain)
            .foregroundStyle(.secondary)
            .padding(.vertical, 2)
        } else {
            // The whole rendered note is the hit target: a note is read far
            // more often than it is written, so reading gets the space and
            // editing is one click into the text — the way a sticky note works.
            Button {
                startEditing()
            } label: {
                MarkdownText(draft)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(.rect)
            }
            .buttonStyle(.plain)
        }
    }

    private var editor: some View {
        VStack(alignment: .leading, spacing: 4) {
            TextEditor(text: $draft)
                .focused($isFocused)
                .font(.callout)
                .scrollContentBackground(.hidden)
                .frame(minHeight: 96)
                .padding(6)
                .background(.quaternary.opacity(0.4), in: .rect(cornerRadius: 6))
                .overlay {
                    RoundedRectangle(cornerRadius: 6)
                        .strokeBorder(.separator, lineWidth: 1)
                }
                // Escape leaves the field rather than closing the viewer behind
                // it. Without this, dismissing the caret dismisses the picture.
                .onExitCommand { stopEditing() }

            Text("Markdown supported")
                .font(.caption2)
                .foregroundStyle(.tertiary)
        }
    }

    private func startEditing() {
        isEditing = true
        isFocused = true
    }

    private func stopEditing() {
        isFocused = false
        isEditing = false
        flush()
    }

    // MARK: - Loading and saving

    /// Loads the note, and keeps loading it.
    ///
    /// The observation's first value is the read that fills the field, so there
    /// is no separate load — and every later one is somebody else writing this
    /// note: the viewer's `t` popover, or a second window on the same library.
    /// Without this the panel showed whatever the note said when it appeared,
    /// which is wrong the moment a note is written any other way.
    private func follow() async {
        do {
            for try await note in model.noteChanges(for: assetID) {
                adopt(note)
            }
        } catch {
            // `saved` is what makes the editor writable — `scheduleSave` and
            // `flush` both refuse while it is nil, because before the first
            // read there is nothing to compare a draft against and a write
            // would race the load. A failed observation would leave it nil
            // forever, so the field would silently stop saving. Fall back to a
            // single read; if that fails too, treat the note as empty, which
            // is wrong only in the case where the database is already broken
            // and is still better than a field that quietly discards typing.
            if saved == nil { saved = await model.note(for: assetID)?.body ?? "" }
        }
    }

    /// Takes an outside change, unless the user is in the middle of typing one.
    ///
    /// `saved` moves either way — it records what the library holds, and after
    /// somebody else's write that is their text, not ours. Only `draft` is
    /// protected, and only while the field has the keyboard: whoever is typing
    /// owns what is on screen, and their version is written on the next flush.
    private func adopt(_ note: FileNote?) {
        let body = note?.body ?? ""
        saved = body
        guard !isFocused, body != draft else { return }
        draft = body
    }

    private func scheduleSave() {
        // Before the first read lands there is nothing to compare against, and
        // writing then would race the load and could store an empty draft over
        // a real note.
        guard let saved, draft != saved else { return }
        saveTask?.cancel()
        saveTask = Task { [draft, assetID] in
            try? await Task.sleep(for: Self.autosaveDelay)
            guard !Task.isCancelled else { return }
            model.setNote(draft, for: assetID)
            self.saved = draft
        }
    }

    /// Writes now, if there is anything to write.
    ///
    /// Not a `Task` tied to this view's lifetime: the common flush is the view
    /// disappearing, and a write cancelled by the thing that triggered it would
    /// lose exactly the note the user just finished typing. `assetID` is
    /// captured by value, so a flush that lands after the panel has moved on
    /// still writes to the frame the words were about.
    private func flush() {
        saveTask?.cancel()
        saveTask = nil
        guard let saved, draft != saved else { return }
        model.setNote(draft, for: assetID)
        self.saved = draft
    }
}

// MARK: - Rendering

/// Markdown as blocks, not as one run of styled text.
///
/// `AttributedString(markdown:)` on its own handles emphasis, code spans and
/// links but flattens headings and lists into their source characters, which is
/// the difference between a note that reads like a note and one that reads like
/// a text file with hyphens in it. So blocks are split here and each block's
/// *inline* markdown is handed to the parser, which is the part it does well.
///
/// Deliberately not a full CommonMark implementation and not a dependency: this
/// covers what someone types into a shot note — headings, bullets, numbers,
/// quotes, fenced code, rules, emphasis, links — and anything it does not
/// recognise falls through as a paragraph rather than as an error.
struct MarkdownText: View {
    private let blocks: [Block]

    init(_ source: String) {
        blocks = Block.parse(source)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { _, block in
                view(for: block)
            }
        }
        .font(.callout)
        .tint(Color.accentColor)
    }

    @ViewBuilder
    private func view(for block: Block) -> some View {
        switch block {
        case .paragraph(let text):
            inline(text)
                .fixedSize(horizontal: false, vertical: true)

        case .heading(let level, let text):
            inline(text)
                .font(Self.headingFont(level))
                .fixedSize(horizontal: false, vertical: true)
                .padding(.top, 2)

        case .listItem(let marker, let text, let depth):
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text(verbatim: marker)
                    .foregroundStyle(.secondary)
                    .monospacedDigit()
                inline(text)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .fixedSize(horizontal: false, vertical: true)
            .padding(.leading, CGFloat(depth) * 14)

        case .quote(let text):
            HStack(alignment: .top, spacing: 8) {
                Rectangle()
                    .fill(.tertiary)
                    .frame(width: 2)
                inline(text)
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .fixedSize(horizontal: false, vertical: true)

        case .code(let text):
            // Horizontally scrollable rather than wrapped: a wrapped line of
            // code is a different line of code.
            ScrollView(.horizontal) {
                Text(verbatim: text)
                    .font(.caption.monospaced())
                    .textSelection(.enabled)
                    .padding(6)
            }
            .scrollBounceBehavior(.basedOnSize)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(.quaternary.opacity(0.4), in: .rect(cornerRadius: 5))

        case .rule:
            Divider()
        }
    }

    /// One block's worth of inline markdown. `inlineOnlyPreservingWhitespace`
    /// because block syntax has already been consumed above; anything the
    /// parser rejects is shown verbatim, since a note that renders as its own
    /// source is recoverable and one that renders as nothing is not.
    private func inline(_ text: String) -> Text {
        guard let attributed = try? AttributedString(
            markdown: text,
            options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        ) else {
            return Text(verbatim: text)
        }
        return Text(attributed)
    }

    private static func headingFont(_ level: Int) -> Font {
        switch level {
        case 1: return .title3.weight(.semibold)
        case 2: return .headline
        default: return .subheadline.weight(.semibold)
        }
    }
}

// MARK: - Block parsing

extension MarkdownText {
    enum Block {
        case paragraph(String)
        case heading(level: Int, text: String)
        case listItem(marker: String, text: String, depth: Int)
        case quote(String)
        case code(String)
        case rule

        static func parse(_ source: String) -> [Block] {
            var blocks: [Block] = []
            var paragraph: [String] = []
            var fence: [String]?

            func flushParagraph() {
                guard !paragraph.isEmpty else { return }
                // Soft-wrapped lines are one paragraph, the way markdown means
                // them. Joined with spaces, not newlines, so a note wrapped by
                // the editor does not render as a column of short lines.
                blocks.append(.paragraph(paragraph.joined(separator: " ")))
                paragraph = []
            }

            for rawLine in source.components(separatedBy: .newlines) {
                let line = rawLine.trimmingCharacters(in: .whitespaces)

                // A fence swallows everything until it closes, including lines
                // that would otherwise look like headings.
                if line.hasPrefix("```") {
                    if let open = fence {
                        blocks.append(.code(open.joined(separator: "\n")))
                        fence = nil
                    } else {
                        flushParagraph()
                        fence = []
                    }
                    continue
                }
                if fence != nil {
                    fence?.append(rawLine)
                    continue
                }

                if line.isEmpty {
                    flushParagraph()
                    continue
                }

                if isRule(line) {
                    flushParagraph()
                    blocks.append(.rule)
                    continue
                }

                if let heading = heading(in: line) {
                    flushParagraph()
                    blocks.append(heading)
                    continue
                }

                if let item = listItem(in: rawLine) {
                    flushParagraph()
                    blocks.append(item)
                    continue
                }

                if line.hasPrefix(">") {
                    flushParagraph()
                    blocks.append(.quote(
                        String(line.dropFirst()).trimmingCharacters(in: .whitespaces)
                    ))
                    continue
                }

                paragraph.append(line)
            }

            // An unterminated fence is still code — someone typing a note is
            // mid-thought more often than they are finished.
            if let fence, !fence.isEmpty {
                blocks.append(.code(fence.joined(separator: "\n")))
            }
            flushParagraph()
            return blocks
        }

        private static func isRule(_ line: String) -> Bool {
            guard line.count >= 3 else { return false }
            return ["-", "*", "_"].contains { symbol in
                line.allSatisfy { String($0) == symbol }
            }
        }

        private static func heading(in line: String) -> Block? {
            let hashes = line.prefix { $0 == "#" }
            guard !hashes.isEmpty, hashes.count <= 6 else { return nil }
            let rest = line.dropFirst(hashes.count)
            // `#tag` is a tag, not a heading. ATX headings need the space.
            guard rest.first == " " else { return nil }
            return .heading(
                level: hashes.count,
                text: rest.trimmingCharacters(in: .whitespaces)
            )
        }

        /// Bullets and numbers, with one level of nesting recognised off the
        /// leading indent. Deeper nesting than that renders flat rather than
        /// wrong, which is the right trade for a note field.
        private static func listItem(in rawLine: String) -> Block? {
            let indent = rawLine.prefix { $0 == " " || $0 == "\t" }
            let depth = min(indent.filter { $0 == "\t" }.count + indent.filter { $0 == " " }.count / 2, 3)
            let line = rawLine.trimmingCharacters(in: .whitespaces)

            if let first = line.first, "-*+".contains(first), line.dropFirst().first == " " {
                return .listItem(
                    marker: "•",
                    text: String(line.dropFirst(2)).trimmingCharacters(in: .whitespaces),
                    depth: depth
                )
            }

            let digits = line.prefix { $0.isNumber }
            guard !digits.isEmpty, digits.count <= 3 else { return nil }
            let afterDigits = line.dropFirst(digits.count)
            guard let punctuation = afterDigits.first, punctuation == "." || punctuation == ")",
                  afterDigits.dropFirst().first == " "
            else { return nil }
            return .listItem(
                marker: "\(digits)\(punctuation)",
                text: String(afterDigits.dropFirst(2)).trimmingCharacters(in: .whitespaces),
                depth: depth
            )
        }
    }
}
