import AppKit
import Foundation
import MirumeCoordinator
import MirumeCore
import MirumeDB
import MirumeMedia
import MirumeTeam

/// The library's team (docs/TEAM-SYNC.md): several people, one set of
/// pictures on the NAS, each with their own library.
///
/// The loop lives in `TeamSync`; this is its main-actor face — the status
/// Settings and the sidebar read, the commands they give, and the timer that
/// runs a pass every few seconds while the library is in a team. A colleague's
/// change lands in `library.sqlite` and reaches every grid through the
/// database's own observation, so nothing here pushes anything to a window.
@MainActor
@Observable
final class TeamService {
    private(set) var status = TeamSync.Status()
    private(set) var isWorking = false
    /// The last command's failure, for Settings to say.
    private(set) var lastError: String?

    var isJoined: Bool { status.membership != nil }

    /// Pictures a colleague has open in Develop right now, with their name —
    /// for the notice in the edit panel (docs/TEAM-SYNC.md, "Editing at the
    /// same time").
    private(set) var editingElsewhere: [AssetID: String] = [:]

    let sync: TeamSync
    private let library: LibraryDatabase
    private var loop: Task<Void, Never>?
    private weak var leases: EditLeaseRegistry?
    /// What this Mac last told the team it has open.
    private var publishedEditing: Set<AssetID> = []

    /// Often enough that a colleague's star shows up while you are looking at
    /// the shoot; rare enough that a listing per colleague costs nothing.
    static let interval: Duration = .seconds(10)

    init(library: LibraryDatabase, luts: LUTStore) {
        let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "?"
        let os = ProcessInfo.processInfo.operatingSystemVersion
        self.library = library
        sync = TeamSync(library: library, luts: luts,
                        platform: "macOS \(os.majorVersion).\(os.minorVersion)",
                        appVersion: "Mirume \(version)")
    }

    func start() {
        guard loop == nil else { return }
        loop = Task { [weak self] in
            while !Task.isCancelled {
                guard let self else { return }
                await self.syncNow()
                try? await Task.sleep(for: Self.interval)
            }
        }
    }

    func syncNow() async {
        update(await sync.sync())
    }

    private func update(_ new: TeamSync.Status) {
        status = new
        Task { await self.resolvePresences(new.presences) }
    }

    // MARK: - Editing at the same time

    /// Follows which pictures this Mac's windows hold in Develop (the edit
    /// leases) and tells the team, so a colleague opening the same picture
    /// sees who is on it.
    func watchEditing(_ registry: EditLeaseRegistry) {
        leases = registry
        trackLeases()
    }

    private func trackLeases() {
        guard let leases else { return }
        let held = withObservationTracking {
            Set(leases.leases.keys)
        } onChange: { [weak self] in
            Task { @MainActor [weak self] in self?.trackLeases() }
        }
        guard held != publishedEditing else { return }
        publishedEditing = held
        Task { await self.publishEditing(held) }
    }

    private func publishEditing(_ assets: Set<AssetID>) async {
        guard isJoined else { return }
        let items = (try? await library.teamPresenceItems(for: Array(assets))) ?? [:]
        let ordered = assets.sorted { $0.description < $1.description }.compactMap { items[$0] }
        let presences = await sync.setEditing(ordered)
        status.presences = presences
        await resolvePresences(presences)
    }

    private func resolvePresences(_ presences: [TeamPresence]) async {
        guard !presences.isEmpty else {
            if !editingElsewhere.isEmpty { editingElsewhere = [:] }
            return
        }
        let items = presences.flatMap(\.items)
        let found = (try? await library.teamAssets(for: items)) ?? [:]
        var result: [AssetID: String] = [:]
        for presence in presences {
            for item in presence.items {
                if let asset = found[item] { result[asset] = presence.author }
            }
        }
        if result != editingElsewhere { editingElsewhere = result }
    }

    // MARK: - Commands

    /// The name colleagues see. Defaults to the account's full name.
    static var defaultAuthor: String {
        let name = NSFullUserName()
        return name.isEmpty ? NSUserName() : name
    }

    func createTeam(in parent: URL, name: String, author: String) async {
        await run { try await self.sync.createTeam(in: parent, name: name, author: author) }
    }

    func joinTeam(at url: URL, author: String) async {
        await run { try await self.sync.joinTeam(at: url, author: author) }
    }

    func leaveTeam() async {
        await run { try await self.sync.leaveTeam() }
    }

    func setAuthor(_ author: String) async {
        let trimmed = author.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed != status.membership?.author else { return }
        await run { try await self.sync.setAuthor(trimmed) }
    }

    func relocateTeamFolder(to url: URL) async {
        await run { try await self.sync.relocateTeamFolder(to: url) }
    }

    func addRoot(at url: URL) async {
        await run { _ = try await self.sync.addRoot(localPath: url.path(percentEncoded: false), name: url.lastPathComponent) }
    }

    func checkMapping(of root: TeamRootID, at url: URL) async -> TeamSync.MappingCheck? {
        try? await sync.checkMapping(of: root, at: url.path(percentEncoded: false))
    }

    func mapRoot(_ root: TeamRootID, to url: URL?) async {
        await run { try await self.sync.mapRoot(root, to: url?.path(percentEncoded: false)) }
    }

    /// Reads every colleague's journal again: what a removed-and-re-added
    /// folder needs to get its team state back.
    func readEverythingAgain(library: LibraryDatabase) async {
        await run { try await library.resetTeamCursors() }
    }

    func startReview(of location: (root: TeamRootID, folder: String), takeOver: Bool) async -> TeamSync.ClaimOutcome? {
        var outcome: TeamSync.ClaimOutcome?
        await run { outcome = try await self.sync.startReview(root: location.root, folder: location.folder, takeOver: takeOver) }
        return outcome
    }

    func endReview(of location: (root: TeamRootID, folder: String)) async {
        await run { try await self.sync.endReview(root: location.root, folder: location.folder) }
    }

    private func run(_ body: @escaping () async throws -> Void) async {
        isWorking = true
        defer { isWorking = false }
        do {
            try await body()
            lastError = nil
        } catch {
            lastError = Self.describe(error)
        }
        update(await sync.sync())
    }

    static func describe(_ error: any Error) -> String {
        if case .forbiddenPlace? = error as? TeamSync.Refusal {
            return String(localized: "A team folder cannot be on a camera card or inside Immich’s media folder.")
        }
        return switch error as? TeamFolder.Failure {
        case .notATeam: String(localized: "There is no team in that folder.")
        case .alreadyExists: String(localized: "That folder already holds a team. Join it instead.")
        case .newerFormat: String(localized: "This team was set up by a newer version of Mirume. Update Mirume to join it.")
        case .unreadable(let path): String(localized: "The team’s file at \(path) could not be read.")
        case nil: error.localizedDescription
        }
    }

    // MARK: - Where a folder is in the team

    /// The placed root holding the library folder at `path`, and the
    /// canonical folder inside it. Nil outside every shared folder.
    func location(ofFolder path: String) -> (root: TeamRootID, folder: String)? {
        let roots = status.roots.compactMap { root in root.localPath.map { (id: root.id, path: $0) } }
            .sorted { $0.path.count > $1.path.count }
        for root in roots {
            if TeamPath.foldKey(TeamPath.canonical(posixRelative: root.path) ?? root.path)
                == TeamPath.foldKey(TeamPath.canonical(posixRelative: path) ?? path) {
                return (root.id, "")
            }
            if let folder = TeamPath.relative(path, under: root.path) { return (root.id, folder) }
        }
        return nil
    }

    /// The live claim covering the folder at `path`, whoever holds it.
    func claim(coveringFolderAt path: String) -> TeamClaim? {
        guard let location = location(ofFolder: path) else { return nil }
        return status.claims
            .filter { $0.covers(root: location.root, path: location.folder) || Self.isInside($0, location) }
            .max { $0.folder.count < $1.folder.count }
    }

    /// A claim on a folder *inside* the one being looked at counts too: a
    /// colleague culling one day of a trip is in the trip.
    private static func isInside(_ claim: TeamClaim, _ location: (root: TeamRootID, folder: String)) -> Bool {
        guard claim.root == location.root else { return false }
        if location.folder.isEmpty { return true }
        return TeamPath.foldKey(claim.folder).hasPrefix(TeamPath.foldKey(location.folder) + "/")
    }

    func isMine(_ claim: TeamClaim) -> Bool {
        claim.device == status.membership?.device
    }
}
