import Foundation
import MirumeCoordinator
import MirumeIngest
import Observation

/// What the scans of this session did, for the Activity window.
///
/// The status bar can only count; this is where the counts are spelled out —
/// which file, in which folder, and why. Memory only, on purpose: the app's
/// list of the bytes it writes is short and this is not on it, and like Mail's
/// Activity window it answers "what just happened", not "what happened last
/// week".
@Observable
final class ActivityLog {
    struct Entry: Identifiable, Hashable {
        let id: Int
        let issue: ScanIssue
    }

    struct ScanRun: Identifiable {
        let id = UUID()
        let started = Date()
        var finished: Date?
        /// Every folder the scan registered, in the order it did.
        var folders: [URL] = []
        var progress = ScanCoordinator.Progress()
        var failures: [ScanCoordinator.Failure] = []
        /// Newest last, at most `issueLimit`.
        var entries: [Entry] = []
        /// Issues past `issueLimit`, counted and not kept.
        var overflow = 0
        /// Optional cancellation handler for the scan that created this run.
        /// Nil for camera card reads (not stoppable from Activity) and cleared
        /// once the run finishes so closed windows are never retained.
        var onCancel: (() -> Void)?

        var isRunning: Bool { finished == nil }

        func entries(_ severity: ScanIssue.Severity) -> [Entry] {
            entries.filter { $0.issue.severity == severity }
        }
    }

    /// Newest first.
    private(set) var runs: [ScanRun] = []

    /// A failing NAS can name every file it holds. Five thousand rows is far
    /// more than anyone reads and a few hundred kilobytes; the rest is a count.
    static let issueLimit = 5_000
    static let runLimit = 10

    /// Issues arrive one event at a time and can arrive by the thousand. Each
    /// append to `runs` invalidates every view reading it, so they are held
    /// here and moved across a few times a second instead.
    @ObservationIgnored private var pending: [UUID: [ScanIssue]] = [:]
    @ObservationIgnored private var flushTask: Task<Void, Never>?
    private static let flushInterval: Duration = .milliseconds(250)

    func begin(onCancel: (() -> Void)? = nil) -> UUID {
        var run = ScanRun()
        run.onCancel = onCancel
        runs.insert(run, at: 0)
        if runs.count > Self.runLimit { runs.removeLast(runs.count - Self.runLimit) }
        return run.id
    }

    func registered(_ folder: URL, in id: UUID) {
        modify(id) { $0.folders.append(folder) }
    }

    func update(_ progress: ScanCoordinator.Progress, in id: UUID) {
        modify(id) { $0.progress = progress }
    }

    func record(_ failure: ScanCoordinator.Failure, in id: UUID) {
        modify(id) { $0.failures.append(failure) }
    }

    func record(_ issue: ScanIssue, in id: UUID) {
        pending[id, default: []].append(issue)
        guard flushTask == nil else { return }
        flushTask = Task { [weak self] in
            try? await Task.sleep(for: Self.flushInterval)
            self?.flush()
        }
    }

    /// Finished or cancelled — either way, nothing more is coming.
    func end(_ id: UUID, progress: ScanCoordinator.Progress? = nil) {
        flush()
        modify(id) { run in
            if let progress { run.progress = progress }
            if run.finished == nil { run.finished = Date() }
            run.onCancel = nil
        }
    }

    func clearFinished() {
        runs.removeAll { !$0.isRunning }
    }

    private func flush() {
        flushTask?.cancel()
        flushTask = nil
        let batches = pending
        pending.removeAll()
        for (id, issues) in batches {
            modify(id) { run in
                let room = max(0, Self.issueLimit - run.entries.count)
                let base = run.entries.count
                for (offset, issue) in issues.prefix(room).enumerated() {
                    run.entries.append(Entry(id: base + offset, issue: issue))
                }
                run.overflow += max(0, issues.count - room)
            }
        }
    }

    private func modify(_ id: UUID, _ change: (inout ScanRun) -> Void) {
        guard let index = runs.firstIndex(where: { $0.id == id }) else { return }
        change(&runs[index])
    }
}
