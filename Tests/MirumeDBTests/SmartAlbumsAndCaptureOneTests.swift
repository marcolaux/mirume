import Foundation
import GRDB
import MirumeCore
import MirumeDB
import Testing

@Suite("Smart Views, Color Labels & Capture One Import")
struct SmartAlbumsAndCaptureOneTests {

    private func seed(
        _ paths: [String],
        root: RootID,
        volume: VolumeID,
        startingInode: UInt64 = 10_000,
        in library: TestLibrary
    ) async throws -> [FileID] {
        let files = paths.enumerated().map { idx, path in
            observedFile(root: root, volume: volume, path: path, inode: startingInode + UInt64(idx))
        }
        return try await library.matcher.resolve(files).compactMap(\.fileID)
    }

    @Test("Color label filter and external XMP rating/label fallback work in GridQuery")
    func colorLabelsAndExternalRatingFallback() async throws {
        try await withLibrary { library in
            let ids = try await seed(["A.ARW", "B.JPG", "C.ARW"], root: library.rootA, volume: library.local, in: library)

            // File A gets an external sidecar rating & color label (no Mirume rating row yet).
            var metaA = FileMetadata()
            metaA.externalRating = 5
            metaA.externalLabel = "Green"
            try await library.database.storeMetadata(metaA, for: ids[0])

            // File B gets a Mirume rating + Red label.
            try await library.database.setRating(Rating(stars: 3, isRejected: false, label: "Red"), for: ids[1])

            // Filter by Green color label → finds A via external_label.
            var greenFilter = GridFilter.none
            greenFilter.colorLabels = [.green]
            let greenItems = try await library.database.items(GridQuery(scope: .all, filter: greenFilter))
            #expect(greenItems.map(\.fileID) == [ids[0]])
            #expect(greenItems[0].rating.stars == 5)
            #expect(greenItems[0].rating.colorLabel == .green)

            // Filter by >= 4 stars → finds A via external_rating.
            var highStars = GridFilter.none
            highStars.rating = .atLeast(4)
            let highItems = try await library.database.items(GridQuery(scope: .all, filter: highStars))
            #expect(highItems.map(\.fileID) == [ids[0]])

            // Explicitly clearing A's rating overrides external_rating.
            try await library.database.setRating(Rating(), for: ids[0])
            let afterClear = try await library.database.items(GridQuery(scope: .all, filter: highStars))
            #expect(afterClear.isEmpty)
        }
    }

    @Test("Smart Views evaluate tags, ratings, format exclusions, and compose with folders")
    func smartViewEvaluationAndComposition() async throws {
        try await withLibrary { library in
            let idsA = try await seed(
                ["2025/IMG_0001.ARW", "2025/IMG_0002.JPG", "2025/IMG_0003.ARW"],
                root: library.rootA, volume: library.local, in: library
            )
            let idsB = try await seed(
                ["2025/IMG_0004.ARW"],
                root: library.rootB, volume: library.local, startingInode: 20_000, in: library
            )

            try await library.database.setTags(["Portfolio", "Street"], for: idsA[0])
            try await library.database.setTags(["Portfolio"], for: idsA[1])
            try await library.database.setTags(["Street"], for: idsA[2])
            try await library.database.setTags(["Portfolio"], for: idsB[0])

            try await library.database.setRating(Rating(stars: 5, label: "Red"), for: idsA[0])
            try await library.database.setRating(Rating(stars: 4), for: idsA[1])
            try await library.database.setRating(Rating(stars: 5), for: idsB[0])

            // Capture One–style rule: keyword contains "port", rating != 0, extension != jpg
            let predicate = SmartAlbumPredicate.all([
                SmartAlbumRule(field: .tag, op: .contains, value: .text("port")),
                SmartAlbumRule(field: .rating, op: .notEquals, value: .int(0)),
                SmartAlbumRule(field: .fileExtension, op: .notEquals, value: .text("jpg")),
            ])
            let group = try await library.database.createAlbumGroup(name: "Selects")
            let smart = try await library.database.createSmartAlbum(
                name: "Rated Portfolio RAWs",
                predicate: predicate,
                parentID: group.id
            )

            // Whole library: matches idsA[0] and idsB[0] (excludes idsA[1] JPG and idsA[2] unrated).
            let allMatches = try await library.database.items(GridQuery(scope: GridScope(smartAlbums: [smart.id])))
            #expect(Set(allMatches.map(\.fileID)) == Set([idsA[0], idsB[0]]))

            // Composed with rootA: narrows to idsA[0] only.
            let scoped = try await library.database.items(
                GridQuery(scope: GridScope(roots: [library.rootA], smartAlbums: [smart.id]))
            )
            #expect(scoped.map(\.fileID) == [idsA[0]])

            // Live counts API matches.
            let counts = try await library.database.smartAlbumCounts()
            #expect(counts[smart.id] == 2)
        }
    }

    @Test("Capture One catalog importer resolves Windows & Mac paths, imports groups, albums, smart views, ratings, labels & keywords idempotently")
    func captureOneCatalogImportEndToEnd() async throws {
        try await withLibrary { library in
            // Existing Mirume library already has files under rootA (/Users/example/Trip/CamA) and rootB (/Users/example/Trip/CamB).
            let idsA = try await seed(
                ["2025/Shoot/A1.ARW", "2025/Shoot/A2.JPG", "2025/Shoot/A3.ARW"],
                root: library.rootA, volume: library.local, in: library
            )
            let idsB = try await seed(
                ["Day1/B1.RAF"],
                root: library.rootB, volume: library.local, startingInode: 20_000, in: library
            )

            // Pre-existing Mirume rating on A3 (should be preserved when overwriteExistingRatings = false).
            try await library.database.setRating(Rating(stars: 2), for: idsA[2])

            // Build a synthetic Capture One .cocatalogdb matching the real schema.
            let tmpDir = FileManager.default.temporaryDirectory
                .appending(path: "mirume-c1-test-\(UUID().uuidString)", directoryHint: .isDirectory)
            try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
            defer { try? FileManager.default.removeItem(at: tmpDir) }
            let catalogBundle = tmpDir.appending(path: "Studio.cocatalog", directoryHint: .isDirectory)
            try FileManager.default.createDirectory(at: catalogBundle, withIntermediateDirectories: true)
            let dbURL = catalogBundle.appending(path: "Studio.cocatalogdb")
            try buildSyntheticCaptureOneCatalog(at: dbURL)

            // 1. Inspect: auto-suggests roots against Mirume's existing roots.
            let inspection = try await CaptureOneCatalogImporter.inspect(catalogAt: catalogBundle, against: library.database)
            #expect(inspection.catalogName == "Studio")
            #expect(inspection.totalImages == 4) // 5th image is trashed and must be skipped
            #expect(inspection.groups.count == 1)
            #expect(inspection.groups[0].name == "Client Work")
            #expect(inspection.albums.count == 1) // Recent Imports album is excluded
            #expect(inspection.albums[0].name == "Favorites")
            #expect(inspection.smartAlbums.count == 1)
            #expect(inspection.smartAlbums[0].name == "Best RAWs")
            #expect(inspection.smartAlbums[0].unsupportedRules.isEmpty)

            // Map the two synthetic C1 roots (Windows X:\OldArchive + macOS /Volumes/OldDrive) to Mirume's existing roots.
            let mappings: [String: String] = [
                "X:/OldArchive": "/Users/example/Trip/CamA",
                "/Volumes/OldDrive": "/Users/example/Trip/CamB",
            ]
            let preview = try await CaptureOneCatalogImporter.evaluateMappings(
                mappings, catalogAt: catalogBundle, against: library.database
            )
            #expect(preview.totalMatchedImages == 4)
            #expect(preview.totalMatchedAlbumMembers == 2)

            // 2. Perform import (overwriteRatings = false so A3 keeps its 2 stars).
            let options = CaptureOneCatalogImporter.Options(
                importAlbums: true,
                importSmartAlbums: true,
                importRatings: true,
                overwriteExistingRatings: false,
                importColorLabels: true,
                overwriteExistingLabels: false,
                importKeywords: true
            )
            let report = try await CaptureOneCatalogImporter.performImport(
                catalogAt: catalogBundle, mappings: mappings, options: options, into: library.database
            )
            #expect(report.matchedImages == 4)
            #expect(report.groupsCreated == 1)
            #expect(report.albumsCreated == 1)
            #expect(report.albumMembershipsAdded == 2)
            #expect(report.smartAlbumsCreated == 1)

            // Verify album & group hierarchy.
            let groups = try await library.database.albumGroups()
            let albums = try await library.database.albums()
            let smarts = try await library.database.smartAlbums()
            #expect(groups.count == 1 && groups[0].name == "Client Work")
            #expect(albums.count == 1 && albums[0].parentID == groups[0].id)
            let albumFiles = try await library.database.fileIDs(inAlbum: albums[0].id)
            #expect(albumFiles == Set([idsA[0], idsB[0]]))

            // Verify ratings & color labels: A1 got 5★ + Green; A3 kept its existing 2★ (not overwritten to 4★), got Blue label; B1 had C1 rating 0 → stays unrated (nil).
            let ratings = try await library.database.ratings(for: idsA + idsB)
            #expect(ratings[idsA[0]]?.stars == 5)
            #expect(ratings[idsA[0]]?.colorLabel == .green)
            #expect(ratings[idsA[2]]?.stars == 2)
            #expect(ratings[idsA[2]]?.colorLabel == .blue)
            #expect(ratings[idsB[0]]?.stars == nil)

            // Verify keywords were imported as `.user` tags so reconciliation without sidecars does NOT wipe them.
            let tagsA1 = try await library.database.tags(for: idsA[0])
            #expect(Set(tagsA1.map(\.tag.name)) == Set(["Hero", "Landscape"]))
            #expect(tagsA1.allSatisfy { $0.source == .user })
            try await library.database.reconcileTags([(idsA[0], [])])
            let tagsAfterScan = try await library.database.tags(for: idsA[0])
            #expect(Set(tagsAfterScan.map(\.tag.name)) == Set(["Hero", "Landscape"]))

            // Verify imported Smart View ("Best RAWs": keyword contains "hero", rating != 0, format != jpg) works live!
            #expect(smarts.count == 1)
            let smartItems = try await library.database.items(GridQuery(scope: GridScope(smartAlbums: [smarts[0].id])))
            #expect(smartItems.map(\.fileID) == [idsA[0]])

            // 3. Idempotent re-import: running again updates without duplicating!
            let secondReport = try await CaptureOneCatalogImporter.performImport(
                catalogAt: catalogBundle, mappings: mappings, options: options, into: library.database
            )
            #expect(secondReport.groupsCreated == 0 && secondReport.groupsUpdated == 1)
            #expect(secondReport.albumsCreated == 0 && secondReport.albumsUpdated == 1)
            #expect(secondReport.smartAlbumsCreated == 0 && secondReport.smartAlbumsUpdated == 1)
            #expect(try await library.database.albums().count == 1)
            #expect(try await library.database.smartAlbums().count == 1)
            #expect(try await library.database.albumGroups().count == 1)
        }
    }

    private func buildSyntheticCaptureOneCatalog(at url: URL) throws {
        let queue = try DatabaseQueue(path: url.path)
        try queue.write { db in
            try db.execute(sql: """
                CREATE TABLE ZENTITIES (Z_ENT INTEGER PRIMARY KEY, ZNAME VARCHAR);
                INSERT INTO ZENTITIES VALUES
                    (2, 'AlbumCollection'),
                    (5, 'SmartCollection'),
                    (7, 'ProjectCollection'),
                    (8, 'VirtualFolderCollection'),
                    (11, 'TrashCollection'),
                    (12, 'Image'),
                    (13, 'VariantMetadata'),
                    (15, 'Variant'),
                    (20, 'VariantCombinedLayer'),
                    (38, 'PathLocation'),
                    (40, 'CatalogAllImagesCollection'),
                    (48, 'VariantInCollection');

                CREATE TABLE ZCOLLECTION (
                    Z_ENT INTEGER, Z_PK INTEGER PRIMARY KEY, ZUUID VARCHAR UNIQUE,
                    ZCOLLECTIONINDEX INTEGER, ZNAME VARCHAR, ZPARENT INTEGER, ZPROJECT INTEGER,
                    ZTRASHCOLLECTION INTEGER, ZALLIMAGESCOLLECTION INTEGER,
                    ZLASTCAPTURESCOLLECTION INTEGER, ZLASTIMPORTSCOLLECTION INTEGER,
                    ZSMARTCRITERIA VARCHAR
                );

                CREATE TABLE ZPATHLOCATION (
                    Z_ENT INTEGER, Z_PK INTEGER PRIMARY KEY,
                    ZWINROOT VARCHAR, ZMACROOT VARCHAR, ZRELATIVEPATH VARCHAR,
                    ZISRELATIVE BOOLEAN, ZVOLUME VARCHAR
                );

                CREATE TABLE ZIMAGE (
                    Z_ENT INTEGER, Z_PK INTEGER PRIMARY KEY,
                    ZISINSIDECATALOG BOOLEAN, ZIMAGELOCATION INTEGER,
                    ZIMAGEFILENAME VARCHAR, ZISTRASHED BOOLEAN
                );

                CREATE TABLE ZVARIANT (
                    Z_ENT INTEGER, Z_PK INTEGER PRIMARY KEY,
                    ZINDEX INTEGER, ZADJUSTMENTLAYER INTEGER,
                    ZCOMBINEDSETTINGS INTEGER, ZIMAGE INTEGER
                );

                CREATE TABLE ZVARIANTLAYER (
                    Z_ENT INTEGER, Z_PK INTEGER PRIMARY KEY,
                    ZMETADATA INTEGER, ZVARIANT INTEGER
                );

                CREATE TABLE ZVARIANTMETADATA (
                    Z_ENT INTEGER, Z_PK INTEGER PRIMARY KEY,
                    ZLAYER INTEGER, ZBASIC_RATING INTEGER, ZBASIC_LABEL VARCHAR,
                    ZCONTENT_KEYWORDS VARCHAR, ZCOLOR_TAG_INDEX INTEGER
                );

                CREATE TABLE ZVARIANTINCOLLECTION (
                    Z_ENT INTEGER NOT NULL, Z_PK INTEGER PRIMARY KEY NOT NULL,
                    ZCOLLECTION INTEGER NOT NULL, ZVARIANT INTEGER NOT NULL
                );
                """)

            // Collections: root project (1), Recent Captures (3), Recent Imports (4),
            // User Group "Client Work" (10), User Album "Favorites" (11, child of 10),
            // Recent Import auto-album (12, child of 4 — must be ignored),
            // Smart Album "Best RAWs" (13, child of 10).
            let smartXML = """
            <MatchOperator Kind="AND">
              <MatchOperator Kind="OR">
                <Condition Enabled="NO">
                  <Key>ANY</Key>
                  <Operator>6</Operator>
                  <Criterion />
                </Condition>
              </MatchOperator>
              <MatchOperator Kind="OR">
                <Condition Enabled="YES">
                  <Key>IB_S_CONTENT_KEYWORDS</Key>
                  <Operator>6</Operator>
                  <Criterion>hero</Criterion>
                </Condition>
              </MatchOperator>
              <MatchOperator Kind="OR">
                <Condition Enabled="YES">
                  <Key>IB_I_BASIC_RATING</Key>
                  <Operator>1</Operator>
                  <Criterion>0</Criterion>
                </Condition>
              </MatchOperator>
              <MatchOperator Kind="OR">
                <Condition Enabled="YES">
                  <Key>IB_S_EXP_FORMAT</Key>
                  <Operator>8</Operator>
                  <Criterion>jpg</Criterion>
                </Condition>
              </MatchOperator>
            </MatchOperator>
            """

            try db.execute(sql: """
                INSERT INTO ZCOLLECTION (Z_ENT, Z_PK, ZUUID, ZCOLLECTIONINDEX, ZNAME, ZPARENT, ZPROJECT, ZTRASHCOLLECTION, ZALLIMAGESCOLLECTION, ZLASTCAPTURESCOLLECTION, ZLASTIMPORTSCOLLECTION, ZSMARTCRITERIA) VALUES
                    (7, 1, 'proj-1', 0, 'Catalog', -1, -1, 5, 2, 3, 4, NULL),
                    (8, 3, 'cap-3', 1, 'Recent Captures', 1, 1, NULL, NULL, NULL, NULL, NULL),
                    (8, 4, 'imp-4', 2, 'Recent Imports', 1, 1, NULL, NULL, NULL, NULL, NULL),
                    (8, 10, 'grp-10', 3, 'Client Work', 1, 1, NULL, NULL, NULL, NULL, NULL),
                    (2, 11, 'alb-11', 4, 'Favorites', 10, 1, NULL, NULL, NULL, NULL, NULL),
                    (2, 12, 'imp-12', 5, 'Import 2025', 4, 1, NULL, NULL, NULL, NULL, NULL),
                    (5, 13, 'smt-13', 6, 'Best RAWs', 10, 1, NULL, NULL, NULL, NULL, ?)
                """, arguments: [smartXML])

            // Paths: Windows-style backslash root + macOS volume root with leading slash.
            try db.execute(sql: """
                INSERT INTO ZPATHLOCATION VALUES
                    (38, 1, 'X:\\', NULL, 'OldArchive\\2025\\Shoot', 0, NULL),
                    (38, 2, NULL, '/Volumes/OldDrive', '/Day1', 0, 'OldDrive');

                INSERT INTO ZIMAGE VALUES
                    (12, 101, 0, 1, 'A1.ARW', 0),
                    (12, 102, 0, 1, 'A2.JPG', 0),
                    (12, 103, 0, 1, 'A3.ARW', 0),
                    (12, 104, 0, 2, 'B1.RAF', 0),
                    (12, 105, 0, 1, 'TRASHED.ARW', 1);

                INSERT INTO ZVARIANT VALUES
                    (15, 201, 0, 301, 301, 101),
                    (15, 202, 0, 302, 302, 102),
                    (15, 203, 0, 303, 303, 103),
                    (15, 204, 0, 304, 304, 104);

                INSERT INTO ZVARIANTLAYER VALUES
                    (20, 301, 401, 201),
                    (20, 302, 402, 202),
                    (20, 303, 403, 203),
                    (20, 304, 404, 204);

                INSERT INTO ZVARIANTMETADATA VALUES
                    (13, 401, 301, 5, NULL, 'Hero, Landscape', 4),
                    (13, 402, 302, 5, NULL, 'Hero', 0),
                    (13, 403, 303, 4, NULL, NULL, 5),
                    (13, 404, 304, 0, NULL, 'Travel', 0);

                INSERT INTO ZVARIANTINCOLLECTION VALUES
                    (48, 1, 11, 201),
                    (48, 2, 11, 204),
                    (48, 3, 12, 202);
                """)
        }
    }
}
