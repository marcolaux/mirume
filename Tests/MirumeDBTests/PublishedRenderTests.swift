import Foundation
import GRDB
import MirumeCore
import Testing
@testable import MirumeDB

private let account = "acct-1"
private let epoch = Date(timeIntervalSince1970: 1_700_000_000)

private func addFile(_ library: TestLibrary, _ path: String, inode: UInt64) async throws -> FileID {
    let file = observedFile(root: library.rootA, volume: library.local, path: path, inode: inode)
    return try #require(try await library.matcher.resolve([file])[0].fileID)
}

private func recipe(_ ev: Double) -> EditRecipe {
    var r = EditRecipe()
    r.exposure = .init()
    r.exposure?.exposure = ev
    return r
}

private func immichAsset(_ id: String, localPath: String) -> ImmichAssetRecord {
    ImmichAssetRecord(
        assetID: id, accountID: account, ownerID: "owner", originalPath: "/data/\(id).jpg", localPath: localPath,
        type: "IMAGE", isTrashed: false, rating: nil, width: 10, height: 10,
        fileCreatedAt: epoch, fileModifiedAt: epoch, updatedAt: epoch)
}

private func record(_ file: FileID, copy: VirtualCopyID? = nil, path: String, hash: String = "h1") -> PublishedRenderRecord {
    PublishedRenderRecord(path: path, accountID: account, fileID: file, copyID: copy,
                          recipeHash: hash, format: "heic", writtenAt: epoch)
}

@Test func theLedgerStoresAndRemovesRenders() async throws {
    try await withLibrary { library in
        let file = try await addFile(library, "A.RAF", inode: 1)
        let path = "/Volumes/NAS/Edits/CamA/A__edit.heic"
        try await library.database.upsertPublishedRender(record(file, path: path))

        let all = try await library.database.publishedRenders(accountID: account)
        #expect(all.count == 1)
        #expect(all[0].path == path && all[0].fileID == file && all[0].copyID == nil)
        #expect(all[0].stackState == .pending && all[0].assetID == nil)

        // The same path again updates; nothing duplicates.
        var updated = all[0]
        updated.assetID = "render-asset"
        updated.stackID = "stack-1"
        updated.stackState = .stacked
        updated.recipeHash = "h2"
        try await library.database.upsertPublishedRender(updated)
        let again = try #require(try await library.database.publishedRender(atPath: path))
        #expect(again.assetID == "render-asset" && again.stackState == .stacked && again.recipeHash == "h2")
        #expect(try await library.database.publishedRenders(accountID: account).count == 1)

        try await library.database.removePublishedRender(atPath: path)
        #expect(try await library.database.publishedRender(atPath: path) == nil)
    }
}

@Test func aVersionHasOneRenderEvenIfItsPathMoves() async throws {
    try await withLibrary { library in
        let file = try await addFile(library, "A.RAF", inode: 1)
        try await library.database.upsertPublishedRender(record(file, path: "/e/old/A__edit.heic"))
        try await library.database.upsertPublishedRender(record(file, path: "/e/new/A__edit.heic"))
        let paths = try await library.database.publishedRenders(accountID: account).map(\.path)
        #expect(paths == ["/e/new/A__edit.heic"])
    }
}

@Test func theLedgerOutlivesTheLibraryFile() async throws {
    try await withLibrary { library in
        let file = try await addFile(library, "A.RAF", inode: 1)
        try await library.database.upsertPublishedRender(record(file, path: "/e/A__edit.heic"))
        try await library.database.pool.write { db in
            try db.execute(sql: "DELETE FROM file WHERE id = ?", arguments: [file])
        }
        // Still ours, so a later cleanup may remove it and nothing else may.
        #expect(try await library.database.publishedRenders(accountID: account).count == 1)
    }
}

@Test func candidatesCarryTheOriginalsImmichAssetAndCopies() async throws {
    try await withLibrary { library in
        let file = try await addFile(library, "Day1/A.RAF", inode: 1)
        let other = try await addFile(library, "Day1/B.RAF", inode: 2)
        try await library.database.upsertImmichAccount(
            ImmichAccountRecord(id: account, serverURL: "https://immich.example", userID: "u", displayName: "M"))
        try await library.database.upsertImmichAssets([
            immichAsset("asset-A", localPath: "/Users/example/Trip/CamA/Day1/A.RAF"),
        ])
        try await library.database.linkImmichAssets()

        try await library.database.setRecipe(recipe(0.5), for: AssetID(file))
        try await library.database.setRecipe(recipe(1), for: AssetID(other))
        let copy = try #require(try await library.database.createVirtualCopy(of: AssetID(file)))
        try await library.database.setRecipe(recipe(-1), for: copy.assetID)

        let candidates = try await library.database.publishCandidates(accountID: account)
        #expect(candidates.count == 3)
        let original = try #require(candidates.first { $0.version == AssetID(file) })
        #expect(original.immichAssetID == "asset-A")
        #expect(original.copyNumber == 0)
        #expect(original.rootPath == "/Users/example/Trip/CamA" && original.relativePath == "Day1/A.RAF")
        #expect(original.recipeHash == recipe(0.5).contentHash)

        let copied = try #require(candidates.first { $0.version == copy.assetID })
        #expect(copied.immichAssetID == "asset-A" && copied.copyNumber >= 1)

        // Known to the library but not to Immich: a candidate without an asset.
        let unknown = try #require(candidates.first { $0.version == AssetID(other) })
        #expect(unknown.immichAssetID == nil)
    }
}

@Test func anIdentityRecipeIsNotACandidate() async throws {
    try await withLibrary { library in
        let file = try await addFile(library, "A.RAF", inode: 1)
        try await library.database.setRecipe(recipe(0.5), for: AssetID(file))
        try await library.database.setRecipe(nil, for: AssetID(file))
        #expect(try await library.database.publishCandidates(accountID: account).isEmpty)
    }
}

@Test func theRenderIsFoundByItsLocalPathOnceMirrored() async throws {
    try await withLibrary { library in
        try await library.database.upsertImmichAccount(
            ImmichAccountRecord(id: account, serverURL: "https://immich.example", userID: "u", displayName: "M"))
        try await library.database.upsertImmichAssets([
            immichAsset("render-1", localPath: "/Volumes/NAS/Edits/CamA/A__edit.heic"),
        ])
        #expect(try await library.database.immichAssetID(
            atLocalPath: "/Volumes/NAS/Edits/CamA/A__edit.heic", accountID: account) == "render-1")
        #expect(try await library.database.immichAssetID(atLocalPath: "/nowhere", accountID: account) == nil)
    }
}

@Test func v9AddsTheLedgerOnAV8Database() async throws {
    let queue = try DatabaseQueue()
    let migrator = LibrarySchema.migrator()
    try migrator.migrate(queue, upTo: "v8.edits")
    #expect(try await queue.read { db in try db.tableExists("published_render") } == false)
    try migrator.migrate(queue)
    #expect(try await queue.read { db in try db.tableExists("published_render") })
}
