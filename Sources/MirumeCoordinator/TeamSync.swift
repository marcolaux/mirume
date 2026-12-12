import Foundation
import MirumeCore
import MirumeDB
import MirumeMedia
import MirumeTeam

/// The team sync loop (docs/TEAM-SYNC.md): moves this library's outbox into
/// the shared `.mirume-team` folder, applies colleagues' journals, places the
/// team's roots on this device, carries the LUTs edits name, and keeps this
/// device's claims alive.
///
/// The NAS being away is the ordinary case, not an error: every pass first
/// asks whether the folder is there, and the outbox simply waits.
public actor TeamSync {
    public enum Phase: Sendable, Hashable {
        case notJoined
        /// The team folder is not reachable (NAS asleep, share unmounted).
        case offline
        case idle
        case failed(String)
    }

    public struct Status: Sendable, Hashable {
        public var phase: Phase = .notJoined
        public var membership: TeamMembership?
        public var roots: [TeamRootState] = []
        public var members: [TeamDeviceRecord] = []
        /// Live claims (lapsed ones are left out).
        public var claims: [TeamClaim] = []
        public var outbox = 0
        public var parked: [TeamRootID: Int] = [:]
        public var lastSync: Date?
        /// Lines in colleagues' journals this version could not read — a
        /// newer Mirume in the team.
        public var unreadableLines = 0
        public var lastApplied = 0
        /// What colleagues have open in Develop now (live, not this device).
        public var presences: [TeamPresence] = []

        public init() {}
    }

    public enum ClaimOutcome: Sendable, Hashable {
        case started
        /// Someone else holds it and it has not lapsed.
        case heldBy(TeamClaim)
    }

    /// How well a folder offered as a root matches what the team says lives
    /// there: of `checked` paths the journal names under it, `found` exist.
    public struct MappingCheck: Sendable, Hashable {
        public var checked: Int
        public var found: Int
    }

    private let library: LibraryDatabase
    private let luts: LUTStore?
    private let platform: String
    private let appVersion: String
    private let now: @Sendable () -> Date
    private var status = Status()
    /// The library's file-key watermark at the last retry of parked
    /// operations: they can only find a file that came in since.
    private var parkedRetryWatermark: Int64 = -1
    private var heldClaims: [String: TeamClaim] = [:]
    /// What this device has open in Develop, as last told.
    private var editing: [TeamPresence.Item] = []
    /// Whether `editing` still has to reach the folder (an empty list once).
    private var editingUnsent = false

    public init(library: LibraryDatabase, luts: LUTStore?, platform: String, appVersion: String,
                now: @escaping @Sendable () -> Date = { Date() }) {
        self.library = library
        self.luts = luts
        self.platform = platform
        self.appVersion = appVersion
        self.now = now
    }

    public var currentStatus: Status { status }

    // MARK: - Membership

    /// Why a team folder may not live somewhere.
    public enum Refusal: Error, Equatable, Sendable {
        /// On a camera card, or inside Immich's media folder: the two places
        /// nothing of ours is ever written (PLAN.md, the byte inventory).
        case forbiddenPlace(ImportDestinationProblem)
    }

    /// Creates a team in `parent` on the shared drive and joins it.
    public func createTeam(in parent: URL, name: String, author: String) async throws {
        try await refuseForbiddenPlace(parent)
        let (folder, manifest) = try TeamFolder.create(in: parent, name: name, now: now())
        try await join(folder: folder, manifest: manifest, author: author)
    }

    /// Joins the team at `url` (the `.mirume-team` folder or the one holding it).
    public func joinTeam(at url: URL, author: String) async throws {
        let (folder, manifest) = try TeamFolder.open(at: url)
        try await refuseForbiddenPlace(folder.url)
        try await join(folder: folder, manifest: manifest, author: author)
    }

    private func refuseForbiddenPlace(_ url: URL) async throws {
        if let problem = ImportDestinationProblem.check(
            url,
            cardMountPoints: (try? await library.cardMountPoints()) ?? [],
            immichMediaRoots: (try? await library.immichMediaRootPaths()) ?? [],
            appDataFolders: []
        ) {
            throw Refusal.forbiddenPlace(problem)
        }
    }

    private func join(folder: TeamFolder, manifest: TeamManifest, author: String) async throws {
        let existing = try await library.teamMembership()
        let device = existing?.teamID == manifest.id ? (existing?.device ?? .mint()) : .mint()
        let bookmark = try? folder.url.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil)
        try await library.joinTeam(TeamMembership(
            teamID: manifest.id, teamName: manifest.name, folderPath: folder.url.path, folderBookmark: bookmark,
            device: device, author: author, joinedAt: existing?.joinedAt ?? now()
        ))
        _ = await sync()
    }

    /// Leaves the team: ends this device's claims if the folder is there,
    /// then forgets the team. The library's own values stay.
    public func leaveTeam() async throws {
        if let membership = try await library.teamMembership() {
            let folder = TeamFolder(url: URL(filePath: membership.folderPath, directoryHint: .isDirectory))
            if folder.isReachable {
                for claim in heldClaims.values {
                    try? folder.releaseClaim(root: claim.root, folder: claim.folder, device: membership.device)
                }
                try? folder.writePresence(TeamPresence(device: membership.device, author: membership.author,
                                                       items: [], heartbeatAt: now()))
            }
        }
        heldClaims.removeAll()
        editing = []
        editingUnsent = false
        try await library.leaveTeam()
        status = Status()
    }

    public func setAuthor(_ author: String) async throws {
        try await library.setTeamAuthor(author)
        _ = await sync()
    }

    /// Points the membership at the team folder's new place (a share mounted
    /// under another name).
    public func relocateTeamFolder(to url: URL) async throws {
        let (folder, manifest) = try TeamFolder.open(at: url)
        try await refuseForbiddenPlace(folder.url)
        guard let membership = try await library.teamMembership(), membership.teamID == manifest.id else {
            throw TeamFolder.Failure.notATeam
        }
        let bookmark = try? folder.url.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil)
        try await library.setTeamFolder(path: folder.url.path, bookmark: bookmark)
        _ = await sync()
    }

    // MARK: - Roots

    /// Shares a folder of this device with the team, placed here at once and
    /// published.
    @discardableResult
    public func addRoot(localPath: String, name: String) async throws -> TeamRootID {
        guard let membership = try await library.teamMembership() else { throw TeamFolder.Failure.notATeam }
        let folder = TeamFolder(url: URL(filePath: membership.folderPath, directoryHint: .isDirectory))
        let localPath = try await librarySpelling(of: localPath)
        // From the real places, so a link on this Mac does not end up in
        // the anchor every other device follows.
        let anchor = TeamPath.anchor(of: Self.realPath(localPath) ?? localPath,
                                     from: Self.realPath(folder.url.path) ?? folder.url.path)
        let record = TeamRootRecord(
            name: name, anchor: anchor,
            immichServerPath: try await library.immichServerPath(forLocalPath: localPath),
            createdBy: membership.author, createdAt: now()
        )
        try folder.addRoot(record)
        try await library.updateTeamRoots([(id: record.id, name: record.name, anchor: record.anchor,
                                            immichServerPath: record.immichServerPath)])
        try await library.mapTeamRoot(record.id, to: localPath, by: anchor == nil ? .user : .anchor)
        _ = await sync()
        return record.id
    }

    /// How many of the paths the team names under `root` exist below
    /// `localPath` — asked before placing a root by hand.
    public func checkMapping(of root: TeamRootID, at localPath: String) async throws -> MappingCheck {
        let paths = try await library.parkedTeamPaths(root: root, limit: 30)
        let fm = FileManager.default
        let found = paths.filter { fm.fileExists(atPath: (localPath as NSString).appendingPathComponent($0)) }.count
        return MappingCheck(checked: paths.count, found: found)
    }

    /// Places (or with nil, un-places) a root on this device by hand.
    public func mapRoot(_ root: TeamRootID, to localPath: String?) async throws {
        var spelled: String?
        if let localPath { spelled = try await librarySpelling(of: localPath) }
        try await library.mapTeamRoot(root, to: spelled, by: .user)
        parkedRetryWatermark = -1
        _ = await sync()
    }

    // MARK: - Claims

    /// Starts a review of `folder` in `root`. With `takeOver`, a live claim
    /// of someone else's is replaced — on the user's explicit word only.
    public func startReview(root: TeamRootID, folder path: String, takeOver: Bool = false) async throws -> ClaimOutcome {
        guard let membership = try await library.teamMembership() else { throw TeamFolder.Failure.notATeam }
        let folder = TeamFolder(url: URL(filePath: membership.folderPath, directoryHint: .isDirectory))
        let at = now()
        if let current = try folder.claim(root: root, folder: path),
           current.device != membership.device, !current.isLapsed(now: at), !takeOver {
            return .heldBy(current)
        }
        let claim = TeamClaim(root: root, folder: path, device: membership.device, author: membership.author,
                              startedAt: at, heartbeatAt: at)
        try folder.writeClaim(claim)
        heldClaims[TeamFolder.claimName(root: root, folder: path)] = claim
        // Two devices starting at the same instant: the file is whoever
        // wrote last, and the other one hears it here.
        if let written = try folder.claim(root: root, folder: path), written.device != membership.device {
            heldClaims.removeValue(forKey: TeamFolder.claimName(root: root, folder: path))
            return .heldBy(written)
        }
        status.claims = try liveClaims(folder)
        return .started
    }

    public func endReview(root: TeamRootID, folder path: String) async throws {
        guard let membership = try await library.teamMembership() else { return }
        let folder = TeamFolder(url: URL(filePath: membership.folderPath, directoryHint: .isDirectory))
        heldClaims.removeValue(forKey: TeamFolder.claimName(root: root, folder: path))
        try folder.releaseClaim(root: root, folder: path, device: membership.device)
        status.claims = try liveClaims(folder)
    }

    // MARK: - The pass

    /// One full pass. Never throws: a failure is the status the settings
    /// show, and the next pass tries again.
    @discardableResult
    public func sync() async -> Status {
        do {
            guard let membership = try await library.teamMembership() else {
                status = Status()
                return status
            }
            status.membership = membership
            // What changed here becomes operations whether or not the NAS is
            // there; they wait in the outbox.
            try await library.publishTeamChanges()
            let folder = TeamFolder(url: URL(filePath: membership.folderPath, directoryHint: .isDirectory))
            guard folder.isReachable else {
                status.phase = .offline
                status.roots = try await library.teamRoots()
                status.outbox = try await library.teamOutboxCount()
                return status
            }

            let placedSomething = try await placeRoots(folder)
            try await seedNewlyPlacedRoots()
            try await flushOutbox(folder, device: membership.device)
            status.lastApplied = try await readColleagues(folder, me: membership.device)
            let watermark = try await library.fileKeyWatermark()
            if placedSomething || watermark != parkedRetryWatermark {
                parkedRetryWatermark = watermark
                if !(try await library.teamParkedCount()).isEmpty {
                    status.lastApplied += try await library.retryParkedTeamOperations().applied
                }
            } else if status.lastApplied > 0, !(try await library.teamParkedCount()).isEmpty {
                // A copy or an album just arrived: what waited for it.
                status.lastApplied += try await library.retryParkedTeamOperations(waitingOnly: true).applied
            }
            try heartbeat(folder, membership: membership)
            status.presences = liveColleaguePresences(folder, me: membership.device)

            status.phase = .idle
            status.lastSync = now()
            status.roots = try await library.teamRoots()
            status.outbox = try await library.teamOutboxCount()
            status.parked = try await library.teamParkedCount()
            status.members = (try? folder.devices()) ?? []
            status.claims = try liveClaims(folder)
        } catch {
            status.phase = .failed(String(describing: error))
        }
        return status
    }

    /// Mirrors `roots/` and places what can be placed without asking: by
    /// anchor, or by this device's Immich path mapping. Returns whether a
    /// root was newly placed.
    private func placeRoots(_ folder: TeamFolder) async throws -> Bool {
        let records = try folder.roots()
        try await library.updateTeamRoots(records.map {
            (id: $0.id, name: $0.name, anchor: $0.anchor, immichServerPath: $0.immichServerPath)
        })
        var placed = false
        let spelling = try await LibrarySpelling(roots: library.libraryRootPaths())
        let bases = [Self.realPath(folder.url.path), folder.url.path].compactMap(\.self)
        for root in try await library.teamRoots() {
            if let current = root.localPath {
                // Already placed: keep it spelled as the library reads the
                // folder, which changes when a library folder is added.
                let spelled = spelling.spell(current)
                if spelled != current {
                    try await library.mapTeamRoot(root.id, to: spelled, by: root.mappedBy ?? .user)
                    placed = true
                }
            } else if let anchor = root.anchor,
                      let path = bases.lazy.compactMap({ TeamPath.resolve(anchor: anchor, from: $0) })
                          .first(where: Self.isDirectory) {
                try await library.mapTeamRoot(root.id, to: spelling.spell(path), by: .anchor)
                placed = true
            } else if let server = root.immichServerPath,
                      let path = try await immichLocalPath(forServerPath: server),
                      Self.isDirectory(path) {
                try await library.mapTeamRoot(root.id, to: spelling.spell(path), by: .immich)
                placed = true
            }
        }
        return placed
    }

    private func librarySpelling(of path: String) async throws -> String {
        try await LibrarySpelling(roots: library.libraryRootPaths()).spell(path)
    }

    /// `path` with every link resolved (`realpath(3)`); nil when it is not
    /// there.
    static func realPath(_ path: String) -> String? {
        guard let resolved = realpath(path, nil) else { return nil }
        defer { free(resolved) }
        return String(cString: resolved)
    }

    private func immichLocalPath(forServerPath server: String) async throws -> String? {
        var prefix = server
        var rest: [String] = []
        while !prefix.isEmpty, prefix != "/" {
            if let local = try await library.immichLocalPrefix(forServerPath: prefix) {
                return rest.isEmpty ? local : ([local] + rest.reversed()).joined(separator: "/")
            }
            rest.append((prefix as NSString).lastPathComponent)
            prefix = (prefix as NSString).deletingLastPathComponent
        }
        return nil
    }

    private func seedNewlyPlacedRoots() async throws {
        for root in try await library.teamRoots() where root.localPath != nil && root.seededAt == nil {
            try await library.seedTeamRoot(root.id)
        }
    }

    private func flushOutbox(_ folder: TeamFolder, device: TeamDeviceID) async throws {
        while true {
            let pending = try await library.pendingTeamOperations(limit: 10_000)
            guard let last = pending.last else { return }
            let operations = pending.map(\.operation)
            shareLUTs(named: operations, in: folder)
            try folder.appendSegments(operations, device: device)
            try await library.removeSentTeamOperations(through: last.seq)
            if pending.count < 10_000 { return }
        }
    }

    /// Applies every colleague's segments past the cursor, segment by segment
    /// so a crash mid-way re-reads at most one.
    private func readColleagues(_ folder: TeamFolder, me: TeamDeviceID) async throws -> Int {
        let cursors = try await library.teamCursors()
        var applied = 0
        var unreadable = 0
        for device in try folder.journalDevices() where device != me {
            for number in try folder.segmentNumbers(of: device, after: cursors[device] ?? 0) {
                let contents = try folder.readSegment(of: device, number: number)
                unreadable += contents.skippedLines
                importLUTs(named: contents.operations, from: folder)
                applied += try await library.applyTeamOperations(contents.operations).applied
                try await library.setTeamCursor(number, for: device)
            }
        }
        status.unreadableLines += unreadable
        return applied
    }

    private func heartbeat(_ folder: TeamFolder, membership: TeamMembership) throws {
        let at = now()
        try folder.writeDevice(TeamDeviceRecord(id: membership.device, author: membership.author,
                                                platform: platform, app: appVersion, lastSeen: at))
        if !editing.isEmpty || editingUnsent {
            try folder.writePresence(TeamPresence(device: membership.device, author: membership.author,
                                                  items: editing, heartbeatAt: at))
            editingUnsent = false
        }
        for (name, var claim) in heldClaims {
            // Taken over by a colleague: it is theirs now.
            if let current = try folder.claim(root: claim.root, folder: claim.folder), current.device != membership.device {
                heldClaims.removeValue(forKey: name)
                continue
            }
            claim.heartbeatAt = at
            claim.author = membership.author
            try folder.writeClaim(claim)
            heldClaims[name] = claim
        }
    }

    private func liveColleaguePresences(_ folder: TeamFolder, me: TeamDeviceID) -> [TeamPresence] {
        let at = now()
        return ((try? folder.presences()) ?? []).filter { $0.device != me && !$0.items.isEmpty && !$0.isLapsed(now: at) }
    }

    // MARK: - Editing presence

    /// Tells the team what this device has open in Develop: written at once
    /// when the folder is there, refreshed by every pass while it stays open.
    /// Returns colleagues' presences as now read.
    @discardableResult
    public func setEditing(_ items: [TeamPresence.Item]) async -> [TeamPresence] {
        guard items != editing else { return status.presences }
        editing = items
        editingUnsent = true
        guard let membership = try? await library.teamMembership() else { return [] }
        let folder = TeamFolder(url: URL(filePath: membership.folderPath, directoryHint: .isDirectory))
        guard folder.isReachable else { return status.presences }
        if (try? folder.writePresence(TeamPresence(device: membership.device, author: membership.author,
                                                    items: items, heartbeatAt: now()))) != nil {
            editingUnsent = false
        }
        status.presences = liveColleaguePresences(folder, me: membership.device)
        return status.presences
    }

    private func liveClaims(_ folder: TeamFolder) throws -> [TeamClaim] {
        let at = now()
        return try folder.claims().filter { !$0.isLapsed(now: at) }
    }

    // MARK: - LUTs

    private static func digests(in operations: [TeamOperation]) -> [(digest: String, name: String)] {
        var seen: Set<String> = []
        var result: [(String, String)] = []
        for operation in operations {
            for lut in operation.namedLUTs where seen.insert(lut.digest).inserted {
                result.append(lut)
            }
        }
        return result
    }

    /// Copies the LUTs outgoing edits name into the team folder, so every
    /// device renders the edit alike. A built-in or missing cube is skipped:
    /// a built-in one every device has, a missing one nobody can send.
    private func shareLUTs(named operations: [TeamOperation], in folder: TeamFolder) {
        guard let luts else { return }
        for (digest, _) in Self.digests(in: operations) where !folder.hasLUT(digest: digest) {
            let source = luts.directory.appending(path: "\(digest).cube")
            guard FileManager.default.fileExists(atPath: source.path) else { continue }
            try? folder.putLUT(from: source, digest: digest)
        }
    }

    /// Imports into this device's LUT library the cubes incoming edits name
    /// and it does not hold. Imported under the name the edit gave it.
    private func importLUTs(named operations: [TeamOperation], from folder: TeamFolder) {
        guard let luts else { return }
        for (digest, name) in Self.digests(in: operations) {
            let local = luts.directory.appending(path: "\(digest).cube")
            guard !FileManager.default.fileExists(atPath: local.path), folder.hasLUT(digest: digest) else { continue }
            guard let stored = try? luts.importLUT(at: folder.lutURL(digest: digest)) else { continue }
            if !name.isEmpty, stored.name != name { try? luts.rename(stored.digest, to: name) }
        }
    }

    private static func isDirectory(_ path: String) -> Bool {
        var isDirectory: ObjCBool = false
        return FileManager.default.fileExists(atPath: path, isDirectory: &isDirectory) && isDirectory.boolValue
    }
}

/// Spells a place the way this library spells the same folder. The team finds
/// a file by comparing path text, so a root placed through a link (`/nas` →
/// `/System/Volumes/Data/nas`, a second mount name) would match nothing in a
/// library that read the folder by its other name. Both sides are resolved
/// to their real places and compared there; the answer keeps the library's
/// words.
struct LibrarySpelling {
    private let roots: [(literal: [String], real: [String])]

    init(roots: [String]) {
        self.roots = roots
            .sorted { $0.count > $1.count }
            .compactMap { root in
                TeamSync.realPath(root).map { (literal: Self.parts(root), real: Self.parts($0)) }
            }
    }

    /// `path` respelled from the library folder it lies on or in, or from
    /// one inside it; unchanged when none matches or it is not reachable.
    func spell(_ path: String) -> String {
        guard !roots.isEmpty, let resolved = TeamSync.realPath(path) else { return path }
        let real = Self.parts(resolved)
        var above: String?
        for root in roots {
            if Self.starts(real, with: root.real) {
                return Self.join(root.literal + real[root.real.count...])
            }
            if above == nil, Self.starts(root.real, with: real) {
                // A library folder inside it: drop that folder's own tail.
                let tail = root.real[real.count...]
                if root.literal.count >= tail.count, Self.same(root.literal.suffix(tail.count), tail) {
                    above = Self.join(root.literal.dropLast(tail.count))
                }
            }
        }
        return above ?? path
    }

    private static func parts(_ path: String) -> [String] {
        path.split(separator: "/", omittingEmptySubsequences: true).map(String.init)
    }

    private static func join(_ parts: some Sequence<String>) -> String {
        "/" + parts.joined(separator: "/")
    }

    private static func starts(_ path: [String], with prefix: [String]) -> Bool {
        path.count >= prefix.count && same(path.prefix(prefix.count), prefix[...])
    }

    private static func same(_ lhs: ArraySlice<String>, _ rhs: ArraySlice<String>) -> Bool {
        lhs.count == rhs.count && zip(lhs, rhs).allSatisfy {
            TeamPath.canonicalComponent($0) == TeamPath.canonicalComponent($1)
        }
    }
}
