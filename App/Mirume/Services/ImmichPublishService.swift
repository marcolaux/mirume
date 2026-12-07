import Foundation
import MirumeCore
import MirumeCoordinator
import MirumeDB
import MirumeImmich
import Observation

/// Publishing edited photos to Immich: the user's settings, the checks that
/// must pass before anything is written, and the `ImmichEditPublisher` that
/// does the work.
///
/// **Off until all of these hold** (docs/DEVELOP.md §Immich): the switch is
/// on; an edits folder is chosen that is outside every library source folder
/// and our own data; and the folder is one of the server's external library
/// paths: verified through the API with an admin key, or confirmed by the
/// user without one. Turning it off stops new work and deletes nothing.
@MainActor
@Observable
final class ImmichPublishService {
    /// Whether the edits folder is a library path on the server.
    enum Registration: Equatable {
        case unknown
        case checking
        /// An admin key found a library whose import path covers it.
        case verified(libraryID: String, name: String)
        /// An admin key looked and found none.
        case notRegistered
        /// No admin key to ask with: the user's own confirmation counts.
        case needsConfirmation
        /// No path mapping covers the folder, so the server side is unknown.
        case unmapped
    }

    private enum Key {
        static let enabled = "immichPublishEnabled"
        static let root = "immichEditsRoot"
        static let format = "immichPublishFormat"
        static let paused = "immichPublishPaused"
        static let confirmed = "immichEditsRootConfirmed"
    }

    private(set) var status = ImmichEditPublisher.Status()
    private(set) var registration: Registration = .unknown
    private(set) var rootProblem: ImmichPublishGuard.RootProblem?
    private(set) var editsRoot: URL?
    private(set) var publishedCount = 0

    var isEnabled: Bool {
        didSet { UserDefaults.standard.set(isEnabled, forKey: Key.enabled); apply() }
    }
    var isPaused: Bool {
        didSet { UserDefaults.standard.set(isPaused, forKey: Key.paused); apply() }
    }
    var format: ImmichEditPublisher.Format {
        didSet { UserDefaults.standard.set(format.rawValue, forKey: Key.format); apply() }
    }
    /// "This folder is an external library path in Immich", for keys that
    /// cannot check.
    var confirmedRegistered: Bool {
        didSet { UserDefaults.standard.set(confirmedRegistered, forKey: Key.confirmed); apply() }
    }

    /// Whether the checks pass, so a write is allowed.
    var isReady: Bool {
        guard editsRoot != nil, rootProblem == nil else { return false }
        switch registration {
        case .verified: return true
        case .needsConfirmation: return confirmedRegistered
        default: return false
        }
    }

    private let library: LibraryDatabase
    private let coordinator: ScanCoordinator
    private let immich: ImmichService
    private let dataFolders: [URL]
    private let holdVolume: ImmichEditPublisher.VolumeHold?
    private var publisher: ImmichEditPublisher?
    private var publisherAccountID: String?
    private var statusTask: Task<Void, Never>?
    private var libraryID: String?
    private var verifyTask: Task<Void, Never>?

    init(library: LibraryDatabase, coordinator: ScanCoordinator, immich: ImmichService, dataFolders: [URL],
         holdVolume: ImmichEditPublisher.VolumeHold? = nil) {
        self.holdVolume = holdVolume
        self.library = library
        self.coordinator = coordinator
        self.immich = immich
        self.dataFolders = dataFolders
        let defaults = UserDefaults.standard
        isEnabled = defaults.bool(forKey: Key.enabled)
        isPaused = defaults.bool(forKey: Key.paused)
        format = ImmichEditPublisher.Format(rawValue: defaults.string(forKey: Key.format) ?? "") ?? .heic
        confirmedRegistered = defaults.bool(forKey: Key.confirmed)
        editsRoot = defaults.string(forKey: Key.root).map { URL(fileURLWithPath: $0, isDirectory: true) }
    }

    /// Called once the library is up, and again when the account changes.
    func start() {
        // The scan never enters the edits folder, whether or not publishing
        // is on: renders already there must not come back as photos.
        Task { await coordinator.setExcludedFolders(editsRoot.map { [$0.path] } ?? []) }
        refresh()
        observeAccount()
    }

    /// The account and its path mappings load after launch and change from
    /// Settings; the checks depend on both.
    private func observeAccount() {
        withObservationTracking {
            _ = immich.account?.id
            _ = immich.mappings
        } onChange: { [weak self] in
            Task { @MainActor in
                self?.refresh()
                self?.observeAccount()
            }
        }
    }

    // MARK: - Settings

    /// Picks the edits folder. Everything it must satisfy is evaluated
    /// again in `refresh`, and publishing stays off until it does.
    func setEditsRoot(_ url: URL) {
        editsRoot = url
        confirmedRegistered = false
        UserDefaults.standard.set(url.path, forKey: Key.root)
        Task { await coordinator.setExcludedFolders([url.path]) }
        refresh()
    }

    func clearEditsRoot() {
        editsRoot = nil
        isEnabled = false
        UserDefaults.standard.removeObject(forKey: Key.root)
        Task { await coordinator.setExcludedFolders([]) }
        refresh()
    }

    // MARK: - Checks

    /// Re-evaluates the folder and its registration, then applies.
    func refresh() {
        Task {
            let sources = (try? await library.sources())?.map(\.url) ?? []
            if let root = editsRoot {
                rootProblem = ImmichPublishGuard.validate(editsRoot: root, sourceRoots: sources, dataFolders: dataFolders)
            } else {
                rootProblem = nil
            }
            await verifyRegistration()
            apply()
        }
    }

    private func verifyRegistration() async {
        guard let root = editsRoot, rootProblem == nil, let account = immich.account else {
            registration = .unknown
            libraryID = nil
            return
        }
        let mapper = ImmichPathMapper(mappings: immich.mappings.map { ($0.serverPrefix, $0.localPrefix) })
        guard let serverPath = mapper.serverPath(forLocalPath: root.path) else {
            registration = .unmapped
            libraryID = nil
            return
        }
        guard account.isAdmin else {
            registration = .needsConfirmation
            libraryID = nil
            return
        }
        registration = .checking
        do {
            let client = try immich.clientForPublishing()
            let libraries = try await client.libraries()
            let normalized = serverPath.hasSuffix("/") ? String(serverPath.dropLast()) : serverPath
            let match = libraries.first { library in
                library.importPaths.contains { path in
                    let p = path.hasSuffix("/") ? String(path.dropLast()) : path
                    return normalized == p || normalized.hasPrefix(p + "/")
                }
            }
            if let match {
                registration = .verified(libraryID: match.id, name: match.name)
                libraryID = match.id
            } else {
                registration = .notRegistered
                libraryID = nil
            }
        } catch {
            registration = .needsConfirmation
            libraryID = nil
        }
    }

    // MARK: - The publisher

    /// Pushes the settings and the checks' outcome to the publisher.
    private func apply() {
        guard let account = immich.account, let client = try? immich.clientForPublishing() else {
            publisher = nil
            return
        }
        if publisher == nil || publisherAccountID != account.id {
            publisherAccountID = account.id
            let library = self.library
            let created = ImmichEditPublisher(
                library: library, client: client, accountID: account.id,
                sourceRoots: { [library] in (try? await library.sources())?.map(\.url) ?? [] },
                dataFolders: dataFolders,
                syncMirror: { [library] in
                    // A delta sync, so a render the server just scanned
                    // shows up as an asset.
                    _ = try? await ImmichMirror(library: library, client: client, accountID: account.id).sync()
                },
                holdVolume: holdVolume,
                luts: LUTCatalog.shared,
                pinLUTs: { recipe in try? await LUTCatalog.shared.pinned(for: recipe).get() })
            publisher = created
            statusTask?.cancel()
            statusTask = Task { [weak self] in
                for await next in await created.statusUpdates() {
                    self?.status = next
                    if let count = await self?.publisher?.publishedCount() { self?.publishedCount = count }
                }
            }
            Task { await created.start() }
        }
        let config = ImmichEditPublisher.Config(
            editsRoot: editsRoot, isEnabled: isEnabled && isReady, isPaused: isPaused, format: format,
            restSeconds: 30, libraryID: libraryID)
        let publisher = self.publisher
        Task { await publisher?.configure(config) }
    }

    // MARK: - Actions

    func publishNow() {
        let publisher = self.publisher
        Task {
            await publisher?.publishNow()
            await publisher?.tick()
        }
    }

    /// The user left a photo: its render need not wait out the rest period.
    func noteIdle(_ id: AssetID) {
        guard isEnabled else { return }
        let publisher = self.publisher
        Task { await publisher?.noteIdle(id) }
    }

    /// "Remove Published Renders…": deletes exactly the files the ledger lists.
    func removeAllPublished() async -> Int {
        (try? await publisher?.removeAllPublished()) ?? 0
    }

    func refreshCount() async {
        publishedCount = await publisher?.publishedCount() ?? 0
    }
}
