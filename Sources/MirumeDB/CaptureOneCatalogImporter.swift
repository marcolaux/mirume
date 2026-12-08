import Foundation
import GRDB
import MirumeCore

/// Read-only inspector and importer for Capture One catalogs (`.cocatalog` / `.cocatalogdb`).
///
/// Never modifies the Capture One catalog and never touches, copies, or adds
/// files on disk. Resolves Capture One image paths purely against files already
/// scanned in Mirume's `library.sqlite` using user-confirmed root prefix mappings.
public enum CaptureOneCatalogImporter {

    public enum ImportError: Error, LocalizedError, Equatable {
        case databaseNotFound
        case unreadableCatalog(String)
        case unsupportedSchema(String)

        public var errorDescription: String? {
            switch self {
            case .databaseNotFound:
                return String(localized: "No Capture One catalog database (.cocatalogdb) was found at that location.")
            case .unreadableCatalog(let detail):
                return String(localized: "Could not read the Capture One catalog: \(detail)")
            case .unsupportedSchema(let detail):
                return String(localized: "Unsupported Capture One catalog schema: \(detail)")
            }
        }
    }

    // MARK: - Inspection Models

    public struct CatalogRoot: Sendable, Hashable, Identifiable {
        public var id: String { prefix }
        /// Canonical Capture One root prefix (forward slashes, e.g. `/Volumes/OldNAS`, `X:/Photos`, `/Users/old/Pictures`).
        public var prefix: String
        /// Total non-trashed images under this prefix in the Capture One catalog.
        public var imageCount: Int
        /// How many images under this prefix belong to at least one user album.
        public var albumMemberCount: Int
        /// True for managed in-catalog `Originals/` paths (`ZISRELATIVE = 1`).
        public var isManaged: Bool
        /// Auto-detected local folder path inside Mirume's scanned library, if found.
        public var suggestedLocalPath: String?
        /// Number of images matching Mirume's library under `suggestedLocalPath`.
        public var matchedImages: Int
    }

    public struct CatalogGroup: Sendable, Hashable, Identifiable {
        public var id: Int64
        public var uuid: String
        public var name: String
        public var parentGroupID: Int64?
    }

    public struct CatalogAlbum: Sendable, Hashable, Identifiable {
        public var id: Int64
        public var uuid: String
        public var name: String
        public var parentGroupID: Int64?
        /// Non-trashed `ZIMAGE.Z_PK` members linked via `ZVARIANTINCOLLECTION → ZVARIANT`.
        public var imagePKs: [Int64]
    }

    public struct CatalogSmartAlbum: Sendable, Hashable, Identifiable {
        public var id: Int64
        public var uuid: String
        public var name: String
        public var parentGroupID: Int64?
        public var predicate: SmartAlbumPredicate
        /// Any Capture One rule keys that could not be translated to Mirume rules.
        public var unsupportedRules: [String]
    }

    public struct Inspection: Sendable {
        public var catalogURL: URL
        public var databaseURL: URL
        public var catalogName: String
        public var totalImages: Int
        public var roots: [CatalogRoot]
        public var groups: [CatalogGroup]
        public var albums: [CatalogAlbum]
        public var smartAlbums: [CatalogSmartAlbum]
        public var ratedImageCount: Int
        public var labeledImageCount: Int
        public var keywordedImageCount: Int
        public var mirumeRoots: [LibrarySource]
    }

    public struct MappingPreview: Sendable, Equatable {
        /// Per-root `(matched, total)` counts under the current mapping dictionary.
        public var rootMatches: [String: Int]
        public var totalMatchedImages: Int
        public var totalMatchedAlbumMembers: Int
        public var totalAlbumMembers: Int
    }

    public struct Options: Sendable, Equatable {
        public var importAlbums: Bool = true
        public var importSmartAlbums: Bool = true
        public var importRatings: Bool = true
        public var overwriteExistingRatings: Bool = false
        public var importColorLabels: Bool = true
        public var overwriteExistingLabels: Bool = false
        public var importKeywords: Bool = true

        public init(
            importAlbums: Bool = true,
            importSmartAlbums: Bool = true,
            importRatings: Bool = true,
            overwriteExistingRatings: Bool = false,
            importColorLabels: Bool = true,
            overwriteExistingLabels: Bool = false,
            importKeywords: Bool = true
        ) {
            self.importAlbums = importAlbums
            self.importSmartAlbums = importSmartAlbums
            self.importRatings = importRatings
            self.overwriteExistingRatings = overwriteExistingRatings
            self.importColorLabels = importColorLabels
            self.overwriteExistingLabels = overwriteExistingLabels
            self.importKeywords = importKeywords
        }
    }

    public struct Report: Sendable, Equatable {
        public var matchedImages: Int = 0
        public var unmatchedImages: Int = 0
        public var groupsCreated: Int = 0
        public var groupsUpdated: Int = 0
        public var albumsCreated: Int = 0
        public var albumsUpdated: Int = 0
        public var albumMembershipsAdded: Int = 0
        public var smartAlbumsCreated: Int = 0
        public var smartAlbumsUpdated: Int = 0
        public var ratingsApplied: Int = 0
        public var keywordLinksAdded: Int = 0
        public var warnings: [String] = []
    }

    // MARK: - Internal Loaded Catalog Snapshot

    private struct LoadedImage {
        var pk: Int64
        var rootPrefix: String
        /// Relative path under `rootPrefix` including filename, normalized with `/`.
        var relativeFilePath: String
        var isManaged: Bool
        var rating: Int?
        var colorLabel: ColorLabel?
        var keywords: [String]
    }

    private struct LoadedCatalog {
        var databaseURL: URL
        var catalogName: String
        var images: [Int64: LoadedImage]
        var groups: [CatalogGroup]
        var albums: [CatalogAlbum]
        var smartAlbums: [CatalogSmartAlbum]
    }

    // MARK: - Public API

    /// Resolves a `.cocatalog` package or direct `.cocatalogdb` file to its SQLite DB URL.
    public static func resolveDatabaseURL(from url: URL) throws -> URL {
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir) else {
            throw ImportError.databaseNotFound
        }
        if !isDir.boolValue {
            return url
        }
        let items = (try? FileManager.default.contentsOfDirectory(
            at: url, includingPropertiesForKeys: nil, options: [.skipsHiddenFiles]
        )) ?? []
        if let db = items.first(where: { $0.pathExtension.lowercased() == "cocatalogdb" }) {
            return db
        }
        if let db = items.first(where: { ["db", "sqlite", "sqlite3"].contains($0.pathExtension.lowercased()) }) {
            return db
        }
        throw ImportError.databaseNotFound
    }

    /// Inspects a Capture One catalog read-only and auto-suggests root mappings
    /// against folders already scanned in `library`.
    public static func inspect(
        catalogAt url: URL,
        against library: LibraryDatabase
    ) async throws -> Inspection {
        let loaded = try loadCatalog(at: url)
        let (mirumeRoots, fileIndex) = try await loadMirumeFileIndex(from: library)

        var albumMemberImagePKs: Set<Int64> = []
        for album in loaded.albums { albumMemberImagePKs.formUnion(album.imagePKs) }

        let imagesByPrefix = Dictionary(grouping: loaded.images.values, by: \.rootPrefix)
        var roots: [CatalogRoot] = []
        for (prefix, imgs) in imagesByPrefix {
            let isManaged = imgs.first?.isManaged ?? false
            let albumCount = imgs.reduce(0) { $0 + (albumMemberImagePKs.contains($1.pk) ? 1 : 0) }
            let suggestion = suggestLocalPath(
                forPrefix: prefix,
                sampleImages: Array(imgs.prefix(60)),
                mirumeRoots: mirumeRoots,
                fileIndex: fileIndex
            )
            let matchedCount: Int
            if let suggested = suggestion {
                matchedCount = countMatches(images: imgs, mappedTo: suggested, fileIndex: fileIndex)
            } else {
                matchedCount = 0
            }
            roots.append(CatalogRoot(
                prefix: prefix,
                imageCount: imgs.count,
                albumMemberCount: albumCount,
                isManaged: isManaged,
                suggestedLocalPath: suggestion,
                matchedImages: matchedCount
            ))
        }
        roots.sort {
            if $0.albumMemberCount != $1.albumMemberCount { return $0.albumMemberCount > $1.albumMemberCount }
            return $0.imageCount > $1.imageCount
        }

        let ratedCount = loaded.images.values.reduce(0) { $0 + ($1.rating != nil ? 1 : 0) }
        let labeledCount = loaded.images.values.reduce(0) { $0 + ($1.colorLabel != nil ? 1 : 0) }
        let keywordedCount = loaded.images.values.reduce(0) { $0 + ($1.keywords.isEmpty ? 0 : 1) }

        return Inspection(
            catalogURL: url,
            databaseURL: loaded.databaseURL,
            catalogName: loaded.catalogName,
            totalImages: loaded.images.count,
            roots: roots,
            groups: loaded.groups,
            albums: loaded.albums,
            smartAlbums: loaded.smartAlbums,
            ratedImageCount: ratedCount,
            labeledImageCount: labeledCount,
            keywordedImageCount: keywordedCount,
            mirumeRoots: mirumeRoots
        )
    }

    /// Evaluates live match counts for user-edited `[c1RootPrefix: localFolderPath]` mappings.
    public static func evaluateMappings(
        _ mappings: [String: String],
        catalogAt url: URL,
        against library: LibraryDatabase
    ) async throws -> MappingPreview {
        let loaded = try loadCatalog(at: url)
        let (_, fileIndex) = try await loadMirumeFileIndex(from: library)

        let imagesByPrefix = Dictionary(grouping: loaded.images.values, by: \.rootPrefix)
        var rootMatches: [String: Int] = [:]
        var matchedByPK: Set<Int64> = []

        for (prefix, imgs) in imagesByPrefix {
            guard let localPath = mappings[prefix]?.trimmingCharacters(in: .whitespacesAndNewlines),
                  !localPath.isEmpty else {
                rootMatches[prefix] = 0
                continue
            }
            var count = 0
            for img in imgs {
                if resolveFileID(for: img, mappedRoot: localPath, fileIndex: fileIndex) != nil {
                    count += 1
                    matchedByPK.insert(img.pk)
                }
            }
            rootMatches[prefix] = count
        }

        var totalMembers = 0
        var matchedMembers = 0
        for album in loaded.albums {
            totalMembers += album.imagePKs.count
            matchedMembers += album.imagePKs.reduce(0) { $0 + (matchedByPK.contains($1) ? 1 : 0) }
        }

        return MappingPreview(
            rootMatches: rootMatches,
            totalMatchedImages: matchedByPK.count,
            totalMatchedAlbumMembers: matchedMembers,
            totalAlbumMembers: totalMembers
        )
    }

    /// Executes the import into `library` using the user's `[c1RootPrefix: localFolderPath]` mappings.
    public static func performImport(
        catalogAt url: URL,
        mappings: [String: String],
        options: Options,
        into library: LibraryDatabase
    ) async throws -> Report {
        let loaded = try loadCatalog(at: url)
        let (_, fileIndex) = try await loadMirumeFileIndex(from: library)

        var report = Report()
        var resolvedFileIDs: [Int64: FileID] = [:]
        resolvedFileIDs.reserveCapacity(loaded.images.count)

        for img in loaded.images.values {
            guard let localPath = mappings[img.rootPrefix]?.trimmingCharacters(in: .whitespacesAndNewlines),
                  !localPath.isEmpty else {
                report.unmatchedImages += 1
                continue
            }
            if let fileID = resolveFileID(for: img, mappedRoot: localPath, fileIndex: fileIndex) {
                resolvedFileIDs[img.pk] = fileID
                report.matchedImages += 1
            } else {
                report.unmatchedImages += 1
            }
        }

        // 1. Groups (topological order: parents before children)
        var groupIDMap: [Int64: AlbumGroupID] = [:]
        if options.importAlbums || options.importSmartAlbums {
            let orderedGroups = topologicalGroups(loaded.groups)
            for group in orderedGroups {
                let parent = group.parentGroupID.flatMap { groupIDMap[$0] }
                let (id, created) = try await library.upsertAlbumGroup(
                    externalID: "c1:\(group.uuid)",
                    name: group.name,
                    parentID: parent
                )
                groupIDMap[group.id] = id
                if created { report.groupsCreated += 1 } else { report.groupsUpdated += 1 }
            }
        }

        // 2. Manual Albums
        if options.importAlbums {
            for album in loaded.albums {
                let parent = album.parentGroupID.flatMap { groupIDMap[$0] }
                let (albumID, created) = try await library.upsertAlbum(
                    externalID: "c1:\(album.uuid)",
                    name: album.name,
                    parentID: parent
                )
                if created { report.albumsCreated += 1 } else { report.albumsUpdated += 1 }
                let fileIDs = album.imagePKs.compactMap { resolvedFileIDs[$0] }
                if !fileIDs.isEmpty {
                    let added = try await library.addFiles(fileIDs, toAlbum: albumID)
                    report.albumMembershipsAdded += added
                }
            }
        }

        // 3. Smart Views
        if options.importSmartAlbums {
            for smart in loaded.smartAlbums {
                let parent = smart.parentGroupID.flatMap { groupIDMap[$0] }
                let (_, created) = try await library.upsertSmartAlbum(
                    externalID: "c1:\(smart.uuid)",
                    name: smart.name,
                    predicate: smart.predicate,
                    parentID: parent
                )
                if created { report.smartAlbumsCreated += 1 } else { report.smartAlbumsUpdated += 1 }
                if !smart.unsupportedRules.isEmpty {
                    report.warnings.append(
                        String(localized: "Smart View “\(smart.name)”: skipped unsupported Capture One rules (\(smart.unsupportedRules.joined(separator: ", "))).")
                    )
                }
            }
        }

        // 4. Ratings & Color Labels
        if options.importRatings || options.importColorLabels {
            var ratingBatch: [(fileID: FileID, rating: Rating)] = []
            for (pk, fileID) in resolvedFileIDs {
                guard let img = loaded.images[pk] else { continue }
                let stars = options.importRatings ? img.rating : nil
                let label = options.importColorLabels ? img.colorLabel?.xmpName : nil
                guard stars != nil || label != nil else { continue }
                ratingBatch.append((fileID, Rating(stars: stars, isRejected: false, label: label)))
            }
            if !ratingBatch.isEmpty {
                report.ratingsApplied = try await library.applyImportedRatings(
                    ratingBatch,
                    overwriteRatings: options.overwriteExistingRatings,
                    overwriteLabels: options.overwriteExistingLabels
                )
            }
        }

        // 5. Keywords (merged as `.user` tags so future scans never strip them)
        if options.importKeywords {
            var tagBatch: [(fileID: FileID, keywords: [String])] = []
            for (pk, fileID) in resolvedFileIDs {
                guard let img = loaded.images[pk], !img.keywords.isEmpty else { continue }
                tagBatch.append((fileID, img.keywords))
            }
            if !tagBatch.isEmpty {
                report.keywordLinksAdded = try await library.mergeUserTags(tagBatch)
            }
        }

        return report
    }

    // MARK: - Reading Capture One SQLite (Read-Only)

    private static func loadCatalog(at url: URL) throws -> LoadedCatalog {
        let dbURL = try resolveDatabaseURL(from: url)
        let catalogName = url.deletingPathExtension().lastPathComponent

        var config = Configuration()
        config.readonly = true
        let queue: DatabaseQueue
        do {
            queue = try DatabaseQueue(path: dbURL.path, configuration: config)
        } catch {
            throw ImportError.unreadableCatalog(error.localizedDescription)
        }

        return try queue.read { db in
            let tables = Set(try String.fetchAll(
                db,
                sql: "SELECT name FROM sqlite_master WHERE type = 'table'"
            ))
            guard tables.contains("ZCOLLECTION"), tables.contains("ZIMAGE"), tables.contains("ZPATHLOCATION") else {
                throw ImportError.unsupportedSchema("Missing ZCOLLECTION, ZIMAGE, or ZPATHLOCATION tables.")
            }

            // 1. Dynamic entity IDs from ZENTITIES (fallback Z_PRIMARYKEY)
            var entityIDByName: [String: Int] = [:]
            if tables.contains("ZENTITIES") {
                for row in try Row.fetchAll(db, sql: "SELECT Z_ENT, ZNAME FROM ZENTITIES") {
                    if let ent: Int = row["Z_ENT"], let name: String = row["ZNAME"] {
                        entityIDByName[name] = ent
                    }
                }
            } else if tables.contains("Z_PRIMARYKEY") {
                for row in try Row.fetchAll(db, sql: "SELECT Z_ENT, Z_NAME FROM Z_PRIMARYKEY") {
                    if let ent: Int = row["Z_ENT"], let name: String = row["Z_NAME"] {
                        entityIDByName[name] = ent
                    }
                }
            }

            let albumEnt = entityIDByName["AlbumCollection"] ?? 2
            let smartEnt = entityIDByName["SmartCollection"] ?? 5
            let groupEnt = entityIDByName["VirtualFolderCollection"] ?? 8
            let projectEnt = entityIDByName["ProjectCollection"] ?? 7

            // 2. Load ZPATHLOCATION
            struct RawLocation {
                var winRoot: String?
                var macRoot: String?
                var relativePath: String?
                var isRelative: Bool
            }
            var locations: [Int64: RawLocation] = [:]
            for row in try Row.fetchAll(
                db,
                sql: "SELECT Z_PK, ZWINROOT, ZMACROOT, ZRELATIVEPATH, ZISRELATIVE FROM ZPATHLOCATION"
            ) {
                guard let pk: Int64 = row["Z_PK"] else { continue }
                locations[pk] = RawLocation(
                    winRoot: row["ZWINROOT"],
                    macRoot: row["ZMACROOT"],
                    relativePath: row["ZRELATIVEPATH"],
                    isRelative: (row["ZISRELATIVE"] as Int? ?? 0) != 0
                )
            }

            // 3. Load variant metadata (ratings, color tags, keywords) per ZIMAGE
            struct ImageMeta {
                var rating: Int?
                var colorLabel: ColorLabel?
                var keywords: Set<String> = []
            }
            var metaByImagePK: [Int64: ImageMeta] = [:]
            if tables.contains("ZVARIANT"), tables.contains("ZVARIANTLAYER"), tables.contains("ZVARIANTMETADATA") {
                let metaRows = try Row.fetchAll(
                    db,
                    sql: """
                        SELECT v.ZIMAGE, v.ZINDEX,
                               vm.ZBASIC_RATING, vm.ZCOLOR_TAG_INDEX, vm.ZBASIC_LABEL, vm.ZCONTENT_KEYWORDS
                        FROM ZVARIANT v
                        JOIN ZVARIANTLAYER vl ON vl.Z_PK = COALESCE(v.ZCOMBINEDSETTINGS, v.ZADJUSTMENTLAYER)
                        JOIN ZVARIANTMETADATA vm ON vm.Z_PK = vl.ZMETADATA
                        WHERE v.ZIMAGE IS NOT NULL
                        ORDER BY v.ZIMAGE, COALESCE(v.ZINDEX, 0) ASC
                        """
                )
                for row in metaRows {
                    guard let imagePK: Int64 = row["ZIMAGE"] else { continue }
                    var meta = metaByImagePK[imagePK] ?? ImageMeta()
                    // Capture One uses 0 for unrated; only 1...5 are active star ratings.
                    if let rawRating: Int = row["ZBASIC_RATING"], (1...5).contains(rawRating) {
                        meta.rating = max(meta.rating ?? 0, rawRating)
                    }
                    if meta.colorLabel == nil {
                        if let colorIdx: Int = row["ZCOLOR_TAG_INDEX"],
                           let color = ColorLabel(captureOneIndex: colorIdx) {
                            meta.colorLabel = color
                        } else if let rawLabel: String = row["ZBASIC_LABEL"],
                                  let color = ColorLabel(xmpLabel: rawLabel) {
                            meta.colorLabel = color
                        }
                    }
                    if let rawKeywords: String = row["ZCONTENT_KEYWORDS"] {
                        for kw in parseKeywords(rawKeywords) { meta.keywords.insert(kw) }
                    }
                    metaByImagePK[imagePK] = meta
                }
            }

            // 4. Load non-trashed ZIMAGE rows
            var images: [Int64: LoadedImage] = [:]
            let imageRows = try Row.fetchAll(
                db,
                sql: """
                    SELECT Z_PK, ZIMAGELOCATION, ZIMAGEFILENAME, ZISINSIDECATALOG
                    FROM ZIMAGE
                    WHERE COALESCE(ZISTRASHED, 0) = 0
                    """
            )
            for row in imageRows {
                guard let pk: Int64 = row["Z_PK"],
                      let filename: String = row["ZIMAGEFILENAME"],
                      !filename.isEmpty else { continue }
                let locPK: Int64? = row["ZIMAGELOCATION"]
                let insideCatalog = (row["ZISINSIDECATALOG"] as Int? ?? 0) != 0
                let rawLoc = locPK.flatMap { locations[$0] }
                let (fullDir, isManaged) = canonicalDirectory(
                    winRoot: rawLoc?.winRoot,
                    macRoot: rawLoc?.macRoot,
                    relativePath: rawLoc?.relativePath,
                    isRelative: (rawLoc?.isRelative ?? false) || insideCatalog
                )
                let (rootPrefix, subDir) = splitRootPrefix(from: fullDir, isManaged: isManaged)
                let relativeFilePath = subDir.isEmpty ? filename : "\(subDir)/\(filename)"
                let meta = metaByImagePK[pk]
                images[pk] = LoadedImage(
                    pk: pk,
                    rootPrefix: rootPrefix,
                    relativeFilePath: relativeFilePath,
                    isManaged: isManaged,
                    rating: meta?.rating,
                    colorLabel: meta?.colorLabel,
                    keywords: meta.map { $0.keywords.sorted() } ?? []
                )
            }

            // 5. Identify system collection containers (Recent Captures, Recent Imports, Trash)
            var excludedCollectionPKs: Set<Int64> = []
            for row in try Row.fetchAll(
                db,
                sql: """
                    SELECT ZLASTCAPTURESCOLLECTION, ZLASTIMPORTSCOLLECTION, ZTRASHCOLLECTION, ZALLIMAGESCOLLECTION
                    FROM ZCOLLECTION WHERE Z_ENT = ?
                    """,
                arguments: [projectEnt]
            ) {
                for col in ["ZLASTCAPTURESCOLLECTION", "ZLASTIMPORTSCOLLECTION", "ZTRASHCOLLECTION", "ZALLIMAGESCOLLECTION"] {
                    if let pk: Int64 = row[col] { excludedCollectionPKs.insert(pk) }
                }
            }

            // 6. Load user groups, manual albums, and smart albums
            let collectionRows = try Row.fetchAll(
                db,
                sql: """
                    SELECT Z_PK, Z_ENT, ZUUID, ZNAME, ZPARENT, ZSMARTCRITERIA
                    FROM ZCOLLECTION
                    WHERE Z_ENT IN (?, ?, ?)
                    ORDER BY COALESCE(ZCOLLECTIONINDEX, Z_PK), Z_PK
                    """,
                arguments: [groupEnt, albumEnt, smartEnt]
            )

            // Build parent lookup to exclude descendants of Recent Imports / Recent Captures
            var parentByPK: [Int64: Int64] = [:]
            for row in collectionRows {
                if let pk: Int64 = row["Z_PK"], let parent: Int64 = row["ZPARENT"], parent > 0 {
                    parentByPK[pk] = parent
                }
            }
            func isUnderExcluded(_ pk: Int64) -> Bool {
                var cursor: Int64? = pk
                var hops = 0
                while let current = cursor, hops < 64 {
                    if excludedCollectionPKs.contains(current) { return true }
                    cursor = parentByPK[current]
                    hops += 1
                }
                return false
            }

            var groupPKs: Set<Int64> = []
            var rawGroups: [(pk: Int64, uuid: String, name: String, parentPK: Int64?)] = []
            var rawAlbums: [(pk: Int64, uuid: String, name: String, parentPK: Int64?)] = []
            var smartAlbums: [CatalogSmartAlbum] = []

            for row in collectionRows {
                guard let pk: Int64 = row["Z_PK"],
                      let ent: Int = row["Z_ENT"],
                      !isUnderExcluded(pk) else { continue }
                let uuid = (row["ZUUID"] as String?)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? "pk-\(pk)"
                let name = (row["ZNAME"] as String?)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
                guard !name.isEmpty else { continue }
                let parentPK: Int64? = {
                    guard let p: Int64 = row["ZPARENT"], p > 0 else { return nil }
                    return p
                }()

                if ent == groupEnt {
                    groupPKs.insert(pk)
                    rawGroups.append((pk, uuid, name, parentPK))
                } else if ent == albumEnt {
                    rawAlbums.append((pk, uuid, name, parentPK))
                } else if ent == smartEnt {
                    let xml: String = row["ZSMARTCRITERIA"] ?? ""
                    let parsed = CaptureOneSmartCriteriaParser.parse(xml)
                    smartAlbums.append(CatalogSmartAlbum(
                        id: pk,
                        uuid: uuid,
                        name: name,
                        parentGroupID: parentPK,
                        predicate: parsed.predicate,
                        unsupportedRules: parsed.unsupportedRules
                    ))
                }
            }

            let groups = rawGroups.map { g in
                CatalogGroup(
                    id: g.pk,
                    uuid: g.uuid,
                    name: g.name,
                    parentGroupID: g.parentPK.flatMap { groupPKs.contains($0) ? $0 : nil }
                )
            }
            smartAlbums = smartAlbums.map { s in
                var copy = s
                copy.parentGroupID = s.parentGroupID.flatMap { groupPKs.contains($0) ? $0 : nil }
                return copy
            }

            // 7. Load manual album membership (ZVARIANTINCOLLECTION → ZVARIANT.ZIMAGE, plus fallback ZIMAGEINCOLLECTION)
            var membersByAlbumPK: [Int64: [Int64]] = [:]
            let albumPKSet = Set(rawAlbums.map(\.pk))
            if !albumPKSet.isEmpty {
                if tables.contains("ZVARIANTINCOLLECTION"), tables.contains("ZVARIANT") {
                    for row in try Row.fetchAll(
                        db,
                        sql: """
                            SELECT vc.ZCOLLECTION, v.ZIMAGE
                            FROM ZVARIANTINCOLLECTION vc
                            JOIN ZVARIANT v ON v.Z_PK = vc.ZVARIANT
                            WHERE v.ZIMAGE IS NOT NULL
                            """
                    ) {
                        guard let colPK: Int64 = row["ZCOLLECTION"],
                              albumPKSet.contains(colPK),
                              let imgPK: Int64 = row["ZIMAGE"],
                              images[imgPK] != nil else { continue }
                        membersByAlbumPK[colPK, default: []].append(imgPK)
                    }
                }
                if tables.contains("ZIMAGEINCOLLECTION") {
                    for row in try Row.fetchAll(db, sql: "SELECT ZCOLLECTION, ZIMAGE FROM ZIMAGEINCOLLECTION") {
                        guard let colPK: Int64 = row["ZCOLLECTION"],
                              albumPKSet.contains(colPK),
                              let imgPK: Int64 = row["ZIMAGE"],
                              images[imgPK] != nil else { continue }
                        membersByAlbumPK[colPK, default: []].append(imgPK)
                    }
                }
            }

            let albums = rawAlbums.map { a -> CatalogAlbum in
                var seen: Set<Int64> = []
                let uniquePKs = (membersByAlbumPK[a.pk] ?? []).filter { seen.insert($0).inserted }
                return CatalogAlbum(
                    id: a.pk,
                    uuid: a.uuid,
                    name: a.name,
                    parentGroupID: a.parentPK.flatMap { groupPKs.contains($0) ? $0 : nil },
                    imagePKs: uniquePKs
                )
            }

            return LoadedCatalog(
                databaseURL: dbURL,
                catalogName: catalogName,
                images: images,
                groups: groups,
                albums: albums,
                smartAlbums: smartAlbums
            )
        }
    }

    // MARK: - Path Normalization & Matching Against Existing Mirume Files

    /// Builds a normalized absolute-path lookup map (`nfcLowerPath -> FileID`)
    /// from Mirume's existing `root` and `file` tables (no filesystem access).
    private static func loadMirumeFileIndex(
        from library: LibraryDatabase
    ) async throws -> ([LibrarySource], [String: FileID]) {
        let sources = try await library.sources()
        let index: [String: FileID] = try await library.pool.read { db in
            var map: [String: FileID] = [:]
            let rows = try Row.fetchCursor(
                db,
                sql: """
                    SELECT f.id, rt.path AS root_path, f.relative_path
                    FROM file f
                    JOIN root rt ON rt.key = f.root_key
                    WHERE f.kind IN ('photo', 'raw', 'video')
                    """
            )
            while let row = try rows.next() {
                guard let id: FileID = row["id"],
                      let rootPath: String = row["root_path"],
                      let relPath: String = row["relative_path"] else { continue }
                let full = normalizeMatchPath("\(rootPath)/\(relPath)")
                if map[full] == nil { map[full] = id }
            }
            return map
        }
        return (sources, index)
    }

    static func canonicalDirectory(
        winRoot: String?,
        macRoot: String?,
        relativePath: String?,
        isRelative: Bool
    ) -> (path: String, isManaged: Bool) {
        let rel = (relativePath ?? "")
            .replacingOccurrences(of: "\\", with: "/")
            .trimmingCharacters(in: CharacterSet(charactersIn: "/"))

        if isRelative {
            return (rel.isEmpty ? "<Catalog>" : "<Catalog>/\(rel)", true)
        }

        if let mac = macRoot?.trimmingCharacters(in: .whitespacesAndNewlines), !mac.isEmpty {
            let cleanMac = mac == "/" ? "" : mac.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
            if cleanMac.isEmpty {
                return (rel.isEmpty ? "/" : "/\(rel)", false)
            }
            return (rel.isEmpty ? "/\(cleanMac)" : "/\(cleanMac)/\(rel)", false)
        }

        if let win = winRoot?.trimmingCharacters(in: .whitespacesAndNewlines), !win.isEmpty {
            let cleanWin = win.replacingOccurrences(of: "\\", with: "/")
                .trimmingCharacters(in: CharacterSet(charactersIn: "/"))
            return (rel.isEmpty ? cleanWin : "\(cleanWin)/\(rel)", false)
        }

        return (rel.isEmpty ? "<Unknown>" : "/\(rel)", false)
    }

    /// Collapses a Capture One folder path into a logical top-level root prefix
    /// (e.g. `/Volumes/NAS`, `/Users/alice/Pictures`, `X:/Photos`, `<Catalog>/Originals`)
    /// plus the remaining relative subdirectory.
    static func splitRootPrefix(from fullDir: String, isManaged: Bool) -> (root: String, subDir: String) {
        if isManaged {
            let parts = fullDir.split(separator: "/", omittingEmptySubsequences: true)
            if parts.count >= 2 {
                return ("\(parts[0])/\(parts[1])", parts.dropFirst(2).joined(separator: "/"))
            }
            return (fullDir, "")
        }

        let isAbsoluteUnix = fullDir.hasPrefix("/")
        let parts = fullDir.split(separator: "/", omittingEmptySubsequences: true).map(String.init)
        guard !parts.isEmpty else { return (fullDir, "") }

        let prefixCount: Int
        if isAbsoluteUnix {
            if parts[0] == "Volumes", parts.count >= 2 {
                // `/Volumes/<Volume>`
                prefixCount = 2
            } else if (parts[0] == "Users" || parts[0] == "home"), parts.count >= 3 {
                // `/Users/<user>/<TopFolder>`
                prefixCount = 3
            } else {
                prefixCount = min(2, parts.count)
            }
            let root = "/" + parts.prefix(prefixCount).joined(separator: "/")
            let sub = parts.dropFirst(prefixCount).joined(separator: "/")
            return (root, sub)
        } else {
            // Windows drive e.g. `X:/Users/user/Pictures/...` or `X:/Photos/...`
            if parts.count >= 4, parts[1].lowercased() == "users" {
                prefixCount = 4
            } else {
                prefixCount = min(2, parts.count)
            }
            let root = parts.prefix(prefixCount).joined(separator: "/")
            let sub = parts.dropFirst(prefixCount).joined(separator: "/")
            return (root, sub)
        }
    }

    private static func suggestLocalPath(
        forPrefix prefix: String,
        sampleImages: [LoadedImage],
        mirumeRoots: [LibrarySource],
        fileIndex: [String: FileID]
    ) -> String? {
        guard !sampleImages.isEmpty, !fileIndex.isEmpty else { return nil }

        // Candidate local roots to test: exact prefix (if Unix), plus every scanned Mirume root,
        // plus `mirumeRoot/<lastComponentOfPrefix>` (handles e.g. C1 `X:/Photos` → Mirume `/Volumes/NAS/Photos`).
        var candidates: [String] = []
        if prefix.hasPrefix("/") { candidates.append(prefix) }
        let lastComponent = prefix.split(separator: "/").last.map(String.init)
        for root in mirumeRoots {
            let path = root.url.path(percentEncoded: false)
            candidates.append(path)
            if let lastComponent, !lastComponent.isEmpty {
                candidates.append("\(path)/\(lastComponent)")
                // Also try stripping one extra folder if Mirume's root is already inside that folder
                let parent = root.url.deletingLastPathComponent().path(percentEncoded: false)
                if parent != "/", parent != path {
                    candidates.append(parent)
                }
            }
        }

        var seen: Set<String> = []
        var bestPath: String?
        var bestHits = 0
        for candidate in candidates where seen.insert(candidate).inserted {
            let hits = countMatches(images: sampleImages, mappedTo: candidate, fileIndex: fileIndex)
            if hits > bestHits {
                bestHits = hits
                bestPath = candidate
            }
        }
        return bestHits > 0 ? bestPath : nil
    }

    private static func countMatches(
        images: [LoadedImage],
        mappedTo localPath: String,
        fileIndex: [String: FileID]
    ) -> Int {
        var hits = 0
        for img in images where resolveFileID(for: img, mappedRoot: localPath, fileIndex: fileIndex) != nil {
            hits += 1
        }
        return hits
    }

    private static func resolveFileID(
        for image: LoadedImage,
        mappedRoot: String,
        fileIndex: [String: FileID]
    ) -> FileID? {
        let joined = "\(mappedRoot)/\(image.relativeFilePath)"
        return fileIndex[normalizeMatchPath(joined)]
    }

    /// NFC + lowercased + collapsed slashes for cross-OS / APFS matching.
    static func normalizeMatchPath(_ path: String) -> String {
        let replaced = path.replacingOccurrences(of: "\\", with: "/")
        let components = replaced.split(separator: "/", omittingEmptySubsequences: true)
        return ("/" + components.joined(separator: "/"))
            .precomposedStringWithCanonicalMapping
            .lowercased()
    }

    static func parseKeywords(_ raw: String) -> [String] {
        // Capture One stores keywords delimited by commas, semicolons, pipes, or newlines.
        let separators = CharacterSet(charactersIn: ",;|\n\r")
        return raw.components(separatedBy: separators)
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
    }

    private static func topologicalGroups(_ groups: [CatalogGroup]) -> [CatalogGroup] {
        var remaining = groups
        var emitted: Set<Int64> = []
        var result: [CatalogGroup] = []
        while !remaining.isEmpty {
            let nextBatch = remaining.filter { g in
                guard let parent = g.parentGroupID else { return true }
                return emitted.contains(parent)
            }
            if nextBatch.isEmpty {
                result.append(contentsOf: remaining)
                break
            }
            result.append(contentsOf: nextBatch)
            for g in nextBatch { emitted.insert(g.id) }
            remaining.removeAll { emitted.contains($0.id) }
        }
        return result
    }
}

// MARK: - Capture One ZSMARTCRITERIA XML Parser

enum CaptureOneSmartCriteriaParser {
    struct ParseResult {
        var predicate: SmartAlbumPredicate
        var unsupportedRules: [String]
    }

    static func parse(_ xml: String) -> ParseResult {
        guard let data = xml.data(using: .utf8), !xml.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            return ParseResult(predicate: .group(match: .all, children: []), unsupportedRules: [])
        }
        let delegate = ParserDelegate()
        let parser = XMLParser(data: data)
        parser.delegate = delegate
        parser.parse()
        let root = delegate.rootPredicate ?? .group(match: .all, children: [])
        return ParseResult(predicate: simplify(root), unsupportedRules: delegate.unsupportedRules)
    }

    /// Collapses redundant single-child group wrappers (e.g. `AND(OR(rule))` → `AND(rule)`).
    private static func simplify(_ predicate: SmartAlbumPredicate) -> SmartAlbumPredicate {
        switch predicate {
        case .rule:
            return predicate
        case let .group(match, children):
            let simplified = children.compactMap { child -> SmartAlbumPredicate? in
                let s = simplify(child)
                return s.isEmpty ? nil : s
            }
            if simplified.count == 1, case .group = simplified[0] {
                return simplified[0]
            }
            return .group(match: match, children: simplified)
        }
    }

    private final class ParserDelegate: NSObject, XMLParserDelegate {
        struct GroupBuilder {
            var match: SmartAlbumPredicate.MatchKind
            var children: [SmartAlbumPredicate] = []
        }
        struct ConditionBuilder {
            var enabled: Bool
            var key: String = ""
            var opCode: String = ""
            var criterion: String = ""
        }

        var groupStack: [GroupBuilder] = []
        var activeCondition: ConditionBuilder?
        var activeLeafTag: String?
        var textBuffer: String = ""
        var rootPredicate: SmartAlbumPredicate?
        var unsupportedRules: [String] = []

        func parser(
            _ parser: XMLParser,
            didStartElement elementName: String,
            namespaceURI: String?,
            qualifiedName qName: String?,
            attributes attributeDict: [String: String] = [:]
        ) {
            switch elementName {
            case "MatchOperator":
                let kindStr = (attributeDict["Kind"] ?? "AND").uppercased()
                let match: SmartAlbumPredicate.MatchKind = kindStr == "OR" ? .any : .all
                groupStack.append(GroupBuilder(match: match))
            case "Condition":
                let enabled = (attributeDict["Enabled"] ?? "YES").uppercased() != "NO"
                activeCondition = ConditionBuilder(enabled: enabled)
            case "Key", "Operator", "Criterion":
                activeLeafTag = elementName
                textBuffer = ""
            default:
                break
            }
        }

        func parser(_ parser: XMLParser, foundCharacters string: String) {
            if activeLeafTag != nil { textBuffer.append(string) }
        }

        func parser(
            _ parser: XMLParser,
            didEndElement elementName: String,
            namespaceURI: String?,
            qualifiedName qName: String?
        ) {
            switch elementName {
            case "Key":
                activeCondition?.key = textBuffer.trimmingCharacters(in: .whitespacesAndNewlines)
                activeLeafTag = nil
            case "Operator":
                activeCondition?.opCode = textBuffer.trimmingCharacters(in: .whitespacesAndNewlines)
                activeLeafTag = nil
            case "Criterion":
                activeCondition?.criterion = textBuffer.trimmingCharacters(in: .whitespacesAndNewlines)
                activeLeafTag = nil
            case "Condition":
                if let cond = activeCondition, cond.enabled {
                    if let rule = translate(cond) {
                        if !groupStack.isEmpty {
                            groupStack[groupStack.count - 1].children.append(.rule(rule))
                        } else {
                            rootPredicate = .rule(rule)
                        }
                    } else if !cond.key.isEmpty {
                        unsupportedRules.append(cond.key)
                    }
                }
                activeCondition = nil
            case "MatchOperator":
                guard let finished = groupStack.popLast() else { return }
                let node = SmartAlbumPredicate.group(match: finished.match, children: finished.children)
                if !groupStack.isEmpty {
                    groupStack[groupStack.count - 1].children.append(node)
                } else {
                    rootPredicate = node
                }
            default:
                break
            }
        }

        private func translate(_ cond: ConditionBuilder) -> SmartAlbumRule? {
            let op = translateOperator(Int(cond.opCode) ?? 0)
            let criterion = cond.criterion

            switch cond.key {
            case "IB_S_CONTENT_KEYWORDS":
                return SmartAlbumRule(field: .tag, op: op, value: .text(criterion))

            case "IB_I_BASIC_RATING":
                let val = Int(criterion) ?? 0
                return SmartAlbumRule(field: .rating, op: op, value: .int(val))

            case "IB_S_BASIC_URGENCY", "IB_I_COLOR_TAG_INDEX", "IB_S_BASIC_LABEL":
                if let idx = Int(criterion), let color = ColorLabel(captureOneIndex: idx) {
                    return SmartAlbumRule(field: .colorLabel, op: op, value: .text(color.xmpName))
                }
                let normalized = ColorLabel(xmpLabel: criterion)?.xmpName ?? criterion
                return SmartAlbumRule(field: .colorLabel, op: op, value: .text(normalized))

            case "IB_S_EXP_FORMAT":
                // Capture One often expresses "exclude JPEG" as op=8 (does not contain) "jpg".
                let normalized = criterion.lowercased()
                if normalized == "raw" {
                    let kindOp: SmartAlbumRule.Operator = (op == .notEquals || op == .notContains) ? .notEquals : .equals
                    return SmartAlbumRule(field: .mediaKind, op: kindOp, value: .text(MediaKind.raw.rawValue))
                }
                let extOp: SmartAlbumRule.Operator = switch op {
                case .notContains: .notEquals
                case .contains: .equals
                default: op
                }
                return SmartAlbumRule(field: .fileExtension, op: extOp, value: .text(normalized))

            case "IB_S_IMAGE_FILENAME", "IB_S_BASIC_FILENAME":
                return SmartAlbumRule(field: .filename, op: op, value: .text(criterion))

            case "IB_S_CAMERA_MODEL":
                return SmartAlbumRule(field: .cameraModel, op: op, value: .text(criterion))

            case "IB_S_CAMERA_LENS", "IB_S_LENS_MODEL":
                return SmartAlbumRule(field: .lensModel, op: op, value: .text(criterion))

            case "IB_I_EXP_ISO", "IB_I_ISO":
                return SmartAlbumRule(field: .iso, op: op, value: .int(Int(criterion) ?? 0))

            case "IB_F_EXP_APERTURE":
                return SmartAlbumRule(field: .fNumber, op: op, value: .double(Double(criterion) ?? 0))

            case "IB_F_EXP_FOCAL_LENGTH", "IB_F_EXP_FOCALLENGTH":
                return SmartAlbumRule(field: .focalLengthMM, op: op, value: .double(Double(criterion) ?? 0))

            case "IB_D_EXP_DATE", "IB_DATE_CAPTURE":
                if let date = ISO8601DateFormatter().date(from: criterion) {
                    return SmartAlbumRule(field: .captureDate, op: op, value: .date(date))
                }
                return SmartAlbumRule(field: .captureDate, op: op, value: .text(criterion))

            case "IB_B_IS_MODIFIED", "isModified":
                let flag = criterion.lowercased() != "false" && criterion != "0" && criterion.lowercased() != "no"
                return SmartAlbumRule(field: .isEdited, op: .equals, value: .bool(flag))

            case "ANY", "_textSearch":
                guard !criterion.isEmpty else { return nil }
                return SmartAlbumRule(field: .anyText, op: op, value: .text(criterion))

            default:
                return nil
            }
        }

        /// Capture One operator codes observed in `.cocatalogdb` `ZSMARTCRITERIA`:
        /// 0=is, 1=is not, 2=less than, 3=greater than, 4=less or equal,
        /// 5=greater or equal, 6=contains, 7=begins with, 8=does not contain,
        /// 10=is empty, 11=is not empty.
        private func translateOperator(_ code: Int) -> SmartAlbumRule.Operator {
            switch code {
            case 0: .equals
            case 1: .notEquals
            case 2: .lessThan
            case 3: .greaterThan
            case 4: .lessThanOrEqual
            case 5: .greaterThanOrEqual
            case 6: .contains
            case 7: .startsWith
            case 8: .notContains
            case 10: .isEmpty
            case 11: .isNotEmpty
            default: .contains
            }
        }
    }
}
