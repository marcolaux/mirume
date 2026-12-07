import Foundation
import MirumeCoordinator
import MirumeCore
import MirumeDB
import MirumeDevelop
import Observation

/// Per-window handle onto a ref-counted `SharedProject` in `ProjectRegistry`.
///
/// Multiple windows displaying the same `.mirume` file share one
/// `SharedProject` (one SQLite connection, one advisory lock, one
/// `MembershipScope`), while each window keeps its own `viewState`, `failure`,
/// `openFailure`, and `generation`.
@MainActor
@Observable
final class ProjectSession {
    static let untitledName = ProjectRestore.untitledName
    private static let lastProjectKey = "lastProjectPath"

    /// The shared project this window is currently attached to.
    private(set) var shared: SharedProject?
    /// Where *this* window was looking when it opened or last changed view
    /// state: sort, filter, sidebar selection, grid selection and scroll
    /// anchor. Seeded from `SharedProject.viewState` on attach, then kept
    /// window-local (writing back debounced to `SharedProject`).
    private(set) var viewState = ProjectViewState()
    private(set) var failure: String?
    private(set) var openFailure: ProjectOpenFailure?

    /// Bumped every time this window switches to a different project. A scan
    /// that started against one project must not keep writing into the next one
    /// the user opens.
    private(set) var generation = 0

    @ObservationIgnored private let registry: ProjectRegistry
    @ObservationIgnored private let legacyRecentsStore: LegacyRecentsStore
    /// This window's name as a writer of its project's tab and split layout
    /// (`SharedProject.workspaceLayoutWriter`).
    @ObservationIgnored let layoutWriterID = UUID()

    init(registry: ProjectRegistry, legacyRecents: LegacyRecentsStore) {
        self.registry = registry
        self.legacyRecentsStore = legacyRecents
    }

    // MARK: - Forwarded project state

    var document: ProjectDocument? { shared?.document }
    var membership: Set<FileID> { shared?.membership ?? [] }
    var membershipScope: MembershipScope { shared?.membershipScope ?? .empty }
    var rootIDs: Set<RootID> { shared?.rootIDs ?? [] }
    var fileKey: ProjectRegistry.FileKey? { shared?.key }

    var history: [ProjectHistoryEntry] { registry.history }
    var legacyRecents: [URL] { legacyRecentsStore.urls }
    var untitledURL: URL { registry.untitledURL }

    var url: URL? { shared?.url }

    /// True while this window holds the app-managed untitled session.
    var isUntitled: Bool {
        guard let url else { return false }
        return url.standardizedFileURL == untitledURL.standardizedFileURL
    }

    var title: String {
        guard let url else { return String(localized: "Mirume") }
        return isUntitled
            ? String(localized: "Untitled Project")
            : url.deletingPathExtension().lastPathComponent
    }

    /// Read-only because another *process* holds the document (never because
    /// another window in this process shares it).
    var isReadOnly: Bool { shared?.isReadOnly ?? false }
    var lockHolder: ProjectLockHolder? { shared?.lockHolder }

    func clearFailure() {
        failure = nil
        openFailure = nil
    }

    func report(_ reason: ProjectOpenFailure) {
        openFailure = reason
        failure = reason.message
    }

    // MARK: - Opening & lifecycle

    /// Reopens whatever was open last, falling back to the untitled session.
    func restore() async {
        var remembered = UserDefaults.standard.string(forKey: Self.lastProjectKey)
            .map { URL(filePath: $0) }
        if let rememberedURL = remembered, !ProjectRestore.mayRestore(rememberedURL, ownUntitled: untitledURL) {
            remembered = nil
        }
        if let remembered {
            await open(remembered)
            if shared != nil { return }
        }
        let rememberedFailure = failure
        let rememberedOpenFailure = openFailure
        await open(untitledURL)
        if failure == nil {
            failure = rememberedFailure
            openFailure = rememberedOpenFailure
        }
    }

    /// Opens an existing project (or joins it if already open in another
    /// window). Never creates a missing file except the untitled session.
    func open(_ url: URL) async {
        await open(url, renewingID: false, createIfMissing: false)
    }

    /// Releases this window's reference to its `SharedProject` when the window
    /// closes.
    func close() async {
        await releaseCurrent()
    }

    private func open(_ url: URL, renewingID: Bool, createIfMissing: Bool) async {
        if !createIfMissing, let missing = await absence(of: url) {
            report(missing)
            return
        }
        let previous = shared
        // If switching to the exact same project already held by this window,
        // keep it without churning refCount or generation.
        if let previous, await Self.isSameFile(previous.url, url) {
            failure = nil
            openFailure = nil
            return
        }

        await releaseCurrent()
        do {
            let acquired = try await registry.acquire(url: url, renewingID: renewingID)
            install(acquired)
            removeLegacyRecentIfPresent(url)
            viewState = acquired.viewState
            failure = acquired.membershipFailure
            openFailure = nil
            UserDefaults.standard.set(url.path(percentEncoded: false), forKey: Self.lastProjectKey)
        } catch {
            viewState = ProjectViewState()
            report(.unreadable(url, message: Self.message(for: error, url: url)))
        }
    }

    func absence(of url: URL) async -> ProjectOpenFailure? {
        guard url.standardizedFileURL != untitledURL.standardizedFileURL else { return nil }
        return switch await Self.absence(of: url) {
        case nil: nil
        case .notFound: .notFound(url)
        case let .volumeUnmounted(volumeName): .volumeUnmounted(url, volumeName: volumeName)
        }
    }

    /// A new, empty project at `url`. Refuses to overwrite a file currently
    /// open in another window.
    func create(at url: URL) async {
        if await registry.isOpen(at: url, excluding: shared) {
            let name = url.deletingPathExtension().lastPathComponent
            report(.unreadable(
                url,
                message: String(localized: "“\(name)” is currently open in another window. Close it there before replacing it.")
            ))
            return
        }
        await releaseCurrent()
        try? await Self.removeItem(at: url)
        await open(url, renewingID: false, createIfMissing: true)
    }

    /// Names an untitled session, or saves a copy of a named one.
    ///
    /// Uses `ProjectDocument.exportCopy(to:)` (SQLite online backup with
    /// `access_lock` cleared) so saving a copy while another window holds the
    /// source project open always yields a writable copy without lock-token
    /// collisions. Only deletes `Untitled.mirume` if no other window still
    /// holds it.
    func saveAs(_ destination: URL) async {
        guard let current = shared else { return }
        let source = current.url
        guard !(await Self.isSameFile(source, destination)) else { return }
        if await registry.isOpen(at: destination, excluding: current) {
            let name = destination.deletingPathExtension().lastPathComponent
            report(.unreadable(
                destination,
                message: String(localized: "“\(name)” is currently open in another window. Close it there before replacing it.")
            ))
            return
        }
        let wasUntitled = isUntitled
        do {
            try await current.exportCopy(to: destination)
            let remaining = await releaseCurrent()
            await open(destination, renewingID: true, createIfMissing: false)
            if wasUntitled && remaining == 0 {
                try? await Self.removeItem(at: source)
            }
        } catch {
            let message = error.localizedDescription
            if shared == nil {
                await open(source)
            }
            report(.unreadable(destination, message: message))
        }
    }

    private func install(_ acquired: SharedProject) {
        shared = acquired
        generation += 1
    }

    /// Lets go of the project: its layout written first if this window had
    /// one pending — a switch, a close or `Save As…` never leaves it to the
    /// debounce — and the project's layout no longer this window's to write.
    @discardableResult
    private func releaseCurrent() async -> Int {
        guard let current = shared else { return 0 }
        shared = nil
        if current.workspaceLayoutWriter == layoutWriterID { current.workspaceLayoutWriter = nil }
        await current.flushWorkspaceLayout()
        return await registry.release(current)
    }

    // MARK: - History

    private func removeLegacyRecentIfPresent(_ url: URL) {
        let path = url.path(percentEncoded: false)
        if legacyRecentsStore.urls.contains(where: { $0.path(percentEncoded: false) == path }) {
            legacyRecentsStore.remove(path: path)
        }
    }

    func forget(_ entry: ProjectHistoryEntry) async {
        do {
            try await registry.forget(entry)
        } catch {
            failure = error.localizedDescription
        }
    }

    func relocate(_ entry: ProjectHistoryEntry, to url: URL) async {
        do {
            try await registry.relocate(entry, to: url)
        } catch {
            failure = error.localizedDescription
        }
    }

    func forgetLegacy(_ url: URL) {
        legacyRecentsStore.remove(path: url.path(percentEncoded: false))
    }

    func clearHistory() async {
        legacyRecentsStore.clear()
        do {
            try await registry.clearHistory()
        } catch {
            failure = error.localizedDescription
        }
    }

    // MARK: - View state & contents

    func saveViewState(_ state: ProjectViewState) {
        guard let shared, !shared.isReadOnly, state != viewState else { return }
        viewState = state
        shared.saveViewState(state)
    }

    // MARK: - Workspace layout

    /// The project's tab and split layout as JSON (`SavedWorkspaceLayout`):
    /// what a window opening it fresh starts from. See
    /// `SharedProject.workspaceLayoutData`.
    var workspaceLayoutData: Data? { shared?.workspaceLayoutData }

    /// True when this window's layout is the one the project records — it
    /// was the project's most recently focused window, or nobody has claimed
    /// the project yet.
    var mayWriteWorkspaceLayout: Bool {
        guard let shared else { return false }
        return shared.workspaceLayoutWriter == nil || shared.workspaceLayoutWriter == layoutWriterID
    }

    /// This window became the project's most recently focused one: from now
    /// on the project records its layout, and no longer another window's.
    func claimWorkspaceLayoutWriting() {
        shared?.workspaceLayoutWriter = layoutWriterID
    }

    /// Hands this window's layout to the project, which writes it 500 ms
    /// after the last one. Ignored unless `mayWriteWorkspaceLayout`; on a
    /// read-only project it stays in memory and nothing is written or
    /// reported.
    func saveWorkspaceLayout(_ data: Data) {
        guard let shared, mayWriteWorkspaceLayout else { return }
        shared.workspaceLayoutWriter = layoutWriterID
        shared.saveWorkspaceLayout(data)
    }

    /// Writes a pending layout now rather than after the debounce — quit.
    func flushWorkspaceLayout() async {
        await shared?.flushWorkspaceLayout()
    }

    func addRoot(_ id: RootID, url: URL, displayName: String?) async {
        await shared?.addRoot(id, url: url, displayName: displayName)
    }

    func adoptLibraryIfEmpty(_ library: LibraryDatabase) async {
        await shared?.adoptLibraryIfEmpty(isUntitled: isUntitled)
    }

    func addFiles(_ ids: [FileID]) async {
        await shared?.addFiles(ids)
    }

    func removeRoot(_ id: RootID, library: LibraryDatabase) async {
        await shared?.removeRoot(id)
    }

    // MARK: - Off-main file helpers

    @concurrent
    private nonisolated static func removeItem(at url: URL) async throws {
        try FileManager.default.removeItem(at: url)
    }

    @concurrent
    private nonisolated static func absence(of url: URL) async -> ProjectLocate.Absence? {
        let manager = FileManager.default
        guard !manager.fileExists(atPath: url.path(percentEncoded: false)) else { return nil }
        let mountPointExists = ProjectLocate.volumeMountPoint(of: url)
            .map { manager.fileExists(atPath: $0.path(percentEncoded: false)) } ?? true
        return ProjectLocate.absence(of: url, mountPointExists: mountPointExists)
    }

    @concurrent
    private nonisolated static func isSameFile(_ first: URL, _ second: URL) async -> Bool {
        if first.standardizedFileURL == second.standardizedFileURL { return true }
        let key = URLResourceKey.fileResourceIdentifierKey
        guard
            let one = try? first.resourceValues(forKeys: [key]).fileResourceIdentifier,
            let other = try? second.resourceValues(forKeys: [key]).fileResourceIdentifier
        else { return false }
        return one.isEqual(other)
    }

    private static func message(for error: any Error, url: URL) -> String {
        if let known = error as? ProjectDocumentError { return known.description }
        return String(localized: "“\(url.deletingPathExtension().lastPathComponent)” could not be opened: \(error.localizedDescription)")
    }
}

/// Shared observable backing for the legacy `UserDefaults["recentProjects"]`
/// list so clearing or opening an entry updates every window's menu.
@MainActor
@Observable
final class LegacyRecentsStore {
    private(set) var urls: [URL]

    init(ownUntitled: URL) {
        self.urls = LegacyRecents.load(ownUntitled: ownUntitled)
    }

    func remove(path: String) {
        urls = LegacyRecents.removing(path, from: urls)
    }

    func clear() {
        urls = LegacyRecents.cleared()
    }
}

/// Why the user did not get the project they asked for. A value rather than
/// a string so the UI can offer the right buttons: Locate… needs a history
/// row, Remove from List needs to know which list.
enum ProjectOpenFailure: Equatable {
    /// The file is not at `URL`; its volume is there.
    case notFound(URL)
    /// `URL` is on a volume that is not mounted.
    case volumeUnmounted(URL, volumeName: String)
    /// Everything else, lock errors included; `message` says what.
    case unreadable(URL, message: String)
    /// The row's path opened, but holds another project, or one whose id
    /// cannot be read. That project stays open; the row is left alone.
    case anotherProjectAtPath(ProjectHistoryEntry)
    /// Locate… chose a file that cannot be shown to be the row's project.
    case locatedAnotherProject(ProjectHistoryEntry)

    /// The dialog's title, and the banner's first sentence.
    var title: String {
        switch self {
        case let .notFound(url):
            String(localized: "“\(Self.name(of: url))” can’t be found")
        case let .volumeUnmounted(url, _):
            String(localized: "“\(Self.name(of: url))” is on a volume that isn’t mounted")
        case let .unreadable(_, message):
            message
        case let .anotherProjectAtPath(entry):
            String(localized: "“\(entry.displayName)” is no longer at \(entry.path); another project is there now. It is still in the list.")
        case let .locatedAnotherProject(entry):
            String(localized: "“\(entry.displayName)” was not found in the file you chose; it is still in the list.")
        }
    }

    /// The dialog's message: where the file was, and for a volume, what to do.
    var detail: String? {
        switch self {
        case let .notFound(url):
            String(localized: "It was last at \(url.path(percentEncoded: false)).")
        case let .volumeUnmounted(url, volumeName):
            String(localized: "It was last at \(url.path(percentEncoded: false)).")
                + " "
                + String(localized: "Mount “\(volumeName)” and open it again, or locate a copy.")
        case .unreadable, .anotherProjectAtPath, .locatedAnotherProject:
            nil
        }
    }

    /// The banner's text.
    var message: String {
        guard let detail else { return title }
        return title + ". " + detail
    }

    private static func name(of url: URL) -> String {
        url.deletingPathExtension().lastPathComponent
    }
}

/// The old `File ▸ Open Recent` list, `UserDefaults["recentProjects"]`,
/// replaced by the library's `project_history`. Read once at launch, only
/// ever shrunk, and the default removed once it is empty.
enum LegacyRecents {
    private static let key = "recentProjects"

    static func load(ownUntitled: URL) -> [URL] {
        guard let stored = UserDefaults.standard.array(forKey: key) as? [String] else {
            UserDefaults.standard.removeObject(forKey: key)
            return []
        }
        let urls = stored.map { URL(filePath: $0) }
            .filter { ProjectRestore.mayRestore($0, ownUntitled: ownUntitled) }
        if urls.count != stored.count { save(urls) }
        return urls
    }

    static func removing(_ path: String, from urls: [URL]) -> [URL] {
        let remaining = urls.filter { $0.path(percentEncoded: false) != path }
        save(remaining)
        return remaining
    }

    static func cleared() -> [URL] {
        save([])
        return []
    }

    private static func save(_ urls: [URL]) {
        if urls.isEmpty {
            UserDefaults.standard.removeObject(forKey: key)
        } else {
            UserDefaults.standard.set(urls.map { $0.path(percentEncoded: false) }, forKey: key)
        }
    }
}
