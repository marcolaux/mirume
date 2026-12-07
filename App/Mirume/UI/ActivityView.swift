import AppKit
import MirumeCoordinator
import MirumeIngest
import SwiftUI

/// Window ▸ Activity, ⌥⌘0 — what the scans and Immich syncs of this session
/// did, and in particular what they did *not* do.
///
/// The status bar under the grid can only count. This is where "3 skipped"
/// becomes three file names, the folders they are in, and a reason for each,
/// the way Mail's Activity window turns a spinning icon into a list.
struct ActivityView: View {
    static let windowID = "activity"

    let launch: LaunchState

    @State private var selection: Selection?

    enum Selection: Hashable {
        case scan(UUID)
        case immich
        case publishing
    }

    var body: some View {
        Group {
            if case .ready(let services) = launch.phase {
                content(activity: services.activity, immich: services.immich,
                        publishing: services.publishing, cards: services.cards)
            } else {
                ContentUnavailableView("No Library Open", systemImage: "tray")
            }
        }
        .frame(minWidth: 560, idealWidth: 720, minHeight: 360, idealHeight: 520)
    }

    private func content(activity: ActivityLog, immich: ImmichService, publishing: ImmichPublishService,
                         cards: CardService) -> some View {
        VSplitView {
            List(selection: $selection) {
                Section("Scans") {
                    if activity.runs.isEmpty {
                        Text("No scans since Mirume opened.")
                            .foregroundStyle(.secondary)
                    }
                    ForEach(activity.runs) { run in
                        ScanRunRow(run: run, onStop: stopAction(for: run, cards: cards))
                            .tag(Selection.scan(run.id))
                    }
                }
                if immich.hasAccount {
                    Section("Immich") {
                        ImmichRow(immich: immich)
                            .tag(Selection.immich)
                        if publishing.isEnabled || publishing.publishedCount > 0 {
                            PublishRow(publishing: publishing)
                                .tag(Selection.publishing)
                        }
                    }
                }
            }
            .frame(minHeight: 120, idealHeight: 170)

            Group {
                switch selection {
                case .scan(let id):
                    if let run = activity.runs.first(where: { $0.id == id }) {
                        ScanRunDetail(run: run)
                    } else {
                        placeholder
                    }
                case .immich:
                    ImmichDetail(immich: immich)
                case .publishing:
                    PublishDetail(publishing: publishing)
                case nil:
                    placeholder
                }
            }
            .frame(maxWidth: .infinity, minHeight: 180, maxHeight: .infinity)
        }
        // Opening the window should show the scan someone just clicked
        // through from, not an empty pane.
        .onAppear { if selection == nil, let newest = activity.runs.first { selection = .scan(newest.id) } }
        .onChange(of: activity.runs.first?.id) { _, newest in
            if let newest, selection == nil || selection == activity.runs.dropFirst().first.map({ .scan($0.id) }) {
                selection = .scan(newest)
            }
        }
    }

    /// Stop for a project scan; none for a camera card's read, which
    /// carries no cancel closure and must not cancel a NAS scan.
    private func stopAction(for run: ActivityLog.ScanRun, cards: CardService) -> (() -> Void)? {
        guard let onCancel = run.onCancel else { return nil }
        let cardMounts = Set(cards.mountedCards.map { ActivityFormat.folderKey($0.url) })
        guard ActivityFormat.isProjectScan(run, cardMounts: cardMounts) else { return nil }
        return onCancel
    }

    private var placeholder: some View {
        ContentUnavailableView("Select a scan to see what it skipped", systemImage: "list.bullet.rectangle")
    }
}

// MARK: - Rows

private struct ScanRunRow: View {
    let run: ActivityLog.ScanRun
    /// Nil for a run Stop cannot reach — a camera card's read, which
    /// `cancelScan` does not touch.
    let onStop: (() -> Void)?

    var body: some View {
        HStack(spacing: 10) {
            Group {
                if run.isRunning {
                    ProgressView().controlSize(.small)
                } else if !run.failures.isEmpty {
                    Image(systemName: "exclamationmark.octagon.fill").foregroundStyle(.red)
                        .accessibilityLabel(Text("Error"))
                } else if run.progress.skipped > 0 || run.progress.incomplete > 0 {
                    Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.yellow)
                        .accessibilityLabel(Text("Warning"))
                } else {
                    Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
                        .accessibilityLabel(Text("Done"))
                }
            }
            .frame(width: 16)

            VStack(alignment: .leading, spacing: 1) {
                Text(ActivityFormat.title(for: run.folders))
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text(ActivityFormat.summary(of: run))
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .monospacedDigit()
            }

            Spacer()

            if run.isRunning {
                if let onStop {
                    Button("Stop", action: onStop)
                        .controlSize(.small)
                }
            } else {
                Text(run.started, style: .time)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(.vertical, 2)
    }
}

private struct ImmichRow: View {
    let immich: ImmichService

    var body: some View {
        HStack(spacing: 10) {
            Group {
                if case .syncing = immich.syncState {
                    ProgressView().controlSize(.small)
                } else if immich.lastError != nil {
                    Image(systemName: "exclamationmark.octagon.fill").foregroundStyle(.red)
                        .accessibilityLabel(Text("Error"))
                } else if (immich.unmapped?.total ?? 0) > 0 {
                    Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.yellow)
                        .accessibilityLabel(Text("Warning"))
                } else {
                    Image(systemName: "arrow.triangle.2.circlepath")
                        .foregroundStyle(.secondary)
                        .accessibilityHidden(true)
                }
            }
            .frame(width: 16)

            VStack(alignment: .leading, spacing: 1) {
                Text("Immich Sync")
                Text(status)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .monospacedDigit()
            }
        }
        .padding(.vertical, 2)
    }

    private var status: String {
        if case .syncing = immich.syncState { return String(localized: "Syncing…") }
        if let error = immich.lastError { return error }
        if let unmapped = immich.unmapped, unmapped.total > 0 {
            return String(localized: "\(unmapped.total) photos not in any mapped folder")
        }
        if let finished = immich.syncHistory.first?.finished {
            return String(localized: "Synced at \(finished.formatted(date: .omitted, time: .shortened))")
        }
        return String(localized: "Not synced this session")
    }
}

// MARK: - Scan detail

private struct ScanRunDetail: View {
    let run: ActivityLog.ScanRun

    @State private var filter: Filter = .skipped
    @State private var selected: Set<ActivityLog.Entry.ID> = []

    enum Filter: Hashable, CaseIterable {
        case skipped, incomplete, notices, ignored
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(run.failures.enumerated()), id: \.offset) { _, failure in
                FailureLine(failure: failure)
            }

            Picker("Show", selection: $filter) {
                Text("Skipped (\(run.progress.skipped))").tag(Filter.skipped)
                Text("Without Metadata (\(run.progress.incomplete))").tag(Filter.incomplete)
                Text("Notices (\(run.progress.notices))").tag(Filter.notices)
                Text("Ignored (\(ignoredTotal))").tag(Filter.ignored)
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .padding(10)

            Text(explanation)
                .font(.caption)
                .foregroundStyle(.secondary)
                .padding(.horizontal, 12)
                .padding(.bottom, 8)

            if filter == .ignored {
                IgnoredCounts(progress: run.progress)
            } else {
                issueTable
            }

            if run.overflow > 0 {
                Text("\(run.overflow) more not listed")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .padding(8)
            }
        }
        .onAppear(perform: pickInterestingFilter)
        .onChange(of: run.id) { pickInterestingFilter() }
    }

    private var issueTable: some View {
        let rows = entries
        return Table(rows, selection: $selected) {
            TableColumn("Name") { entry in
                Text(ActivityFormat.name(of: entry.issue.path))
                    .help(entry.issue.path)
            }
            TableColumn("Folder") { entry in
                Text(ActivityFormat.folder(of: entry.issue.path))
                    .foregroundStyle(.secondary)
                    .truncationMode(.head)
                    .help(entry.issue.path)
            }
            TableColumn("Reason") { entry in
                Text(ActivityFormat.reason(for: entry.issue.kind))
                    .help(entry.issue.message)
            }
        }
        .contextMenu(forSelectionType: ActivityLog.Entry.ID.self) { ids in
            let paths = paths(for: ids)
            Button("Show in Finder") {
                NSWorkspace.shared.activateFileViewerSelecting(paths.map { URL(filePath: $0) })
            }
            .disabled(paths.isEmpty)
            Button("Copy Path") { copy(paths) }
                .disabled(paths.isEmpty)
            Divider()
            if let first = rows.first(where: { ids.contains($0.id) }) {
                // The raw message names an API or an errno — the thing to
                // paste into a bug report, kept out of the column itself.
                Text(first.issue.message)
            }
        } primaryAction: { ids in
            NSWorkspace.shared.activateFileViewerSelecting(paths(for: ids).map { URL(filePath: $0) })
        }
        .onCopyCommand {
            let paths = paths(for: selected)
            return paths.isEmpty ? [] : [NSItemProvider(object: paths.joined(separator: "\n") as NSString)]
        }
        .overlay {
            if rows.isEmpty {
                Text(run.isRunning ? "Nothing so far." : "Nothing.")
                    .foregroundStyle(.secondary)
            }
        }
    }

    private var entries: [ActivityLog.Entry] {
        switch filter {
        case .skipped: run.entries(.skipped)
        case .incomplete: run.entries(.incomplete)
        case .notices: run.entries(.notice)
        case .ignored: []
        }
    }

    private var ignoredTotal: Int {
        run.progress.ignoredUnsupported + run.progress.ignoredPackages + run.progress.ignoredSymlinkedFolders
    }

    private var explanation: LocalizedStringKey {
        switch filter {
        case .skipped: "On disk, but not in Mirume."
        case .incomplete: "In Mirume, but the capture date could not be read, so these sort by modification date."
        case .notices: "Worth knowing; nothing was lost."
        case .ignored: "Passed over on purpose. Nothing here is a problem."
        }
    }

    /// Lands on the first tab that has something in it.
    private func pickInterestingFilter() {
        if run.progress.skipped > 0 || !run.failures.isEmpty { filter = .skipped }
        else if run.progress.incomplete > 0 { filter = .incomplete }
        else if run.progress.notices > 0 { filter = .notices }
        else { filter = .skipped }
    }

    private func paths(for ids: Set<ActivityLog.Entry.ID>) -> [String] {
        entries.filter { ids.contains($0.id) }.map(\.issue.path)
    }

    private func copy(_ paths: [String]) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(paths.joined(separator: "\n"), forType: .string)
    }
}

private struct FailureLine: View {
    let failure: ScanCoordinator.Failure

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Image(systemName: "exclamationmark.octagon.fill").foregroundStyle(.red)
                .accessibilityLabel(Text("Error"))
            VStack(alignment: .leading, spacing: 2) {
                if let folder = failure.url?.lastPathComponent {
                    Text("Could not read “\(folder)”. Nothing from it was added.")
                } else {
                    Text("Part of this scan could not be read. Some files were not added.")
                }
                Text(failure.message)
                    .font(.caption)
                    .monospaced()
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
    }
}

private struct IgnoredCounts: View {
    let progress: ScanCoordinator.Progress

    var body: some View {
        Form {
            LabeledContent {
                Text(progress.ignoredUnsupported, format: .number).monospacedDigit()
            } label: {
                Text("Other files")
                Text("Not photos or videos — documents, camera index files and the like.")
            }
            LabeledContent {
                Text(progress.ignoredPackages, format: .number).monospacedDigit()
            } label: {
                Text("Packages")
                Text("Apps and libraries, such as a Photos library, are not opened.")
            }
            LabeledContent {
                Text(progress.ignoredSymlinkedFolders, format: .number).monospacedDigit()
            } label: {
                Text("Linked folders")
                Text("Symbolic links to folders are not followed, so nothing is scanned twice.")
            }
        }
        .formStyle(.grouped)
    }
}

// MARK: - Immich detail

private struct ImmichDetail: View {
    let immich: ImmichService

    @Environment(\.openSettings) private var openSettings
    @AppStorage(AppSettings.Key.settingsTab) private var settingsTab = SettingsView.Pane.general.rawValue

    var body: some View {
        Form {
            if let unmapped = immich.unmapped, unmapped.total > 0 {
                Section {
                    ForEach(unmapped.folders) { folder in
                        LabeledContent {
                            Text(folder.count, format: .number).monospacedDigit()
                        } label: {
                            Text(folder.path)
                                .truncationMode(.head)
                                .lineLimit(1)
                                .textSelection(.enabled)
                        }
                    }
                } header: {
                    Text("\(unmapped.total) photos on the server are not in any mapped folder")
                } footer: {
                    HStack {
                        Text("Mirume knows about them but cannot find them on this Mac.")
                        Spacer()
                        Button("Immich Settings…", action: showImmichSettings)
                    }
                }
            }

            if immich.sharedFilesPassedOver > 0 {
                Section {
                    Text("\(immich.sharedFilesPassedOver) shared photos are outside other users’ folders in the media folder and were not added.")
                }
            }

            Section("Syncs") {
                if immich.syncHistory.isEmpty {
                    Text("Not synced this session")
                        .foregroundStyle(.secondary)
                }
                ForEach(immich.syncHistory) { record in
                    SyncRecordRow(record: record)
                }
            }
        }
        .formStyle(.grouped)
    }

    private func showImmichSettings() {
        settingsTab = SettingsView.Pane.immich.rawValue
        openSettings()
    }
}

private struct SyncRecordRow: View {
    let record: ImmichService.SyncRecord

    var body: some View {
        LabeledContent {
            if record.finished == nil {
                ProgressView().controlSize(.small)
            } else if let finished = record.finished {
                Text(ActivityFormat.duration(from: record.started, to: finished))
                    .foregroundStyle(.secondary)
                    .monospacedDigit()
            }
        } label: {
            Text(record.started, style: .time)
            if let error = record.error {
                Text(error).foregroundStyle(.red)
            } else if let report = record.report {
                Text("\(report.assetsSeen) assets read, \(report.albumsRefreshed) of \(report.albums) albums refreshed, \(report.filesLinked) files linked")
                    .monospacedDigit()
            }
        }
    }
}

// MARK: - Wording

enum ActivityFormat {
    /// A folder as a comparable path: `.` and `..` removed the way
    /// `standardizedFileURL` does, and no trailing slash. No symlink
    /// resolution — that is a filesystem call, and this runs in a view body.
    static func folderKey(_ url: URL) -> String {
        let path = url.standardizedFileURL.path(percentEncoded: false)
        return path.count > 1 && path.hasSuffix("/") ? String(path.dropLast()) : path
    }

    /// The run is one `LibraryProjectModel.cancelScan` stops: a project scan, not a
    /// camera card's read.
    ///
    /// The log does not say which is which, so it is read off the folders: a
    /// card's read registers exactly the card's mount point. Until a run has
    /// registered its first folder — a moment at its start — it cannot be
    /// told apart, and is left without Stop rather than risk a Stop on a card
    /// row cancelling the NAS scan.
    static func isProjectScan(_ run: ActivityLog.ScanRun, cardMounts: Set<String>) -> Bool {
        !run.folders.isEmpty && !run.folders.contains { cardMounts.contains(folderKey($0)) }
    }

    static func title(for folders: [URL]) -> String {
        guard !folders.isEmpty else { return String(localized: "Scan") }
        let names = folders.map(\.lastPathComponent)
        if names.count <= 3 { return names.formatted(.list(type: .and)) }
        return String(localized: "\(names.prefix(2).joined(separator: ", ")) and \(names.count - 2) more")
    }

    static func summary(of run: ActivityLog.ScanRun) -> String {
        let p = run.progress
        let found = p.new + p.existing + p.changed
        var parts = [run.isRunning
            ? String(localized: "Scanning… \(found) items")
            : String(localized: "\(found) items")]
        if p.skipped > 0 { parts.append(String(localized: "\(p.skipped) skipped")) }
        if p.incomplete > 0 { parts.append(String(localized: "\(p.incomplete) without metadata")) }
        if !run.failures.isEmpty { parts.append(String(localized: "\(run.failures.count) failed")) }
        if let finished = run.finished { parts.append(duration(from: run.started, to: finished)) }
        return parts.joined(separator: " · ")
    }

    static func duration(from start: Date, to end: Date) -> String {
        Duration.seconds(max(0, end.timeIntervalSince(start).rounded()))
            .formatted(.units(allowed: [.hours, .minutes, .seconds], width: .abbreviated))
    }

    static func name(of path: String) -> String {
        (path as NSString).lastPathComponent
    }

    static func folder(of path: String) -> String {
        (path as NSString).deletingLastPathComponent
    }

    static func reason(for kind: ScanIssue.Kind) -> String {
        switch kind {
        case .directoryUnreadable: String(localized: "Folder could not be read")
        case .rootUnreachable: String(localized: "Could not be reached")
        case .rootIsPackage: String(localized: "A package, such as an app or a library — not opened")
        case .keySetRejected: String(localized: "The volume refused a fast listing; read the slow way")
        case .depthLimitReached: String(localized: "Nested too deeply — not looked inside")
        case .droppedFileUnsupported: String(localized: "Not a photo or video Mirume can show")
        case .fileUnidentified: String(localized: "Could not be read to identify it")
        case .rootAlreadyCovered: String(localized: "Already inside another dropped folder")
        case .metadataUnreadable: String(localized: "Capture date and camera details could not be read")
        }
    }
}

// MARK: - Publishing edited photos to Immich

private struct PublishRow: View {
    let publishing: ImmichPublishService

    var body: some View {
        HStack(spacing: 10) {
            Group {
                if publishing.status.isWorking {
                    ProgressView().controlSize(.small)
                } else if publishing.status.lastError != nil {
                    Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.yellow)
                        .accessibilityLabel(Text("Warning"))
                } else if publishing.status.pending > 0 {
                    Image(systemName: "clock").foregroundStyle(.secondary)
                        .accessibilityLabel(Text("Pending"))
                } else {
                    Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
                        .accessibilityLabel(Text("Done"))
                }
            }
            .frame(width: 16)
            VStack(alignment: .leading, spacing: 1) {
                Text("Edited photos to Immich")
                Text(line)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
    }

    private var line: String {
        let status = publishing.status
        if let name = status.currentName { return String(localized: "Publishing \(name)…") }
        return String(localized: "\(status.published) published, \(status.pending) pending")
    }
}

private struct PublishDetail: View {
    let publishing: ImmichPublishService

    var body: some View {
        let status = publishing.status
        Form {
            LabeledContent("Published") { Text("\(status.published)") }
            LabeledContent("Pending") { Text("\(status.pending)") }
            LabeledContent("Not stacked") { Text("\(status.notStacked)") }
            if let folder = publishing.editsRoot {
                LabeledContent("Edits Folder") { Text(folder.path).lineLimit(2).truncationMode(.head) }
            }
            if let error = status.lastError {
                LabeledContent("Last problem") { Text(error).foregroundStyle(.red) }
            }
            HStack {
                Button("Publish Now") { publishing.publishNow() }
                    .disabled(!publishing.isReady || status.pending == 0)
            }
        }
        .formStyle(.grouped)
    }
}
