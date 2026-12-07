import GRDB
import MirumeCore
import MirumeDB
import MirumeDevelop
import SwiftUI

/// Snapshots and History, pinned at the foot of the Edit face so they are on
/// screen in every tab (the user, 2026-11-29; first under the histogram,
/// which made the top too busy). Both default collapsed until expanded so
/// tools have room, and each folds on its own.
///
/// History is this session's steps for the version on screen, newest on top
/// (`EditHistory`): a click goes to that step, ⌘Z takes the jump back, and
/// the steps above the current one stay, dimmed, until something new is done.
/// Snapshots are named recipes kept in the library (`EditSnapshot`): a click
/// applies one as an ordinary step.
struct HistoryPanel: View {
    /// Stored as the set of *expanded* sections so both start collapsed by default.
    @AppStorage("expandedHistoryPanels") private var expandedRaw = ""
    @State private var renaming: UUID?

    static let snapshotsFold = "snapshotsPanel"
    static let historyFold = "historyPanel"

    /// Fixed, as the layer list's is: a height derived from the content feeds
    /// the inspector's own layout and loops, and a list that appeared with
    /// the first step would move every tool below it in the middle of a drag.
    fileprivate static let rowHeight: CGFloat = 20
    fileprivate static let rowSpacing: CGFloat = 2
    fileprivate static func listHeight(rows: Int) -> CGFloat {
        CGFloat(rows) * rowHeight + CGFloat(rows - 1) * rowSpacing + 6
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            SnapshotListSection(
                isExpanded: isExpanded(Self.snapshotsFold),
                onToggle: { toggle(Self.snapshotsFold) },
                onEnsureExpanded: { ensureExpanded(Self.snapshotsFold) },
                renaming: $renaming
            )
            Divider()
            HistoryListSection(
                isExpanded: isExpanded(Self.historyFold),
                onToggle: { toggle(Self.historyFold) },
                onSnapshotCreated: { id in
                    ensureExpanded(Self.snapshotsFold)
                    renaming = id
                }
            )
        }
    }

    private func isExpanded(_ id: String) -> Bool {
        ToolFold.isCollapsed(id, in: expandedRaw)
    }

    private func toggle(_ id: String) {
        withMotion(.snappy(duration: 0.18)) {
            expandedRaw = ToolFold.toggling(id, in: expandedRaw)
        }
    }

    private func ensureExpanded(_ id: String) {
        guard !isExpanded(id) else { return }
        withMotion(.snappy(duration: 0.18)) {
            expandedRaw = ToolFold.toggling(id, in: expandedRaw)
        }
    }
}

// MARK: - Snapshots section

private struct SnapshotListSection: View {
    let isExpanded: Bool
    let onToggle: () -> Void
    let onEnsureExpanded: () -> Void
    @Binding var renaming: UUID?

    @Environment(DevelopModel.self) private var develop

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            PanelSectionHeader(
                title: Text("Snapshots"),
                isExpanded: isExpanded,
                onToggle: onToggle,
                trailing: {
                    Button(action: newSnapshot) {
                        Image(systemName: "plus")
                    }
                    .buttonStyle(.borderless)
                    .disabled(develop.target == nil)
                    .help("Save the picture as it is now as a snapshot")
                    .accessibilityLabel(Text("New Snapshot"))
                }
            )
            if isExpanded {
                SnapshotListContent(renaming: $renaming)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private func newSnapshot() {
        onEnsureExpanded()
        let name = Date.now.formatted(date: .abbreviated, time: .shortened)
        Task {
            // Named for when it was taken, and open for a better name.
            if let made = await develop.takeSnapshot(named: name) { renaming = made.id }
        }
    }
}

/// Observes the target photo's snapshots and caches each snapshot's normalized
/// recipe key so slider drags never re-normalize every stored snapshot.
private struct SnapshotListContent: View {
    @Binding var renaming: UUID?
    @Environment(DevelopModel.self) private var develop
    @State private var snapshots: [EditSnapshot] = []
    @State private var snapshotKeys: [UUID: EditRecipe] = [:]

    var body: some View {
        Group {
            if snapshots.isEmpty {
                Color.clear
            } else {
                SnapshotMatchingList(
                    snapshots: snapshots,
                    snapshotKeys: snapshotKeys,
                    renaming: $renaming
                )
            }
        }
        // Full width: an empty stack has none of its own, and the box (and
        // the hint over it) shrank to the 6-point padding — measured from the
        // running app's accessibility tree, 2026-11-30.
        .frame(maxWidth: .infinity)
        .frame(height: HistoryPanel.listHeight(rows: 3))
        .background(.quaternary.opacity(0.5), in: RoundedRectangle(cornerRadius: 6))
        .overlay {
            if snapshots.isEmpty {
                HistoryPanelHint("No snapshots yet. + keeps the picture as it is now, to come back to.")
            }
        }
        .task(id: develop.target?.id) {
            snapshots = []
            snapshotKeys = [:]
            renaming = nil
            guard let id = develop.target?.id else { return }
            do {
                for try await list in develop.observeSnapshots(for: id) {
                    snapshots = list
                    snapshotKeys = Dictionary(uniqueKeysWithValues: list.map { ($0.id, EditHistory.key($0.recipe)) })
                }
            } catch {}
        }
    }
}

/// Isolated child that reads `develop.recipe` only when snapshots exist and the
/// section is expanded, comparing against pre-normalized `snapshotKeys`.
private struct SnapshotMatchingList: View {
    let snapshots: [EditSnapshot]
    let snapshotKeys: [UUID: EditRecipe]
    @Binding var renaming: UUID?
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        let current = EditHistory.key(develop.recipe)
        ScrollView {
            LazyVStack(spacing: HistoryPanel.rowSpacing) {
                ForEach(snapshots.reversed()) { snapshot in
                    SnapshotRow(snapshot: snapshot,
                                isCurrent: snapshotKeys[snapshot.id] == current,
                                renaming: $renaming)
                }
            }
            .padding(3)
        }
    }
}

// MARK: - History section

/// Isolated from `develop.recipe` so slider drags at 60 Hz never re-evaluate
/// the History list.
private struct HistoryListSection: View {
    let isExpanded: Bool
    let onToggle: () -> Void
    let onSnapshotCreated: (UUID) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            PanelSectionHeader(
                title: Text("History"),
                isExpanded: isExpanded,
                onToggle: onToggle,
                trailing: { EmptyView() }
            )
            if isExpanded {
                HistoryListContent(onSnapshotCreated: onSnapshotCreated)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }
}

private struct HistoryListContent: View {
    let onSnapshotCreated: (UUID) -> Void
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        let history = develop.history
        let entries = history.map { Array($0.entries.enumerated()) } ?? []
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing: HistoryPanel.rowSpacing) {
                    ForEach(entries.reversed(), id: \.element.id) { index, entry in
                        HistoryRow(entry: entry, isCurrent: index == history?.cursor,
                                   isAhead: index > (history?.cursor ?? 0)) {
                            develop.goToHistory(index)
                        } snapshot: {
                            Task {
                                let name = HistoryDateCache.shortString(for: entry.date)
                                if let made = await develop.takeSnapshot(named: name, recipe: entry.recipe) {
                                    onSnapshotCreated(made.id)
                                }
                            }
                        }
                        .id(entry.id)
                    }
                }
                .padding(3)
            }
            .frame(maxWidth: .infinity) // as the snapshot list's
            .frame(height: HistoryPanel.listHeight(rows: 5))
            .background(.quaternary.opacity(0.5), in: RoundedRectangle(cornerRadius: 6))
            .overlay {
                if entries.isEmpty {
                    HistoryPanelHint("Each change you make to this picture is listed here. Click one to go back to it.")
                }
            }
            .onChange(of: history?.current.id) { _, id in
                guard let id else { return }
                withMotion(.snappy(duration: 0.18)) { proxy.scrollTo(id, anchor: .center) }
            }
        }
    }
}

private struct HistoryPanelHint: View {
    let text: LocalizedStringKey
    init(_ text: LocalizedStringKey) { self.text = text }

    var body: some View {
        Text(text)
            .font(.caption)
            .foregroundStyle(.secondary)
            .multilineTextAlignment(.center)
            .padding(.horizontal, 12)
            .allowsHitTesting(false)
    }
}

/// Caches formatted timestamps for history and snapshot tooltips so SwiftUI body
/// passes do not re-run `Date.FormatStyle` on every row.
@MainActor
private enum HistoryDateCache {
    private static var localeID = Locale.current.identifier
    private static var full: [Date: String] = [:]
    private static var short: [Date: String] = [:]

    private static func resetIfLocaleChanged() {
        let current = Locale.current.identifier
        if current != localeID {
            localeID = current
            full.removeAll()
            short.removeAll()
        }
    }

    static func fullString(for date: Date) -> String {
        resetIfLocaleChanged()
        if let cached = full[date] { return cached }
        if full.count > 256 { full.removeAll(keepingCapacity: true) }
        let formatted = date.formatted(date: .abbreviated, time: .standard)
        full[date] = formatted
        return formatted
    }

    static func shortString(for date: Date) -> String {
        resetIfLocaleChanged()
        if let cached = short[date] { return cached }
        if short.count > 256 { short.removeAll(keepingCapacity: true) }
        let formatted = date.formatted(date: .abbreviated, time: .shortened)
        short[date] = formatted
        return formatted
    }
}

// MARK: - Rows

private struct HistoryRow: View {
    let entry: EditHistory.Entry
    let isCurrent: Bool
    /// A step undone or clicked back past: still there until a new one.
    let isAhead: Bool
    let action: () -> Void
    let snapshot: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                Text(entry.name)
                    .font(.callout)
                    .lineLimit(1)
                    .layoutPriority(1)
                Spacer(minLength: 4)
                if let detail = entry.detail {
                    Text(detail)
                        .font(.caption)
                        .lineLimit(1)
                        .foregroundStyle(.tertiary)
                }
            }
            .foregroundStyle(isAhead ? AnyShapeStyle(.tertiary) : AnyShapeStyle(.primary))
            .padding(.horizontal, 5)
            .frame(maxWidth: .infinity, minHeight: 20, maxHeight: 20)
            .background(isCurrent ? AnyShapeStyle(.tint.opacity(0.18)) : AnyShapeStyle(.clear),
                        in: RoundedRectangle(cornerRadius: 5))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        // The section and the time, for a name cut short in a narrow column.
        .help(Text(verbatim: [entry.name, entry.detail, HistoryDateCache.fullString(for: entry.date)]
            .compactMap { $0 }.joined(separator: " · ")))
        .accessibilityAddTraits(isCurrent ? .isSelected : [])
        .contextMenu {
            Button("Create Snapshot from This Step", action: snapshot)
        }
    }
}

private struct SnapshotRow: View {
    let snapshot: EditSnapshot
    /// The picture on screen is this snapshot's.
    let isCurrent: Bool
    @Binding var renaming: UUID?
    @Environment(DevelopModel.self) private var develop
    @State private var draft = ""
    @FocusState private var focused: Bool

    var body: some View {
        HStack(spacing: 6) {
            Image(systemName: "camera.viewfinder")
                .font(.caption)
                .foregroundStyle(.secondary)
                .frame(width: 16)
                .accessibilityHidden(true)
            if renaming == snapshot.id {
                TextField("Name", text: $draft)
                    .textFieldStyle(.roundedBorder)
                    .controlSize(.small)
                    .focused($focused)
                    .onSubmit(commitRename)
                    .onExitCommand { renaming = nil }
                    .onChange(of: focused) { _, isFocused in if !isFocused { commitRename() } }
                    .onAppear {
                        draft = snapshot.name
                        focused = true
                    }
            } else {
                Text(snapshot.name)
                    .font(.callout)
                    .lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(Rectangle())
                    .onTapGesture(count: 2) { renaming = snapshot.id }
                    .onTapGesture { develop.applySnapshot(snapshot) }
                    .accessibilityAddTraits(isCurrent ? [.isSelected, .isButton] : .isButton)
                    .accessibilityAction { develop.applySnapshot(snapshot) }
            }
        }
        .padding(.horizontal, 5)
        .frame(height: 20)
        .background(isCurrent ? AnyShapeStyle(.tint.opacity(0.18)) : AnyShapeStyle(.clear),
                    in: RoundedRectangle(cornerRadius: 5))
        .help(Text("Click to apply; double-click to rename. Taken \(HistoryDateCache.shortString(for: snapshot.createdAt))."))
        .contextMenu {
            Button("Apply") { develop.applySnapshot(snapshot) }
            Button("Update with Current Settings") {
                Task { await develop.updateSnapshotWithCurrent(snapshot) }
            }
            Button("Rename") { renaming = snapshot.id }
            Divider()
            Button("Delete Snapshot", role: .destructive) {
                Task { await develop.deleteSnapshot(snapshot) }
            }
        }
    }

    private func commitRename() {
        guard renaming == snapshot.id else { return }
        let name = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        renaming = nil
        guard !name.isEmpty, name != snapshot.name else { return }
        Task { await develop.renameSnapshot(snapshot, to: name) }
    }
}
