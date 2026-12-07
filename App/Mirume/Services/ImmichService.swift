import Foundation
import MirumeCoordinator
import MirumeCore
import MirumeDB
import MirumeImmich

/// The one Immich account this app talks to, and what it knows about it.
///
/// Everything the UI shows comes from the local mirror in `library.sqlite`;
/// the server is read by `sync()`, on launch and every quarter hour, and by
/// the explicit buttons in Settings. The API key never leaves the Keychain
/// except to build a client. The only writes are ones the user commands —
/// album management and publishing, which take their clients from here —
/// and neither ever changes a photo's bytes on the server.
@MainActor
@Observable
final class ImmichService {
    enum SyncState: Equatable {
        case idle
        case syncing(ImmichMirror.Phase)
    }

    struct ConnectionResult: Equatable {
        var version: String
        var isAdmin: Bool
        var userName: String
    }

    private(set) var account: ImmichAccountRecord?
    private(set) var mappings: [ImmichPathMappingRecord] = []
    private(set) var albums: [ImmichAlbumRecord] = []
    /// Roots the scan has marked as one of Immich's folders (`immich_source`).
    /// The sidebar offers them no removal: they reflect the account, and
    /// taking an Immich folder out of the library is Immich-settings
    /// territory (PLAN.md, "Immich's folders are Immich's").
    private(set) var sourceRootIDs: Set<RootID> = []
    /// The subset of `sourceRootIDs` that is another user's folder of the
    /// media root — partners' photos and shared albums, added file by file.
    /// Never walked whole: the folder is someone else's, so `Rescan Folder`
    /// is not offered on these.
    private(set) var foreignSourceRootIDs: Set<RootID> = []
    /// The server's trash feature, as of the last account load — which runs
    /// at launch and after every sync. Commands read this flag, not the
    /// server: with trash disabled, `DELETE /assets` is a *permanent* delete,
    /// so `Move to Bin` exists only while this is true (PLAN.md). Absent or
    /// unreadable reads as false — an unknown server hides the command
    /// rather than risking the delete.
    private(set) var trashEnabled = false
    /// The account's own trashed assets in the mirror, linked on this Mac and
    /// in total — what the sidebar's Bin row counts and the bin scope shows.
    private(set) var binCount: (linked: Int, total: Int) = (0, 0)
    private(set) var syncState: SyncState = .idle
    private(set) var lastReport: ImmichMirror.Report?
    private(set) var lastError: String?

    /// One sync, for the Activity window.
    struct SyncRecord: Identifiable {
        let id = UUID()
        let started = Date()
        var finished: Date?
        var report: ImmichMirror.Report?
        var error: String?
    }

    /// Server folders whose assets no mapping reaches: mirrored, never shown.
    struct Unmapped: Equatable {
        var total = 0
        var folders: [Folder] = []

        struct Folder: Equatable, Identifiable {
            var path: String
            var count: Int
            var id: String { path }
        }
    }

    /// This session's syncs, newest first.
    private(set) var syncHistory: [SyncRecord] = []
    /// As of the last sync; nil until one finishes.
    private(set) var unmapped: Unmapped?
    /// Other users' files that are inside the media folder's tree but not in
    /// a per-user folder of it, so there is no source to add them under.
    /// Counted when "Add to Mirume" passes them over.
    private(set) var sharedFilesPassedOver = 0

    /// The media-root sources the last `removeAccount()` left in the library:
    /// Immich's own storage, whose files are named by Immich and are not much
    /// use without it. The library window offers to remove them (its banner
    /// reads and clears this); the service never does, because the Settings
    /// window has no model and a removal that bypasses
    /// `LibraryModel.perform(.source)` would not be undoable. Survives until
    /// acted on or dismissed: one removal, one offer.
    private(set) var orphanedMediaRoots: Set<RootID> = []

    /// Incremented after anything that may have changed which of an album's
    /// members a scanned file claims — a link pass, a sync. Observed by every
    /// open `LibraryModel` so open albums re-read their members across windows.
    private(set) var linksVersion = 0

    var hasAccount: Bool { account != nil }

    private let library: LibraryDatabase
    private let previews: ImmichPreviewResolver
    private let keychain = KeychainStore.immich
    private var syncTask: Task<Void, Never>?
    /// A from-scratch sync asked for while one was running; honoured when it
    /// ends. See `syncNow(fromScratch:)`.
    private var pendingFromScratch = false
    private var periodicSync: Task<Void, Never>?
    /// True while `removeAccount()` runs: no sync or link pass may start
    /// against an account that is about to go.
    private var isRemovingAccount = false

    /// Album membership already resolved to files, so re-selecting an album is
    /// one dictionary lookup rather than a query. Dropped after every sync.
    private var membershipCache: [String: Set<FileID>] = [:]

    static let syncInterval: Duration = .seconds(15 * 60)

    private var linkTask: Task<Void, Never>?
    private var lastLinkedAt: ContinuousClock.Instant?
    /// Linking walks every file row once — 0.2 s at 300,000 files when
    /// nothing is new, 1 s when everything is — so a scan pays for it twice a
    /// minute, not per batch.
    private static let linkInterval: Duration = .seconds(30)

    init(library: LibraryDatabase, previews: ImmichPreviewResolver) {
        self.library = library
        self.previews = previews
    }

    func start() {
        Task { await reload() }
    }

    /// Re-reads account, mappings and albums from the database.
    private func reload() async {
        account = try? await library.immichAccounts().first
        guard let account else {
            mappings = []
            albums = []
            sourceRootIDs = []
            foreignSourceRootIDs = []
            trashEnabled = false
            binCount = (0, 0)
            periodicSync?.cancel()
            periodicSync = nil
            return
        }
        mappings = (try? await library.immichPathMappings(accountID: account.id)) ?? []
        albums = Self.sorted((try? await library.immichAlbums(accountID: account.id)) ?? [])
        let sources = (try? await library.immichSources(accountID: account.id)) ?? []
        sourceRootIDs = Set(sources.map(\.rootID))
        foreignSourceRootIDs = Set(
            sources.filter { $0.kind == .mediaRoot && $0.ownerID != account.userID }.map(\.rootID)
        )
        await refreshTrashFacts()
        membershipCache.removeAll()
        await refreshFolderFacts()
        if periodicSync == nil {
            syncNow()
            periodicSync = Task { [weak self] in
                while !Task.isCancelled {
                    try? await Task.sleep(for: Self.syncInterval)
                    guard !Task.isCancelled else { return }
                    self?.syncNow()
                }
            }
        }
    }

    /// Re-reads the trash feature and the bin count. Called from `reload()` —
    /// launch, account change, and every sync's end — and after a trash
    /// command, whose local convergence has changed the count the row shows.
    /// One small request each time, never per command: `Move to Bin` reads
    /// the flag, the row reads the count, neither talks to the server.
    func refreshTrashFacts() async {
        guard let account else {
            trashEnabled = false
            binCount = (0, 0)
            return
        }
        binCount = (try? await library.immichBinCount(
            accountID: account.id, userID: account.userID
        )) ?? (0, 0)
        if let client = try? clientForPublishing() {
            trashEnabled = ((try? await client.serverFeatures())?.trashEnabled) == true
        }
    }

    /// The bin's grid context, when an account is configured. Own assets
    /// only: Immich's trash is per-owner, so the bin is the account's.
    var binScope: ImmichBinScope? {
        guard let account else { return nil }
        return ImmichBinScope(accountID: account.id, userID: account.userID)
    }

    /// The bin's members on this Mac — what the sidebar's Bin row selects.
    /// Resolved from the mirror, never the server.
    func fileIDs(inBin scope: ImmichBinScope) async -> Set<FileID> {
        (try? await library.fileIDs(inImmichBin: scope.accountID, userID: scope.userID)) ?? []
    }

    // MARK: - A folder that moved

    /// Rewrites mappings that pointed into a folder's old place.
    ///
    /// The prefix that changed is what the two paths do not share at their
    /// ends: `/Volumes/share/Trip2026` → `/Volumes/NAS/Trip2026`
    /// moved `/Volumes/share` to `/Volumes/NAS`, and a mapping to
    /// `/Volumes/share/immich` follows it there.
    func followMovedFolder(from old: String, to new: String) async {
        guard account != nil else { return }
        let (from, to) = Self.movedPrefix(from: Self.trimmedPath(old), to: Self.trimmedPath(new))
        var changed = false
        let rewritten = mappings.map { mapping -> ImmichPathMappingRecord in
            let local = Self.trimmedPath(mapping.localPrefix)
            guard local == from || local.hasPrefix(from + "/") else { return mapping }
            changed = true
            var moved = mapping
            moved.localPrefix = to + local.dropFirst(from.count)
            return moved
        }
        guard changed else { return }
        try? await saveMappings(rewritten)
    }

    /// Drops the path components the two have in common at their ends, while
    /// both keep at least one.
    static func movedPrefix(from old: String, to new: String) -> (from: String, to: String) {
        var a = old.split(separator: "/")
        var b = new.split(separator: "/")
        while a.count > 1, b.count > 1, a.last == b.last {
            a.removeLast()
            b.removeLast()
        }
        return ("/" + a.joined(separator: "/"), "/" + b.joined(separator: "/"))
    }

    // MARK: - Linking scanned files

    /// Connects files a scan has found to the Immich assets they are.
    ///
    /// Until a file is linked its grid tile cannot come from the server's
    /// preview, and reads the original over the NAS instead — a whole JPEG
    /// per tile rather than ~150 KB. Linking used to happen only at the end of
    /// a sync, so a folder added after the sync went unlinked for up to a
    /// quarter of an hour, which is the whole of a first scroll through it.
    ///
    /// - Parameter force: at the end of a scan; otherwise at most every
    ///   `linkInterval`, so a scan in progress links what it has found so far.
    func linkScannedFiles(force: Bool = false) {
        guard account != nil, linkTask == nil, !isRemovingAccount else { return }
        if !force, let last = lastLinkedAt, ContinuousClock.now - last < Self.linkInterval { return }
        lastLinkedAt = .now
        linkTask = Task { [weak self, library, previews] in
            let linked = (try? await library.linkImmichAssets()) ?? 0
            if linked > 0 {
                // Lets an account that found no preview earlier try again now
                // that there is something linked to find one for.
                await previews.reset()
                self?.membershipCache.removeAll()
                self?.linksVersion &+= 1
            }
            self?.linkTask = nil
        }
    }

    // MARK: - Faces

    /// Faces Immich recognised, per asset. Only successful answers are kept,
    /// so a network error is tried again on the next ask.
    private var faceCache: [String: [ImmichFaceDTO]] = [:]

    /// The people Immich names in a linked file, keyed by index into `boxes`
    /// (normalised, origin top-left, on the oriented picture).
    ///
    /// Silent by design: no account, no key, a file the server does not have
    /// or any network error is an empty answer. One request per asset.
    func faceNames(forFile fileID: FileID, boxes: [CGRect]) async -> [Int: String] {
        guard let account, !boxes.isEmpty,
              let locator = try? await library.immichPreviewLocator(for: fileID),
              locator.accountID == account.id
        else { return [:] }
        let assetID = locator.assetID
        let faces: [ImmichFaceDTO]
        if let cached = faceCache[assetID] {
            faces = cached
        } else {
            guard let client = try? client(),
                  let found = try? await client.faces(assetID: assetID) else { return [:] }
            faceCache[assetID] = found
            faces = found
        }
        return ImmichFaceMatcher.names(boxes: boxes, faces: faces)
    }

    // MARK: - Account

    func apiKey() -> String? {
        guard let account else { return nil }
        return try? keychain.secret(forAccount: account.serverURL)
    }

    private func client(serverURL: String, apiKey: String) throws -> ImmichClient {
        guard let url = URL(string: serverURL), url.scheme != nil, url.host() != nil else {
            throw ImmichServiceError.invalidServerURL
        }
        return ImmichClient(serverURL: url, apiKey: apiKey)
    }

    /// The client this app's explicit server writes talk with: the album
    /// commands, and the publisher. Nothing that runs unasked uses it.
    func clientForPublishing() throws -> ImmichClient { try client() }

    private func client() throws -> ImmichClient {
        guard let account, let key = apiKey() else { throw ImmichServiceError.noAccount }
        return try client(serverURL: account.serverURL, apiKey: key)
    }

    /// Reads the server's version and whether this key is an admin's. Nothing
    /// is stored; this is the "does it work" button.
    func testConnection(serverURL: String, apiKey: String) async throws -> ConnectionResult {
        let client = try client(serverURL: serverURL, apiKey: apiKey)
        let about = try await client.about()
        let me = try await client.me()
        let version = about.versionString
            ?? "\(about.version.major).\(about.version.minor).\(about.version.patch)"
        return ConnectionResult(version: version, isAdmin: about.isAdmin, userName: me.name)
    }

    /// Stores the account and its key. Replaces the previous one: Stage A
    /// manages one account, though the schema holds several.
    func saveAccount(serverURL: String, apiKey: String) async throws {
        let normalized = Self.normalizedServerURL(serverURL)
        let client = try client(serverURL: normalized, apiKey: apiKey)
        let about = try await client.about()
        let me = try await client.me()

        if let previous = account, previous.serverURL != normalized {
            try? keychain.removeSecret(forAccount: previous.serverURL)
        }
        try keychain.setSecret(apiKey, forAccount: normalized)

        let record = ImmichAccountRecord(
            id: account?.id ?? normalized,
            serverURL: normalized,
            userID: me.id,
            displayName: me.name,
            isAdmin: about.isAdmin,
            lastSyncAt: account?.lastSyncAt,
            lastAssetUpdatedAt: account?.lastAssetUpdatedAt
        )
        try await library.upsertImmichAccount(record)
        lastError = nil
        await previews.reset()
        await reload()
    }

    /// Removes the account and its mirror (docs/PROJECTS-AND-ACCOUNT-PLAN.md,
    /// Part 5). The app goes back to being a local viewer: the Immich
    /// sections, the grid's Immich commands and the periodic sync all follow
    /// `account`, which `reload()` sets to nil.
    ///
    /// What stays, and why, is `LibraryDatabase.deleteImmichAccount`'s to
    /// say. Nothing on the server changes and no file on disk is touched.
    ///
    /// - Returns: the ids of the media-root sources it held, also left in
    ///   `orphanedMediaRoots` for the library window to offer removing.
    @discardableResult
    func removeAccount() async throws -> Set<RootID> {
        guard let account else { return [] }
        isRemovingAccount = true
        defer { isRemovingAccount = false }

        // 1. Stop everything that talks to the account, and wait for it: a
        //    sync still running would write mirror rows after the delete —
        //    or, from scratch, upsert the account row back into existence.
        periodicSync?.cancel()
        periodicSync = nil
        pendingFromScratch = false
        let sync = syncTask
        sync?.cancel()
        await sync?.value
        let link = linkTask
        link?.cancel()
        await link?.value

        let mediaRoots: Set<RootID>
        do {
            // 2. Before the delete: these rows cascade away with the account.
            mediaRoots = Set(
                try await library.immichSources(accountID: account.id)
                    .filter { $0.kind == .mediaRoot }
                    .map(\.rootID)
            )
            // 3. The row first, the secret second: a failed delete after the
            //    key had gone would leave an account no sync can use, while a
            //    stray Keychain item after a delete is harmless.
            try await library.deleteImmichAccount(id: account.id)
        } catch {
            // Nothing was removed; the state shown must be the database's.
            isRemovingAccount = false
            await reload()
            throw error
        }

        // 4. Tolerates a key that is already gone. A failure here does not
        //    stop the rest: the account is gone either way, and the window
        //    must say so. It is reported once everything else is done.
        var keychainFailure: (any Error)?
        do {
            try keychain.removeSecret(forAccount: account.serverURL)
        } catch {
            keychainFailure = error
        }

        // 5. The preview locator caches the server's thumbs layout.
        await previews.reset()
        // This session's memory of the account goes with it.
        lastReport = nil
        lastError = nil
        unmapped = nil
        syncHistory = []
        sharedFilesPassedOver = 0
        faceCache = [:]
        lastLinkedAt = nil
        // 6. Empties mappings, albums, sources, the trash facts; the
        //    periodic sync stays cancelled.
        await reload()
        // 7. The library window takes it from here (8 and 9: nothing).
        orphanedMediaRoots = mediaRoots

        if let keychainFailure {
            throw ImmichServiceError.keyLeftInKeychain(String(describing: keychainFailure))
        }
        return mediaRoots
    }

    /// The library window's media-folder banner: Keep, or the last folder
    /// handed to Remove from Library….
    func clearOrphanedMediaRoots() {
        orphanedMediaRoots = []
    }

    /// One folder handed to Remove from Library…: offered once, whatever the
    /// user then answers in the removal's own confirmation.
    func forgetOrphanedMediaRoot(_ id: RootID) {
        orphanedMediaRoots.remove(id)
    }

    /// Names of the external-library folders the account's sources include:
    /// they stay in the library as ordinary folders when the account goes,
    /// and the removal's confirmation says so.
    func externalSourceNames() async -> [String] {
        guard let account,
              let sources = try? await library.immichSources(accountID: account.id),
              let all = try? await library.sources()
        else { return [] }
        let external = Set(sources.filter { $0.kind == .external }.map(\.rootID))
        return all.filter { external.contains($0.id) }.map(\.displayName)
    }

    static func normalizedServerURL(_ raw: String) -> String {
        var s = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        while s.hasSuffix("/") { s.removeLast() }
        if !s.contains("://") { s = "https://" + s }
        return s
    }

    // MARK: - Folders

    /// Immich's own storage on this Mac: the one folder Settings asks for
    /// first. See `ImmichLayout` for what lives in it.
    var mediaRoot: ImmichPathMappingRecord? { mappings.first { $0.kind == .mediaRoot } }

    /// Every other folder: external libraries, each indexed in place.
    var externalMappings: [ImmichPathMappingRecord] { mappings.filter { $0.kind == .external } }

    /// Tells the server new files arrived, when `folder` is inside an external
    /// library. Best effort, as with a publish: the library's own periodic scan
    /// finds them anyway. Carries `scanLibrary`'s *not verified against a
    /// server* flag (PLAN.md).
    func requestLibraryScan(containing folder: URL) {
        let path = Self.trimmedPath(folder.path(percentEncoded: false))
        let mapping = externalMappings.first { mapping in
            let prefix = Self.trimmedPath(mapping.localPrefix)
            return path == prefix || path.hasPrefix(prefix + "/")
        }
        guard let libraryID = mapping?.libraryID, let client = try? client() else { return }
        Task {
            do {
                try await client.scanLibrary(id: libraryID)
            } catch {
                Trace.note("library scan after import failed: \(error)")
            }
        }
    }

    /// The server's media root and the account's own folders in it, as read
    /// off its own assets' paths. Nil until a sync has mirrored some.
    private(set) var serverLayout: (root: String, ownFolders: [String])?

    /// How much of other users' work the account can see: partners in its
    /// timeline and albums shared with it.
    private(set) var reach: (otherOwners: Int, otherAssets: Int, sharedAlbums: Int)?

    /// Re-reads the facts Settings shows. Local queries only.
    func refreshFolderFacts() async {
        guard let account else {
            serverLayout = nil
            reach = nil
            return
        }
        if let samples = try? await library.immichOwnPathSamples(accountID: account.id, userID: account.userID) {
            let roots = samples.internal.compactMap {
                ImmichLayout.mediaRoot(fromOriginalPath: $0, ownerID: account.userID)
            }
            if let root = roots.first?.root {
                let folders = Set(roots.filter { $0.root == root }.map(\.ownFolder)).sorted()
                serverLayout = (root, folders)
            }
        }
        reach = try? await library.immichReach(accountID: account.id, userID: account.userID)
    }

    enum FolderError: LocalizedError {
        case notAMediaFolder
        case serverLayoutUnknown

        var errorDescription: String? {
            switch self {
            case .notAMediaFolder:
                String(localized: "That is not Immich’s media folder. Choose the folder that contains “upload” and “thumbs”, or the “upload” folder itself.")
            case .serverLayoutUnknown:
                String(localized: "Mirume has not read your Immich library yet. Wait for the first sync to finish, then try again.")
            }
        }
    }

    /// Sets Immich's media folder from whatever the user picked: the root
    /// itself or its `upload/` folder.
    func setMediaFolder(_ picked: URL) async throws {
        guard let account else { throw ImmichServiceError.noAccount }
        await refreshFolderFacts()
        guard let server = serverLayout else { throw FolderError.serverLayoutUnknown }
        let local = await Self.localMediaRoot(for: picked)
        guard let local else { throw FolderError.notAMediaFolder }
        let root = ImmichPathMappingRecord(
            accountID: account.id, serverPrefix: server.root, localPrefix: local, kind: .mediaRoot
        )
        try await saveMappings([root] + externalMappings)
    }

    /// Probes the picked folder's candidate subfolders off the main actor: on
    /// a sleeping share a `stat` can take seconds.
    @concurrent
    private nonisolated static func localMediaRoot(for picked: URL) async -> String? {
        ImmichLayout.localMediaRoot(forPicked: picked.path(percentEncoded: false)) { path in
            var isDirectory: ObjCBool = false
            return FileManager.default.fileExists(atPath: path, isDirectory: &isDirectory) && isDirectory.boolValue
        }
    }

    /// The account's own folders inside the media root, on this Mac:
    /// `upload/<userID>` and, with the storage template, `library/<label>`.
    /// Never the whole `upload/`, which holds every user's photos.
    var ownMediaFolders: [URL] {
        guard let root = mediaRoot, let server = serverLayout else { return [] }
        return server.ownFolders.map {
            URL(filePath: root.localPrefix, directoryHint: .isDirectory).appending(path: $0, directoryHint: .isDirectory)
        }
    }

    /// External libraries the account owns, ready to have their local side
    /// filled in. Other users' libraries are never offered.
    ///
    /// With an admin key the server lists libraries and their import paths;
    /// without one, every library the account's own assets come from is
    /// offered at the folder its files have in common.
    func proposeExternalLibraries() async throws -> [ImmichPathMappingRecord] {
        guard let account else { throw ImmichServiceError.noAccount }
        var seen = Set(mappings.map(\.serverPrefix))
        var proposed: [ImmichPathMappingRecord] = []
        if account.isAdmin {
            for library in try await client().libraries() where library.ownerId == account.userID {
                for path in library.importPaths where seen.insert(path).inserted {
                    proposed.append(ImmichPathMappingRecord(
                        accountID: account.id, serverPrefix: path, localPrefix: "", libraryID: library.id
                    ))
                }
            }
        } else if let samples = try? await library.immichOwnPathSamples(accountID: account.id, userID: account.userID) {
            for (libraryID, paths) in samples.external.sorted(by: { $0.key < $1.key }) {
                guard let prefix = ImmichLayout.commonDirectory(of: paths), seen.insert(prefix).inserted else { continue }
                proposed.append(ImmichPathMappingRecord(
                    accountID: account.id, serverPrefix: prefix, localPrefix: "", libraryID: libraryID
                ))
            }
        }
        return proposed
    }

    /// Rows with an empty local side are dropped: a mapping to nowhere would
    /// make every asset under it look present and then fail to open.
    func saveMappings(_ rows: [ImmichPathMappingRecord]) async throws {
        guard let account else { throw ImmichServiceError.noAccount }
        let kept = rows
            .filter { !$0.serverPrefix.isEmpty && !$0.localPrefix.isEmpty }
            .map { ImmichPathMappingRecord(
                accountID: account.id,
                serverPrefix: Self.trimmedPath($0.serverPrefix),
                localPrefix: Self.trimmedPath($0.localPrefix),
                libraryID: $0.libraryID,
                kind: $0.kind
            ) }
        try await library.replaceImmichPathMappings(accountID: account.id, kept)
        await previews.reset()
        mappings = kept
        // Paths already mirrored were mapped with the old rows; a sync rewrites
        // them against the new ones.
        syncNow(fromScratch: true)
    }

    static func trimmedPath(_ path: String) -> String {
        var p = path.trimmingCharacters(in: .whitespacesAndNewlines)
        while p.count > 1, p.hasSuffix("/") { p.removeLast() }
        return p
    }

    // MARK: - Adding to the library

    /// The account's own folders of the media root, through the same relay a
    /// Finder "Open With" uses — the Settings window has no model to call.
    func addMediaFolderToLibrary() {
        OpenRequests.shared.receive(ownMediaFolders)
        addSharedFilesToLibrary()
    }

    func addToLibrary(_ mapping: ImmichPathMappingRecord) {
        guard !mapping.localPrefix.isEmpty else { return }
        OpenRequests.shared.receive([URL(filePath: mapping.localPrefix, directoryHint: .isDirectory)])
    }

    /// Other users' photos the account can see — partners in its timeline and
    /// albums shared with it — as exactly those files, one source per owner.
    /// Nothing else in their folders is ever read.
    ///
    /// - Parameter newOnly: only files not in the library yet — after a sync,
    ///   so it does not re-read every shared file each quarter hour.
    func addSharedFilesToLibrary(newOnly: Bool = false) {
        guard let account, let root = mediaRoot else { return }
        Task { [library] in
            guard let byOwner = try? await library.immichForeignAssetPaths(
                accountID: account.id, userID: account.userID, unlinkedOnly: newOnly
            ) else { return }
            let mediaRoot = Self.trimmedPath(root.localPrefix)
            // Grouped by the per-user folder each file is in — `upload/<id>`,
            // or `library/<label>` under the storage template — one source
            // each. A partner's external-library files have no folder of the
            // media root to hang off and are skipped rather than turned into
            // a source per directory.
            var byFolder: [String: Set<String>] = [:]
            var passedOver = 0
            for paths in byOwner.values {
                for path in paths where path.hasPrefix(mediaRoot + "/") {
                    let parts = path.dropFirst(mediaRoot.count + 1).split(separator: "/", maxSplits: 2)
                    guard parts.count == 3, parts[0] == "upload" || parts[0] == "library" else {
                        passedOver += 1
                        continue
                    }
                    byFolder["\(mediaRoot)/\(parts[0])/\(parts[1])", default: []].insert(String(parts[2]))
                }
            }
            if !newOnly { self.sharedFilesPassedOver = passedOver }
            for (folder, names) in byFolder.sorted(by: { $0.key < $1.key }) {
                OpenRequests.shared.receive(
                    selection: names, in: URL(filePath: folder, directoryHint: .isDirectory)
                )
            }
        }
    }

    /// An Immich media-root folder that holds album members this Mac has never
    /// linked, named the way both relays and `classifyRoot` name it:
    /// `upload/<userID>`, or `library/<label>` under the storage template.
    struct UnscannedFolder: Equatable, Sendable {
        var name: String
        /// The account's own folder — the sentence about another person's
        /// folders must not swallow these.
        var isOwn: Bool
    }

    /// The media-root folders the album's not-on-this-Mac members sit in, each
    /// marked whether it is the account's own, counted by the members in it.
    ///
    /// Only folders of the two relayed shapes answer: an original under another
    /// mapping would leave "unlinked" for different reasons (its scan ran, the
    /// path match failed), and no sentence here may claim to know which. Nil
    /// until a sync has named the account's own folders — without that name no
    /// sentence about "own" is trustworthy. A failed read throws, so the hint
    /// can say it was not read rather than saying nothing: a click that
    /// explains nothing because the database was unreachable is the same
    /// silent no-op this app forbids elsewhere.
    func unscannedFolders(inAlbum albumID: String) async throws -> (folders: [UnscannedFolder], unlinkedCount: Int)? {
        guard let account, let root = mediaRoot, let ownFolders = serverLayout?.ownFolders else { return nil }
        let paths = try await library.unlinkedLocalPaths(inImmichAlbum: albumID)
        let base = Self.trimmedPath(root.localPrefix)
        var byFolder: [String: Int] = [:]
        var grouped = 0
        for path in paths where path.hasPrefix(base + "/") {
            let parts = path.dropFirst(base.count + 1).split(separator: "/", maxSplits: 2)
            guard parts.count == 3, parts[0] == "upload" || parts[0] == "library" else { continue }
            byFolder["\(parts[0])/\(parts[1])", default: 0] += 1
            grouped += 1
        }
        guard grouped > 0 else { return nil }
        let folders = byFolder
            .sorted { $0.key < $1.key }
            .map { UnscannedFolder(name: $0.key, isOwn: ownFolders.contains($0.key)) }
        return (folders, grouped)
    }

    /// Adds the folders the album's not-on-this-Mac members live in, through
    /// the same relay the settings pane's "Add to Mirume" uses. Each of
    /// the account's own folders goes whole — everything in it is the
    /// account's, and the album is one reason among several to want it — and
    /// each other user's folder as exactly the members the album shows, never
    /// the whole folder.
    ///
    /// All of the account's own folders go in *one* relay: several folders in
    /// one receive are one scan request, where a receive per folder would
    /// reset the activity bar once each. The other users' folders still get
    /// one receive each, selection by selection — that is the accepted design
    /// floor, not an oversight: their files' names leave the mirror's path
    /// bookkeeping nowhere to travel except by folder one at a time. Throws
    /// on a failed read, so the click's caller can surface it instead of
    /// silently doing nothing.
    ///
    /// Reads only from the mirror and the library, none of it from disk; the
    /// scan itself is the one the user's click enqueues.
    func addAlbumFoldersToLibrary(_ albumID: String) async throws {
        guard let account, let root = mediaRoot, let ownFolders = serverLayout?.ownFolders else { return }
        let paths = try await library.unlinkedLocalPaths(inImmichAlbum: albumID)
        let base = Self.trimmedPath(root.localPrefix)
        var byFolder: [String: Set<String>] = [:]
        for path in paths where path.hasPrefix(base + "/") {
            let parts = path.dropFirst(base.count + 1).split(separator: "/", maxSplits: 2)
            guard parts.count == 3, parts[0] == "upload" || parts[0] == "library" else { continue }
            byFolder["\(parts[0])/\(parts[1])", default: []].insert(String(parts[2]))
        }
        var own: [URL] = []
        for (name, files) in byFolder.sorted(by: { $0.key < $1.key }) {
            let folder = URL(filePath: "\(base)/\(name)", directoryHint: .isDirectory)
            if ownFolders.contains(name) {
                own.append(folder)
            } else {
                OpenRequests.shared.receive(selection: files, in: folder)
            }
        }
        OpenRequests.shared.receive(own)
    }

    /// Marks a root the scan just registered as one of Immich's folders, when
    /// it is: the account's or another user's folder of the media root, or an
    /// external library. Files under such a root are shown only as Immich
    /// shows them; see `immich_source`.
    func classifyRoot(_ id: RootID, url: URL) async {
        guard let account else { return }
        let path = Self.trimmedPath(url.path(percentEncoded: false))
        if let root = mediaRoot {
            let base = Self.trimmedPath(root.localPrefix)
            let relative = path.hasPrefix(base + "/") ? String(path.dropFirst(base.count + 1)) : nil
            let parts = relative?.split(separator: "/").map(String.init) ?? []
            if parts.count >= 2, parts[0] == "upload" || parts[0] == "library" {
                let own = serverLayout?.ownFolders.contains("\(parts[0])/\(parts[1])") == true
                let owner = parts[0] == "upload" ? parts[1] : (own ? account.userID : parts[1])
                do {
                    try await library.markImmichSource(ImmichSourceRecord(
                        rootID: id, accountID: account.id, ownerID: owner, kind: .mediaRoot
                    ))
                    sourceRootIDs.insert(id)
                    if owner != account.userID { foreignSourceRootIDs.insert(id) }
                } catch {}
                return
            }
        }
        for mapping in externalMappings {
            let base = Self.trimmedPath(mapping.localPrefix)
            guard path == base || path.hasPrefix(base + "/") else { continue }
            do {
                try await library.markImmichSource(ImmichSourceRecord(
                    rootID: id, accountID: account.id, ownerID: account.userID, kind: .external
                ))
                sourceRootIDs.insert(id)
            } catch {}
            return
        }
    }

    // MARK: - Sync

    /// Starts a sync unless one is running. `fromScratch` forgets the delta
    /// cursor so every asset is re-read — needed after the mappings change.
    ///
    /// A from-scratch request that arrives while one runs is *queued*, not
    /// dropped: the cursor reset happens inside the task, so dropping the
    /// request also drops the reset, and changed mappings never replay —
    /// the assets keep the local paths the old mappings gave them, which is
    /// how an album can stay empty while the settings page insists
    /// everything is fine.
    func syncNow(fromScratch: Bool = false) {
        guard let account, !isRemovingAccount else { return }
        if syncTask != nil {
            if fromScratch { pendingFromScratch = true }
            return
        }
        syncTask = Task { [weak self] in
            defer {
                if let self {
                    self.syncTask = nil
                    if self.pendingFromScratch {
                        self.pendingFromScratch = false
                        self.syncNow(fromScratch: true)
                    }
                }
            }
            guard let self else { return }
            do {
                let client = try self.client()
                if fromScratch {
                    var reset = account
                    reset.lastAssetUpdatedAt = nil
                    try await self.library.upsertImmichAccount(reset)
                }
                let mirror = ImmichMirror(library: self.library, client: client, accountID: account.id)
                self.syncState = .syncing(.assets(seen: 0))
                self.syncHistory.insert(SyncRecord(), at: 0)
                if self.syncHistory.count > 10 { self.syncHistory.removeLast() }
                let report = try await mirror.sync { phase in
                    Task { @MainActor [weak self] in self?.syncState = .syncing(phase) }
                }
                self.lastReport = report
                self.lastError = nil
                self.endSyncRecord(report: report, error: nil)
                if let found = try? await self.library.immichUnmappedFolders(accountID: account.id) {
                    self.unmapped = Unmapped(
                        total: found.total,
                        folders: found.folders.map { Unmapped.Folder(path: $0.path, count: $0.count) }
                    )
                }
                // Shared photos the sync just learned of, if the media folder
                // is in the library: the new ones only.
                if self.mediaRoot != nil,
                   let sources = try? await self.library.immichSources(accountID: account.id),
                   sources.contains(where: { $0.kind == .mediaRoot }) {
                    self.addSharedFilesToLibrary(newOnly: true)
                }
            } catch is CancellationError {
                // Quitting mid-sync is not an error worth remembering.
                self.endSyncRecord(report: nil, error: nil)
            } catch {
                self.lastError = Self.describe(error)
                self.endSyncRecord(report: nil, error: self.lastError)
            }
            self.syncState = .idle
            await self.reload()
            // A sync rewrites album membership in the mirror even when it
            // links nothing new, so an open album re-reads its members either
            // way. `reload()` cleared the cache this would have invalidated.
            self.linksVersion &+= 1
        }
    }

    private func endSyncRecord(report: ImmichMirror.Report?, error: String?) {
        guard !syncHistory.isEmpty, syncHistory[0].finished == nil else { return }
        syncHistory[0].finished = Date()
        syncHistory[0].report = report
        syncHistory[0].error = error
    }

    /// Converges the mirror after an album write: an albums-only delta — the
    /// write bumped exactly what the changed-album check compares — then the
    /// album lists and the membership cache refresh, so the sidebar and a
    /// scoped grid follow the server rather than a local guess.
    func syncAlbumsNow() {
        Task { [weak self] in
            guard let self, let account = self.account, let client = try? self.client() else { return }
            _ = try? await ImmichMirror(library: self.library, client: client, accountID: account.id)
                .syncAlbums()
            self.albums = Self.sorted((try? await self.library.immichAlbums(accountID: account.id)) ?? [])
            self.membershipCache.removeAll()
        }
    }

    private static func describe(_ error: any Error) -> String {
        if let immich = error as? ImmichError {
            switch immich {
            case .unauthorized: return String(localized: "The API key was rejected.")
            case .forbidden: return String(localized: "The API key lacks a permission this needs.")
            case .notFound: return String(localized: "The server answered 404 — is the URL right?")
            case .server(let status, _): return String(localized: "The server answered \(status).")
            case .decoding: return String(localized: "The server's answer could not be read.")
            case .unsupportedVersion(let v): return String(localized: "Immich \(v.major).\(v.minor) is too old.")
            }
        }
        return error.localizedDescription
    }

    // MARK: - Albums

    private static func sorted(_ albums: [ImmichAlbumRecord]) -> [ImmichAlbumRecord] {
        albums.sorted {
            if $0.isShared != $1.isShared { return !$0.isShared }
            return $0.name.localizedStandardCompare($1.name) == .orderedAscending
        }
    }

    func album(_ id: String) -> ImmichAlbumRecord? {
        albums.first { $0.id == id }
    }

    /// Files of this album that are on this Mac. Cached until the next sync.
    func fileIDs(inAlbum id: String) async -> Set<FileID> {
        if let cached = membershipCache[id] { return cached }
        let ids = (try? await library.fileIDs(inImmichAlbum: id)) ?? []
        membershipCache[id] = ids
        return ids
    }

    /// Where on this Mac the album's members are that no scanned file has
    /// claimed yet, newest first.
    func unlinkedLocalPaths(inAlbum id: String) async -> [String] {
        (try? await library.unlinkedLocalPaths(inImmichAlbum: id)) ?? []
    }

    /// Links just these freshly scanned files, now rather than on the next
    /// throttled pass, so an album waiting for them can show them.
    func link(_ fileIDs: [FileID]) async {
        guard account != nil,
              let linked = try? await library.linkImmichAssets(fileIDs: fileIDs),
              linked > 0
        else { return }
        // The scan-to-link edge is the one an empty album stands or falls on:
        // without it in the log, "rows≫linked" cannot be told apart from "the
        // scan found nothing to link".
        Trace.note("immich linked \(linked) scanned files")
        await previews.reset()
        membershipCache.removeAll()
    }

    func linkedCount(inAlbum id: String) async -> (linked: Int, total: Int)? {
        try? await library.immichLinkedCount(inAlbum: id)
    }
}

enum ImmichServiceError: Error, LocalizedError {
    case invalidServerURL
    case noAccount
    /// The account was removed, but its API key could not be deleted.
    case keyLeftInKeychain(String)

    var errorDescription: String? {
        switch self {
        case .invalidServerURL: String(localized: "Enter the server as a full URL, like https://photos.example.com.")
        case .noAccount: String(localized: "No Immich account is configured.")
        case let .keyLeftInKeychain(detail):
            String(localized: "The account was removed, but its API key could not be deleted from the Keychain (\(detail)). Delete it in Keychain Access.")
        }
    }
}
