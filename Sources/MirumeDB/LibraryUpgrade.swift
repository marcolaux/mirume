import Foundation
import GRDB

/// How far an upgrade has got, for the window that says so.
public enum LibraryUpgradePhase: Sendable, Hashable, CaseIterable {
    case backup, rebuild, verify, tidy, check

    /// The phase's share of the whole, from the times measured at 300,000 files
    /// (docs/DB-INTEGER-KEYS-PLAN.md, decision 4). A bar weighted by these moves
    /// evenly, where equal steps would sit still through the rebuild.
    public var weight: Double {
        switch self {
        case .backup: 0.10
        case .rebuild: 0.25
        case .verify: 0.20
        case .tidy: 0.20
        case .check: 0.25
        }
    }
}

/// Why an upgrade stopped.
public enum LibraryUpgradeError: Error, CustomStringConvertible, Sendable {
    /// Peak use measured 3.4× the library, so 4× is required up front.
    case insufficientSpace(needed: Int64, available: Int64)
    /// `quick_check` found damage. A damaged library is not something to rewrite.
    case damaged(detail: String)
    /// The backup failed its own check, and has been removed.
    case backupFailed(detail: String)
    /// The rebuilt tables differ from the originals; the transaction rolled back.
    case verificationFailed([String: Int])
    /// The upgrade committed, but a later check disagrees. Nothing is lost: the
    /// backup is a complete library the previous build opens as it is.
    case checkFailed(detail: String, backup: URL, log: URL)

    public var description: String {
        switch self {
        case let .insufficientSpace(needed, available):
            let format = ByteCountFormatter()
            return "Updating the library needs \(format.string(fromByteCount: needed)) free, and there is \(format.string(fromByteCount: available))."
        case let .damaged(detail):
            return "The library failed its integrity check, so it was left as it is: \(detail)"
        case let .backupFailed(detail):
            return "The library's backup failed its check, so nothing was changed: \(detail)"
        case let .verificationFailed(tables):
            let list = tables.sorted { $0.key < $1.key }.map { "\($0.key) \($0.value)" }.joined(separator: ", ")
            return "The updated library did not match the original, so nothing was changed: \(list)"
        case let .checkFailed(detail, backup, log):
            return """
                The library was updated, but a check after it disagrees: \(detail)
                The backup of the library is at \(backup.path(percentEncoded: false)).
                The details are in \(log.path(percentEncoded: false)).
                """
        }
    }
}

/// What an upgrade did. Also written beside the library as its log.
public struct LibraryUpgradeReport: Sendable {
    public var backup: URL
    public var log: URL
    public var seconds: Double
}

/// Takes an existing library across `v13.integer-keys`, which rewrites every
/// table that matters, with every step before the commit reversible and every
/// step after it checked (docs/DB-INTEGER-KEYS-PLAN.md, decision 4).
///
/// **Nothing here touches a media file.** It rewrites the app's own database,
/// and writes two new files beside it: the backup and the log.
enum LibraryUpgrade {
    /// A library this build should not open: it was written by a newer one, and
    /// every query would throw.
    static func refuseIfSuperseded(_ queue: DatabaseQueue, migrator: DatabaseMigrator) throws {
        if try queue.read({ try migrator.hasBeenSuperseded($0) }) {
            throw DatabaseSetupError.libraryIsNewer
        }
    }

    /// Whether opening this library would run the integer-keys rebuild. False
    /// for a library that does not exist yet, and for a brand new one.
    static func isNeeded(at location: DatabaseLocation) throws -> Bool {
        let path = location.libraryDatabaseURL.path(percentEncoded: false)
        guard FileManager.default.fileExists(atPath: path) else { return false }
        let migrator = LibrarySchema.migrator()
        let queue = try DatabaseQueue(path: path, configuration: configuration(label: "library-upgrade-check"))
        try refuseIfSuperseded(queue, migrator: migrator)
        let applied = try queue.read { try migrator.appliedIdentifiers($0) }
        return !applied.isEmpty && !applied.contains(LibrarySchema.integerKeysMigration)
    }

    /// Runs the whole sequence if the library needs it, and does nothing if not.
    ///
    /// Synchronous and slow: about 10 s at 300,000 files, a minute at a million.
    /// `LibraryDatabase.upgrade(at:progress:)` is the off-main way in.
    ///
    /// - Parameters:
    ///   - availableCapacity: the volume's free bytes; a test can say it is full.
    ///   - beforeVerify: a test plants a fault here.
    @discardableResult
    static func run(
        at location: DatabaseLocation,
        now: Date = Date(),
        progress: @escaping @Sendable (LibraryUpgradePhase) -> Void = { _ in },
        availableCapacity: (@Sendable (URL) throws -> Int64)? = nil,
        beforeVerify: (@Sendable (Database) throws -> Void)? = nil
    ) throws -> LibraryUpgradeReport? {
        guard try isNeeded(at: location) else { return nil }
        let started = Date()
        var log = UpgradeLog(startedAt: now)

        let directory = location.directory
        let path = location.libraryDatabaseURL.path(percentEncoded: false)
        let logURL = directory.appending(path: "library-v13-migration.log")

        // Before: nothing has been written yet.
        progress(.backup)
        let needed = try requiredSpace(for: location.libraryDatabaseURL)
        let available = try (availableCapacity ?? volumeCapacity)(directory)
        guard available >= needed else {
            throw LibraryUpgradeError.insufficientSpace(needed: needed, available: available)
        }

        let migrator = LibrarySchema.migrator(hooks: .init(beforeVerify: { db in
            progress(.verify)
            try beforeVerify?(db)
        }))
        let upgrading = try DatabaseQueue(path: path, configuration: configuration(label: "library-upgrade"))

        let quickCheck = try check(pragma: "quick_check", on: upgrading)
        guard quickCheck == "ok" else { throw LibraryUpgradeError.damaged(detail: quickCheck) }
        log.note("quick_check before", quickCheck)

        // Older libraries first come up to the version the rebuild starts from,
        // so that the backup and the comparison read one known schema.
        try migrator.migrate(upgrading, upTo: LibrarySchema.lastMigrationBeforeIntegerKeys)

        let backup = backupURL(in: directory, on: now)
        try upgrading.vacuum(into: backup.path(percentEncoded: false))
        let before: [String: Int]
        do {
            before = try verifyBackup(backup, matches: upgrading)
        } catch {
            try? FileManager.default.removeItem(at: backup)
            throw LibraryUpgradeError.backupFailed(detail: String(describing: error))
        }
        log.note("backup", backup.path(percentEncoded: false))
        log.mark("backup and its check", since: started)

        // During: one transaction. A failure here rolls back to a library
        // byte-identical to before.
        progress(.rebuild)
        let rebuildStarted = Date()
        do {
            try migrator.migrate(upgrading)
        } catch {
            log.note("migration failed", String(describing: error))
            log.note("rolled back; backup kept", backup.path(percentEncoded: false))
            log.write(to: logURL)
            throw error
        }
        log.mark("rebuild and verification", since: rebuildStarted)

        // After: committed. Any disagreement from here on stops the app and
        // says where the backup is. The library is not touched again.
        func committedCheckFailed(_ detail: String) -> LibraryUpgradeError {
            log.note("check failed", detail)
            log.write(to: logURL)
            return .checkFailed(detail: detail, backup: backup, log: logURL)
        }

        progress(.tidy)
        let tidyStarted = Date()
        do {
            let integrity = try check(pragma: "integrity_check", on: upgrading)
            log.note("integrity_check after", integrity)
            guard integrity == "ok" else { throw committedCheckFailed("integrity_check: \(integrity)") }
            // The rebuild leaves the file about 2.7× its size in free pages, and
            // VACUUM in WAL mode leaves a WAL as big as the database.
            try upgrading.vacuum()
            try upgrading.writeWithoutTransaction { db in
                try db.checkpoint(.truncate)
            }
        } catch let error as LibraryUpgradeError {
            throw error
        } catch {
            throw committedCheckFailed(String(describing: error))
        }
        log.mark("integrity check and compaction", since: tidyStarted)

        progress(.check)
        let compareStarted = Date()
        do {
            let differences = try compare(upgrading, againstBackup: backup)
            guard differences.isEmpty else {
                let list = differences.sorted { $0.key < $1.key }.map { "\($0.key) \($0.value)" }
                throw committedCheckFailed("differs from the backup: \(list.joined(separator: ", "))")
            }
            log.note("comparison against the backup", "every table equal")
        } catch let error as LibraryUpgradeError {
            throw error
        } catch {
            throw committedCheckFailed(String(describing: error))
        }
        log.mark("comparison against the backup", since: compareStarted)

        let after = try rowCounts(in: upgrading)
        log.rowCounts(before: before, after: after)

        let seconds = Date().timeIntervalSince(started)
        log.mark("total", since: started)
        log.write(to: logURL)
        return LibraryUpgradeReport(backup: backup, log: logURL, seconds: seconds)
    }

    // MARK: - Steps

    private static func configuration(label: String) -> Configuration {
        MirumeDatabaseConfiguration.make(label: label, readers: 1, mmapBytes: 1 << 30)
    }

    /// Four times the library and its WAL: peak use measured 3.4×, counting the
    /// live file's growth, the WAL, the backup and the VACUUM.
    private static func requiredSpace(for library: URL) throws -> Int64 {
        var total: Int64 = 0
        for url in [library, URL(filePath: library.path(percentEncoded: false) + "-wal")] {
            let values = try? url.resourceValues(forKeys: [.fileSizeKey])
            total += Int64(values?.fileSize ?? 0)
        }
        return total * 4
    }

    @Sendable private static func volumeCapacity(_ directory: URL) throws -> Int64 {
        let values = try directory.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey])
        return values.volumeAvailableCapacityForImportantUsage ?? 0
    }

    /// `library-v12-backup-<date>.sqlite`, named for the schema it holds. Never
    /// one that is already there: an earlier attempt's backup stays where it is.
    private static func backupURL(in directory: URL, on date: Date) -> URL {
        let format = DateFormatter()
        format.locale = Locale(identifier: "en_US_POSIX")
        format.dateFormat = "yyyy-MM-dd"
        let stem = "library-v12-backup-\(format.string(from: date))"
        var candidate = directory.appending(path: "\(stem).sqlite")
        var attempt = 2
        while FileManager.default.fileExists(atPath: candidate.path(percentEncoded: false)) {
            candidate = directory.appending(path: "\(stem)-\(attempt).sqlite")
            attempt += 1
        }
        return candidate
    }

    private static func check(pragma: String, on queue: DatabaseQueue) throws -> String {
        try queue.read { db in
            try String.fetchAll(db, sql: "PRAGMA \(pragma)").joined(separator: "; ")
        }
    }

    /// The backup opens read-only, passes `quick_check`, and holds as many rows
    /// in every table as the live library. Returns those counts.
    private static func verifyBackup(_ backup: URL, matches live: DatabaseQueue) throws -> [String: Int] {
        var configuration = Configuration()
        configuration.readonly = true
        let copy = try DatabaseQueue(path: backup.path(percentEncoded: false), configuration: configuration)
        let result = try check(pragma: "quick_check", on: copy)
        guard result == "ok" else { throw LibraryUpgradeError.damaged(detail: result) }
        let counts = try rowCounts(in: live)
        let copied = try rowCounts(in: copy)
        guard counts == copied else {
            throw LibraryUpgradeError.damaged(detail: "row counts differ from the library")
        }
        return counts
    }

    private static func rowCounts(in queue: DatabaseQueue) throws -> [String: Int] {
        try queue.read { db in
            var counts: [String: Int] = [:]
            for table in try String.fetchAll(
                db, sql: "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'"
            ) {
                counts[table] = try Int.fetchOne(db, sql: "SELECT count(*) FROM \"\(table)\"") ?? 0
            }
            return counts
        }
    }

    /// Every row of every table against the file a user would restore from.
    private static func compare(_ queue: DatabaseQueue, againstBackup backup: URL) throws -> [String: Int] {
        try queue.writeWithoutTransaction { db in
            try db.execute(sql: "ATTACH DATABASE ? AS old", arguments: [backup.path(percentEncoded: false)])
            do {
                let differences = try LibrarySchema.mismatches(sql: LibrarySchema.integerKeysBackupCheckSQL, in: db)
                try db.execute(sql: "DETACH DATABASE old")
                return differences
            } catch {
                try? db.execute(sql: "DETACH DATABASE old")
                throw error
            }
        }
    }
}

/// `library-v13-migration.log`: what happened, for a person to read.
private struct UpgradeLog {
    private var lines: [String]

    init(startedAt: Date) {
        lines = ["Mirume library upgrade to v13.integer-keys, \(startedAt.ISO8601Format())"]
    }

    mutating func note(_ what: String, _ detail: String) {
        lines.append("\(what): \(detail)")
    }

    mutating func mark(_ what: String, since start: Date) {
        lines.append(String(format: "%@: %.2f s", what, Date().timeIntervalSince(start)))
    }

    mutating func rowCounts(before: [String: Int], after: [String: Int]) {
        lines.append("rows per table, before → after:")
        for table in Set(before.keys).union(after.keys).sorted() {
            let old = before[table].map(String.init) ?? "-"
            let new = after[table].map(String.init) ?? "-"
            lines.append("  \(table): \(old) → \(new)")
        }
    }

    func write(to url: URL) {
        try? (lines.joined(separator: "\n") + "\n").write(to: url, atomically: true, encoding: .utf8)
    }
}

extension LibraryDatabase {
    /// Whether opening this library will rewrite it. Quick, and safe on the main
    /// actor; ask before opening so the wait can be shown.
    ///
    /// - Throws: `DatabaseSetupError.libraryIsNewer` for a library a newer build wrote.
    public static func upgradeNeeded(at location: DatabaseLocation) throws -> Bool {
        try LibraryUpgrade.isNeeded(at: location)
    }

    /// Runs the upgrade off the main actor, reporting each phase as it starts.
    /// Opening the library afterwards finds nothing left to do.
    @concurrent
    @discardableResult
    public static func upgrade(
        at location: DatabaseLocation,
        progress: @escaping @Sendable (LibraryUpgradePhase) -> Void
    ) async throws -> LibraryUpgradeReport? {
        try location.prepare()
        return try LibraryUpgrade.run(at: location, progress: progress)
    }
}
