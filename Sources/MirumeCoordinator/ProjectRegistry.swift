import Darwin
import Foundation
import MirumeCore
import MirumeDB
import Observation

/// One open `.mirume` project shared across every window currently
/// displaying it in this process.
///
/// Owns the single `ProjectDocument` connection, its 60-second lock heartbeat,
/// its single `MembershipScope` in `LibraryDatabase`, and the canonical
/// `membership` and `rootIDs` sets. Mutations from any window go through here
/// so every other window sharing the project updates live through Observation
/// and GRDB's `scope_member` notifications.
@MainActor
@Observable
public final class SharedProject {
    private static let heartbeatInterval: Duration = .seconds(60)
    private static let viewStateSaveDelay: Duration = .seconds(1)
    /// A layout write waits this long after the last change: a divider drag
    /// or a scroll is one write when it settles, never one per frame against
    /// a `synchronous = FULL` file that may be on the NAS.
    static let workspaceLayoutSaveDelay: Duration = .milliseconds(500)

    public let key: ProjectRegistry.FileKey
    public let document: ProjectDocument
    public private(set) var membership: Set<FileID> = []
    public private(set) var membershipScope = MembershipScope.empty
    public private(set) var rootIDs: Set<RootID> = []
    public internal(set) var refCount = 0
    /// Most recent view state loaded or written by any window on this project.
    /// Newly attached windows read this once as their initial state, then keep
    /// their own local view state in memory.
    public private(set) var viewState = ProjectViewState()
    /// Non-nil if binding `membership` into `LibraryDatabase` failed.
    public private(set) var membershipFailure: String?
    /// The project's tab and split layout (`SavedWorkspaceLayout` JSON): the
    /// document's v4 row, else its v2 workspace migrated, else its v1 view
    /// state wrapped as one tab — and from then on the latest any window
    /// handed to `saveWorkspaceLayout`, read-only projects included. What a
    /// window opening this project fresh starts from. Nil only when nothing
    /// could be read.
    public private(set) var workspaceLayoutData: Data?
    /// The window session (`ProjectSession.writerID`) whose layout this
    /// project records: the most recently focused one. Others' layouts stay in
    /// `session.json` only.
    @ObservationIgnored public var workspaceLayoutWriter: UUID?

    public var url: URL { document.url }
    public var isReadOnly: Bool { document.isReadOnly }
    public var lockHolder: ProjectLockHolder? { document.blockedBy }
    public var projectID: UUID? { document.projectID }

    @ObservationIgnored private let library: LibraryDatabase
    @ObservationIgnored private var heartbeat: Task<Void, Never>?
    @ObservationIgnored private var viewStateWrite: Task<Void, Never>?
    @ObservationIgnored private var pendingViewState: ProjectViewState?
    @ObservationIgnored private var lastPersistedViewState: ProjectViewState?
    @ObservationIgnored private var layoutWrite: Task<Void, Never>?
    @ObservationIgnored private var pendingLayoutData: Data?
    @ObservationIgnored private var lastPersistedLayoutData: Data?

    init(key: ProjectRegistry.FileKey, document: ProjectDocument, library: LibraryDatabase) {
        self.key = key
        self.document = document
        self.library = library
    }

    func loadInitialState() async {
        membership = (try? await document.membershipSet()) ?? []
        await bindMembership()
        rootIDs = Set((try? await document.roots())?.map(\.id) ?? [])
        let loaded = (try? await document.viewState()) ?? ProjectViewState()
        viewState = loaded
        lastPersistedViewState = loaded
        let stored: Data? = try? await document.workspaceLayoutJSON()
        lastPersistedLayoutData = stored
        workspaceLayoutData = await Self.layoutData(stored: stored, document: document, viewState: loaded)
        startHeartbeat()
    }

    /// The v4 row when it decodes, else the v2 workspace migrated, else the
    /// v1 view state wrapped. Nothing here is written back: a fallback is
    /// what the project *would* show, and becomes the v4 row only when a
    /// window saves a layout of its own.
    private static func layoutData(stored: Data?, document: ProjectDocument, viewState: ProjectViewState) async -> Data? {
        if let stored, SavedWorkspaceLayout.decode(from: stored) != nil { return stored }
        if let v2 = try? await document.rawV2Workspace() {
            return try? SavedWorkspaceLayout.migrating(v2Workspace: v2).encoded()
        }
        return try? SavedWorkspaceLayout.wrapping(viewState: viewState).encoded()
    }

    private func bindMembership() async {
        let previous = membershipScope
        membershipScope = .empty
        if previous != .empty { try? await library.releaseMembership(previous) }
        guard !membership.isEmpty else {
            membershipFailure = nil
            return
        }
        do {
            membershipScope = try await library.bindMembership(membership)
            membershipFailure = nil
        } catch {
            membershipFailure = error.localizedDescription
        }
    }

    private func startHeartbeat() {
        guard !document.isReadOnly else { return }
        heartbeat?.cancel()
        heartbeat = Task { [document] in
            while !Task.isCancelled {
                try? await Task.sleep(for: Self.heartbeatInterval)
                guard !Task.isCancelled else { return }
                try? await document.refreshLock()
            }
        }
    }

    // MARK: - View state

    public func saveViewState(_ state: ProjectViewState) {
        guard !document.isReadOnly, state != lastPersistedViewState else {
            viewState = state
            return
        }
        viewState = state
        pendingViewState = state
        guard viewStateWrite == nil else { return }
        viewStateWrite = Task { [weak self, document] in
            try? await Task.sleep(for: Self.viewStateSaveDelay)
            guard let self, !Task.isCancelled else { return }
            self.viewStateWrite = nil
            guard let latest = self.pendingViewState else { return }
            self.pendingViewState = nil
            guard latest != self.lastPersistedViewState else { return }
            if (try? await document.saveViewState(latest)) != nil {
                self.lastPersistedViewState = latest
            }
        }
    }

    // MARK: - Workspace layout

    /// Records `data` (`SavedWorkspaceLayout` JSON) as the project's layout,
    /// written to the document 500 ms after the last call — a true debounce,
    /// so a divider drag or a scroll costs one durable write when it stops.
    /// Read-only projects keep it in memory for windows opening the project
    /// in this session, and write nothing (and report nothing).
    public func saveWorkspaceLayout(_ data: Data) {
        workspaceLayoutData = data
        guard !document.isReadOnly else { return }
        guard data != lastPersistedLayoutData else {
            pendingLayoutData = nil
            layoutWrite?.cancel()
            layoutWrite = nil
            return
        }
        pendingLayoutData = data
        layoutWrite?.cancel()
        layoutWrite = Task { [weak self] in
            try? await Task.sleep(for: Self.workspaceLayoutSaveDelay)
            guard let self, !Task.isCancelled else { return }
            self.layoutWrite = nil
            await self.writePendingLayout()
        }
    }

    /// Writes a pending layout now: on a project switch, a window closing,
    /// `Save As…`, and teardown.
    public func flushWorkspaceLayout() async {
        layoutWrite?.cancel()
        layoutWrite = nil
        await writePendingLayout()
    }

    private func writePendingLayout() async {
        guard let data = pendingLayoutData, !document.isReadOnly else {
            pendingLayoutData = nil
            return
        }
        pendingLayoutData = nil
        guard data != lastPersistedLayoutData else { return }
        if (try? await document.saveWorkspaceLayoutJSON(data)) != nil {
            lastPersistedLayoutData = data
        }
    }

    // MARK: - Contents

    public func addRoot(_ id: RootID, url: URL, displayName: String?) async {
        guard !document.isReadOnly else { return }
        try? await document.addRoot(ProjectRoot(
            id: id,
            path: url.path(percentEncoded: false),
            displayName: displayName
        ))
        rootIDs.insert(id)
    }

    public func addFiles(_ ids: [FileID]) async {
        guard !document.isReadOnly, !ids.isEmpty else { return }
        let fresh = ids.filter { !membership.contains($0) }
        guard !fresh.isEmpty else { return }
        membership.formUnion(fresh)
        if membershipScope == .empty {
            await bindMembership()
        } else {
            try? await library.addMembers(fresh, to: membershipScope)
        }
        try? await document.addToMembership(fresh)
    }

    public func removeRoot(_ id: RootID) async {
        guard !document.isReadOnly else { return }
        let underRoot = (try? await library.itemIDs(GridQuery(scope: GridScope(roots: [id])), includingBinned: true)) ?? []
        let leaving = membership.intersection(underRoot)
        try? await document.removeRoot(id)
        if !leaving.isEmpty {
            try? await document.removeFromProject(Array(leaving))
            membership.subtract(leaving)
            if membershipScope != .empty {
                try? await library.removeMembers(Array(leaving), from: membershipScope)
            }
        }
        rootIDs.remove(id)
    }

    /// Adopts whatever the library already holds, once, for an empty untitled session.
    public func adoptLibraryIfEmpty(isUntitled: Bool) async {
        guard isUntitled, !document.isReadOnly else { return }
        guard let roots = try? await document.roots(), roots.isEmpty else { return }
        guard let sources = try? await library.sources(), !sources.isEmpty else { return }
        for source in sources {
            try? await document.addRoot(ProjectRoot(
                id: source.id,
                path: source.url.path(percentEncoded: false),
                displayName: source.displayName
            ))
            rootIDs.insert(source.id)
        }
        let scope = GridScope(roots: rootIDs)
        guard let ids = try? await library.itemIDs(GridQuery(scope: scope), includingBinned: true) else { return }
        try? await document.setMembership(ids)
        membership = Set(ids)
        await bindMembership()
    }

    public func exportCopy(to destination: URL) async throws {
        // Flush any pending viewState first so the exported copy reflects the
        // latest layout.
        if let pending = pendingViewState, !document.isReadOnly {
            pendingViewState = nil
            viewStateWrite?.cancel()
            viewStateWrite = nil
            if (try? await document.saveViewState(pending)) != nil {
                lastPersistedViewState = pending
            }
        }
        await flushWorkspaceLayout()
        try await document.exportCopy(to: destination)
    }

    // MARK: - Teardown

    func flushAndRelease() async {
        heartbeat?.cancel()
        heartbeat = nil
        viewStateWrite?.cancel()
        viewStateWrite = nil
        if let pending = pendingViewState, !document.isReadOnly {
            pendingViewState = nil
            try? await document.saveViewState(pending)
        }
        await flushWorkspaceLayout()
        try? await document.releaseLock()
        let scope = membershipScope
        membershipScope = .empty
        if scope != .empty {
            try? await library.releaseMembership(scope)
        }
    }

    /// Captures the pending state and stops timers synchronously for
    /// `applicationWillTerminate`, returning what needs to be flushed off-main.
    func prepareForTermination() -> TerminationFlush {
        heartbeat?.cancel()
        heartbeat = nil
        viewStateWrite?.cancel()
        viewStateWrite = nil
        layoutWrite?.cancel()
        layoutWrite = nil
        let pending = document.isReadOnly ? nil : pendingViewState
        pendingViewState = nil
        let layout = document.isReadOnly || pendingLayoutData == lastPersistedLayoutData ? nil : pendingLayoutData
        pendingLayoutData = nil
        return TerminationFlush(document: document, pendingViewState: pending, pendingLayoutData: layout)
    }

    /// What `shutdownAll` still has to write for one project, off the main
    /// actor.
    struct TerminationFlush: Sendable {
        let document: ProjectDocument
        let pendingViewState: ProjectViewState?
        let pendingLayoutData: Data?
    }
}

/// Ref-counted registry of all `.mirume` projects currently open in this
/// process, plus the single shared project-history observation.
///
/// Multiple windows opening the same project file share one `SharedProject`
/// (one SQLite connection, one advisory lock, one `MembershipScope`), while
/// separate processes continue to arbitrate via `ProjectDocument`'s advisory
/// lock.
@MainActor
@Observable
public final class ProjectRegistry {
    /// Canonical identity for a project file on disk.
    ///
    /// Uses `(st_dev, st_ino)` via `stat` when the file exists so symlinks and
    /// case-variant paths on APFS/SMB resolve to the exact same `SharedProject`,
    /// falling back to the canonicalized path before a new file is created.
    public enum FileKey: Hashable, Sendable {
        case inode(device: UInt64, inode: UInt64)
        case path(String)
    }

    public let untitledURL: URL
    public private(set) var openProjects: [FileKey: SharedProject] = [:]
    public private(set) var history: [ProjectHistoryEntry] = []

    @MainActor
    private final class WaiterCount {
        var count = 1
    }

    private final class InFlight {
        let task: Task<SharedProject, any Error>
        let waiters: WaiterCount
        init(task: Task<SharedProject, any Error>, waiters: WaiterCount) {
            self.task = task
            self.waiters = waiters
        }
    }

    @ObservationIgnored private let library: LibraryDatabase
    @ObservationIgnored private var inFlight: [FileKey: InFlight] = [:]
    @ObservationIgnored private var releasing: [FileKey: Task<Void, Never>] = [:]
    @ObservationIgnored private var historyObservation: Task<Void, Never>?

    public init(location: DatabaseLocation, library: LibraryDatabase, untitledName: String = "Untitled.mirume") {
        self.untitledURL = location.directory.appending(path: untitledName, directoryHint: .notDirectory)
        self.library = library
        observeHistory()
    }

    // MARK: - Acquire / Release

    /// Opens or joins the `SharedProject` at `url`, incrementing its `refCount`.
    /// Concurrent callers for the same file share one open task.
    public func acquire(url: URL, renewingID: Bool = false) async throws -> SharedProject {
        let initialKey = await Self.fileKey(for: url)
        let pathKey = Self.pathKey(for: url)

        if let existing = openProjects[initialKey] ?? openProjects[pathKey] {
            existing.refCount += 1
            return existing
        }

        if let pending = inFlight[initialKey] ?? inFlight[pathKey] {
            pending.waiters.count += 1
            return try await pending.task.value
        }

        // Wait for any in-flight release of this exact file so its lock token
        // is removed from `ProjectDocument.liveTokens` before we reopen it.
        if let pendingRelease = releasing[initialKey] ?? releasing[pathKey] {
            await pendingRelease.value
            if let existing = openProjects[initialKey] ?? openProjects[pathKey] {
                existing.refCount += 1
                return existing
            }
            if let pending = inFlight[initialKey] ?? inFlight[pathKey] {
                pending.waiters.count += 1
                return try await pending.task.value
            }
        }

        let library = self.library
        let untitledURL = self.untitledURL
        let waiters = WaiterCount()
        let task = Task<SharedProject, any Error> { [weak self, waiters] in
            let document = try await Self.openDocument(at: url)
            let finalKey = await Self.fileKey(for: url)
            let shared = SharedProject(key: finalKey, document: document, library: library)
            await shared.loadInitialState()
            if url.standardizedFileURL != untitledURL.standardizedFileURL {
                Task {
                    try? await library.recordProjectOpened(document, renewingID: renewingID)
                }
            }
            guard let self else {
                await shared.flushAndRelease()
                throw CancellationError()
            }
            let count = waiters.count
            self.inFlight.removeValue(forKey: initialKey)
            self.inFlight.removeValue(forKey: pathKey)
            if let existing = self.openProjects[shared.key] {
                await shared.flushAndRelease()
                existing.refCount += count
                return existing
            }
            shared.refCount = count
            self.openProjects[shared.key] = shared
            return shared
        }

        let entry = InFlight(task: task, waiters: waiters)
        inFlight[initialKey] = entry
        inFlight[pathKey] = entry
        do {
            return try await task.value
        } catch {
            if inFlight[initialKey] === entry { inFlight.removeValue(forKey: initialKey) }
            if inFlight[pathKey] === entry { inFlight.removeValue(forKey: pathKey) }
            throw error
        }
    }

    /// Decrements `project.refCount`. When the last holder lets go, flushes any
    /// pending view state and releases the advisory lock and `MembershipScope`.
    /// Returns the remaining `refCount` (0 if released).
    @discardableResult
    public func release(_ project: SharedProject) async -> Int {
        project.refCount = max(0, project.refCount - 1)
        guard project.refCount == 0 else { return project.refCount }
        if openProjects[project.key] === project {
            openProjects.removeValue(forKey: project.key)
        }
        let key = project.key
        let pathKey = Self.pathKey(for: project.url)
        let releaseTask = Task {
            await project.flushAndRelease()
        }
        releasing[key] = releaseTask
        releasing[pathKey] = releaseTask
        await releaseTask.value
        if releasing[key] == releaseTask { releasing.removeValue(forKey: key) }
        if releasing[pathKey] == releaseTask { releasing.removeValue(forKey: pathKey) }
        return 0
    }

    /// Whether `url` is currently open (or opening) in any window, optionally
    /// excluding `excluded` (used to allow saving onto a different path while
    /// blocking overwriting another open window's project).
    public func isOpen(at url: URL, excluding excluded: SharedProject? = nil) async -> Bool {
        let key = await Self.fileKey(for: url)
        let pathKey = Self.pathKey(for: url)
        if let existing = openProjects[key] ?? openProjects[pathKey], existing !== excluded {
            return true
        }
        if inFlight[key] != nil || inFlight[pathKey] != nil {
            return true
        }
        return false
    }

    /// Returns the currently open `SharedProject` for `url`, if any.
    public func openProject(at url: URL) async -> SharedProject? {
        let key = await Self.fileKey(for: url)
        let pathKey = Self.pathKey(for: url)
        return openProjects[key] ?? openProjects[pathKey]
    }

    /// Synchronous termination flush for `applicationWillTerminate`: flushes
    /// pending view states and workspace layouts and releases locks for ALL open projects concurrently
    /// within a bounded 2-second timeout.
    public func shutdownAll() {
        historyObservation?.cancel()
        historyObservation = nil
        let targets = Array(openProjects.values).map { $0.prepareForTermination() }
        openProjects.removeAll()
        guard !targets.isEmpty else { return }

        let finished = DispatchSemaphore(value: 0)
        Task.detached {
            await withTaskGroup(of: Void.self) { group in
                for target in targets {
                    group.addTask {
                        if let state = target.pendingViewState {
                            try? await target.document.saveViewState(state)
                        }
                        if let layout = target.pendingLayoutData {
                            try? await target.document.saveWorkspaceLayoutJSON(layout)
                        }
                        try? await target.document.releaseLock()
                    }
                }
            }
            finished.signal()
        }
        _ = finished.wait(timeout: .now() + 2)
    }

    // MARK: - History

    private func observeHistory() {
        historyObservation?.cancel()
        historyObservation = Task { [weak self, library] in
            do {
                for try await entries in library.observeProjectHistory() {
                    guard let self else { return }
                    self.history = entries
                }
            } catch {
                // Cancellation or DB shutdown.
            }
        }
    }

    public func forget(_ entry: ProjectHistoryEntry) async throws {
        try await library.forgetProject(id: entry.id)
    }

    public func relocate(_ entry: ProjectHistoryEntry, to url: URL) async throws {
        try await library.relocateProject(
            id: entry.id,
            to: url.path(percentEncoded: false),
            displayName: url.deletingPathExtension().lastPathComponent
        )
    }

    public func clearHistory() async throws {
        try await library.clearProjectHistory()
    }

    // MARK: - File identity & off-main open

    @concurrent
    public nonisolated static func fileKey(for url: URL) async -> FileKey {
        let path = url.path(percentEncoded: false)
        var st = stat()
        if stat(path, &st) == 0 {
            return .inode(device: UInt64(bitPattern: Int64(st.st_dev)), inode: UInt64(st.st_ino))
        }
        return pathKey(for: url)
    }

    public nonisolated static func pathKey(for url: URL) -> FileKey {
        .path(url.resolvingSymlinksInPath().standardizedFileURL.path(percentEncoded: false))
    }

    @concurrent
    private nonisolated static func openDocument(at url: URL) async throws -> ProjectDocument {
        try ProjectDocument(contentsOf: url)
    }
}
