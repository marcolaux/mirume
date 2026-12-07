import Foundation
import MirumeCoordinator
import MirumeCore
import MirumeDB
import MirumeIngest
import Observation

/// The import session (PLAN.md, "Import sessions"): photos and folders the
/// user dropped on "Import Session", browsed like a card in the slot.
///
/// One per app, like `CardService`, so every window's sidebar shows the same
/// session and an import from it in one window dims the tiles in all of them.
/// The session is only a list of what was dropped. Its files are ordinary
/// library rows under the roots the scan registered — read, never written,
/// and never part of a project until an import's copies are.
///
/// Clearing it forgets the list. Nothing on disk is touched, and there is no
/// volume to eject: the folders are wherever the user keeps them.
@MainActor
@Observable
final class ImportSessionService {
    /// What was dropped, oldest first.
    private(set) var entries: [ImportSessionEntry] = []
    /// What the library holds of it right now.
    private(set) var contents = ImportSessionContents()
    /// Drops being read, queued ones included.
    private(set) var activeReads = 0
    /// Imports running from the session, in any window.
    private(set) var importCount = 0
    /// Bumped whenever `contents` or `entries` change, for windows to re-scope.
    private(set) var version = 0

    @ObservationIgnored private let library: LibraryDatabase
    @ObservationIgnored private let coordinator: ScanCoordinator
    @ObservationIgnored private let activity: ActivityLog
    @ObservationIgnored private var reads: Task<Void, Never>?
    @ObservationIgnored private var fingerprinting: Task<Void, Never>?
    @ObservationIgnored private var pendingRefresh: Task<Void, Never>?
    /// Files a read has found since the grid last heard.
    @ObservationIgnored private var arrived: Set<FileID> = []
    /// Bumped by `clear()`, so a read still running for the old session drops
    /// what it finds instead of bringing the session back.
    @ObservationIgnored private var generation = 0

    init(library: LibraryDatabase, coordinator: ScanCoordinator, activity: ActivityLog) {
        self.library = library
        self.coordinator = coordinator
        self.activity = activity
    }

    /// Picks up the session the app had when it quit. From the library alone:
    /// no disk is read until something new is dropped.
    func start() {
        entries = Self.loadEntries()
        guard !entries.isEmpty else { return }
        version &+= 1
        Task { await refresh() }
    }

    func stop() {
        reads?.cancel()
        fingerprinting?.cancel()
        pendingRefresh?.cancel()
    }

    var isActive: Bool { !entries.isEmpty }
    var isReading: Bool { activeReads > 0 }
    var isImporting: Bool { importCount > 0 }
    /// The parts an import reads, one per root.
    var parts: [CardImporter.SessionPart] { ImportSessionPlan.parts(of: entries) }
    /// Folders no import may write into.
    var folderPaths: [String] { entries.map(\.folderPath) }

    func beginImport() { importCount += 1 }
    func endImport() { importCount = max(0, importCount - 1) }

    // MARK: - Adding

    struct AddOutcome {
        var added = 0
        var alreadyIn = 0
        var unreachable = 0
    }

    /// Appends `urls` to the session and reads what is new. Returns once the
    /// session's list has changed; the read goes on in the background.
    @discardableResult
    func add(_ urls: [URL]) async -> AddOutcome {
        let incoming = await Self.entries(for: urls)
        var outcome = AddOutcome(unreachable: urls.count - incoming.count)
        let plan = ImportSessionPlan.adding(incoming, to: entries)
        outcome.alreadyIn = plan.alreadyIn.count
        let before = Set(entries.map(\.path))
        outcome.added = plan.entries.count { !before.contains($0.path) }
        if plan.entries != entries {
            entries = plan.entries
            save()
            version &+= 1
        }
        guard !plan.toScan.isEmpty else { return outcome }
        read(plan.toScan)
        return outcome
    }

    /// Reads entries into the library, one drop after another: two reads of
    /// one disk would share its queue anyway, and the second may name a
    /// folder the first has just registered.
    private func read(_ toScan: [ImportSessionEntry]) {
        let previous = reads
        let generation = generation
        activeReads += 1
        reads = Task { [weak self, coordinator, activity] in
            await previous?.value
            defer {
                if let self, self.generation == generation { self.activeReads -= 1 }
            }
            guard !Task.isCancelled else { return }
            let run = activity.begin()
            defer { activity.end(run) }
            Trace.note("import session read \(toScan.count) item(s)")
            var registered: [String: RootID] = [:]
            for await event in await coordinator.ingest(toScan.map(\.url)) {
                guard let self, self.generation == generation else { return }
                switch event {
                case .rootRegistered(let id, let url):
                    activity.registered(url, in: run)
                    registered[ImportSessionEntry.normalized(url.path(percentEncoded: false))] = id
                    self.assign(registered)
                case .ingested(let ids):
                    // Shown as they are found, like a card's files, half a
                    // second at a time: every change of scope is a new query.
                    self.arrived.formUnion(ids)
                    self.scheduleRefresh()
                case .progress(let progress): activity.update(progress, in: run)
                case .issue(let issue): activity.record(issue, in: run)
                case .failed(let failure): activity.record(failure, in: run)
                case .finished(let progress): activity.end(run, progress: progress)
                default: break
                }
            }
            guard let self, self.generation == generation else { return }
            self.assign(registered)
            await self.refresh()
            self.fingerprint()
        }
    }

    private func assign(_ registered: [String: RootID]) {
        let assigned = ImportSessionPlan.assigning(roots: registered, to: entries)
        guard assigned != entries else { return }
        entries = assigned
        save()
        version &+= 1
    }

    /// Reads a fingerprint of each new file, so a shot already in the library
    /// shows as imported. About 192 KiB per file, like a card's.
    private func fingerprint() {
        fingerprinting?.cancel()
        let parts = parts
        let importer = CardImporter(library: library)
        let generation = generation
        fingerprinting = Task { [weak self] in
            for part in parts {
                guard !Task.isCancelled else { return }
                await importer.fingerprint(
                    rootID: part.rootID, cardURL: part.url, volumeID: part.volumeID, names: part.names)
            }
            guard let self, self.generation == generation else { return }
            await self.refresh()
        }
    }

    // MARK: - Reading the library

    /// Re-reads the session's files and which are already imported.
    func refresh() async {
        let generation = generation
        let parts = parts
        guard let fresh = try? await ImportSessionContents.read(parts, from: library),
              self.generation == generation
        else { return }
        // A read still running has found files whose root it has not yet
        // named; keep them on screen until it has.
        var merged = fresh
        if isReading { merged.files.formUnion(contents.files.union(arrived)) }
        arrived = []
        guard merged != contents else { return }
        contents = merged
        version &+= 1
    }

    /// At most two library reads a second while a big folder streams in.
    private func scheduleRefresh() {
        guard pendingRefresh == nil else { return }
        pendingRefresh = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(500))
            guard let self else { return }
            self.pendingRefresh = nil
            await self.refresh()
        }
    }

    // MARK: - Clearing

    /// Forgets the session. Every file stays exactly where it is; the copies
    /// an import made stay in the library.
    func clear() {
        guard !isImporting else { return }
        generation &+= 1
        reads?.cancel()
        reads = nil
        fingerprinting?.cancel()
        fingerprinting = nil
        pendingRefresh?.cancel()
        pendingRefresh = nil
        activeReads = 0
        arrived = []
        entries = []
        contents = ImportSessionContents()
        save()
        version &+= 1
    }

    // MARK: - Persistence

    private static let entriesKey = "importSession.entries"

    private func save() {
        let defaults = UserDefaults.standard
        if entries.isEmpty {
            defaults.removeObject(forKey: Self.entriesKey)
        } else if let data = try? JSONEncoder().encode(entries) {
            defaults.set(data, forKey: Self.entriesKey)
        }
    }

    private static func loadEntries() -> [ImportSessionEntry] {
        guard let data = UserDefaults.standard.data(forKey: entriesKey),
              let entries = try? JSONDecoder().decode([ImportSessionEntry].self, from: data)
        else { return [] }
        return entries
    }

    /// Off the main actor: resolving a path and asking its volume what it is
    /// can wait on a NAS.
    @concurrent
    private nonisolated static func entries(for urls: [URL]) async -> [ImportSessionEntry] {
        urls.compactMap(ImportSessionEntry.make)
    }
}
