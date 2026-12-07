import Foundation
import GRDB
import MirumeCore
import Testing
@testable import MirumeDB

// rootA is registered at /Users/example/Trip/CamA by `withLibrary`.
private let rootAPath = "/Users/example/Trip/CamA"
private let account = "acct-1"
private let epoch = Date(timeIntervalSince1970: 1_700_000_000)

private func makeAccount() -> ImmichAccountRecord {
    ImmichAccountRecord(id: account, serverURL: "https://immich.example", userID: "u1", displayName: "Alex")
}

private func asset(
    _ id: String,
    localPath: String? = nil,
    dateTimeOriginal: Date? = nil,
    timeZone: String? = nil,
    trashed: Bool = false,
    updatedAt: Date = epoch,
    accountID: String = account
) -> ImmichAssetRecord {
    ImmichAssetRecord(
        assetID: id, accountID: accountID, ownerID: "owner-1",
        originalPath: "/usr/src/app/upload/owner-1/\(id).jpg", localPath: localPath,
        type: "IMAGE", isTrashed: trashed, rating: 4,
        width: 6000, height: 4000, make: "SONY", model: "ILCE-7M4", lensModel: "FE 35mm",
        timeZone: timeZone, dateTimeOriginal: dateTimeOriginal,
        iso: 400, fNumber: 2.8, exposureTimeSeconds: 0.004, focalLengthMM: 35,
        fileCreatedAt: epoch.addingTimeInterval(-86_400), fileModifiedAt: epoch, updatedAt: updatedAt
    )
}

private func album(_ id: String, name: String = "Trip", count: Int = 0) -> ImmichAlbumRecord {
    ImmichAlbumRecord(
        id: id, accountID: account, name: name, ownerUserID: "u1", ownerName: "Alex",
        role: "owner", isShared: false, assetCount: count, updatedAt: epoch
    )
}

// MARK: - Migration

@Test func v5AppliesOnAV4DatabaseAndDefaultsExistingMetadataToScanned() async throws {
    let queue = try DatabaseQueue()
    let migrator = LibrarySchema.migrator()
    try migrator.migrate(queue, upTo: "v4.notes")

    try await queue.write { db in
        try db.execute(sql: "INSERT INTO volume (id, mount_point, name, is_local, supports_persistent_ids, first_seen_at, last_seen_at) VALUES ('v', '/', 'V', 1, 1, 0, 0)")
        try db.execute(sql: "INSERT INTO root (id, volume_id, path, added_at) VALUES ('11111111-1111-1111-1111-111111111111', 'v', '/r', 0)")
        try db.execute(sql: """
            INSERT INTO file (id, root_id, relative_path, filename, filename_lower, file_extension, kind,
                              volume_id, size, first_seen_at, last_seen_at)
            VALUES ('22222222-2222-2222-2222-222222222222', '11111111-1111-1111-1111-111111111111',
                    'a.jpg', 'a.jpg', 'a.jpg', 'jpg', 'photo', 'v', 10, 0, 0)
            """)
        try db.execute(sql: """
            INSERT INTO file_metadata (file_id, source_size, extracted_at)
            VALUES ('22222222-2222-2222-2222-222222222222', 10, 0)
            """)
    }
    try migrator.migrate(queue, upTo: "v5.immich-mirror")

    let origin = try await queue.read { db in
        try Int.fetchOne(db, sql: "SELECT origin FROM file_metadata")
    }
    #expect(origin == 0)
    let tables = try await queue.read { db in
        try String.fetchAll(db, sql: "SELECT name FROM sqlite_master WHERE name LIKE 'immich_%' AND type = 'table'")
    }
    #expect(Set(tables) == [
        "immich_account", "immich_path_mapping", "immich_library",
        "immich_asset", "immich_album", "immich_album_asset",
    ])
}

@Test func v6ClassifiesExistingMappings() async throws {
    let queue = try DatabaseQueue()
    let migrator = LibrarySchema.migrator()
    try migrator.migrate(queue, upTo: "v5.immich-mirror")
    try await queue.write { db in
        try db.execute(sql: """
            INSERT INTO immich_account (id, server_url, user_id, display_name) VALUES ('acc', 'https://x', 'u1', 'M')
            """)
        // The old shape: the upload folder mapped on both sides.
        try db.execute(sql: """
            INSERT INTO immich_path_mapping (account_id, server_prefix, local_prefix)
            VALUES ('acc', '/data/upload', '/Volumes/share/immich/upload')
            """)
        try db.execute(sql: """
            INSERT INTO immich_path_mapping (account_id, server_prefix, local_prefix, library_id)
            VALUES ('acc', '/mnt/photos', '/Volumes/share/Photos', 'lib-1')
            """)
        try db.execute(sql: """
            INSERT INTO immich_path_mapping (account_id, server_prefix, local_prefix)
            VALUES ('acc', '/srv/other', '/Volumes/other')
            """)
    }
    try migrator.migrate(queue)

    let rows = try await queue.read { db in
        try Row.fetchAll(db, sql: "SELECT server_prefix, local_prefix, kind FROM immich_path_mapping ORDER BY server_prefix")
            .map { "\($0["server_prefix"] as String) -> \($0["local_prefix"] as String) [\($0["kind"] as String)]" }
    }
    #expect(rows == [
        "/data -> /Volumes/share/immich [mediaRoot]",
        "/mnt/photos -> /Volumes/share/Photos [external]",
        "/srv/other -> /Volumes/other [external]",
    ])
}

// MARK: - Linking

@Test func linkMatchesExactlyRootPathPlusRelativePath() async throws {
    try await withLibrary { library in
        let hit = observedFile(root: library.rootA, volume: library.local, path: "2024/IMG_1.JPG", inode: 1)
        let other = observedFile(root: library.rootA, volume: library.local, path: "2024/IMG_2.JPG", inode: 2)
        let ids = try await library.matcher.resolve([hit, other]).compactMap(\.fileID)
        #expect(ids.count == 2)

        try await library.database.upsertImmichAccount(makeAccount())
        try await library.database.upsertImmichAssets([
            asset("a-hit", localPath: "\(rootAPath)/2024/IMG_1.JPG"),
            asset("a-near", localPath: "\(rootAPath)/2024/IMG_1.JPG.xmp"),
            asset("a-other-root", localPath: "/Users/example/Trip/CamB/2024/IMG_2.JPG"),
            asset("a-unmapped", localPath: nil),
        ])

        let linked = try await library.database.linkImmichAssets()
        #expect(linked == 1)
        let again = try await library.database.linkImmichAssets()
        #expect(again == 0, "already-linked assets are not touched")

        let rows = try await library.database.pool.read { db in
            try ImmichAssetRecord.fetchAll(db)
        }
        let byID = Dictionary(uniqueKeysWithValues: rows.map { ($0.assetID, $0) })
        #expect(byID["a-hit"]?.fileID == ids[0])
        #expect(byID["a-near"]?.fileID == nil)
        #expect(byID["a-other-root"]?.fileID == nil)
        #expect(byID["a-unmapped"]?.fileID == nil)

        let locator = try await library.database.immichPreviewLocator(for: ids[0])
        #expect(locator?.assetID == "a-hit")
        #expect(locator?.ownerID == "owner-1")
        #expect(locator?.accountID == account)
        #expect(try await library.database.immichPreviewLocator(for: ids[1]) == nil)
    }
}

@Test func upsertKeepsTheLinkUnlessTheLocalPathChanged() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_1.JPG", inode: 1)
        let id = try #require(try await library.matcher.resolve([file])[0].fileID)
        try await library.database.upsertImmichAccount(makeAccount())
        let path = "\(rootAPath)/IMG_1.JPG"
        try await library.database.upsertImmichAssets([asset("a1", localPath: path)])
        try await library.database.linkImmichAssets()

        // A delta sync re-sends the asset with the same path: link survives.
        try await library.database.upsertImmichAssets([asset("a1", localPath: path, updatedAt: epoch.addingTimeInterval(60))])
        #expect(try await library.database.immichPreviewLocator(for: id)?.assetID == "a1")

        // The mapping changed: the old link no longer describes this file.
        try await library.database.upsertImmichAssets([asset("a1", localPath: "/elsewhere/IMG_1.JPG")])
        #expect(try await library.database.immichPreviewLocator(for: id) == nil)
    }
}

@Test func immichAssetIDsResolvesASelectionInBulkForOneAccount() async throws {
    try await withLibrary { library in
        let one = observedFile(root: library.rootA, volume: library.local, path: "IMG_1.JPG", inode: 1)
        let two = observedFile(root: library.rootA, volume: library.local, path: "IMG_2.JPG", inode: 2)
        let ids = try await library.matcher.resolve([one, two]).compactMap(\.fileID)
        #expect(ids.count == 2)

        try await library.database.upsertImmichAccount(makeAccount())
        try await library.database.upsertImmichAssets([
            asset("a-old", localPath: "\(rootAPath)/IMG_1.JPG", updatedAt: epoch),
            asset("a-new", localPath: "\(rootAPath)/IMG_1.JPG", updatedAt: epoch.addingTimeInterval(60)),
        ])
        try await library.database.linkImmichAssets()

        let resolved = try await library.database.immichAssetIDs(for: ids, accountID: account)
        #expect(resolved[ids[0]] == "a-new", "of two mirrored assets claiming one file, the most recently updated wins")
        #expect(resolved[ids[1]] == nil, "a file with no mirrored asset is absent, not an error")
        #expect(try await library.database.immichAssetIDs(for: [], accountID: account) == [:])

        // Another account's asset never answers for this account.
        try await library.database.upsertImmichAccount(
            ImmichAccountRecord(id: "acct-2", serverURL: "https://immich.example", userID: "u1", displayName: "Alex"))
        try await library.database.upsertImmichAssets([
            asset("a-foreign", localPath: "\(rootAPath)/IMG_2.JPG", accountID: "acct-2")
        ])
        try await library.database.linkImmichAssets()
        #expect(try await library.database.immichAssetIDs(for: [ids[1]], accountID: account) == [:])
        #expect(try await library.database.immichAssetIDs(for: [ids[1]], accountID: "acct-2")[ids[1]] == "a-foreign")
    }
}

// MARK: - Metadata mapping

@Test func immichMetadataUsesExifOriginalWithTheZoneOffset() async throws {
    try await withLibrary { library in
        try await library.database.upsertImmichAccount(makeAccount())
        let taken = Date(timeIntervalSince1970: 1_690_000_000)
        try await library.database.upsertImmichAssets([
            asset("a-utc2", localPath: "/p/utc2.jpg", dateTimeOriginal: taken, timeZone: "UTC+2"),
            asset("a-neg", localPath: "/p/neg.jpg", dateTimeOriginal: taken, timeZone: "UTC-03:30"),
            asset("a-iana", localPath: "/p/iana.jpg", dateTimeOriginal: taken, timeZone: "Europe/Berlin"),
            asset("a-nozone", localPath: "/p/nozone.jpg", dateTimeOriginal: taken, timeZone: nil),
            asset("a-nodate", localPath: "/p/nodate.jpg", dateTimeOriginal: nil),
        ])

        let result = try await library.database.immichMetadata(
            forLocalPaths: ["/p/utc2.jpg", "/p/neg.jpg", "/p/iana.jpg", "/p/nozone.jpg", "/p/nodate.jpg", "/p/missing.jpg"]
        )
        #expect(result.count == 5)
        #expect(result["/p/utc2.jpg"]?.captureDate == CaptureDate(date: taken, source: .exifOriginal, utcOffsetSeconds: 7200))
        #expect(result["/p/neg.jpg"]?.captureDate?.utcOffsetSeconds == -(3 * 3600 + 30 * 60))
        // 2023-07-22 is summer time in Berlin.
        #expect(result["/p/iana.jpg"]?.captureDate?.utcOffsetSeconds == 7200)
        #expect(result["/p/nozone.jpg"]?.captureDate == CaptureDate(date: taken, source: .exifOriginal, utcOffsetSeconds: nil))

        let fallback = try #require(result["/p/nodate.jpg"])
        #expect(fallback.captureDate == CaptureDate(date: epoch.addingTimeInterval(-86_400), source: .containerMetadata))

        let sample = try #require(result["/p/utc2.jpg"])
        #expect(sample.cameraMake == "SONY")
        #expect(sample.cameraModel == "ILCE-7M4")
        #expect(sample.pixelWidth == 6000)
        #expect(sample.iso == 400)
        #expect(sample.externalRating == 4)
    }
}

// MARK: - Origin precedence

@Test func immichNeverReplacesAValidScannedRow() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_1.JPG", size: 5_000, inode: 1)
        let id = try #require(try await library.matcher.resolve([file])[0].fileID)

        var scanned = FileMetadata()
        scanned.cameraModel = "Scanned"
        try await library.database.storeMetadata(scanned, for: id)

        var mirrored = FileMetadata()
        mirrored.cameraModel = "Immich"
        try await library.database.storeMetadata([(id, mirrored)], origin: .immich)

        let stored = try await library.database.metadata(for: [id])[id]
        #expect(stored?.cameraModel == "Scanned")
    }
}

@Test func immichRowFillsAGapAndIsAValidRowThatSkipsPassB() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_1.JPG", size: 5_000, inode: 1)
        let id = try #require(try await library.matcher.resolve([file])[0].fileID)
        #expect(try await library.database.filesNeedingMetadata(among: [id]).contains(id))

        var mirrored = FileMetadata()
        mirrored.cameraModel = "Immich"
        try await library.database.storeMetadata([(id, mirrored)], origin: .immich)

        #expect(try await library.database.metadata(for: [id])[id]?.cameraModel == "Immich")
        #expect(try await library.database.filesNeedingMetadata(among: [id]).isEmpty)

        // A later real scan is better evidence and replaces it.
        var scanned = FileMetadata()
        scanned.cameraModel = "Scanned"
        try await library.database.storeMetadata(scanned, for: id)
        #expect(try await library.database.metadata(for: [id])[id]?.cameraModel == "Scanned")
        let origin = try await library.database.pool.read { db in
            try Int.fetchOne(
                db,
                sql: "SELECT origin FROM file_metadata WHERE file_key = (SELECT key FROM file WHERE id = ?)",
                arguments: [id]
            )
        }
        #expect(origin == 0)
    }
}

@Test func immichReplacesAStaleScannedRow() async throws {
    try await withLibrary { library in
        let before = observedFile(root: library.rootA, volume: library.local, path: "IMG_1.JPG", size: 5_000, inode: 1)
        let id = try #require(try await library.matcher.resolve([before])[0].fileID)
        var scanned = FileMetadata()
        scanned.cameraModel = "Scanned"
        try await library.database.storeMetadata(scanned, for: id)

        // The file changed: the scanned row now describes superseded content.
        let after = observedFile(root: library.rootA, volume: library.local, path: "IMG_1.JPG", size: 6_000, inode: 1)
        _ = try await library.matcher.resolve([after])
        #expect(try await library.database.metadata(for: [id])[id] == nil)

        var mirrored = FileMetadata()
        mirrored.cameraModel = "Immich"
        try await library.database.storeMetadata([(id, mirrored)], origin: .immich)
        #expect(try await library.database.metadata(for: [id])[id]?.cameraModel == "Immich")
    }
}

// MARK: - Albums

@Test func albumMembershipReplacesAndOnlyLinkedAssetsResolveToFiles() async throws {
    try await withLibrary { library in
        let one = observedFile(root: library.rootA, volume: library.local, path: "1.JPG", inode: 1)
        let two = observedFile(root: library.rootA, volume: library.local, path: "2.JPG", inode: 2)
        let ids = try await library.matcher.resolve([one, two]).compactMap(\.fileID)

        try await library.database.upsertImmichAccount(makeAccount())
        try await library.database.upsertImmichAssets([
            asset("a1", localPath: "\(rootAPath)/1.JPG"),
            asset("a2", localPath: "\(rootAPath)/2.JPG"),
            asset("a3", localPath: "/not/on/this/mac/3.JPG"),
            asset("a4", localPath: "\(rootAPath)/4-trashed.JPG", trashed: true),
        ])
        try await library.database.linkImmichAssets()
        try await library.database.upsertImmichAlbums([album("alb", count: 5)], accountID: account)

        try await library.database.replaceImmichAlbumMembership(albumID: "alb", assetIDs: ["a1", "a3", "a4", "a-unsynced"])
        #expect(try await library.database.fileIDs(inImmichAlbum: "alb") == [ids[0]])
        // a4 is trashed and hidden; a-unsynced counts because it is a member we have not mirrored yet.
        let counts = try await library.database.immichLinkedCount(inAlbum: "alb")
        #expect(counts.linked == 1)
        #expect(counts.total == 3)

        try await library.database.replaceImmichAlbumMembership(albumID: "alb", assetIDs: ["a2"])
        #expect(try await library.database.fileIDs(inImmichAlbum: "alb") == [ids[1]])
        #expect(try await library.database.immichLinkedCount(inAlbum: "alb") == (1, 1))
    }
}

@Test func upsertingAlbumsDropsTheOnesNoLongerListed() async throws {
    try await withLibrary { library in
        try await library.database.upsertImmichAccount(makeAccount())
        try await library.database.upsertImmichAlbums([album("keep", name: "Keep"), album("gone", name: "Gone")], accountID: account)
        try await library.database.replaceImmichAlbumMembership(albumID: "gone", assetIDs: ["a1"])

        try await library.database.upsertImmichAlbums([album("keep", name: "Kept")], accountID: account)

        let albums = try await library.database.immichAlbums(accountID: account)
        #expect(albums.map(\.id) == ["keep"])
        #expect(albums.first?.name == "Kept")
        #expect(try await library.database.immichLinkedCount(inAlbum: "gone") == (0, 0), "membership goes with the album")
    }
}

@Test func pathMappingsAreReplacedAsASet() async throws {
    try await withLibrary { library in
        try await library.database.upsertImmichAccount(makeAccount())
        try await library.database.replaceImmichPathMappings(accountID: account, [
            ImmichPathMappingRecord(accountID: account, serverPrefix: "/usr/src/app/upload", localPrefix: "/Volumes/immich/upload"),
            ImmichPathMappingRecord(accountID: account, serverPrefix: "/mnt/photos", localPrefix: "/Volumes/photos", libraryID: "lib1"),
        ])
        try await library.database.replaceImmichPathMappings(accountID: account, [
            ImmichPathMappingRecord(accountID: account, serverPrefix: "/mnt/photos", localPrefix: "/Volumes/photos2"),
        ])
        let mappings = try await library.database.immichPathMappings(accountID: account)
        #expect(mappings.count == 1)
        #expect(mappings.first?.localPrefix == "/Volumes/photos2")
    }
}

// MARK: - Query plans

@Test func sidebarAlbumQueriesAreIndexDriven() async throws {
    try await withLibrary { library in
        let queries = [
            ("fileIDs", LibraryDatabase.fileIDsInAlbumSQL),
            ("linkedCount", LibraryDatabase.linkedCountSQL),
        ]
        for (name, sql) in queries {
            let plan = try await library.database.pool.read { db in
                try Row.fetchAll(db, sql: "EXPLAIN QUERY PLAN " + sql, arguments: ["album"])
                    .compactMap { $0["detail"] as String? }
            }
            #expect(!plan.isEmpty)
            for step in plan {
                // A bare "SCAN immich_asset" / "SCAN immich_album_asset" would
                // be a table walk per sidebar click.
                let scansTable = step.hasPrefix("SCAN") && !step.contains("USING")
                #expect(!scansTable, "\(name): \(step)")
            }
            // The plan names tables by their query alias: `aa` membership, `a` asset.
            #expect(plan.contains { $0.hasPrefix("SEARCH aa") && $0.contains("USING") },
                    "\(name) must seek the album's membership by key: \(plan)")
            #expect(plan.contains { $0.hasPrefix("SEARCH a ") && $0.contains("USING") },
                    "\(name) must look assets up by key: \(plan)")
        }
    }
}

// MARK: - Only what Immich shows

@Test func immichFoldersShowOnlyVisibleKnownAssets() async throws {
    try await withLibrary { library in
        let names = ["timeline", "archived", "locked", "trashed", "hidden", "unknown"]
        let files = names.enumerated().map { index, name in
            observedFile(root: library.rootA, volume: library.local, path: "\(name).JPG", inode: UInt64(index + 1))
        }
        let other = observedFile(root: library.rootB, volume: library.local, path: "plain.JPG", inode: 99)
        _ = try await library.matcher.resolve(files + [other])

        try await library.database.upsertImmichAccount(makeAccount())
        func record(_ name: String, visibility: String, trashed: Bool = false) -> ImmichAssetRecord {
            var r = asset("a-\(name)", localPath: "\(rootAPath)/\(name).JPG", trashed: trashed)
            r.visibility = visibility
            r.isFavorite = name == "archived"
            return r
        }
        // "unknown" has no asset at all — what a Locked Folder file looks like
        // to a client that cannot see the Locked Folder.
        try await library.database.upsertImmichAssets([
            record("timeline", visibility: "timeline"),
            record("archived", visibility: "archive"),
            record("locked", visibility: "locked"),
            record("trashed", visibility: "timeline", trashed: true),
            record("hidden", visibility: "hidden"),
        ])
        try await library.database.linkImmichAssets()
        try await library.database.markImmichSource(
            ImmichSourceRecord(rootID: library.rootA, accountID: account, ownerID: "u1", kind: .mediaRoot)
        )
        // An external library is exempt: one wrong mapping must not hide it.
        try await library.database.markImmichSource(
            ImmichSourceRecord(rootID: library.rootB, accountID: account, ownerID: "u1", kind: .external)
        )

        let items = try await library.database.items(GridQuery(scope: GridScope(roots: [library.rootA, library.rootB])))
        #expect(Set(items.map(\.filename)) == ["timeline.JPG", "archived.JPG", "plain.JPG"])
        let archived = try #require(items.first { $0.filename == "archived.JPG" })
        #expect(archived.isImmichArchived)
        #expect(archived.isImmichFavorite)
        #expect(items.first { $0.filename == "plain.JPG" }?.immichVisibility == nil)

        // Badges agree with the grid.
        let counts = try await library.database.counts(for: GridQuery(scope: GridScope(roots: [library.rootA, library.rootB])))
        #expect(counts.byRoot[library.rootA] == 2)
        #expect(counts.byRoot[library.rootB] == 1)
    }
}

// MARK: - Unmapped

@Test func unmappedFoldersCountOnlyVisibleAssetsWithNoLocalPath() async throws {
    try await withLibrary { library in
        try await library.database.upsertImmichAccount(makeAccount())
        try await library.database.upsertImmichAssets([
            asset("a", localPath: "\(rootAPath)/a.jpg"),
            asset("b"),
            asset("c"),
            asset("d", trashed: true),
        ])
        let unmapped = try await library.database.immichUnmappedFolders(accountID: account)
        // b and c share the owner's upload folder; a is mapped, d is in the trash.
        #expect(unmapped.total == 2)
        #expect(unmapped.folders.map(\.path) == ["/usr/src/app/upload/owner-1"])
        #expect(unmapped.folders.first?.count == 2)
    }
}

@Test func unlinkedLocalPathsListOnlyWhatNoScannedFileHasClaimed() async throws {
    try await withLibrary { library in
        try await library.database.upsertImmichAccount(makeAccount())
        try await library.database.upsertImmichAssets([
            asset("old", localPath: "/Volumes/NAS/old.jpg", dateTimeOriginal: epoch),
            asset("new", localPath: "/Volumes/NAS/new.jpg", dateTimeOriginal: epoch.addingTimeInterval(60)),
            asset("server-only"),
            asset("binned", localPath: "/Volumes/NAS/binned.jpg", trashed: true),
        ])
        try await library.database.upsertImmichAlbums([album("trip")], accountID: account)
        try await library.database.replaceImmichAlbumMembership(
            albumID: "trip", assetIDs: ["old", "new", "server-only", "binned"]
        )
        let paths = try await library.database.unlinkedLocalPaths(inImmichAlbum: "trip")
        // Newest first; no path, no entry; the trash is not an album member.
        #expect(paths == ["/Volumes/NAS/new.jpg", "/Volumes/NAS/old.jpg"])
    }
}

@Test func linkingByFileIDTouchesOnlyThoseFiles() async throws {
    try await withLibrary { library in
        let first = observedFile(root: library.rootA, volume: library.local, path: "2024/IMG_1.JPG", inode: 1)
        let second = observedFile(root: library.rootA, volume: library.local, path: "2024/IMG_2.JPG", inode: 2)
        let ids = try await library.matcher.resolve([first, second]).compactMap(\.fileID)
        try await library.database.upsertImmichAccount(makeAccount())
        try await library.database.upsertImmichAssets([
            asset("a1", localPath: "\(rootAPath)/2024/IMG_1.JPG"),
            asset("a2", localPath: "\(rootAPath)/2024/IMG_2.JPG"),
        ])

        #expect(try await library.database.linkImmichAssets(fileIDs: [ids[0]]) == 1)
        #expect(try await library.database.linkImmichAssets(fileIDs: [ids[0]]) == 0)
        let rows = try await library.database.pool.read { db in try ImmichAssetRecord.fetchAll(db) }
        let byID = Dictionary(uniqueKeysWithValues: rows.map { ($0.assetID, $0) })
        #expect(byID["a1"]?.fileID == ids[0])
        #expect(byID["a2"]?.fileID == nil, "the other file waits for the whole-table pass")
    }
}

// MARK: - Removing the account

@Test func deletingTheAccountEmptiesItsMirrorAndKeepsWhatDescribesFiles() async throws {
    try await withLibrary { library in
        let db = library.database
        let names = ["timeline", "locked"]
        let files = names.enumerated().map { index, name in
            observedFile(root: library.rootA, volume: library.local, path: "\(name).JPG", inode: UInt64(index + 1))
        }
        let ids = try await library.matcher.resolve(files).compactMap(\.fileID)
        #expect(ids.count == 2)

        // Everything the mirror holds for the account.
        try await db.upsertImmichAccount(makeAccount())
        try await db.replaceImmichPathMappings(accountID: account, [
            ImmichPathMappingRecord(accountID: account, serverPrefix: "/usr/src/app/upload", localPrefix: rootAPath),
        ])
        try await db.pool.write { db in
            try db.execute(sql: """
                INSERT INTO immich_library (id, account_id, owner_id, name, import_paths_json, refreshed_at)
                VALUES ('lib1', ?, 'u1', 'Archive', '["/mnt/photos"]', 0)
                """, arguments: [account])
        }
        // "locked" has no asset: the media-root rule hides it while the
        // account exists.
        try await db.upsertImmichAssets([asset("a-timeline", localPath: "\(rootAPath)/timeline.JPG")])
        try await db.linkImmichAssets()
        try await db.upsertImmichAlbums([album("al1")], accountID: account)
        try await db.replaceImmichAlbumMembership(albumID: "al1", assetIDs: ["a-timeline"])
        try await db.markImmichSource(
            ImmichSourceRecord(rootID: library.rootA, accountID: account, ownerID: "u1", kind: .mediaRoot))
        var mirrored = FileMetadata()
        mirrored.cameraModel = "From Immich"
        try await db.storeMetadata([(ids[0], mirrored)], origin: .immich)
        try await db.upsertPublishedRender(PublishedRenderRecord(
            path: "/edits/1.heic", accountID: account, fileID: ids[0], copyID: nil,
            recipeHash: "h1", format: "heic", writtenAt: epoch))

        // A second account's rows are not this removal's business.
        try await db.upsertImmichAccount(
            ImmichAccountRecord(id: "acct-2", serverURL: "https://other.example", userID: "u2", displayName: "Other"))
        try await db.upsertImmichAssets([asset("b-1", accountID: "acct-2")])

        let scope = GridQuery(scope: GridScope(roots: [library.rootA]))
        #expect(try await db.items(scope).map(\.filename) == ["timeline.JPG"])

        try await db.deleteImmichAccount(id: account)

        let leftover = try await db.pool.read { db in
            var counts: [String: Int] = [:]
            for table in ["immich_account", "immich_path_mapping", "immich_library", "immich_asset",
                          "immich_album", "immich_source"] {
                counts[table] = try Int.fetchOne(
                    db, sql: "SELECT count(*) FROM \(table) WHERE \(table == "immich_account" ? "id" : "account_id") = ?",
                    arguments: [account])
            }
            // Membership has no account column; its albums were all this account's.
            counts["immich_album_asset"] = try Int.fetchOne(db, sql: "SELECT count(*) FROM immich_album_asset")
            return counts
        }
        #expect(leftover.values.allSatisfy { $0 == 0 }, "\(leftover)")
        #expect(try await db.immichAccounts().map(\.id) == ["acct-2"])
        let otherAssets = try await db.pool.read { db in
            try Int.fetchOne(db, sql: "SELECT count(*) FROM immich_asset WHERE account_id = 'acct-2'")
        }
        #expect(otherAssets == 1)

        // What describes files on this Mac stays, and stays current to the scanner.
        #expect(try await db.metadata(for: [ids[0]])[ids[0]]?.cameraModel == "From Immich")
        #expect(try await db.filesNeedingMetadata(among: [ids[0]]).isEmpty)
        #expect(try await db.publishedRenders(accountID: account).count == 1)

        // The media-root rule no longer applies: the file Immich did not know
        // is an ordinary file now.
        #expect(Set(try await db.items(scope).map(\.filename)) == ["timeline.JPG", "locked.JPG"])
    }
}
