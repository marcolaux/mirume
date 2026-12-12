import Foundation
import GRDB
import Testing
import MirumeCore
@testable import MirumeDB

// Two libraries standing in for two Macs that mount the same share under
// different names (docs/TEAM-SYNC.md).

private final class TestClock: @unchecked Sendable {
    private let lock = NSLock()
    private var current: Date
    init(_ seconds: TimeInterval) { current = Date(timeIntervalSince1970: seconds) }
    func now() -> Date { lock.withLock { current } }
    func set(_ seconds: TimeInterval) { lock.withLock { current = Date(timeIntervalSince1970: seconds) } }
}

private let teamRoot = TeamRootID(rawValue: "r-shoots")

/// One Mac: a library with the share mounted at `mount`, a library root at
/// `<mount>/Shoots/Trip`, joined to the team with "Shoots" placed.
private struct Mac {
    let database: LibraryDatabase
    let matcher: FileIdentityMatcher
    let volume: VolumeID
    let root: RootID
    let device: TeamDeviceID

    /// A file as a scan of the SMB share registers it: by content hash, one
    /// derived from the path unless the test says the content is the same.
    func add(_ path: String, hash: ContentKey? = nil) async throws -> FileID {
        let file = observedFile(root: root, volume: volume, path: path)
        let key = hash ?? ContentKey(algorithm: .sampledHeadTailV2, digest: Data(("content of " + path).utf8))
        return try #require(try await matcher.resolve([file], withContentKeys: [key])[0].fileID)
    }

    /// What this Mac would send now: the converter runs first, as a sync
    /// pass does.
    func outbox() async throws -> [TeamOperation] {
        try await database.publishTeamChanges()
        return try await database.pendingTeamOperations().map(\.operation)
    }

    /// Hands everything queued here to `other`, as the shared folder would.
    @discardableResult
    func send(to other: Mac) async throws -> TeamApplyReport {
        try await database.publishTeamChanges()
        let pending = try await database.pendingTeamOperations()
        if let last = pending.last { try await database.removeSentTeamOperations(through: last.seq) }
        return try await other.database.applyTeamOperations(pending.map(\.operation))
    }
}

private func withMac(mount: String, author: String, clock: TestClock, joined: Bool = true,
                     _ body: (Mac) async throws -> Void) async throws {
    let directory = FileManager.default.temporaryDirectory
        .appending(path: "mirume-team-db-\(UUID().uuidString)", directoryHint: .isDirectory)
    defer { try? FileManager.default.removeItem(at: directory) }
    let database = try LibraryDatabase(location: DatabaseLocation(directory: directory), now: { clock.now() })
    let volume = VolumeTraits(id: VolumeID(mountPoint: URL(filePath: mount)), mountPoint: URL(filePath: mount),
                              isLocal: false, supportsPersistentIDs: false)
    try await database.registerVolume(volume, name: "NAS")
    let root = try await database.registerRoot(volumeID: volume.id, path: mount + "/Shoots/Trip")
    let device = TeamDeviceID.mint()
    if joined {
        try await database.joinTeam(TeamMembership(teamID: "t-1", teamName: "Studio", folderPath: mount + "/.mirume-team",
                                                   device: device, author: author, joinedAt: clock.now()))
        try await database.updateTeamRoots([(id: teamRoot, name: "Shoots", anchor: "../Shoots", immichServerPath: nil)])
        try await database.mapTeamRoot(teamRoot, to: mount + "/Shoots", by: .anchor)
    }
    try await body(Mac(database: database, matcher: FileIdentityMatcher(database: database, now: { clock.now() }),
                       volume: volume.id, root: root, device: device))
}

@Test func aRatingMadeOnOneMacReachesAnotherThatMountsTheShareElsewhere() async throws {
    let clock = TestClock(1_765_000_000)
    try await withMac(mount: "/Volumes/Media", author: "Anna", clock: clock) { anna in
        try await withMac(mount: "/Volumes/Media-1", author: "Ben", clock: clock) { ben in
            let annaFile = try await anna.add("Day1/IMG_1.ARW")
            let benFile = try await ben.add("Day1/IMG_1.ARW")

            try await anna.database.setRating(Rating(stars: 4), for: annaFile)
            let sent = try await anna.outbox()
            #expect(sent.count == 1)
            #expect(sent.first?.file?.root == teamRoot)
            #expect(sent.first?.file?.path == "Trip/Day1/IMG_1.ARW")
            #expect(sent.first?.file?.size == 24_000_000)
            #expect(sent.first?.author == "Anna")

            let report = try await anna.send(to: ben)
            #expect(report.applied == 1)
            #expect(report.changedFiles == [benFile])
            #expect(try await ben.database.ratings(for: [benFile])[benFile]?.stars == 4)
            #expect(try await ben.outbox().isEmpty, "an applied change is not republished")
        }
    }
}

@Test func nothingIsRecordedOutsideATeamOrOutsideItsRoots() async throws {
    let clock = TestClock(1_765_000_000)
    try await withMac(mount: "/Volumes/Media", author: "Anna", clock: clock, joined: false) { solo in
        let file = try await solo.add("IMG_1.ARW")
        try await solo.database.setRating(Rating(stars: 2), for: file)
        try await solo.database.setNote("hi", for: file)
        #expect(try await solo.database.teamOutboxCount() == 0)
    }
    try await withMac(mount: "/Volumes/Media", author: "Anna", clock: clock) { anna in
        // Placed elsewhere: the library's root is not under the team root.
        try await anna.database.mapTeamRoot(teamRoot, to: "/Volumes/Media/Archiv", by: .user)
        let file = try await anna.add("IMG_1.ARW")
        try await anna.database.setRating(Rating(stars: 2), for: file)
        #expect(try await anna.database.teamOutboxCount() == 0)
    }
}

@Test func ratingAndLabelAreSeparateFieldsAndTheLaterWriteWins() async throws {
    let clock = TestClock(1_765_000_000)
    try await withMac(mount: "/Volumes/Media", author: "Anna", clock: clock) { anna in
        try await withMac(mount: "/Volumes/Media", author: "Ben", clock: clock) { ben in
            let a = try await anna.add("IMG_1.ARW")
            let b = try await ben.add("IMG_1.ARW")

            // Anna rates, Ben labels, neither has heard of the other yet.
            try await anna.database.setRating(Rating(stars: 5), for: a)
            clock.set(1_765_000_010)
            try await ben.database.setRating(Rating(label: "Red"), for: b)
            // Ben's own rating row has no stars; only the label was his change.
            #expect(try await ben.outbox().map(\.field) == ["label"])

            try await anna.send(to: ben)
            try await ben.send(to: anna)
            for (db, id) in [(anna.database, a), (ben.database, b)] {
                let rating = try #require(try await db.ratings(for: [id])[id])
                #expect(rating.stars == 5 && rating.label == "Red", "both decisions survive on both Macs")
            }

            // Both rate; Ben's is later and wins on both, whatever the order heard.
            clock.set(1_765_000_020)
            try await anna.database.setRating(Rating(stars: 1, label: "Red"), for: a)
            clock.set(1_765_000_030)
            try await ben.database.setRating(Rating(stars: 3, label: "Red"), for: b)
            try await ben.send(to: anna)
            let stale = try await anna.send(to: ben)
            #expect(stale.stale == 1)
            #expect(try await anna.database.ratings(for: [a])[a]?.stars == 3)
            #expect(try await ben.database.ratings(for: [b])[b]?.stars == 3)
        }
    }
}

@Test func joiningLaterDoesNotMakeOldDecisionsNew() async throws {
    let clock = TestClock(1_765_000_000)
    try await withMac(mount: "/Volumes/Media", author: "Anna", clock: clock, joined: false) { anna in
        try await withMac(mount: "/Volumes/Media", author: "Ben", clock: clock) { ben in
            let a = try await anna.add("IMG_1.ARW")
            let b = try await ben.add("IMG_1.ARW")
            // Anna rated last month, alone; Ben rated yesterday, in the team.
            try await anna.database.setRating(Rating(stars: 1), for: a)
            try await anna.database.setNote("old note", for: a)
            try await anna.database.setTags(["Beach"], for: a)
            clock.set(1_765_100_000)
            try await ben.database.setRating(Rating(stars: 4), for: b)

            // Anna joins today and publishes what she holds.
            clock.set(1_765_200_000)
            try await anna.database.joinTeam(TeamMembership(teamID: "t-1", teamName: "Studio", folderPath: "/x",
                                                            device: anna.device, author: "Anna", joinedAt: clock.now()))
            try await anna.database.updateTeamRoots([(id: teamRoot, name: "Shoots", anchor: nil, immichServerPath: nil)])
            try await anna.database.mapTeamRoot(teamRoot, to: "/Volumes/Media/Shoots", by: .user)
            #expect(try await anna.database.seedTeamRoot(teamRoot) == 3)
            #expect(try await anna.outbox().allSatisfy { $0.stamp.wallMilliseconds == 1_765_000_000_000 })
            #expect(try await anna.database.seedTeamRoot(teamRoot) == 0, "a field already published is not published again")

            try await anna.send(to: ben)
            try await ben.send(to: anna)
            #expect(try await ben.database.ratings(for: [b])[b]?.stars == 4, "Ben's newer rating stands")
            #expect(try await anna.database.ratings(for: [a])[a]?.stars == 4)
            #expect(try await ben.database.note(for: b)?.body == "old note", "what only Anna had arrives")
            #expect(try await ben.database.tags(for: b).map(\.tag.name) == ["Beach"])
        }
    }
}

@Test func tagsMergeAsASetAndRemovalsTravel() async throws {
    let clock = TestClock(1_765_000_000)
    try await withMac(mount: "/Volumes/Media", author: "Anna", clock: clock) { anna in
        try await withMac(mount: "/Volumes/Media", author: "Ben", clock: clock) { ben in
            let a = try await anna.add("IMG_1.ARW")
            let b = try await ben.add("IMG_1.ARW")
            try await anna.database.setTags(["Beach", "Sunset"], for: a)
            clock.set(1_765_000_001)
            try await ben.database.addTags(["Family"], to: [b])
            try await anna.send(to: ben)
            try await ben.send(to: anna)
            #expect(try await anna.database.tags(for: a).map(\.tag.name).sorted() == ["Beach", "Family", "Sunset"])
            #expect(try await ben.database.tags(for: b).map(\.tag.name).sorted() == ["Beach", "Family", "Sunset"])

            clock.set(1_765_000_002)
            try await ben.database.removeTag("sunset", from: [b])
            try await ben.send(to: anna)
            #expect(try await anna.database.tags(for: a).map(\.tag.name).sorted() == ["Beach", "Family"])
        }
    }
}

@Test func notesAndRecipesTravel() async throws {
    let clock = TestClock(1_765_000_000)
    try await withMac(mount: "/Volumes/Media", author: "Anna", clock: clock) { anna in
        try await withMac(mount: "/Volumes/Media", author: "Ben", clock: clock) { ben in
            let a = try await anna.add("IMG_1.ARW")
            let b = try await ben.add("IMG_1.ARW")
            var recipe = EditRecipe()
            var exposure = EditRecipe.Exposure()
            exposure.exposure = 0.5
            recipe.exposure = exposure
            try await anna.database.setRecipe(recipe, for: AssetID(a))
            try await anna.database.setNote("**select**", for: a)
            try await anna.send(to: ben)
            #expect(try await ben.database.recipe(for: AssetID(b)) == recipe.normalized)
            #expect(try await ben.database.note(for: b)?.body == "**select**")

            clock.set(1_765_000_001)
            try await ben.database.setRecipe(nil, for: AssetID(b))
            try await ben.database.setNote(nil, for: b)
            try await ben.send(to: anna)
            #expect(try await anna.database.recipe(for: AssetID(a)) == nil)
            #expect(try await anna.database.note(for: a) == nil)
        }
    }
}

@Test func anOperationForAFileNotHereYetWaitsForIt() async throws {
    let clock = TestClock(1_765_000_000)
    try await withMac(mount: "/Volumes/Media", author: "Anna", clock: clock) { anna in
        try await withMac(mount: "/Volumes/Media", author: "Ben", clock: clock) { ben in
            let a = try await anna.add("Day2/IMG_9.ARW")
            try await anna.database.setRating(Rating(stars: 2), for: a)
            clock.set(1_765_000_001)
            try await anna.database.setRating(Rating(stars: 5), for: a)
            let report = try await anna.send(to: ben)
            #expect(report.parked == 1, "two ratings between syncs go out as the last one")
            #expect(try await ben.database.teamParkedCount() == [teamRoot: 1])

            // Ben's scan finds the file.
            let b = try await ben.add("Day2/IMG_9.ARW")
            let retried = try await ben.database.retryParkedTeamOperations()
            #expect(retried.applied == 1)
            #expect(try await ben.database.ratings(for: [b])[b]?.stars == 5)
            #expect(try await ben.database.teamParkedCount().isEmpty)
        }
    }
}

@Test func filesAreFoundWhateverUnicodeFormOrCaseTheirMacGaveThem() async throws {
    let clock = TestClock(1_765_000_000)
    try await withMac(mount: "/Volumes/Media", author: "Anna", clock: clock) { anna in
        try await withMac(mount: "/Volumes/Media", author: "Ben", clock: clock) { ben in
            let a = try await anna.add("Mu\u{0308}ller/IMG_1.ARW")   // decomposed on Anna's Mac
            let b = try await ben.add("M\u{00FC}ller/img_1.arw")     // composed, other case on Ben's
            try await anna.database.setRating(Rating(stars: 3), for: a)
            #expect(try await anna.outbox().first?.file?.path == "Trip/M\u{00FC}ller/IMG_1.ARW", "the wire is NFC")
            try await anna.send(to: ben)
            #expect(try await ben.database.ratings(for: [b])[b]?.stars == 3)
        }
    }
}

@Test func aRenamedFileIsFoundByItsContentHash() async throws {
    let clock = TestClock(1_765_000_000)
    try await withMac(mount: "/Volumes/Media", author: "Anna", clock: clock) { anna in
        try await withMac(mount: "/Volumes/Media", author: "Ben", clock: clock) { ben in
            let a = try await anna.add("IMG_1.ARW", hash: contentKey(7))
            let b = try await ben.add("Renamed/Hochzeit_001.ARW", hash: contentKey(7))
            try await anna.database.setRating(Rating(stars: 5), for: a)
            #expect(try await anna.outbox().first?.file?.hash == TeamFileRef.hashText(contentKey(7)))
            try await anna.send(to: ben)
            #expect(try await ben.database.ratings(for: [b])[b]?.stars == 5)
        }
    }
}

@Test func leavingKeepsTheLibrarysOwnValues() async throws {
    let clock = TestClock(1_765_000_000)
    try await withMac(mount: "/Volumes/Media", author: "Anna", clock: clock) { anna in
        let a = try await anna.add("IMG_1.ARW")
        try await anna.database.setRating(Rating(stars: 4), for: a)
        try await anna.database.leaveTeam()
        #expect(try await anna.database.teamMembership() == nil)
        #expect(try await anna.database.teamRoots().isEmpty)
        #expect(try await anna.database.teamOutboxCount() == 0)
        #expect(try await anna.database.ratings(for: [a])[a]?.stars == 4)
    }
}

@Test func aFolderIsPlacedInTheTeamForClaims() async throws {
    let clock = TestClock(1_765_000_000)
    try await withMac(mount: "/Volumes/Media", author: "Anna", clock: clock) { anna in
        let location = try await anna.database.teamLocation(ofFolder: "/Volumes/Media/Shoots/Trip/Day1")
        #expect(location?.root == teamRoot)
        #expect(location?.folder == "Trip/Day1")
        #expect(try await anna.database.teamLocation(ofFolder: "/Volumes/Media/Shoots")?.folder == "")
        #expect(try await anna.database.teamLocation(ofFolder: "/Volumes/Other") == nil)
    }
}

// MARK: - Everything else a team shares

private struct CopyRow: Sendable, Equatable {
    var number: Int, stars: Int?, label: String?, note: String?, binnedAt: Double?
}

private func copyRow(_ mac: Mac, _ id: VirtualCopyID) async throws -> CopyRow? {
    try await mac.database.pool.read { db in
        try Row.fetchOne(db, sql: "SELECT * FROM virtual_copy WHERE id = ?", arguments: [id.rawValue.uuidString]).map {
            CopyRow(number: $0["number"], stars: $0["stars"], label: $0["label"], note: $0["note"], binnedAt: $0["binned_at"])
        }
    }
}

@Test func twoPeopleEditingDifferentToolsOfOnePictureBothKeepTheirWork() async throws {
    let clock = TestClock(1_765_000_000)
    try await withMac(mount: "/Volumes/Media", author: "Anna", clock: clock) { anna in
        try await withMac(mount: "/Volumes/Media", author: "Ben", clock: clock) { ben in
            let a = try await anna.add("IMG_1.ARW")
            let b = try await ben.add("IMG_1.ARW")
            // Anna brightens, Ben warms, at the same time, neither seeing the other.
            var annas = EditRecipe()
            var exposure = EditRecipe.Exposure()
            exposure.exposure = 0.7
            annas.exposure = exposure
            try await anna.database.setRecipe(annas, for: AssetID(a))
            clock.set(1_765_000_005)
            var bens = EditRecipe()
            var balance = EditRecipe.WhiteBalance()
            balance.temperature = 6500
            bens.whiteBalance = balance
            try await ben.database.setRecipe(bens, for: AssetID(b))

            try await anna.send(to: ben)
            try await ben.send(to: anna)
            for (db, id) in [(anna.database, a), (ben.database, b)] {
                let merged = try #require(try await db.recipe(for: AssetID(id)))
                #expect(merged.exposure?.exposure == 0.7, "Anna's exposure survives")
                #expect(merged.whiteBalance?.temperature == 6500, "Ben's white balance survives")
            }

            // The same tool: the later change wins.
            clock.set(1_765_000_010)
            exposure.exposure = -1
            var later = try #require(try await anna.database.recipe(for: AssetID(a)))
            later.exposure = exposure
            try await anna.database.setRecipe(later, for: AssetID(a))
            try await anna.send(to: ben)
            #expect(try await ben.database.recipe(for: AssetID(b))?.exposure?.exposure == -1)
            #expect(try await ben.database.recipe(for: AssetID(b))?.whiteBalance?.temperature == 6500)
        }
    }
}

@Test func theNewestEditorOfAPictureWritesItsSidecar() async throws {
    let clock = TestClock(1_765_000_000)
    try await withMac(mount: "/Volumes/Media", author: "Anna", clock: clock) { anna in
        try await withMac(mount: "/Volumes/Media", author: "Ben", clock: clock) { ben in
            let a = try await anna.add("IMG_1.ARW")
            let b = try await ben.add("IMG_1.ARW")
            #expect(try await anna.database.teamEditWrittenElsewhere(a) == false)
            var recipe = EditRecipe()
            var exposure = EditRecipe.Exposure()
            exposure.exposure = 0.3
            recipe.exposure = exposure
            try await anna.database.setRecipe(recipe, for: AssetID(a))
            try await anna.send(to: ben)
            #expect(try await anna.database.teamEditWrittenElsewhere(a) == false, "Anna edited last: hers to write")
            #expect(try await ben.database.teamEditWrittenElsewhere(b) == true, "Ben leaves Anna's sidecar alone")

            clock.set(1_765_000_100)
            exposure.exposure = 0.9
            recipe.exposure = exposure
            try await ben.database.setRecipe(recipe, for: AssetID(b))
            #expect(try await ben.database.teamEditWrittenElsewhere(b) == false,
                    "Ben's own edit, two seconds old and not sent yet, is his to write")
            try await ben.send(to: anna)
            #expect(try await anna.database.teamEditWrittenElsewhere(a) == true)
            #expect(try await ben.database.teamEditWrittenElsewhere(b) == false)
        }
    }
}

@Test func virtualCopiesTravelWithTheirOwnRatingEditAndRemoval() async throws {
    let clock = TestClock(1_765_000_000)
    try await withMac(mount: "/Volumes/Media", author: "Anna", clock: clock) { anna in
        try await withMac(mount: "/Volumes/Media", author: "Ben", clock: clock) { ben in
            let a = try await anna.add("IMG_1.ARW")
            let b = try await ben.add("IMG_1.ARW")
            let copy = try #require(try await anna.database.createVirtualCopy(of: AssetID(a)))
            clock.set(1_765_000_001)
            try await anna.database.setRating(Rating(stars: 4, label: "Green"), for: copy.assetID)
            try await anna.database.setNote("black and white", for: copy.assetID)
            var recipe = EditRecipe()
            var exposure = EditRecipe.Exposure()
            exposure.contrast = 30
            recipe.exposure = exposure
            try await anna.database.setRecipe(recipe, for: copy.assetID)
            try await anna.database.moveVirtualCopiesToBin([copy.id])

            let report = try await anna.send(to: ben)
            #expect(report.parked == 0)
            let row = try #require(try await copyRow(ben, copy.id))
            #expect(row.number == copy.number)
            #expect(row.stars == 4)
            #expect(row.label == "Green")
            #expect(row.note == "black and white")
            #expect(row.binnedAt != nil)
            #expect(try await ben.database.recipe(for: AssetID(b, copy: copy.id))?.exposure?.contrast == 30)
            #expect(try await ben.database.recipe(for: AssetID(b)) == nil, "the original stays unedited")

            clock.set(1_765_000_002)
            _ = try await ben.database.removeVirtualCopies([copy.id])
            let removal = try await ben.outbox()
            #expect(removal.map(\.field) == ["copy:" + copy.id.rawValue.uuidString], "one removal, not one per field")
            try await ben.send(to: anna)
            #expect(try await copyRow(anna, copy.id) == nil as CopyRow?)
        }
    }
}

@Test func albumsGroupsAndMembershipTravel() async throws {
    let clock = TestClock(1_765_000_000)
    try await withMac(mount: "/Volumes/Media", author: "Anna", clock: clock) { anna in
        try await withMac(mount: "/Volumes/Media", author: "Ben", clock: clock) { ben in
            let a = try await anna.add("IMG_1.ARW")
            let b = try await ben.add("IMG_1.ARW")
            let group = try await anna.database.createAlbumGroup(name: "Kunden")
            let album = try await anna.database.createAlbum(name: "Hochzeit Meier", parentID: group.id)
            _ = try await anna.database.addFiles([a], toAlbum: album.id)
            try await anna.send(to: ben)

            let albums = try await ben.database.albums()
            #expect(albums.map(\.name) == ["Hochzeit Meier"])
            #expect(albums.first?.id == album.id, "the same album on both Macs")
            #expect(albums.first?.parentID == group.id)
            #expect(try await ben.database.albumGroups().map(\.name) == ["Kunden"])
            #expect(try await ben.database.fileIDs(inAlbum: album.id) == [b])

            clock.set(1_765_000_001)
            try await ben.database.renameAlbum(album.id, to: "Hochzeit Meier 2026")
            _ = try await ben.database.removeFiles([b], fromAlbum: album.id)
            try await ben.send(to: anna)
            #expect(try await anna.database.albums().map(\.name) == ["Hochzeit Meier 2026"])
            #expect(try await anna.database.fileIDs(inAlbum: album.id).isEmpty)

            clock.set(1_765_000_002)
            try await anna.database.deleteAlbum(album.id)
            try await anna.send(to: ben)
            #expect(try await ben.database.albums().isEmpty)
        }
    }
}

@Test func binsSmartAlbumsStylesSnapshotsAndExportFoldersTravel() async throws {
    let clock = TestClock(1_765_000_000)
    try await withMac(mount: "/Volumes/Media", author: "Anna", clock: clock) { anna in
        try await withMac(mount: "/Volumes/Media-1", author: "Ben", clock: clock) { ben in
            let a = try await anna.add("IMG_1.ARW")
            let b = try await ben.add("IMG_1.ARW")
            try await anna.database.moveToBin([a])
            let smart = try await anna.database.createSmartAlbum(
                name: "Fünf Sterne",
                predicate: .all([SmartAlbumRule(field: .rating, op: .equals, value: .int(5))])
            )
            var look = EditRecipe()
            var exposure = EditRecipe.Exposure()
            exposure.saturation = -100
            look.exposure = exposure
            let style = EditStyle(name: "Mono", kind: .style, recipe: look)
            try await anna.database.saveStyle(style)
            let snapshot = try #require(try await anna.database.addSnapshot(named: "Vorher", recipe: look, for: AssetID(a)))
            try await anna.database.registerExportFolders([
                ExportFolderPlacement(rootPath: "/Volumes/Media/Shoots/Trip", relativePath: "Day1/export"),
            ])

            try await anna.send(to: ben)
            #expect(try await ben.database.binCount(in: nil) == 1)
            #expect(try await ben.database.smartAlbum(smart.id)?.predicate == smart.predicate)
            #expect(try await ben.database.smartAlbum(smart.id)?.name == "Fünf Sterne")
            let styles = try await ben.database.pool.read { db in
                try String.fetchAll(db, sql: "SELECT name FROM edit_style WHERE id = ?", arguments: [style.id.uuidString])
            }
            #expect(styles == ["Mono"])
            let snapshots = try await ben.database.snapshots(for: AssetID(b))
            #expect(snapshots.map(\.id) == [snapshot.id])
            #expect(snapshots.first?.recipe?.exposure?.saturation == -100)
            #expect(try await ben.database.exportFolderPaths() == ["/Volumes/Media-1/Shoots/Trip/Day1/export"],
                    "the export folder, where Ben's Mac has the share")

            clock.set(1_765_000_001)
            try await ben.database.restoreFromBin([b])
            try await ben.database.deleteStyle(style.id)
            try await ben.send(to: anna)
            #expect(try await anna.database.binCount(in: nil) == 0)
            let left = try await anna.database.pool.read { db in try Int.fetchOne(db, sql: "SELECT count(*) FROM edit_style") }
            #expect(left == 0)
        }
    }
}

@Test func whatIsOpenHereIsNamedForColleaguesAndFoundThere() async throws {
    let clock = TestClock(1_765_000_000)
    try await withMac(mount: "/Volumes/Media", author: "Anna", clock: clock) { anna in
        try await withMac(mount: "/Volumes/Media-1", author: "Ben", clock: clock) { ben in
            let a = try await anna.add("Day1/IMG_1.ARW")
            let b = try await ben.add("Day1/IMG_1.ARW")
            let items = try await anna.database.teamPresenceItems(for: [AssetID(a)])
            let item = try #require(items[AssetID(a)])
            #expect(item.root == teamRoot && item.path == "Trip/Day1/IMG_1.ARW" && item.copy == nil)
            #expect(try await ben.database.teamAssets(for: [item]) == [item: AssetID(b)])
        }
    }
}
