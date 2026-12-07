import Foundation
import GRDB
import Testing
@testable import MirumeDB

// The Bin's data layer: the trash the mirror already holds, answered locally.

private let account = "acct-1"
private let rootAPath = "/Users/example/Trip/CamA"
private let rootBPath = "/Users/example/Trip/CamB"

private func makeAccount() -> ImmichAccountRecord {
    ImmichAccountRecord(id: account, serverURL: "https://immich.example", userID: "u1", displayName: "Alex")
}

private func asset(
    _ id: String,
    localPath: String? = nil,
    trashed: Bool = false,
    ownerID: String = "u1",
    accountID: String = account,
    updatedAt: Date = Date(timeIntervalSince1970: 1_700_000_000)
) -> ImmichAssetRecord {
    ImmichAssetRecord(
        assetID: id, accountID: accountID, ownerID: ownerID,
        originalPath: "/usr/src/app/upload/\(ownerID)/\(id).jpg", localPath: localPath,
        type: "IMAGE", isTrashed: trashed, isFavorite: false,
        width: 6000, height: 4000,
        fileCreatedAt: Date(timeIntervalSince1970: 1_700_000_000),
        fileModifiedAt: Date(timeIntervalSince1970: 1_700_000_000),
        updatedAt: updatedAt
    )
}

// MARK: - Resolution and counts

@Test func binResolutionListsExactlyTheOwnTrashedLinkedAssets() async throws {
    try await withLibrary { library in
        let binned = observedFile(root: library.rootA, volume: library.local, path: "IMG_1.JPG", inode: 1)
        let kept = observedFile(root: library.rootA, volume: library.local, path: "IMG_2.JPG", inode: 2)
        let ids = try await library.matcher.resolve([binned, kept]).compactMap(\.fileID)
        try await library.database.upsertImmichAccount(makeAccount())
        try await library.database.upsertImmichAccount(
            ImmichAccountRecord(id: "acct-2", serverURL: "https://immich.example", userID: "u2", displayName: "Other")
        )
        try await library.database.upsertImmichAssets([
            asset("a-binned", localPath: "\(rootAPath)/IMG_1.JPG", trashed: true),
            asset("a-kept", localPath: "\(rootAPath)/IMG_2.JPG"),
            // Trash on a path nothing is scanned at yet: counted, not listed.
            asset("a-unlinked", localPath: "/Volumes/NAS/shots/x.JPG", trashed: true),
            // A partner's trash is not this account's to restore.
            asset("a-partner", localPath: "\(rootAPath)/IMG_3.JPG", trashed: true, ownerID: "partner-1"),
            // Another account owns its own bin.
            asset("a-other", localPath: "\(rootAPath)/IMG_1.JPG", trashed: true, accountID: "acct-2"),
        ])
        try await library.database.linkImmichAssets()

        let members = try await library.database.fileIDs(inImmichBin: account, userID: "u1")
        #expect(members == Set([ids[0]]))

        let count = try await library.database.immichBinCount(accountID: account, userID: "u1")
        #expect(count == (linked: 1, total: 2), "the unlinked trashed asset is counted but not resolved")
    }
}

// MARK: - The visibility gate

@Test func binScopeShowsTrashedThatEveryOtherScopeHides() async throws {
    try await withLibrary { library in
        let names = ["binned", "timeline"]
        let files = names.enumerated().map { index, name in
            observedFile(root: library.rootA, volume: library.local, path: "\(name).JPG", inode: UInt64(index + 1))
        }
        let external = ["ext-binned", "ext-plain", "ext-rested"].enumerated().map { index, name in
            observedFile(root: library.rootB, volume: library.local, path: "\(name).JPG", inode: UInt64(index + 10))
        }
        _ = try await library.matcher.resolve(files + external)

        try await library.database.upsertImmichAccount(makeAccount())
        func record(_ name: String, trashed: Bool) -> ImmichAssetRecord {
            asset("a-\(name)", localPath: "\(rootAPath)/\(name).JPG", trashed: trashed)
        }
        func externalRecord(_ name: String, trashed: Bool) -> ImmichAssetRecord {
            asset("a-\(name)", localPath: "\(rootBPath)/\(name).JPG", trashed: trashed)
        }
        try await library.database.upsertImmichAssets([
            record("binned", trashed: true),
            record("timeline", trashed: false),
            externalRecord("ext-binned", trashed: true),
            externalRecord("ext-rested", trashed: false),
            // ext-plain has no mirror row at all: unknown, still shown.
        ])
        try await library.database.linkImmichAssets()
        try await library.database.markImmichSource(
            ImmichSourceRecord(rootID: library.rootA, accountID: account, ownerID: "u1", kind: .mediaRoot)
        )
        try await library.database.markImmichSource(
            ImmichSourceRecord(rootID: library.rootB, accountID: account, ownerID: "u1", kind: .external)
        )

        let normal = GridQuery(scope: GridScope(roots: [library.rootA, library.rootB]))
        let normalItems = try await library.database.items(normal)
        #expect(Set(normalItems.map(\.filename)) == ["timeline.JPG", "ext-plain.JPG", "ext-rested.JPG"])

        // The bin selects exactly its members; unknown external files are
        // members of nothing and stay out.
        let bins = try await library.database.fileIDs(inImmichBin: account, userID: "u1")
        let binQuery = GridQuery(scope: GridScope(
            collectionMembers: bins,
            immichBin: ImmichBinScope(accountID: account, userID: "u1")
        ))
        let binItems = try await library.database.items(binQuery)
        #expect(Set(binItems.map(\.filename)) == ["binned.JPG", "ext-binned.JPG"],
                "own trashed shows in the bin regardless of root kind")
    }
}

@Test func binIsASelectionNotTheUniverse() async throws {
    try await withLibrary { library in
        let binned = observedFile(root: library.rootA, volume: library.local, path: "binned.JPG", inode: 1)
        let kept = observedFile(root: library.rootA, volume: library.local, path: "kept.JPG", inode: 2)
        _ = try await library.matcher.resolve([binned, kept])
        try await library.database.upsertImmichAccount(makeAccount())
        try await library.database.upsertImmichAssets([
            asset("a-binned", localPath: "\(rootAPath)/binned.JPG", trashed: true),
            asset("a-kept", localPath: "\(rootAPath)/kept.JPG"),
        ])
        try await library.database.linkImmichAssets()
        try await library.database.markImmichSource(
            ImmichSourceRecord(rootID: library.rootA, accountID: account, ownerID: "u1", kind: .mediaRoot)
        )

        let bins = try await library.database.fileIDs(inImmichBin: account, userID: "u1")
        let binQuery = GridQuery(scope: GridScope(
            projectMembership: nil,
            collectionMembers: bins,
            immichBin: ImmichBinScope(accountID: account, userID: "u1")
        ))

        let counts = try await library.database.counts(for: binQuery)
        // The bin itself is two … well, one member and its badge count; the
        // All Media row is the library, trash hidden, as for any collection.
        #expect(counts.total == 1)
        #expect(counts.unscoped == 1, "All Media keeps meaning the library: bin arm dropped with .collections")
        #expect(counts.byRoot[library.rootA] == 1)
    }
}

@Test func restoreReturnsTheFileToEveryScope() async throws {
    try await withLibrary { library in
        let binned = observedFile(root: library.rootA, volume: library.local, path: "binned.JPG", inode: 1)
        _ = try await library.matcher.resolve([binned])
        try await library.database.upsertImmichAccount(makeAccount())
        try await library.database.upsertImmichAssets([
            asset("a-binned", localPath: "\(rootAPath)/binned.JPG", trashed: true)
        ])
        try await library.database.linkImmichAssets()
        try await library.database.markImmichSource(
            ImmichSourceRecord(rootID: library.rootA, accountID: account, ownerID: "u1", kind: .mediaRoot)
        )

        // What one delta that saw the restore deliver is one upsert.
        var restored = asset("a-binned", localPath: "\(rootAPath)/binned.JPG")
        restored.updatedAt = Date(timeIntervalSince1970: 1_700_000_100)
        try await library.database.upsertImmichAssets([restored])

        let normal = try await library.database.items(GridQuery(scope: GridScope(roots: [library.rootA])))
        #expect(normal.map(\.filename) == ["binned.JPG"], "the gate flips back on is_trashed = 0")
        let bin = try await library.database.items(GridQuery(
            scope: GridScope(
                roots: [library.rootA],
                collectionMembers: try await library.database.fileIDs(inImmichBin: account, userID: "u1"),
                immichBin: ImmichBinScope(accountID: account, userID: "u1")
            )
        ))
        #expect(bin.isEmpty)
        #expect(try await library.database.immichBinCount(accountID: account, userID: "u1") == (0, 0))
    }
}

// MARK: - Command convergence

@Test func localTrashFlipConvergesTheMirrorWithoutTouchingServerFacts() async throws {
    try await withLibrary { library in
        let first = observedFile(root: library.rootA, volume: library.local, path: "one.JPG", inode: 1)
        let second = observedFile(root: library.rootA, volume: library.local, path: "two.JPG", inode: 2)
        let ids = try await library.matcher.resolve([first, second]).compactMap(\.fileID)
        try await library.database.upsertImmichAccount(makeAccount())
        try await library.database.upsertImmichAssets([
            asset("a-one", localPath: "\(rootAPath)/one.JPG"),
            asset("a-two", localPath: "\(rootAPath)/two.JPG"),
            asset("a-already", localPath: "\(rootAPath)/already.JPG", trashed: true),
            asset("a-partner", localPath: "\(rootAPath)/partner.JPG", trashed: true, ownerID: "partner-1"),
        ])
        try await library.database.linkImmichAssets()
        try await library.database.markImmichSource(
            ImmichSourceRecord(rootID: library.rootA, accountID: account, ownerID: "u1", kind: .mediaRoot)
        )

        // Trash the selection: only the rows that actually move are counted.
        let flipped = try await library.database.setImmichAssetsTrashed(
            ["a-one", "a-two", "a-already", "a-unknown"], accountID: account, trashed: true
        )
        #expect(flipped == 2, "the already-trashed row and the unknown id are not flips")

        var bin = try await library.database.fileIDs(inImmichBin: account, userID: "u1")
        #expect(bin == Set([ids[0], ids[1]]))
        var rows = try await library.database.pool.read { db in
            try ImmichAssetRecord.fetchAll(db, sql: "SELECT * FROM immich_asset ORDER BY asset_id")
        }
        let before = Dictionary(uniqueKeysWithValues: rows.map { ($0.assetID, $0.updatedAt) })
        // The link survives the flip, and the server's stamp is untouched.
        #expect(try await library.database.immichPreviewLocator(for: ids[0])?.assetID == "a-one")
        #expect(before["a-one"] == Date(timeIntervalSince1970: 1_700_000_000))
        #expect(rows.first { $0.assetID == "a-partner" }?.isTrashed == true, "the partner's row is not this command's to move")

        // Restore: the same shape runs backwards, out of every scope.
        let unflipped = try await library.database.setImmichAssetsTrashed(
            ["a-one", "a-unknown"], accountID: account, trashed: false
        )
        #expect(unflipped == 1)
        bin = try await library.database.fileIDs(inImmichBin: account, userID: "u1")
        #expect(bin == Set([ids[1]]))
        #expect(try await library.database.items(
            GridQuery(scope: GridScope(roots: [library.rootA]))
        ).map(\.filename) == ["one.JPG"], "back in its folder scope the moment the mirror flips")

        // Repeating a converged command costs zero rows.
        #expect(
            try await library.database.setImmichAssetsTrashed(
                ["a-two"], accountID: account, trashed: true
            ) == 0,
            "a-two is already in the bin: a no-op counts as none"
        )
    }
}

@Test func ownAssetIDsResolvesOnlyTheAccountAndOwner() async throws {
    try await withLibrary { library in
        let one = observedFile(root: library.rootA, volume: library.local, path: "one.JPG", inode: 1)
        let two = observedFile(root: library.rootA, volume: library.local, path: "two.JPG", inode: 2)
        let ids = try await library.matcher.resolve([one, two]).compactMap(\.fileID)
        try await library.database.upsertImmichAccount(makeAccount())
        try await library.database.upsertImmichAssets([
            asset("a-own", localPath: "\(rootAPath)/one.JPG"),
            asset("a-owned-elsewhere", localPath: "\(rootAPath)/one.JPG", ownerID: "partner-1",
                  updatedAt: Date(timeIntervalSince1970: 1_700_000_060)),
            asset("a-partner-file", localPath: "\(rootAPath)/two.JPG", ownerID: "partner-1"),
        ])
        try await library.database.linkImmichAssets()

        let own = try await library.database.immichOwnAssetIDs(for: ids, accountID: account, userID: "u1")
        #expect(own == [ids[0]: "a-own"], "a partner's mirror row over the same file is not own, even when updated last")
        #expect(try await library.database.immichOwnAssetIDs(for: [], accountID: account, userID: "u1") == [:])

        let everything = try await library.database.immichAssetIDs(for: [ids[0]], accountID: account)
        #expect(everything == [ids[0]: "a-owned-elsewhere"], "the sibling answers regardless of owner: most recent wins")
    }
}

// MARK: - Query plans

@Test func binQueriesAreIndexDriven() async throws {
    try await withLibrary { library in
        let queries = [
            ("fileIDs", LibraryDatabase.fileIDsInImmichBinSQL),
            ("binCount", LibraryDatabase.immichBinCountSQL),
        ]
        for (name, sql) in queries {
            let plan = try await library.database.pool.read { db in
                try Row.fetchAll(db, sql: "EXPLAIN QUERY PLAN " + sql, arguments: [account, "u1"])
                    .compactMap { $0["detail"] as String? }
            }
            #expect(!plan.isEmpty)
            for step in plan {
                // A bare "SCAN immich_asset" would be a table walk per
                // sidebar click.
                let scansTable = step.hasPrefix("SCAN") && !step.contains("USING")
                #expect(!scansTable, "\(name): \(step)")
            }
            #expect(plan.contains { $0.hasPrefix("SEARCH a ") && $0.contains("immich_asset_on_account_trash") },
                    "\(name) must seek the trash by account and owner: \(plan)")
        }
    }
}