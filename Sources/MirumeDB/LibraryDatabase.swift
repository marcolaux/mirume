import Foundation
import GRDB

/// Shared SQLite configuration for every database this module opens.
enum MirumeDatabaseConfiguration {
    /// - Parameter label: shows up in GRDB's thread names and in error
    ///   messages, which is the difference between "SQLite is busy" and
    ///   "thumbs.sqlite is busy" when diagnosing a stall.
    /// - Parameters:
    ///   - readers: the pool's reader connections. The library needs several;
    ///     the thumbnail store is read from one pipeline actor and needs few.
    ///   - cacheKiB: SQLite page cache per connection. Index pages for the
    ///     library; for a store whose rows are once-read 25 KB blobs a large
    ///     cache only evicts its own index pages with blobs it never re-reads.
    ///   - mmapBytes: how much of the file SQLite may read through a memory
    ///     map instead of copying pages into each connection's cache. Zero
    ///     leaves it off.
    static func make(label: String, readers: Int = 8, cacheKiB: Int = 20_000, mmapBytes: Int = 0) -> Configuration {
        var config = Configuration()
        config.label = label

        // WAL: readers never block the writer, which is the entire reason the
        // grid can render while a scan is writing. `DatabasePool` sets this
        // itself; stated explicitly because it is load-bearing rather than
        // incidental, and because it is why `DatabaseLocation` refuses to open
        // on a network volume.
        config.journalMode = .wal

        // Wait up to five seconds for a lock instead of failing instantly.
        // A scan batch commit and a viewport query genuinely do collide.
        config.busyMode = .timeout(5.0)

        // Reads come from at least three places at once — the grid's
        // observation, Pass B metadata lookups, and background reconciliation —
        // so the default of 5 is tight for our access pattern.
        config.maximumReaderCount = readers

        config.prepareDatabase { db in
            // NORMAL rather than FULL: with WAL this loses at most the last
            // transactions on a power cut, never the database. Everything here
            // is either regenerable or re-derivable from the user's files, and
            // FULL would fsync on every scan batch.
            try db.execute(sql: "PRAGMA synchronous = NORMAL")
            // ~20 MB of page cache per connection. The working set during a
            // 10k-file scan is index pages, and keeping them resident is the
            // difference between one seek and several per lookup.
            try db.execute(sql: "PRAGMA cache_size = -\(cacheKiB)")
            // Reads of the library's full-scope statements — the grid fetch,
            // the sidebar counts — are random probes of text-keyed indexes
            // across a file far larger than the page cache. Mapped, the pages
            // come straight from the OS's file cache, shared by every reader
            // connection rather than copied into each one's: harness-measured
            // at 300,000 files, a count pass 1.1–1.8 s → 0.55–0.94 s and the
            // grid statement 2.0–3.2 s → 1.3 s. Clean file-backed pages, so
            // none of it is the app's dirty footprint. The database is local
            // by construction (`DatabaseLocation` refuses network volumes),
            // which is what makes a map safe at all.
            if mmapBytes > 0 {
                try db.execute(sql: "PRAGMA mmap_size = \(mmapBytes)")
            }
            // Enabled by GRDB already; restated because the schema's REFERENCES
            // clauses are meant as real constraints, not documentation.
            try db.execute(sql: "PRAGMA foreign_keys = ON")
        }

        return config
    }
}

/// The global library database: file identity, metadata, ratings and log
/// profiles for everything the app has ever seen.
///
/// One instance per process. Everything expensive to compute is written here
/// the moment it is computed, before any project exists — which is what makes
/// quitting without saving lossless and the second scan of a folder nearly free.
public final class LibraryDatabase: Sendable {
    public let location: DatabaseLocation
    let pool: DatabasePool
    /// Injectable clock. Tests need to place writes at controlled instants;
    /// production passes the default.
    let clock: @Sendable () -> Date

    /// Read-only access for observations and queries. The grid drives itself
    /// from `ValueObservation` on this.
    public var reader: any DatabaseReader { pool }

    /// Opens (creating if needed) and migrates the library database.
    ///
    /// - Throws: `DatabaseSetupError` if the location is unusable or not local,
    ///   before any SQLite file is touched.
    public init(location: DatabaseLocation, now: @escaping @Sendable () -> Date = { Date() }) throws {
        try location.prepare()
        self.location = location
        self.clock = now
        // Whoever opens an existing library gets its backup and its checks. The
        // app runs this off the main actor first, behind a window, and finds
        // nothing left to do here. See `LibraryDatabase.upgrade(at:progress:)`.
        try LibraryUpgrade.run(at: location, now: now())
        self.pool = try DatabasePool(
            path: location.libraryDatabaseURL.path(percentEncoded: false),
            configuration: MirumeDatabaseConfiguration.make(label: "library", mmapBytes: 1 << 30)
        )
        try LibrarySchema.migrator().migrate(pool)
        try clearMembershipScopes()
    }

    /// Opens the library in the standard Application Support location.
    public convenience init(now: @escaping @Sendable () -> Date = { Date() }) throws {
        try self.init(location: .applicationSupport(), now: now)
    }
}
