import GRDB
import MirumeCore
import MirumeDB
import SwiftUI

/// A file's tags, edited as chips.
///
/// Under the note in the inspector, above the metadata blocks: the note and
/// the tags are the two things the user wrote, and the tags are the ones
/// that feed the toolbar's filter. Committing is per edit — a tag is added
/// or removed the moment it is, not on a field blur — because unlike a note
/// there is no draft state to protect: the chips are the file's set.
///
/// A copy shows its file's tags: a version is not a thing that can carry
/// its own. Provenance (sidecar-sourced or hand-tagged) is not surfaced;
/// the file's set is the set, and the distinction belongs to the database's
/// reconciliation, not to the person using it.
struct TagEditor: View {
    let model: LibraryProjectModel
    let assetID: AssetID

    /// The file's tags as the library last said. An empty array is a real
    /// answer — untagged — and renders as the add field alone.
    @State private var tags: [FileTag]?
    @State private var draft = ""
    /// Owned by the inspector, like `NoteEditor`, so clicking anywhere else in
    /// the panel drops focus from the tag field too.
    @FocusState.Binding var isFocused: Bool
    @State private var saveFailed = false

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            header
            chips
            if saveFailed { failure }
        }
        .task(id: assetID) { await follow() }
        .onChange(of: isFocused) { _, focused in
            model.isEditingText = focused
        }
        .onDisappear {
            if isFocused { model.isEditingText = false }
        }
    }

    private var header: some View {
        PanelSectionHeader(title: Text("Tags"))
    }

    @ViewBuilder
    private var chips: some View {
        // Nil is "not read yet" and shows nothing; a read that found none
        // shows the field alone, which is the honest shape of an untagged
        // file — one click wide.
        if let tags {
            FlowLayout(spacing: 4) {
                ForEach(tags) { tag in
                    chip(tag.tag.name) { remove(tag) }
                }
                addField
            }
            suggestions
        }
    }

    private func chip(_ name: String, onRemove: @escaping () -> Void) -> some View {
        HStack(spacing: 3) {
            Text(name)
            Button(action: onRemove) {
                Image(systemName: "xmark")
                    .font(.system(size: 10, weight: .bold))
                    // The hit target, not the glyph: an 8-point glyph with
                    // only its pixels taking clicks left nearly all of the
                    // button dead — a padded content shape is what makes the
                    // whole of it take the click.
                    .padding(.horizontal, 3)
                    .padding(.vertical, 2)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .foregroundStyle(.secondary)
            .help(String(localized: "Remove “\(name)”"))
            .accessibilityLabel(String(localized: "Remove tag \(name)"))
        }
        .font(.callout)
        .padding(.horizontal, 7)
        .padding(.vertical, 3)
        .background(.quaternary.opacity(0.6), in: Capsule())
    }

    /// The field that grows the set. Enter or a comma commits, and `commit`
    /// splits the draft on commas and trims each name, so typing or pasting
    /// `sunset, dusk` makes two tags and no tag keeps a comma — a comma in a
    /// tag is not a thing this format has, and pretending it might be would
    /// only make the common case harder.
    private var addField: some View {
        TextField(String(localized: "Add a tag…"), text: $draft)
            .textFieldStyle(.plain)
            .font(.callout)
            .focused($isFocused)
            .frame(width: 96)
            .onSubmit { commit() }
            .onExitCommand { isFocused = false }
            .onChange(of: draft) { _, text in
                if text.contains(",") { commit() }
            }
    }

    /// The names not yet on this file that begin with the draft — a way to
    /// spell an existing tag right without remembering which casing the
    /// library settled on. Only while typing, and only matches: an empty
    /// list of everything would be a menu, not a suggestion.
    @ViewBuilder
    private var suggestions: some View {
        let prefix = draft.trimmingCharacters(in: .whitespaces)
        let matches = model.allTags
            .filter { tag in !currentNames.contains(tag.name) }
            // Anchored so a match begins the name, as a suggestion should;
            // case- and diacritic-insensitive so the library's settled
            // spelling of "Café" is offered to "caf".
            .filter { tag in
                !prefix.isEmpty
                    && tag.name.range(of: prefix, options: [.anchored, .caseInsensitive, .diacriticInsensitive]) != nil
            }
            .prefix(5)
        if !matches.isEmpty {
            FlowLayout(spacing: 4) {
                ForEach(Array(matches)) { tag in
                    Button(tag.name) {
                        add(tag.name)
                    }
                    .buttonStyle(.plain)
                    .font(.callout)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(.quaternary.opacity(0.3), in: Capsule())
                }
            }
        }
    }

    private var failure: some View {
        Text("Couldn’t save tags.")
            .font(.caption2)
            .foregroundStyle(.orange)
    }

    // MARK: - Editing

    private var currentNames: [String] {
        (tags ?? []).map(\.tag.name)
    }

    private func commit() {
        // Split, not only trimmed: the comma that commits is still in the
        // draft, and a pasted "sunset, dusk" arrives whole.
        let names = draft.split(separator: ",")
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty }
        draft = ""
        guard !names.isEmpty else { return }
        write(currentNames + names)
    }

    private func add(_ name: String) {
        draft = ""
        let names = currentNames + [name]
        write(names)
    }

    private func remove(_ tag: FileTag) {
        write(currentNames.filter { $0 != tag.tag.name })
    }

    /// Writes the whole set — the editor's one shape of change. The chips
    /// reflect the write once the database answers, not optimistically: an
    /// `xmark` that snaps back on a refused name would lie twice.
    private func write(_ names: [String]) {
        Task {
            do {
                try await model.setTags(names, for: assetID)
                saveFailed = false
            } catch {
                saveFailed = true
            }
        }
    }

    // MARK: - Loading

    /// The observation's first value is the read; later ones are the scan
    /// or another window reconciling this file, adopted unless they are the
    /// answer to something typed here a moment ago.
    private func follow() async {
        tags = nil
        do {
            for try await fresh in model.tagChanges(for: assetID) {
                tags = fresh
                saveFailed = false
            }
        } catch {
            tags = await model.tags(for: assetID)
        }
    }
}

/// The simplest flow there is: rows of chips that wrap, which `LazyVGrid`
/// will not do and an `FlowLayout` in a `ScrollView` does not need. Height
/// measured on the children, so the inspector's scroll view lays it out once
/// and never clips a second row. Shared with the LUT panel's footer, whose
/// buttons wrap the same way in a narrow sidebar (2026-11-09).
struct FlowLayout: Layout {
    var spacing: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let width = proposal.width ?? 0
        var size = CGSize.zero
        var x: CGFloat = 0
        var y: CGFloat = 0
        var rowHeight: CGFloat = 0
        for subview in subviews {
            let item = subview.sizeThatFits(.unspecified)
            if x > 0, x + item.width > width {
                x = 0
                y += rowHeight + spacing
                rowHeight = 0
            }
            size.width = max(size.width, min(x + item.width, width))
            x += item.width + spacing
            rowHeight = max(rowHeight, item.height)
        }
        size.height = y + rowHeight
        return size
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var x = bounds.minX
        var y = bounds.minY
        var rowHeight: CGFloat = 0
        for subview in subviews {
            let item = subview.sizeThatFits(.unspecified)
            if x > bounds.minX, x + item.width > bounds.maxX {
                x = bounds.minX
                y += rowHeight + spacing
                rowHeight = 0
            }
            subview.place(at: CGPoint(x: x, y: y), anchor: .topLeading, proposal: .unspecified)
            x += item.width + spacing
            rowHeight = max(rowHeight, item.height)
        }
    }
}