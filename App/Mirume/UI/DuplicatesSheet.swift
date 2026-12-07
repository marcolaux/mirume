import MirumeCore
import MirumeDB
import SwiftUI

/// The duplicate report.
///
/// A review step, not a button that acts. Which copy of a shot you want is a
/// question about *your* folders — the one on the card, or the one in the
/// edit — and nothing here can answer it, so everything is shown and the
/// choice stays with the person looking.
struct DuplicatesSheet: View {
    let model: LibraryProjectModel
    @Environment(\.colorScheme) private var colorScheme
    /// Which copy to keep in each group, once the user has said. Groups the
    /// user has not touched fall back to the suggestion.
    @State private var chosen: [String: FileID] = [:]

    var body: some View {
        VStack(spacing: 0) {
            switch model.duplicates {
            case .scanning(let hashed, let total):
                scanning(hashed: hashed, total: total)
            case .ready(let groups) where groups.isEmpty:
                ContentUnavailableView {
                    Label("No duplicates", systemImage: "checkmark.circle")
                } description: {
                    Text("Every photo and clip in the library is stored once.")
                } actions: {
                    doneButton
                }
            case .ready(let groups):
                report(groups)
            case .failed(let message):
                ContentUnavailableView {
                    Label("The scan could not finish", systemImage: "exclamationmark.triangle")
                } description: {
                    Text(message)
                } actions: {
                    doneButton
                }
            case nil:
                Color.clear
            }
        }
        .frame(width: 720, height: 520)
    }

    /// The way out of a sheet with nothing left to decide. Esc, because a
    /// SwiftUI sheet has no Esc of its own: without a cancel-action button the
    /// sheet could not be closed at all. One button takes one shortcut, so
    /// Return is not bound to it.
    private var doneButton: some View {
        // Return as well as Esc: the one button of a sheet is its default.
        // A button takes one shortcut, so Esc rides on an unseen twin.
        Button("Done") { model.dismissDuplicates() }
            .keyboardShortcut(.defaultAction)
            .background {
                Button("Done") { model.dismissDuplicates() }
                    .keyboardShortcut(.cancelAction)
                    .opacity(0)
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
            }
    }

    private func scanning(hashed: Int, total: Int) -> some View {
        VStack(spacing: 14) {
            if total > 0 {
                ProgressView(value: Double(hashed), total: Double(total))
                    .frame(width: 260)
                Text("Reading \(hashed) of \(total) files")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            } else {
                ProgressView().controlSize(.small)
                Text("Looking for files of the same size").font(.callout).foregroundStyle(.secondary)
            }
            // Only files whose byte length collides with another's are read at
            // all, which is why this is quick on a library that has none.
            Text("Only files that share an exact size with another are read.")
                .font(.caption)
                .foregroundStyle(.tertiary)
            Button("Cancel", role: .cancel) { model.dismissDuplicates() }
                .keyboardShortcut(.cancelAction)
                .padding(.top, 6)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func report(_ groups: [DuplicateGroup]) -> some View {
        VStack(spacing: 0) {
            List {
                ForEach(groups) { group in
                    Section {
                        ForEach(group.files) { file in
                            row(file, group: group)
                        }
                    } header: {
                        HStack {
                            Text("\(group.files.count) copies")
                            Spacer()
                            Text(group.redundantBytes, format: .byteCount(style: .file))
                                .foregroundStyle(.secondary)
                        }
                        .font(.caption)
                    }
                }
            }
            .listStyle(.inset)

            Divider()
            footer(groups)
        }
    }

    private func row(_ file: DuplicateFile, group: DuplicateGroup) -> some View {
        let keeping = keep(in: group) == file.id
        return HStack(spacing: 10) {
            Image(systemName: keeping ? "largecircle.fill.circle" : "circle")
                .foregroundStyle(keeping ? AnyShapeStyle(.tint) : AnyShapeStyle(.tertiary))
            VStack(alignment: .leading, spacing: 1) {
                Text(file.filename).fontWeight(keeping ? .semibold : .regular)
                // The folder is the whole question: which copy you want is
                // decided by where it lives, so it has to be readable.
                Text(file.url.deletingLastPathComponent().path(percentEncoded: false))
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.head)
            }
            Spacer()
            if file.rating.isRejected {
                Image(systemName: "xmark.circle.fill").foregroundStyle(.red)
            } else if let stars = file.rating.stars, stars > 0 {
                Label("\(stars)", systemImage: "star.fill")
                    .foregroundStyle(colorScheme == .dark ? Color.yellow : Color(red: 0.80, green: 0.56, blue: 0.0))
                    .labelStyle(.titleAndIcon)
                    .font(.caption)
            }
            Button {
                NSWorkspace.shared.activateFileViewerSelecting([file.url])
            } label: {
                Image(systemName: "folder")
            }
            .buttonStyle(.borderless)
            .help("Show in Finder")
            .accessibilityLabel(Text("Show in Finder"))
        }
        .contentShape(Rectangle())
        .onTapGesture { chosen[group.id] = file.id }
        // The row is the keep-choice — a tap-gesture control reads as nothing
        // to VoiceOver, so it is a button that keeps this copy, with the
        // circle beside the filename as its state. `contain` makes the row a
        // group element: without it the label and traits could propagate to
        // the children and rename the folder button inside to the filename.
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Text(verbatim: file.filename))
        .accessibilityAddTraits(keeping ? [.isButton, .isSelected] : .isButton)
        .accessibilityAction { chosen[group.id] = file.id }
    }

    private func footer(_ groups: [DuplicateGroup]) -> some View {
        let removing = redundant(in: groups)
        return HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text("\(groups.count) sets, \(removing.count) copies to remove")
                    .font(.callout)
                // Said plainly, because the word "remove" in a duplicate
                // finder means deletion everywhere else. This app never
                // deletes, moves or renames a file.
                Text("Removing takes them out of the library. The files stay on disk — use Show in Finder to delete one yourself.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer()
            Button("Cancel", role: .cancel) { model.dismissDuplicates() }
                .keyboardShortcut(.cancelAction)
            Button("Remove from Library", role: .destructive) { model.removeDuplicates(removing) }
                .disabled(removing.isEmpty)
        }
        .padding(14)
    }

    private func keep(in group: DuplicateGroup) -> FileID? {
        chosen[group.id] ?? group.suggestedKeep
    }

    private func redundant(in groups: [DuplicateGroup]) -> [FileID] {
        groups.flatMap { group in
            let kept = keep(in: group)
            return group.files.map(\.id).filter { $0 != kept }
        }
    }
}
