import Foundation
import GRDB
import MirumeCore
import Synchronization

/// A `.mirume` project document.
///
/// Holds only arrangement: which roots were dropped, which files are in the
/// project and in which collections, where things sit on a canvas, and where the
/// user was looking. Everything expensive already lives in the global library,
/// so losing a project loses a layout, never work.
///
/// **Continuous save, not document save.** Every mutation commits immediately.
/// There is no dirty state and no "unsaved changes" dialog; `Save As…` only
/// gives an untitled session a name and a location.
///
/// **A rollback journal, not WAL — and this is the one database that may live on
/// a network volume.** The library and thumbnail caches are WAL and therefore
/// strictly local, because WAL needs shared memory and locking that SMB cannot
/// provide. A project is a user document: refusing to let someone save it beside
/// their footage would be hostile, and they will try. `DatabaseQueue` leaves
/// SQLite on its rollback journal, which tolerates a network filesystem far
/// better, and a project has exactly one writer — the window that owns it.
/// `isOnNetworkVolume` is exposed so the UI can say so once rather than
/// silently accepting the risk.
public final class ProjectDocument: Sendable {
    public static let fileExtension = "mirume"

    public let url: URL
    private let queue: DatabaseQueue
    private let clock: @Sendable () -> Date
    private let ownerToken: String

    /// Non-nil when another process holds the document and this instance is
    /// therefore read-only.
    public let blockedBy: ProjectLockHolder?

    /// How long a lock survives without a heartbeat before it is considered
    /// abandoned. Refresh well inside this — every 60 seconds is ample.
    public static let lockTimeout: TimeInterval = 300

    public var isReadOnly: Bool { blockedBy != nil }

    /// The document's identity, `project_meta.project_id`, read once at open.
    ///
    /// Survives a move or a rename, which is how the project history knows a
    /// located file is the project it lost. Nil only for a read-only open of
    /// a document that has never been opened writably by a build that mints
    /// ids (or whose stored value is not a UUID): such a document is
    /// unverifiable, never a match.
    ///
    /// A byte copy carries the id along — `Save As…` makes one, so the copy
    /// is given its own with `assignNewProjectID()` before anything records it.
    public var projectID: UUID? { storedProjectID.withLock { $0 } }
    private let storedProjectID: Mutex<UUID?>

    /// Opens the document at `url`, creating it if it does not yet exist.
    ///
    /// Takes an advisory lock. If another process holds one, the document opens
    /// read-only and `blockedBy` names the holder — a project on a share is
    /// reachable from a second Mac, and SQLite's locking over SMB cannot be
    /// relied on to arbitrate that. Advisory rather than enforced, because
    /// nothing over a network filesystem can be enforced; the point is that two
    /// writers never *silently* collide on the one file here that is not
    /// regenerable.
    public init(contentsOf url: URL, now: @escaping @Sendable () -> Date = { Date() }) throws {
        self.url = url
        self.clock = now
        let token = UUID().uuidString
        self.ownerToken = token

        let path = url.path(percentEncoded: false)
        let writable = try DatabaseQueue(path: path, configuration: Self.configuration())

        // Order matters: the lock table is created and claimed before the
        // migrator runs, so a document another machine has open is never
        // migrated underneath it.
        let holder: ProjectLockHolder? = try writable.write { db in
            try ProjectSchema.bootstrapLockTable(db)
            return try Self.claimLock(in: db, token: token, now: now())
        }

        if let holder {
            // Genuinely read-only at the connection, not merely by convention:
            // a guard I have to remember to write at every call site is one I
            // will eventually forget.
            var config = Self.configuration()
            config.readonly = true
            let reader = try DatabaseQueue(path: path, configuration: config)
            let migrated = try reader.read { db in
                try ProjectSchema.migrator().hasCompletedMigrations(db)
            }
            guard migrated else { throw ProjectDocumentError.lockedAndNeedsMigration(holder: holder) }
            // Read-only: never mint an id here. A document no writable build
            // has opened since ids existed reports nil — "unverifiable".
            self.storedProjectID = Mutex(try reader.read { db in try Self.readProjectID(in: db) })
            self.queue = reader
            self.blockedBy = holder
            return
        }

        Self.liveTokens.withLock { _ = $0.insert(token) }
        try ProjectSchema.migrator().migrate(writable)
        let projectID = try writable.write { db in
            try db.execute(
                sql: "INSERT INTO project_meta (key, value) VALUES ('created_at', ?) ON CONFLICT(key) DO NOTHING",
                arguments: [String(now().timeIntervalSince1970)]
            )
            // Minted the first time a writable build opens the document, old
            // or new, and never changed after: what recognises a project that
            // was moved or renamed.
            try db.execute(
                sql: "INSERT INTO project_meta (key, value) VALUES ('project_id', ?) ON CONFLICT(key) DO NOTHING",
                arguments: [UUID().uuidString]
            )
            return try Self.readProjectID(in: db)
        }
        self.storedProjectID = Mutex(projectID)
        self.queue = writable
        self.blockedBy = nil
    }

    // No `deinit` release. It ran a synchronous `synchronous = FULL` write on
    // whichever thread dropped the last reference — the main thread, for a
    // document being switched away from, against a file that may be on a
    // share — to delete a row `releaseLock()` had already deleted. The app
    // releases on switch and at quit; a crash never runs `deinit` anyway,
    // which is what the timeout is for.

    /// Gives this document an identity of its own, replacing the one it has.
    ///
    /// For a byte copy (`Save As…`), which arrives carrying its original's id:
    /// two files sharing one would be one history row jumping between paths.
    /// Never for anything else — a moved or renamed file keeps its id, which
    /// is the point of having one.
    @discardableResult
    public func assignNewProjectID() async throws -> UUID {
        if let blockedBy { throw ProjectDocumentError.readOnly(holder: blockedBy) }
        let id = UUID()
        try await queue.write { db in
            try db.execute(
                sql: """
                    INSERT INTO project_meta (key, value) VALUES ('project_id', ?)
                    ON CONFLICT(key) DO UPDATE SET value = excluded.value
                    """,
                arguments: [id.uuidString]
            )
        }
        storedProjectID.withLock { $0 = id }
        return id
    }

    /// Writes a consistent snapshot of this document to `destination` using
    /// SQLite's online backup API and clears `access_lock` in the copy.
    ///
    /// Safe to call while this document remains open and writable (for example
    /// when another window still holds the source project during `Save As…`).
    /// Because `access_lock` is cleared in the copy, reopening `destination`
    /// in the same process succeeds writably even while the original keeps its
    /// live lock token.
    @concurrent
    public func exportCopy(to destination: URL) async throws {
        let fm = FileManager.default
        let stagingDir = fm.temporaryDirectory
            .appending(path: "mirume-project-export-\(UUID().uuidString)", directoryHint: .isDirectory)
        try fm.createDirectory(at: stagingDir, withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: stagingDir) }

        let staged = stagingDir.appending(path: "copy.\(Self.fileExtension)", directoryHint: .notDirectory)
        do {
            let copyQueue = try DatabaseQueue(
                path: staged.path(percentEncoded: false),
                configuration: Self.configuration()
            )
            try queue.backup(to: copyQueue)
            try await copyQueue.write { db in
                try db.execute(sql: "DELETE FROM access_lock")
            }
            try copyQueue.close()
        }

        let parent = destination.deletingLastPathComponent()
        try fm.createDirectory(at: parent, withIntermediateDirectories: true)
        if fm.fileExists(atPath: destination.path(percentEncoded: false)) {
            try fm.removeItem(at: destination)
        }
        try fm.copyItem(at: staged, to: destination)
    }

    private static func readProjectID(in db: Database) throws -> UUID? {
        try String.fetchOne(db, sql: "SELECT value FROM project_meta WHERE key = 'project_id'")
            .flatMap(UUID.init(uuidString:))
    }

    // MARK: - Locking

    /// Claims the lock, or returns whoever holds it.
    ///
    /// A held lock is taken over in two cases. If the holder is a process on
    /// *this* host that no longer exists, it crashed and the lock is meaningless
    /// — that is the common case, and waiting five minutes for a timeout after
    /// your own app crashed would be indefensible. Otherwise the heartbeat has
    /// to have gone stale, which is the only evidence available about a process
    /// on another machine.
    private static func claimLock(in db: Database, token: String, now: Date) throws -> ProjectLockHolder? {
        let existing = try Row.fetchOne(db, sql: "SELECT * FROM access_lock WHERE id = 1")
            .flatMap(holder(from:))

        if let existing, !isAbandoned(existing, now: now) {
            return existing
        }

        try db.execute(
            sql: """
                INSERT INTO access_lock (id, host, process_id, owner_token, taken_at, heartbeat_at)
                VALUES (1, ?, ?, ?, ?, ?)
                ON CONFLICT(id) DO UPDATE SET
                    host = excluded.host,
                    process_id = excluded.process_id,
                    owner_token = excluded.owner_token,
                    taken_at = excluded.taken_at,
                    heartbeat_at = excluded.heartbeat_at
                """,
            arguments: [
                ProcessInfo.processInfo.hostName,
                ProcessInfo.processInfo.processIdentifier,
                token,
                now.timeIntervalSince1970,
                now.timeIntervalSince1970,
            ]
        )
        return nil
    }

    private static func isAbandoned(_ holder: ProjectLockHolder, now: Date) -> Bool {
        if holder.host == ProcessInfo.processInfo.hostName {
            if holder.processID == ProcessInfo.processInfo.processIdentifier {
                // Our own process. A token this process still holds is a real
                // second open of the same file, and stays read-only. A token
                // it does not is a row that came along inside a byte copy of
                // a document we since released — `Save As…` — and says
                // nothing about the copy; honouring it made the copy read-only
                // to the process that had just written it, for the full
                // timeout.
                return !liveTokens.withLock { $0.contains(holder.ownerToken) }
            }
            if !isProcessAlive(holder.processID) { return true }
        }
        return now.timeIntervalSince(holder.heartbeatAt) > lockTimeout
    }

    /// Signal 0 checks for existence without delivering anything. Only asked
    /// about processes on this host, where a PID means something.
    private static func isProcessAlive(_ pid: Int32) -> Bool {
        kill(pid, 0) == 0 || errno == EPERM
    }

    private static func holder(from row: Row) -> ProjectLockHolder? {
        guard let host: String = row["host"], let pid: Int32 = row["process_id"] else { return nil }
        return ProjectLockHolder(
            host: host,
            processID: pid,
            takenAt: Date(timeIntervalSince1970: row["taken_at"] ?? 0),
            heartbeatAt: Date(timeIntervalSince1970: row["heartbeat_at"] ?? 0),
            ownerToken: row["owner_token"] ?? ""
        )
    }

    /// The tokens of every lock this process currently holds. What tells a
    /// genuine second open apart from a stale row in a copied file.
    private static let liveTokens = Mutex<Set<String>>([])

    /// Keeps the lock alive. Drive from the app lifecycle, roughly once a
    /// minute; a document left idle all afternoon is still legitimately open.
    public func refreshLock() async throws {
        guard blockedBy == nil else { return }
        let timestamp = clock().timeIntervalSince1970
        let token = ownerToken
        try await queue.write { db in
            try db.execute(
                sql: "UPDATE access_lock SET heartbeat_at = ? WHERE id = 1 AND owner_token = ?",
                arguments: [timestamp, token]
            )
        }
    }

    /// Releases the lock. Call on close so another machine need not wait out the
    /// timeout.
    public func releaseLock() async throws {
        guard blockedBy == nil else { return }
        let token = ownerToken
        // Forgotten whether or not the delete lands: the intent is to let go,
        // and a row that outlives a failed delete must read as stale to us.
        Self.liveTokens.withLock { _ = $0.remove(token) }
        try await queue.write { db in
            try db.execute(
                sql: "DELETE FROM access_lock WHERE id = 1 AND owner_token = ?",
                arguments: [token]
            )
        }
    }

    /// Every mutation goes through here, so read-only is a property of the
    /// document rather than a rule each method has to remember.
    private func write<T: Sendable>(_ body: @escaping @Sendable (Database) throws -> T) async throws -> T {
        if let blockedBy { throw ProjectDocumentError.readOnly(holder: blockedBy) }
        return try await queue.write(body)
    }

    private static func configuration() -> Configuration {
        var config = Configuration()
        config.label = "project"
        config.busyMode = .timeout(5.0)
        config.foreignKeysEnabled = true
        // journalMode is deliberately left at `.default`, which for a
        // DatabaseQueue means GRDB configures nothing and SQLite keeps its
        // rollback journal. Setting WAL here would make a project saved to a
        // network volume corrupt rather than merely slow.
        config.prepareDatabase { db in
            // FULL, unlike the library's NORMAL — and the difference is not an
            // oversight. `synchronous = NORMAL` is only crash-safe under WAL;
            // with a rollback journal it can leave the database corrupt after a
            // power loss. This file is the user's document and the one thing
            // here that is not regenerable, so it pays for the fsync.
            try db.execute(sql: "PRAGMA synchronous = FULL")
        }
        return config
    }

    /// Whether the document sits on a network volume, where SQLite's locking is
    /// weaker than it is locally. Not an error — the UI decides what to say.
    public var isOnNetworkVolume: Bool {
        (try? url.resourceValues(forKeys: [.volumeIsLocalKey]).volumeIsLocal).flatMap { !$0 } ?? false
    }

    public var title: String {
        url.deletingPathExtension().lastPathComponent
    }

    // MARK: - Roots

    public func addRoot(_ root: ProjectRoot) async throws {
        try await write { db in
            let order = try Int.fetchOne(db, sql: "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM project_root") ?? 0
            try db.execute(
                sql: """
                    INSERT INTO project_root (id, path, display_name, bookmark, added_at, sort_order)
                    VALUES (?, ?, ?, ?, ?, ?)
                    ON CONFLICT(id) DO UPDATE SET
                        path = excluded.path,
                        display_name = COALESCE(excluded.display_name, project_root.display_name),
                        bookmark = COALESCE(excluded.bookmark, project_root.bookmark)
                    """,
                arguments: [
                    root.id, root.path, root.displayName, root.bookmark,
                    root.addedAt.timeIntervalSince1970, order,
                ]
            )
        }
    }

    public func roots() async throws -> [ProjectRoot] {
        try await queue.read { db in
            try Row.fetchAll(db, sql: "SELECT * FROM project_root ORDER BY sort_order").compactMap { row in
                guard let id: RootID = row["id"], let path: String = row["path"] else { return nil }
                return ProjectRoot(
                    id: id,
                    path: path,
                    displayName: row["display_name"],
                    bookmark: row["bookmark"],
                    addedAt: Date(timeIntervalSince1970: row["added_at"] ?? 0)
                )
            }
        }
    }

    /// Removes a root from the project. Its files stay in the membership unless
    /// removed separately — dropping them silently is exactly the behaviour the
    /// plan forbids.
    public func removeRoot(_ id: RootID) async throws {
        try await write { db in
            try db.execute(sql: "DELETE FROM project_root WHERE id = ?", arguments: [id])
        }
    }

    // MARK: - Membership

    /// Replaces the membership with `ids`, in this order.
    ///
    /// Files already present keep their original `added_at`: a re-scan
    /// reordering the project is not the same event as a file joining it.
    public func setMembership(_ ids: [FileID]) async throws {
        let timestamp = clock().timeIntervalSince1970
        try await write { db in
            try db.execute(sql: "CREATE TEMP TABLE IF NOT EXISTS keep (file_id TEXT PRIMARY KEY NOT NULL)")
            try db.execute(sql: "DELETE FROM keep")
            // Two statements compiled once, not twice per id: ten thousand
            // members were twenty thousand compiles.
            let keep = try db.cachedStatement(sql: "INSERT INTO keep (file_id) VALUES (?)")
            let upsert = try db.cachedStatement(sql: """
                INSERT INTO membership (file_id, position, added_at) VALUES (?, ?, ?)
                ON CONFLICT(file_id) DO UPDATE SET position = excluded.position
                """)
            for (position, id) in ids.enumerated() {
                try keep.execute(arguments: [id])
                try upsert.execute(arguments: [id, position, timestamp])
            }
            try db.execute(sql: "DELETE FROM membership WHERE file_id NOT IN (SELECT file_id FROM keep)")
            try db.execute(sql: "DELETE FROM keep")
        }
    }

    /// Appends files that are not already members, preserving existing order.
    public func addToMembership(_ ids: [FileID]) async throws {
        guard !ids.isEmpty else { return }
        let timestamp = clock().timeIntervalSince1970
        try await write { db in
            var next = try Int.fetchOne(db, sql: "SELECT COALESCE(MAX(position), -1) + 1 FROM membership") ?? 0
            let insert = try db.cachedStatement(sql: """
                INSERT INTO membership (file_id, position, added_at) VALUES (?, ?, ?)
                ON CONFLICT(file_id) DO NOTHING
                """)
            for id in ids {
                try insert.execute(arguments: [id, next, timestamp])
                if db.changesCount > 0 { next += 1 }
            }
        }
    }

    /// `Remove from Project`. Never touches a file on disk, and the cascade
    /// takes the file out of every collection and canvas in this document.
    public func removeFromProject(_ ids: [FileID]) async throws {
        guard !ids.isEmpty else { return }
        try await write { db in
            try db.execute(
                sql: "DELETE FROM membership WHERE file_id IN (\(databaseQuestionMarks(count: ids.count)))",
                arguments: StatementArguments(ids.map { $0.databaseValue })
            )
        }
    }

    public func membership() async throws -> [FileID] {
        try await queue.read { db in
            try FileID.fetchAll(db, sql: "SELECT file_id FROM membership ORDER BY position")
        }
    }

    public func membershipSet() async throws -> Set<FileID> {
        try await queue.read { db in
            Set(try FileID.fetchAll(db, sql: "SELECT file_id FROM membership"))
        }
    }

    /// When each member joined the project. Internal: it exists to make the
    /// preserve-on-reset behaviour observable, and there is no caller for it
    /// yet — a "recently added" sort would be the obvious one.
    func membershipJoinDates() async throws -> [FileID: Date] {
        try await queue.read { db in
            var result: [FileID: Date] = [:]
            for row in try Row.fetchAll(db, sql: "SELECT file_id, added_at FROM membership") {
                if let id: FileID = row["file_id"] {
                    result[id] = Date(timeIntervalSince1970: row["added_at"] ?? 0)
                }
            }
            return result
        }
    }

    // MARK: - Collections

    @discardableResult
    public func createCollection(name: String, viewMode: ViewMode = .grid) async throws -> CollectionID {
        let id = CollectionID()
        let timestamp = clock().timeIntervalSince1970
        try await write { db in
            let order = try Int.fetchOne(db, sql: "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM collection") ?? 0
            try db.execute(
                sql: """
                    INSERT INTO collection (id, name, view_mode, sort_order, created_at)
                    VALUES (?, ?, ?, ?, ?)
                    """,
                arguments: [id.rawValue.uuidString, name, viewMode.rawValue, order, timestamp]
            )
        }
        return id
    }

    public func renameCollection(_ id: CollectionID, to name: String) async throws {
        try await write { db in
            try db.execute(
                sql: "UPDATE collection SET name = ? WHERE id = ?",
                arguments: [name, id.rawValue.uuidString]
            )
        }
    }

    public func setViewMode(_ mode: ViewMode, for id: CollectionID) async throws {
        try await write { db in
            try db.execute(
                sql: "UPDATE collection SET view_mode = ? WHERE id = ?",
                arguments: [mode.rawValue, id.rawValue.uuidString]
            )
        }
    }

    public func deleteCollection(_ id: CollectionID) async throws {
        try await write { db in
            try db.execute(sql: "DELETE FROM collection WHERE id = ?", arguments: [id.rawValue.uuidString])
        }
    }

    public func collections() async throws -> [ProjectCollection] {
        try await queue.read { db in
            try Row.fetchAll(db, sql: "SELECT * FROM collection ORDER BY sort_order").compactMap(Self.collection(from:))
        }
    }

    public func reorderCollections(_ ids: [CollectionID]) async throws {
        try await write { db in
            for (order, id) in ids.enumerated() {
                try db.execute(
                    sql: "UPDATE collection SET sort_order = ? WHERE id = ?",
                    arguments: [order, id.rawValue.uuidString]
                )
            }
        }
    }

    /// Adds versions to a collection — originals, virtual copies, or both.
    /// Their files must already be project members — the foreign key says so,
    /// which keeps a bucket from outliving its contents.
    public func addToCollection(_ collection: CollectionID, assets: [AssetID]) async throws {
        guard !assets.isEmpty else { return }
        let timestamp = clock().timeIntervalSince1970
        try await write { db in
            var next = try Int.fetchOne(
                db,
                sql: "SELECT COALESCE(MAX(position), -1) + 1 FROM collection_member WHERE collection_id = ?",
                arguments: [collection.rawValue.uuidString]
            ) ?? 0
            for asset in assets {
                try db.execute(
                    sql: """
                        INSERT INTO collection_member (collection_id, file_id, copy_id, position, added_at)
                        VALUES (?, ?, ?, ?, ?)
                        ON CONFLICT(collection_id, file_id, copy_id) DO NOTHING
                        """,
                    arguments: [
                        collection.rawValue.uuidString, asset.fileID, Self.copyColumn(asset), next, timestamp,
                    ]
                )
                if db.changesCount > 0 { next += 1 }
            }
        }
    }

    /// Adds the original versions of these files.
    public func addToCollection(_ collection: CollectionID, files: [FileID]) async throws {
        try await addToCollection(collection, assets: files.map { AssetID($0) })
    }

    /// `Remove from Collection`. Leaves the version in the project, and the
    /// file on disk.
    public func removeFromCollection(_ collection: CollectionID, assets: [AssetID]) async throws {
        guard !assets.isEmpty else { return }
        try await write { db in
            for asset in assets {
                try db.execute(
                    sql: """
                        DELETE FROM collection_member
                        WHERE collection_id = ? AND file_id = ? AND copy_id = ?
                        """,
                    arguments: [collection.rawValue.uuidString, asset.fileID, Self.copyColumn(asset)]
                )
            }
        }
    }

    /// Removes the original versions of these files.
    public func removeFromCollection(_ collection: CollectionID, files: [FileID]) async throws {
        try await removeFromCollection(collection, assets: files.map { AssetID($0) })
    }

    public func collectionMembers(_ collection: CollectionID) async throws -> [AssetID] {
        try await queue.read { db in
            try Row.fetchAll(
                db,
                sql: "SELECT file_id, copy_id FROM collection_member WHERE collection_id = ? ORDER BY position",
                arguments: [collection.rawValue.uuidString]
            ).compactMap { row in
                guard let fileID: FileID = row["file_id"] else { return nil }
                let copy = (row["copy_id"] as String?)
                    .flatMap(UUID.init(uuidString:))
                    .map(VirtualCopyID.init)
                return AssetID(fileID, copy: copy)
            }
        }
    }

    /// `collection_member.copy_id`: the copy, or the empty string for the
    /// original.
    private static func copyColumn(_ asset: AssetID) -> String {
        asset.copyID?.rawValue.uuidString ?? ""
    }

    private static func collection(from row: Row) -> ProjectCollection? {
        guard
            let raw: String = row["id"],
            let uuid = UUID(uuidString: raw),
            let name: String = row["name"],
            let mode: String = row["view_mode"]
        else { return nil }
        return ProjectCollection(
            id: CollectionID(uuid),
            name: name,
            viewMode: ViewMode(rawValue: mode) ?? .grid,
            createdAt: Date(timeIntervalSince1970: row["created_at"] ?? 0)
        )
    }

    // MARK: - Canvas

    /// Replaces a canvas layout wholesale.
    ///
    /// Call this when a drag ends, not while it is in flight: every call is a
    /// durable transaction with an fsync, and writing per frame would turn a
    /// smooth drag into a disk benchmark.
    public func setCanvasLayout(_ items: [CanvasItem], for collection: CollectionID? = nil) async throws {
        let scope = collection?.rawValue.uuidString ?? ""
        try await write { db in
            try db.execute(sql: "DELETE FROM canvas_item WHERE scope_id = ?", arguments: [scope])
            for item in items {
                try db.execute(
                    sql: """
                        INSERT INTO canvas_item (scope_id, file_id, x, y, width, height, z, rotation)
                        VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                        """,
                    arguments: [scope, item.fileID, item.x, item.y, item.width, item.height, item.z, item.rotation]
                )
            }
        }
    }

    /// Updates the placement of specific items, leaving the rest of the layout
    /// untouched.
    ///
    /// Preferred over `setCanvasLayout` for edits. Every write here is a durable
    /// transaction with an fsync, and a project may legitimately live on a
    /// share where that costs tens of milliseconds rather than one — rewriting a
    /// five-hundred-item layout to move three of them is a very different price
    /// there. It also keeps the user's intent intact: "move these three" is the
    /// unit they expect to undo, and recovering that by diffing two whole-layout
    /// snapshots throws away information we already had.
    ///
    /// Still coalesce on drag end rather than calling per frame.
    public func moveCanvasItems(_ items: [CanvasItem], for collection: CollectionID? = nil) async throws {
        guard !items.isEmpty else { return }
        let scope = collection?.rawValue.uuidString ?? ""
        try await write { db in
            for item in items {
                try db.execute(
                    sql: """
                        INSERT INTO canvas_item (scope_id, file_id, x, y, width, height, z, rotation)
                        VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                        ON CONFLICT(scope_id, file_id) DO UPDATE SET
                            x = excluded.x, y = excluded.y,
                            width = excluded.width, height = excluded.height,
                            z = excluded.z, rotation = excluded.rotation
                        """,
                    arguments: [scope, item.fileID, item.x, item.y, item.width, item.height, item.z, item.rotation]
                )
            }
        }
    }

    /// Takes items off a canvas. They stay in the project and in their
    /// collections — this is a layout edit, not a removal.
    public func removeCanvasItems(_ fileIDs: [FileID], for collection: CollectionID? = nil) async throws {
        guard !fileIDs.isEmpty else { return }
        let scope = collection?.rawValue.uuidString ?? ""
        try await write { db in
            try db.execute(
                sql: """
                    DELETE FROM canvas_item
                    WHERE scope_id = ? AND file_id IN (\(databaseQuestionMarks(count: fileIDs.count)))
                    """,
                arguments: StatementArguments([scope.databaseValue] + fileIDs.map { $0.databaseValue })
            )
        }
    }

    public func canvasLayout(for collection: CollectionID? = nil) async throws -> [CanvasItem] {
        let scope = collection?.rawValue.uuidString ?? ""
        return try await queue.read { db in
            try Row.fetchAll(
                db,
                sql: "SELECT * FROM canvas_item WHERE scope_id = ? ORDER BY z",
                arguments: [scope]
            ).compactMap { row in
                guard let fileID: FileID = row["file_id"] else { return nil }
                return CanvasItem(
                    fileID: fileID,
                    x: row["x"] ?? 0, y: row["y"] ?? 0,
                    width: row["width"] ?? 0, height: row["height"] ?? 0,
                    z: row["z"] ?? 0, rotation: row["rotation"] ?? 0
                )
            }
        }
    }

    // MARK: - View state

    public func saveViewState(_ state: ProjectViewState) async throws {
        let json = try JSONEncoder().encode(state)
        let text = String(decoding: json, as: UTF8.self)
        let timestamp = clock().timeIntervalSince1970
        try await write { db in
            try db.execute(
                sql: """
                    INSERT INTO view_state (id, state_json, updated_at) VALUES (1, ?, ?)
                    ON CONFLICT(id) DO UPDATE SET state_json = excluded.state_json, updated_at = excluded.updated_at
                    """,
                arguments: [text, timestamp]
            )
        }
    }

    /// The stored view state, or a default one for a project nobody has
    /// arranged yet. Never nil: "no saved state" and "the default state" are the
    /// same thing to a caller, and returning an optional only pushes that
    /// decision outward.
    public func viewState() async throws -> ProjectViewState {
        let text = try await queue.read { db in
            try String.fetchOne(db, sql: "SELECT state_json FROM view_state WHERE id = 1")
        }
        guard let text, let data = text.data(using: .utf8) else { return ProjectViewState() }
        return (try? JSONDecoder().decode(ProjectViewState.self, from: data)) ?? ProjectViewState()
    }

    /// The stored view-state JSON verbatim. Internal: used to assert that the
    /// row stays small and holds no resolved member sets.
    func rawViewStateJSON() async throws -> String? {
        try await queue.read { db in
            try String.fetchOne(db, sql: "SELECT state_json FROM view_state WHERE id = 1")
        }
    }

    // MARK: - Workspace

    public func saveWorkspace(_ workspace: Workspace) async throws {
        let json = try JSONEncoder().encode(workspace.tabs)
        let text = String(decoding: json, as: UTF8.self)
        let timestamp = clock().timeIntervalSince1970
        let active = workspace.activeTabIndex
        try await write { db in
            try db.execute(
                sql: """
                    INSERT INTO workspace (id, tabs_json, active_tab, updated_at) VALUES (1, ?, ?, ?)
                    ON CONFLICT(id) DO UPDATE SET
                        tabs_json = excluded.tabs_json,
                        active_tab = excluded.active_tab,
                        updated_at = excluded.updated_at
                    """,
                arguments: [text, active, timestamp]
            )
        }
    }

    /// The saved workspace, with panes that can no longer be shown removed.
    ///
    /// Never returns an empty workspace: see `Workspace.resolved(membership:)`.
    /// A project that opens to no panes is not something a user can click their
    /// way out of.
    public func workspace() async throws -> Workspace {
        let membership = try await membershipSet()
        // Plain values leave the closure: `Row` is not `Sendable`.
        let saved: (text: String?, activeTab: Int?)? = try await queue.read { db in
            guard let row = try Row.fetchOne(db, sql: "SELECT tabs_json, active_tab FROM workspace WHERE id = 1")
            else { return nil }
            return (row["tabs_json"], row["active_tab"])
        }
        guard
            let saved,
            let text = saved.text,
            let data = text.data(using: .utf8),
            let tabs = try? JSONDecoder().decode([Tab].self, from: data)
        else { return .allMedia }

        return Workspace(tabs: tabs, activeTabIndex: saved.activeTab ?? 0)
            .resolved(membership: membership)
    }

    /// The v2 workspace row exactly as stored — not resolved against the
    /// membership, and nil when there is no row or it no longer decodes.
    ///
    /// `workspace()` answers `.allMedia` for both "nothing saved" and "saved
    /// All Media", which is right for showing it and wrong for deciding
    /// whether there is anything to migrate: a v4 layout falls back to this
    /// only when a v2 arrangement was really saved.
    public func rawV2Workspace() async throws -> Workspace? {
        let saved: (text: String?, activeTab: Int?)? = try await queue.read { db in
            guard try db.tableExists("workspace"),
                  let row = try Row.fetchOne(db, sql: "SELECT tabs_json, active_tab FROM workspace WHERE id = 1")
            else { return nil }
            return (row["tabs_json"], row["active_tab"])
        }
        guard
            let saved,
            let text = saved.text,
            let data = text.data(using: .utf8),
            let tabs = try? JSONDecoder().decode([Tab].self, from: data),
            !tabs.isEmpty
        else { return nil }
        return Workspace(tabs: tabs, activeTabIndex: saved.activeTab ?? 0)
    }

    // MARK: - Workspace layout (v4)

    /// Stores one window's tab and split layout — `SavedWorkspaceLayout` JSON,
    /// which this target does not interpret: the tree's types belong to the
    /// app's side of the package, and a layout a later build wrote must round
    /// trip through an older one untouched.
    ///
    /// Durable on every call (`synchronous = FULL`), so the caller debounces:
    /// never per divider-drag frame. Throws `.readOnly` on a document another
    /// process holds, like every other mutation.
    public func saveWorkspaceLayoutJSON(_ data: Data) async throws {
        let text = String(decoding: data, as: UTF8.self)
        let timestamp = clock().timeIntervalSince1970
        try await write { db in
            try db.execute(
                sql: """
                    INSERT INTO workspace_layout (id, layout_json, updated_at) VALUES (1, ?, ?)
                    ON CONFLICT(id) DO UPDATE SET
                        layout_json = excluded.layout_json,
                        updated_at = excluded.updated_at
                    """,
                arguments: [text, timestamp]
            )
        }
    }

    /// The stored layout JSON verbatim, or nil when none was saved.
    ///
    /// Also nil, not an error, when the table is not there: a read-only open
    /// reads a document as its holder's build left it.
    public func workspaceLayoutJSON() async throws -> Data? {
        let text: String? = try await queue.read { db in
            guard try db.tableExists("workspace_layout") else { return nil }
            return try String.fetchOne(db, sql: "SELECT layout_json FROM workspace_layout WHERE id = 1")
        }
        return text.flatMap { $0.data(using: .utf8) }
    }
}
