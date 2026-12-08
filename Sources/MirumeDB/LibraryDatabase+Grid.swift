import Foundation
import GRDB
import MirumeCore

// The read path the grid binds to: ordered, scoped, filtered, and observable.

extension LibraryDatabase {
    /// A live view of the query. Emits immediately, then again on every change
    /// to the tables it touches — which is how the grid re-sorts itself as
    /// Pass B streams capture dates in, without anyone having to invalidate
    /// anything by hand.
    ///
    /// `trackingConstantRegion`, not `tracking`: the SQL for one query never
    /// changes, so its region is known after the first fetch. That is the
    /// difference between re-running the grid query on a *reader*, coalesced
    /// when commits arrive faster than it can fetch, and re-running it inside
    /// the writer's queue after every single commit — which, with Pass B
    /// committing per file, put ten thousand full grid fetches in series with
    /// the scan's own writes.
    public func observeItems(_ query: GridQuery) -> AsyncValueObservation<[GridItem]> {
        ValueObservation
            .trackingConstantRegion { db in try Self.fetchItems(query, in: db) }
            .values(in: pool)
    }

    /// Just the identities the query resolves to, in query order.
    ///
    /// For callers that need a set to intersect or store — project membership,
    /// a root's files — building a `GridItem` with a `URL` per row is the
    /// expensive part of `items(_:)`, and none of it is wanted.
    ///
    /// - Parameter includingBinned: binned files as well as the rest. A bin
    ///   hides a file from the grid; it does not take it out of its project,
    ///   so membership is worked out with them in.
    public func itemIDs(_ query: GridQuery, includingBinned: Bool = false) async throws -> [FileID] {
        try await pool.read { db in
            let predicate = Self.predicate(
                for: query.scope, filter: query.filter, includingBinned: includingBinned, in: db
            )
            return try FileID.fetchAll(
                db,
                sql: "SELECT f.id FROM \(Self.fromClause) WHERE \(predicate.sql)",
                arguments: predicate.arguments
            )
        }
    }

    /// One-shot fetch. This is the query behind the sub-500 ms project reopen:
    /// local SQLite, indexed, zero network.
    public func items(_ query: GridQuery) async throws -> [GridItem] {
        try await pool.read { db in try Self.fetchItems(query, in: db) }
    }

    public func itemCount(_ query: GridQuery) async throws -> Int {
        try await pool.read { db in
            try Self.count(db, scope: query.scope, filter: query.filter)
        }
    }

    // MARK: - Fetching

    /// The joined shape every cell needs.
    ///
    /// `file_metadata` is joined on its validity columns, so a row describing
    /// superseded bytes contributes nothing and the item falls back to
    /// filesystem data rather than showing the previous file's capture date.
    ///
    /// `CROSS JOIN`, SQLite's spelling of "keep this join order": left to the
    /// planner, a full-scope statement scanned the four-row `root` table and
    /// reached every file through `file_on_location` — a random lookup per
    /// row — where `file` first is one sequential scan probing a cached root
    /// row. Same inner join, ~10% off the grid statement at 300,000 files
    /// (measured 2026-10-16); a scope on roots still uses the index.
    fileprivate static let fromClause = """
        file f
        CROSS JOIN root rt ON rt.key = f.root_key
        LEFT JOIN file_metadata m
            ON m.file_key = f.key
            AND m.source_size = f.size
            AND m.source_modification_date IS f.modification_date
        LEFT JOIN rating r ON r.file_key = f.key
        """

    /// Which versions a statement reads: the files themselves, or their virtual
    /// copies. Every grid statement runs once per kind and combines.
    enum Versions { case originals, copies }

    /// The same joined shape for virtual copies, driven from `virtual_copy` —
    /// a handful of rows, so the copies half of any statement costs next to
    /// nothing in a library that has few or none.
    ///
    /// The copy is aliased `r`, the alias `rating` has in `fromClause`, and
    /// carries `stars`, `is_rejected` and `label` under the same names. That
    /// is what lets one predicate serve both: a rating filter reads the copy's
    /// own rating, and everything else reads the file underneath.
    ///
    /// `CROSS JOIN` again, for the opposite reason: the copies drive. A
    /// library with none has no statistics for `virtual_copy`, the planner
    /// assumed it large, and inside a project it drove the half from the
    /// membership list instead — 300,000 probes of `file` to find no copies,
    /// most of a second per statement (measured 2026-10-16).
    fileprivate static let copiesFromClause = """
        virtual_copy r
        CROSS JOIN file f ON f.key = r.file_key
        CROSS JOIN root rt ON rt.key = f.root_key
        LEFT JOIN file_metadata m
            ON m.file_key = f.key
            AND m.source_size = f.size
            AND m.source_modification_date IS f.modification_date
        """

    static func fromClause(_ versions: Versions) -> String {
        switch versions {
        case .originals: return fromClause
        case .copies: return copiesFromClause
        }
    }

    /// `COUNT(*)` over both kinds of version, summed.
    ///
    /// Two statements rather than one over a `UNION ALL`: an aggregate over a
    /// compound subquery cannot be flattened, and the originals' count is the
    /// one that runs over the whole library.
    fileprivate static func count(
        _ db: Database,
        scope: GridScope,
        filter: GridFilter,
        ignoring excluded: Set<ScopeSection> = [],
        extraClause: String = ""
    ) throws -> Int {
        var total = 0
        for versions in [Versions.originals, .copies] {
            let predicate = predicate(for: scope, filter: filter, ignoring: excluded, versions: versions, in: db)
            total += try Int.fetchOne(
                db,
                sql: "SELECT COUNT(*) FROM \(fromClause(versions)) WHERE \(predicate.sql)\(extraClause)",
                arguments: predicate.arguments
            ) ?? 0
        }
        return total
    }

    /// Effective rating/label SQL expressions: an original's `rating` row
    /// always wins when present (including an explicit clear); when absent,
    /// external XMP / Immich metadata in `file_metadata` shows through.
    static func effectiveStarsExpr(_ versions: Versions) -> String {
        switch versions {
        case .originals:
            "(CASE WHEN r.file_key IS NOT NULL THEN r.stars WHEN m.external_rating >= 0 THEN m.external_rating ELSE NULL END)"
        case .copies:
            "r.stars"
        }
    }

    static func effectiveRejectedExpr(_ versions: Versions) -> String {
        switch versions {
        case .originals:
            "(CASE WHEN r.file_key IS NOT NULL THEN COALESCE(r.is_rejected, 0) WHEN m.external_rating = -1 THEN 1 ELSE 0 END)"
        case .copies:
            "COALESCE(r.is_rejected, 0)"
        }
    }

    static func effectiveLabelExpr(_ versions: Versions) -> String {
        switch versions {
        case .originals:
            "(CASE WHEN r.file_key IS NOT NULL THEN r.label ELSE m.external_label END)"
        case .copies:
            "r.label"
        }
    }

    /// The columns one cell needs, for either kind of version. Both halves of
    /// the grid's `UNION ALL` select exactly this list, in this order.
    private static func selectList(_ versions: Versions) -> String {
        let copyColumns = switch versions {
        case .originals: "NULL AS copy_id, 0 AS copy_number"
        case .copies: "r.id AS copy_id, r.number AS copy_number"
        }
        return """
            f.id AS id, \(copyColumns),
            f.filename AS filename, f.filename_lower AS sort_name, f.kind AS kind, f.size AS size,
            f.relative_path AS relative_path, f.modification_date AS modification_date,
            f.generation_id AS generation_id, f.missing_since AS missing_since,
            rt.path AS root_path,
            m.capture_date AS capture_date, m.capture_date_source AS capture_date_source,
            m.utc_offset_seconds AS utc_offset_seconds,
            m.camera_make AS camera_make, m.camera_model AS camera_model,
            m.pixel_width AS pixel_width, m.pixel_height AS pixel_height,
            m.orientation AS orientation, m.duration_seconds AS duration_seconds,
            \(effectiveStarsExpr(versions)) AS stars,
            \(effectiveRejectedExpr(versions)) AS is_rejected,
            \(effectiveLabelExpr(versions)) AS label,
            COALESCE(m.capture_date, f.modification_date) AS effective_date,
            COALESCE(m.capture_date, f.modification_date) IS NULL AS undated,
            -- A subquery, not a join: a file is linked to at most one
            -- asset per account, but a join would still duplicate the
            -- row for every account that knows it.
            -- One lookup for both values, packed as "<0|1><visibility>":
            -- two correlated subqueries cost a second index probe per
            -- row, 1.4 s more per fetch at 300,000 files.
            (SELECT ia.is_favorite || COALESCE(ia.visibility, 'timeline') FROM immich_asset ia
                WHERE ia.file_key = f.key ORDER BY ia.updated_at DESC LIMIT 1) AS immich_status,
            -- RAW+JPEG pair key. The CASE guards extensionless files,
            -- where blindly trimming would eat a real character.
            CASE WHEN f.file_extension = ''
                THEN lower(rt.id || '/' || f.relative_path)
                ELSE lower(rt.id || '/' || substr(
                    f.relative_path, 1,
                    length(f.relative_path) - length(f.file_extension) - 1))
            END AS pair_key
            """
    }

    /// `selectList`'s columns, by position, in its order. Decoded by index
    /// rather than by name: a named lookup is a case-insensitive search per
    /// column per row, 28 columns × the whole scope — about an eighth of the
    /// grid fetch at 300,000 files (measured 2026-10-16). `fetchItems`
    /// asserts, in debug builds and tests, that the statement's columns are
    /// exactly these, so the two lists cannot drift apart silently.
    enum ItemColumn: Int, CaseIterable {
        case id, copyID, copyNumber
        case filename, sortName, kind, size
        case relativePath, modificationDate, generationID, missingSince
        case rootPath
        case captureDate, captureDateSource, utcOffsetSeconds
        case cameraMake, cameraModel, pixelWidth, pixelHeight, orientation, durationSeconds
        case stars, isRejected, label
        case effectiveDate, undated, immichStatus, pairKey

        static let names = [
            "id", "copy_id", "copy_number",
            "filename", "sort_name", "kind", "size",
            "relative_path", "modification_date", "generation_id", "missing_since",
            "root_path",
            "capture_date", "capture_date_source", "utc_offset_seconds",
            "camera_make", "camera_model", "pixel_width", "pixel_height", "orientation", "duration_seconds",
            "stars", "is_rejected", "label",
            "effective_date", "undated", "immich_status", "pair_key",
        ]
    }

    /// Originals and virtual copies in one ordered list.
    ///
    /// A `UNION ALL` of the two halves, ordered as one: a copy shares its
    /// file's date, name and size, so the tiebreakers below put every copy
    /// directly after its original, in copy order — "next to the original"
    /// falls out of the sort rather than being stitched together afterwards.
    /// Each half is filtered on its own terms, so a three-star copy of an
    /// unrated original still answers a "≥ 3 stars" filter.
    private static func fetchItems(_ query: GridQuery, in db: Database) throws -> [GridItem] {
        let originals = predicate(for: query.scope, filter: query.filter, versions: .originals, in: db)
        let copies = predicate(for: query.scope, filter: query.filter, versions: .copies, in: db)
        var arguments = originals.arguments
        arguments += copies.arguments
        // A cursor, not `Row.fetchAll`: the whole scope is decoded straight
        // into items instead of first being copied into an array of rows
        // twice its size.
        let rows = try Row.fetchCursor(
            db,
            sql: """
                SELECT \(selectList(.originals)) FROM \(fromClause) WHERE \(originals.sql)
                UNION ALL
                SELECT \(selectList(.copies)) FROM \(copiesFromClause) WHERE \(copies.sql)
                ORDER BY \(orderClause(query.sort))
                """,
            arguments: arguments
        )
        var items: [GridItem] = []
        var rootPaths: [String: String] = [:]
        var checkedColumns = false
        while let row = try rows.next() {
            if !checkedColumns {
                checkedColumns = true
                assert(Array(row.columnNames) == ItemColumn.names, "selectList and ItemColumn disagree")
            }
            if let item = item(from: row, rootPaths: &rootPaths) { items.append(item) }
        }
        return items
    }

    /// The ordering the whole ingest story depends on.
    ///
    /// `COALESCE(capture_date, modification_date)` is what lets the grid be
    /// correctly ordered seconds after a drop: mtime is a close proxy for
    /// capture time and arrives free with Pass A's bulk directory read, so EXIF
    /// only ever *refines* the order rather than establishing it.
    ///
    /// The two tiebreakers are not decoration. Burst frames share a timestamp to
    /// the second, and cameras write whole-second EXIF times; without a stable
    /// total order those frames would reshuffle every time Pass B commits a
    /// batch, and a diffable snapshot would animate the churn. `id` last makes
    /// the order total even for identically named files in different folders.
    ///
    /// Undated files sort last in both directions — a file we know nothing about
    /// belongs at the end, not silently at the top of the user's shoot.
    private static func orderClause(_ sort: GridSort) -> String {
        // Result-column names only: this orders a compound select, where
        // SQLite accepts nothing else. `copy_number` last puts each file's
        // copies straight after it, in the order they were made.
        switch sort {
        case let .captureDate(ascending):
            let direction = ascending ? "ASC" : "DESC"
            return """
                undated, effective_date \(direction), \
                sort_name ASC, id ASC, copy_number ASC
                """
        case let .filename(ascending):
            return "sort_name \(ascending ? "ASC" : "DESC"), id ASC, copy_number ASC"
        case let .size(ascending):
            return "size \(ascending ? "ASC" : "DESC"), sort_name ASC, id ASC, copy_number ASC"
        }
    }

    /// - Parameter rootPaths: every root path decoded so far, keyed by
    ///   itself, so the whole fetch holds one copy per root rather than one
    ///   per item.
    private static func item(from row: Row, rootPaths: inout [String: String]) -> GridItem? {
        guard
            let id: FileID = row[ItemColumn.id],
            let filename: String = row[ItemColumn.filename],
            let kind: MediaKind = row[ItemColumn.kind],
            let decodedRootPath: String = row[ItemColumn.rootPath],
            let relativePath: String = row[ItemColumn.relativePath]
        else { return nil }

        let captureDate: CaptureDate?
        if let effective: Double = row[ItemColumn.effectiveDate] {
            // A metadata-sourced date carries its own provenance; a fallback is
            // by definition the filesystem's.
            let source: CaptureDate.Source = row[ItemColumn.captureDateSource] ?? .filesystemModification
            captureDate = CaptureDate(
                date: Date(timeIntervalSince1970: effective),
                source: source,
                utcOffsetSeconds: row[ItemColumn.utcOffsetSeconds]
            )
        } else {
            captureDate = nil
        }

        let rootPath: String
        if let shared = rootPaths[decodedRootPath] {
            rootPath = shared
        } else {
            rootPaths[decodedRootPath] = decodedRootPath
            rootPath = decodedRootPath
        }

        let modificationDate: Date? = (row[ItemColumn.modificationDate] as Double?)
            .map(Date.init(timeIntervalSince1970:))

        let copyID = (row[ItemColumn.copyID] as String?)
            .flatMap(UUID.init(uuidString:))
            .map(VirtualCopyID.init)

        return GridItem(
            id: AssetID(id, copy: copyID),
            copyNumber: copyID == nil ? nil : row[ItemColumn.copyNumber],
            rootPath: rootPath,
            relativePath: relativePath,
            filename: filename,
            kind: kind,
            size: row[ItemColumn.size] ?? 0,
            captureDate: captureDate,
            cameraMake: row[ItemColumn.cameraMake],
            cameraModel: row[ItemColumn.cameraModel],
            rating: Rating(
                stars: row[ItemColumn.stars],
                isRejected: row[ItemColumn.isRejected] ?? false,
                label: row[ItemColumn.label]
            ),
            pixelWidth: row[ItemColumn.pixelWidth],
            pixelHeight: row[ItemColumn.pixelHeight],
            orientation: row[ItemColumn.orientation],
            durationSeconds: row[ItemColumn.durationSeconds],
            isMissing: (row[ItemColumn.missingSince] as Double?) != nil,
            thumbnailSource: ThumbnailSource(
                size: row[ItemColumn.size] ?? 0,
                modificationDate: modificationDate,
                generationID: row[ItemColumn.generationID]
            ),
            pairKey: row[ItemColumn.pairKey] ?? "",
            immichVisibility: (row[ItemColumn.immichStatus] as String?).map { String($0.dropFirst()) },
            isImmichFavorite: (row[ItemColumn.immichStatus] as String?)?.first == "1"
        )
    }

    // MARK: - Predicate construction

    struct SQLPredicate {
        var sql: String
        var arguments: StatementArguments

        static let always = SQLPredicate(sql: "1", arguments: [])

        /// Every part ANDed, in order — arguments bind in the same order the
        /// clauses appear. Nil parts are unconstrained; none at all is `1`.
        static func all(_ parts: [SQLPredicate?]) -> SQLPredicate {
            let present = parts.compactMap { $0 }
            guard !present.isEmpty else { return .always }
            var arguments = StatementArguments()
            for part in present { arguments += part.arguments }
            return SQLPredicate(
                sql: present.map { "(\($0.sql))" }.joined(separator: " AND "),
                arguments: arguments
            )
        }

        static func any(_ parts: [SQLPredicate]) -> SQLPredicate {
            var arguments = StatementArguments()
            for part in parts { arguments += part.arguments }
            return SQLPredicate(
                sql: parts.map { "(\($0.sql))" }.joined(separator: " OR "),
                arguments: arguments
            )
        }
    }

    /// The `WHERE` clause's parts, by what each one constrains. `predicate`
    /// ANDs them, leaving out the facets a count ignores; the sidebar's
    /// single counting pass selects them as columns instead.
    struct PredicateParts {
        /// Nil when the scope does not constrain the facet.
        var sources: SQLPredicate?
        var cameras: SQLPredicate?
        /// The Immich visibility gates as they read everywhere but the bin.
        var plainGate: SQLPredicate
        /// The bin's own variant of the gates, when the scope is the bin. It
        /// travels with the collections: dropping `.collections` drops it.
        var binGate: SQLPredicate?
        var membership: SQLPredicate?
        var collections: SQLPredicate?
        /// Kinds, tags, rating, filename: they apply to every count.
        var filters: SQLPredicate
        var missing: SQLPredicate?
        /// Files not on a card volume, when the scope leaves cards out. Its
        /// own part: the grid and every badge but a root's own apply it.
        var cards: SQLPredicate?
        /// Out of Mirume's bin everywhere, in it in the bin's scope.
        /// Every badge applies it; the app counts the bin's own scope apart.
        var bin: SQLPredicate
    }

    /// Builds the `WHERE` clause. Sections are ANDed (intersect across),
    /// members within a section are ORed (union within).
    ///
    /// - Parameter ignoring: sections to leave unconstrained, used when counting
    ///   a facet against the *other* facets, and when counting All Media against
    ///   none of them.
    static func predicate(
        for scope: GridScope,
        filter: GridFilter,
        ignoring excluded: Set<ScopeSection> = [],
        versions: Versions = .originals,
        includingBinned: Bool = false,
        in db: Database? = nil
    ) -> SQLPredicate {
        let parts = predicateParts(for: scope, filter: filter, versions: versions, in: db)
        let collectionsApply = !excluded.contains(.collections)
        return .all([
            excluded.contains(.sources) ? nil : parts.sources,
            excluded.contains(.cameras) ? nil : parts.cameras,
            collectionsApply ? (parts.binGate ?? parts.plainGate) : parts.plainGate,
            parts.membership,
            collectionsApply ? parts.collections : nil,
            parts.filters,
            parts.missing,
            parts.cards,
            includingBinned ? nil : parts.bin,
        ])
    }

    static func predicateParts(
        for scope: GridScope,
        filter: GridFilter,
        versions: Versions,
        in db: Database? = nil
    ) -> PredicateParts {
        // Sources: whole roots, plus subtrees of roots.
        var sources: SQLPredicate?
        if scope.hasSourceConstraint {
            var arguments: [DatabaseValue] = []
            var terms: [String] = []
            if !scope.roots.isEmpty {
                terms.append("f.root_key IN (SELECT key FROM root WHERE id IN (\(databaseQuestionMarks(count: scope.roots.count))))")
                arguments.append(contentsOf: scope.roots.map(\.databaseValue))
            }
            for folder in scope.folders {
                // Prefix matching by `substr` rather than `LIKE 'x/%'`: folder
                // names legitimately contain `%` and `_`, which are LIKE
                // wildcards, and a folder called "50%_keepers" would otherwise
                // match far more than itself.
                let prefix = folder.relativePath.hasSuffix("/")
                    ? folder.relativePath
                    : folder.relativePath + "/"
                terms.append("(f.root_key = (SELECT key FROM root WHERE id = ?) AND substr(f.relative_path, 1, ?) = ?)")
                arguments.append(folder.rootID.databaseValue)
                arguments.append(prefix.count.databaseValue)
                arguments.append(prefix.databaseValue)
            }
            sources = SQLPredicate(sql: terms.joined(separator: " OR "), arguments: StatementArguments(arguments))
        }

        // Cameras. A file with no model is "Unknown" — which during a scan also
        // covers everything Pass B has not reached yet, so the section fills in
        // progressively rather than being wrong.
        var cameras: SQLPredicate?
        if scope.hasCameraConstraint {
            var arguments: [DatabaseValue] = []
            var terms: [String] = []
            if !scope.cameraModels.isEmpty {
                terms.append("m.camera_model IN (\(databaseQuestionMarks(count: scope.cameraModels.count)))")
                arguments.append(contentsOf: scope.cameraModels.map(\.databaseValue))
            }
            if scope.includesUnknownCamera {
                terms.append("m.camera_model IS NULL")
            }
            cameras = SQLPredicate(sql: terms.joined(separator: " OR "), arguments: StatementArguments(arguments))
        }

        // Immich's media folder shows only what Immich shows. A file under a
        // root that is a user's folder of the media root appears only when the
        // mirror knows it as visible: in the timeline or archived, not trashed,
        // not hidden (a live photo's video half), not locked. The server never
        // reports Locked Folder assets at all, so a file it has not told us
        // about may be exactly one of those — which is why this is "known and
        // visible" and not "not known to be hidden". Applied to counts too, so
        // badges agree with the grid.
        //
        // An external library is gated on the inverse fact: its files are
        // scanned locally, so the mirror knows only *some* of them — unknown
        // still shows, and only a row it positively marks trashed hides the
        // file. That is what makes a photo moved to the bin vanish from every
        // other scope there too, while one wrong mapping cannot make a whole
        // archive vanish behind this rule.
        //
        // The Bin scope lifts the trash half of both for its own account's
        // files: a trashed arm is admitted in a media root, and the external
        // hiding exempts that account's rows — so exactly the bin's members
        // come back. It is a selection, not the universe: like the album
        // membership it travels with, the bin arms are dropped with
        // `.collections`, so "All Media" keeps meaning the library, and the
        // gates here read as they always did.
        let plainGate = SQLPredicate(sql: """
            (f.root_key NOT IN (SELECT root_key FROM immich_source WHERE kind = 'mediaRoot')
             OR EXISTS (SELECT 1 FROM immich_asset ia
                        WHERE ia.file_key = f.key AND ia.is_trashed = 0
                          AND COALESCE(ia.visibility, 'timeline') IN ('timeline', 'archive')))
            AND
            (f.root_key NOT IN (SELECT root_key FROM immich_source WHERE kind = 'external')
             OR NOT EXISTS (SELECT 1 FROM immich_asset ia
                            WHERE ia.file_key = f.key AND ia.is_trashed = 1))
            """, arguments: [])
        var binGate: SQLPredicate?
        if let bin = scope.immichBin {
            binGate = SQLPredicate(sql: """
                (f.root_key NOT IN (SELECT root_key FROM immich_source WHERE kind = 'mediaRoot')
                 OR EXISTS (SELECT 1 FROM immich_asset ia
                            WHERE ia.file_key = f.key
                              AND ((ia.is_trashed = 0
                                    AND COALESCE(ia.visibility, 'timeline') IN ('timeline', 'archive'))
                                   OR (ia.is_trashed = 1 AND ia.account_id = ? AND ia.owner_id = ?))))
                AND
                (f.root_key NOT IN (SELECT root_key FROM immich_source WHERE kind = 'external')
                 OR NOT EXISTS (SELECT 1 FROM immich_asset ia
                                WHERE ia.file_key = f.key AND ia.is_trashed = 1
                                  AND (ia.account_id != ? OR ia.owner_id != ?)))
                """, arguments: [
                    bin.accountID.databaseValue, bin.userID.databaseValue,
                    bin.accountID.databaseValue, bin.userID.databaseValue,
                ])
        }

        // Project membership. Not a facet and never excluded from a count: it
        // is the universe the project is, not a selection within it.
        //
        // A table, written once when the project binds, not a list bound per
        // fetch. `IN`, never `EXISTS`: `EXISTS` walks every file in the library
        // to ask about each, 324 ms against 87 ms for a 30,000-file project
        // (docs/DB-INTEGER-KEYS-PLAN.md). The statement keeps its shape as the
        // project grows, and the observation sees membership writes by itself.
        var membership: SQLPredicate?
        if let members = scope.projectMembership {
            membership = SQLPredicate(
                sql: "f.key IN (SELECT file_key FROM scope_member WHERE scope_key = ?)",
                arguments: [members.key]
            )
        }

        // Collections, resolved by the project layer. An empty set is a real
        // answer — an empty collection shows nothing.
        var collectionClauses: [SQLPredicate] = []
        if let members = scope.collectionMembers {
            collectionClauses.append(members.isEmpty
                ? SQLPredicate(sql: "0", arguments: [])
                : SQLPredicate(sql: "f.id IN (SELECT value FROM json_each(?))", arguments: [Self.jsonIDList(members)]))
        }

        // Project collections name versions, not files: a copy can be in one
        // without its original. Each half of a statement matches its own kind.
        if let members = scope.collectionAssets {
            let wanted: [String] = switch versions {
            case .originals: members.filter { !$0.isVirtualCopy }.map(\.fileID.rawValue.uuidString)
            case .copies: members.compactMap { $0.copyID?.rawValue.uuidString }
            }
            let column = versions == .originals ? "f.id" : "r.id"
            collectionClauses.append(wanted.isEmpty
                ? SQLPredicate(sql: "0", arguments: [])
                : SQLPredicate(sql: "\(column) IN (SELECT value FROM json_each(?))", arguments: [Self.jsonList(wanted)]))
        }

        // Local albums, read from `album_member` right here. A separate section
        // from Immich's albums — the sections intersect. Dropped with
        // `.collections` for the facet counts, like every other membership the
        // sidebar owns.
        if !scope.albums.isEmpty {
            collectionClauses.append(SQLPredicate(
                sql: """
                    f.key IN (SELECT file_key FROM album_member WHERE album_key IN
                        (SELECT key FROM album WHERE id IN (\(databaseQuestionMarks(count: scope.albums.count)))))
                    """,
                arguments: StatementArguments(scope.albums.map(\.databaseValue))
            ))
        }

        // Smart views (smart albums), union within the section.
        if !scope.smartAlbums.isEmpty {
            let predicates = (try? db.map { try Self.smartAlbumPredicates(for: scope.smartAlbums, in: $0) }) ?? []
            if predicates.isEmpty {
                collectionClauses.append(SQLPredicate(sql: "0", arguments: []))
            } else {
                let compiled = predicates.map { SmartAlbumSQLCompiler.compile($0, versions: versions) }
                collectionClauses.append(.any(compiled))
            }
        }

        // Filters apply to every facet count, because they are not a facet.
        //
        // An empty set means no items, not every item. That reading is both
        // literal and safe: the ingest layer gives `file` rows to companions —
        // `.xmp` sidecars, Sony XML, DJI `.lrv` proxies — because we read
        // ratings and log gammas out of them, and an "unconstrained" empty set
        // would put those in the grid as items of their own.
        var clauses: [String] = []
        var arguments: [DatabaseValue] = []
        if filter.kinds.isEmpty {
            clauses.append("0")
        } else {
            clauses.append("f.kind IN (\(databaseQuestionMarks(count: filter.kinds.count)))")
            arguments.append(contentsOf: filter.kinds.map(\.databaseValue))
        }

        // Tags, Any semantics: one match is enough (Lightroom's default join). An
        // EXISTS keeps a file carrying several matching tags to one row, and
        // probes `file_tag`'s primary key per candidate. An empty set means no
        // items, like `kinds`; the menu never sends one, but a saved document
        // could.
        if let tags = filter.tags {
            if tags.isEmpty {
                clauses.append("0")
            } else {
                clauses.append("""
                    EXISTS (SELECT 1 FROM file_tag ft
                            WHERE ft.file_key = f.key
                              AND ft.tag_key IN (SELECT key FROM tag WHERE id IN (\(databaseQuestionMarks(count: tags.count)))))
                    """)
                arguments.append(contentsOf: tags.map(\.databaseValue))
            }
        }

        let starsExpr = effectiveStarsExpr(versions)
        let rejectedExpr = effectiveRejectedExpr(versions)
        let labelExpr = effectiveLabelExpr(versions)

        switch filter.rating {
        case .any:
            break
        case let .atLeast(stars):
            clauses.append("COALESCE(\(starsExpr), 0) >= ? AND \(rejectedExpr) = 0")
            arguments.append(stars.databaseValue)
        case .rejected:
            clauses.append("\(rejectedExpr) = 1")
        case .unrated:
            clauses.append("\(starsExpr) IS NULL AND \(rejectedExpr) = 0")
        }

        if let labels = filter.colorLabels {
            if labels.isEmpty {
                clauses.append("0")
            } else {
                clauses.append("\(labelExpr) IN (\(databaseQuestionMarks(count: labels.count)))")
                arguments.append(contentsOf: labels.map { $0.xmpName.databaseValue })
            }
        }

        if let search = filter.filenameSearch, !search.isEmpty {
            // `instr` rather than `LIKE '%…%'` for the same wildcard reason as
            // the folder prefix above: a user searching for "100%" means it
            // literally.
            clauses.append("instr(f.filename_lower, ?) > 0")
            arguments.append(search.lowercased().databaseValue)
        }

        var missing: SQLPredicate?
        switch filter.missing {
        case .included:
            break
        case .excluded:
            missing = SQLPredicate(sql: "f.missing_since IS NULL", arguments: [])
        case .only:
            missing = SQLPredicate(sql: "f.missing_since IS NOT NULL", arguments: [])
        }

        // Cards: by the file's own volume, no join. The subquery is a handful
        // of rows — one per volume the library has seen.
        let cards: SQLPredicate? = scope.excludesCardVolumes
            ? SQLPredicate(sql: "f.volume_id NOT IN (SELECT id FROM volume WHERE is_card)", arguments: [])
            : nil

        let binSQL: String = switch (scope.localBin, versions) {
        case (true, .originals):
            "f.key IN (SELECT file_key FROM file_bin)"
        case (false, .originals):
            "f.key NOT IN (SELECT file_key FROM file_bin)"
        case (true, .copies):
            "(f.key IN (SELECT file_key FROM file_bin) OR r.binned_at IS NOT NULL)"
        case (false, .copies):
            "(f.key NOT IN (SELECT file_key FROM file_bin) AND r.binned_at IS NULL)"
        }

        return PredicateParts(
            sources: sources,
            cameras: cameras,
            plainGate: plainGate,
            binGate: binGate,
            membership: membership,
            collections: collectionClauses.isEmpty ? nil : .all(collectionClauses),
            filters: SQLPredicate(
                sql: clauses.isEmpty ? "1" : clauses.joined(separator: " AND "),
                arguments: StatementArguments(arguments)
            ),
            missing: missing,
            cards: cards,
            bin: SQLPredicate(sql: binSQL, arguments: [])
        )
    }

    enum ScopeSection { case sources, cameras, collections }

    /// `["uuid", "uuid", …]` in the exact text form `FileID` is stored under,
    /// so `json_each(?)` yields values that compare equal to `file.id`.
    static func jsonIDList(_ ids: Set<FileID>) -> DatabaseValue {
        jsonList(ids.lazy.map(\.rawValue.uuidString))
    }

    /// A JSON array of strings that need no escaping — UUIDs.
    static func jsonList(_ values: some Sequence<String>) -> DatabaseValue {
        var text = "["
        text.reserveCapacity(values.underestimatedCount * 40 + 2)
        var first = true
        for value in values {
            if !first { text.append(",") }
            first = false
            text.append("\"")
            text.append(value)
            text.append("\"")
        }
        text.append("]")
        return text.databaseValue
    }
}

// MARK: - Sidebar

extension LibraryDatabase {
    /// Counts for the sidebar badges, each facet counted against the others.
    ///
    /// One grouped pass per kind of version, not a statement per badge. Every
    /// badge counts the same rows under a different subset of the facets, so
    /// the facets are *selected* — one 0/1 column each — and the rows grouped
    /// by root, camera and those columns: a few hundred groups, from which
    /// `FacetTally` reads each badge off. Nine full-library statements, each
    /// paying the metadata join, the Immich gates and the membership again,
    /// were 12 s per refresh at 300,000 files (measured 2026-10-16).
    public func counts(for query: GridQuery) async throws -> ScopeCounts {
        try await pool.read { db in
            // The grouped pass reads root keys, and the badges are by identity.
            var rootIDs: [Int64: RootID] = [:]
            for row in try Row.fetchAll(db, sql: "SELECT key, id FROM root") {
                rootIDs[row[0]] = row[1]
            }
            var tally = FacetTally(missingFilter: query.filter.missing, rootIDs: rootIDs)
            for versions in [Versions.originals, .copies] {
                try Self.tallyFacets(db, query: query, versions: versions, into: &tally)
            }
            return tally.counts
        }
    }

    /// The grouped pass behind `counts(for:)`.
    ///
    /// What each badge counts, in the terms of the old per-badge statements:
    /// - total: every facet and the whole filter;
    /// - All Media: no facet — sources, cameras, collections and the bin's
    ///   gates all dropped — but membership kept, and `missing: .only`
    ///   cleared with the facets because it is a selection; `.excluded` is a
    ///   filter and stays (see `ScopeCounts.unscoped`);
    /// - Missing Files: every facet, the missing filter neutralised, and only
    ///   missing files;
    /// - a source: everything but sources; a camera: everything but cameras.
    ///
    /// So the `WHERE` holds what every badge shares — membership, the
    /// filters, a gate — and each facet is a column. The missing filter is a
    /// column too (`is_missing`), applied per badge in the tally, since the
    /// badges disagree about it.
    private static func tallyFacets(
        _ db: Database,
        query: GridQuery,
        versions: Versions,
        into tally: inout FacetTally
    ) throws {
        let parts = predicateParts(for: query.scope, filter: query.filter, versions: versions, in: db)
        // In the bin, the facet badges read the bin's gate and All Media the
        // plain one, so a row passing either is counted and the two are told
        // apart by column. Outside it they are the same gate, in the WHERE.
        let gate: SQLPredicate
        let inCollections: SQLPredicate
        let inPlainGate: SQLPredicate
        if let binGate = parts.binGate {
            gate = .any([binGate, parts.plainGate])
            inCollections = .all([parts.collections, binGate])
            inPlainGate = parts.plainGate
        } else {
            gate = parts.plainGate
            inCollections = parts.collections ?? .always
            inPlainGate = .always
        }
        // Off-card is a column, not a condition: a card root's own badge
        // counts its files while All Media and the cameras leave them out.
        let columns: [SQLPredicate] = [
            parts.sources ?? .always,
            parts.cameras ?? .always,
            inCollections,
            inPlainGate,
            parts.cards ?? .always,
        ]
        let condition = SQLPredicate.all([parts.membership, parts.filters, gate, parts.bin])

        var arguments = StatementArguments()
        for column in columns { arguments += column.arguments }
        arguments += condition.arguments

        // Only the joins something reads: the camera column needs metadata,
        // a rating filter needs the rating, and nothing here needs the root.
        // The metadata join alone is two thirds of a full-library pass.
        let from: String
        switch versions {
        case .originals:
            let rating = query.filter.rating == .any ? "" : "LEFT JOIN rating r ON r.file_key = f.key"
            from = """
                file f
                LEFT JOIN file_metadata m
                    ON m.file_key = f.key
                    AND m.source_size = f.size
                    AND m.source_modification_date IS f.modification_date
                \(rating)
                """
        case .copies:
            from = """
                virtual_copy r
                CROSS JOIN file f ON f.key = r.file_key
                LEFT JOIN file_metadata m
                    ON m.file_key = f.key
                    AND m.source_size = f.size
                    AND m.source_modification_date IS f.modification_date
                """
        }

        let rows = try Row.fetchCursor(
            db,
            sql: """
                SELECT f.root_key, m.camera_model, f.missing_since IS NOT NULL,
                       \(columns.map { "(\($0.sql)) IS 1" }.joined(separator: ", ")),
                       COUNT(*)
                FROM \(from)
                WHERE \(condition.sql)
                GROUP BY 1, 2, 3, 4, 5, 6, 7, 8
                """,
            arguments: arguments
        )
        while let row = try rows.next() {
            let rootKey: Int64? = row[0]
            tally.add(
                root: rootKey.flatMap { tally.rootIDs[$0] },
                camera: row[1],
                isMissing: row[2],
                inSources: row[3],
                inCameras: row[4],
                inCollections: row[5],
                inPlainGate: row[6],
                offCard: row[7],
                count: row[8]
            )
        }
    }

    /// The badges, accumulated from `tallyFacets`' groups.
    struct FacetTally {
        let missingFilter: MissingFilter
        let rootIDs: [Int64: RootID]
        private(set) var counts = ScopeCounts(
            total: 0, unscoped: 0, byRoot: [:], byCameraModel: [:], unknownCamera: 0, missing: 0
        )

        init(missingFilter: MissingFilter, rootIDs: [Int64: RootID]) {
            self.missingFilter = missingFilter
            self.rootIDs = rootIDs
        }

        mutating func add(
            root: RootID?,
            camera: String?,
            isMissing: Bool,
            inSources: Bool,
            inCameras: Bool,
            inCollections: Bool,
            inPlainGate: Bool,
            offCard: Bool,
            count: Int
        ) {
            let passesMissing = Self.passes(isMissing: isMissing, missingFilter)
            if inSources, inCameras, inCollections, passesMissing, offCard { counts.total += count }
            let unscopedMissing: MissingFilter = missingFilter == .only ? .included : missingFilter
            if inPlainGate, offCard, Self.passes(isMissing: isMissing, unscopedMissing) { counts.unscoped += count }
            if inSources, inCameras, inCollections, isMissing, offCard { counts.missing += count }
            // A root's badge keeps its own files, card or not: the card's row
            // is where its files are seen, and a scope that names the root
            // has no exclusion anyway.
            if inCameras, inCollections, passesMissing, let root {
                counts.byRoot[root, default: 0] += count
            }
            if inSources, inCollections, passesMissing, offCard {
                if let camera {
                    counts.byCameraModel[camera, default: 0] += count
                } else {
                    counts.unknownCamera += count
                }
            }
        }

        private static func passes(isMissing: Bool, _ filter: MissingFilter) -> Bool {
            switch filter {
            case .included: true
            case .excluded: !isMissing
            case .only: isMissing
            }
        }
    }

    /// Per-tag counts against the query, with the tags filter itself
    /// neutralized — the facet rule: a menu counting a tag under its own
    /// selection would report the selection back and zeros for everything
    /// else. Scope and the other filters still apply, so each count is what
    /// turning that tag on would show where the user is. Both versions halves
    /// run and merge, like every count: a copy passes the filter through its
    /// file and belongs in the number.
    public func tagCounts(matching query: GridQuery) async throws -> [LibraryTag: Int] {
        var withoutTagsFilter = query.filter
        withoutTagsFilter.tags = nil
        let filter = withoutTagsFilter
        return try await pool.read { db in
            var result: [LibraryTag: Int] = [:]
            for versions in [Self.Versions.originals, .copies] {
                let predicate = Self.predicate(for: query.scope, filter: filter, versions: versions, in: db)
                let rows = try Row.fetchAll(
                    db,
                    sql: """
                        SELECT t.id, t.name, COUNT(*) AS n
                        FROM \(Self.fromClause(versions))
                        JOIN file_tag ft ON ft.file_key = f.key
                        JOIN tag t ON t.key = ft.tag_key
                        WHERE \(predicate.sql)
                        GROUP BY t.id, t.name
                        """,
                    arguments: predicate.arguments
                )
                for row in rows {
                    guard let id: TagID = row["id"], let name: String = row["name"] else { continue }
                    let n: Int = row["n"] ?? 0
                    result[LibraryTag(id: id, name: name), default: 0] += n
                }
            }
            return result
        }
    }

    /// The subfolder tree of one source, with recursive counts.
    ///
    /// Built from stored relative paths, so expanding a source performs no
    /// filesystem access and works with the volume unmounted. Only folders
    /// containing media appear, which falls out for free: a folder with no
    /// media contributes no path.
    public func folderTree(forRoot rootID: RootID, filter: GridFilter = .none) async throws -> FolderNode {
        let scope = GridScope(roots: [rootID])
        let paths = try await pool.read { db in
            let predicate = Self.predicate(for: scope, filter: filter, in: db)
            return try String.fetchAll(
                db,
                sql: "SELECT f.relative_path FROM \(Self.fromClause) WHERE \(predicate.sql)",
                arguments: predicate.arguments
            )
        }
        return Self.buildTree(from: paths)
    }

    /// Counts are accumulated onto every ancestor as each path is walked, which
    /// makes them recursive by construction rather than by a second pass.
    private static func buildTree(from relativePaths: [String]) -> FolderNode {
        final class Node {
            var count = 0
            var children: [String: Node] = [:]
        }

        let root = Node()
        for path in relativePaths {
            var components = path.split(separator: "/").map(String.init)
            guard !components.isEmpty else { continue }
            components.removeLast() // the filename itself

            root.count += 1
            var current = root
            for component in components {
                let child = current.children[component] ?? Node()
                current.children[component] = child
                child.count += 1
                current = child
            }
        }

        func materialize(_ node: Node, name: String, path: String) -> FolderNode {
            let children = node.children
                .map { materialize($0.value, name: $0.key, path: path.isEmpty ? $0.key : path + "/" + $0.key) }
                .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
            return FolderNode(relativePath: path, name: name, fileCount: node.count, children: children)
        }

        return materialize(root, name: "", path: "")
    }
}

extension Row {
    /// A grid column by its position in `selectList`.
    fileprivate subscript<Value: DatabaseValueConvertible>(_ column: LibraryDatabase.ItemColumn) -> Value? {
        self[column.rawValue]
    }
}
