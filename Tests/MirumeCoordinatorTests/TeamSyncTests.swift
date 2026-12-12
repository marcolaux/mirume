import Foundation
import Testing
import MirumeCore
import MirumeDB
import MirumeIngest
import MirumeMedia
import MirumeTeam
@testable import MirumeCoordinator

/// Two libraries and one real shared folder; the second "Mac" reaches the
/// share through a symlink, the way a second Mac mounts it as `Media-1`.
private final class TeamFixture {
    let base: URL
    let share: URL
    let alias: URL
    let source: Data

    init() throws {
        base = FileManager.default.temporaryDirectory
            .appending(path: "mirume-team-sync-\(UUID().uuidString)", directoryHint: .isDirectory)
            .resolvingSymlinksInPath()
        share = base.appending(path: "Media", directoryHint: .isDirectory)
        alias = base.appending(path: "Media-1", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: share.appending(path: "Shoots/Hochzeit"), withIntermediateDirectories: true)
        try FileManager.default.createSymbolicLink(at: alias, withDestinationURL: share)
        source = Data("raw bytes".utf8)
        try source.write(to: share.appending(path: "Shoots/Hochzeit/IMG_1.ARW"))
    }

    deinit { try? FileManager.default.removeItem(at: base) }

    /// A library on this "Mac", its share at `mount`, with Shoots as a root.
    func mac(mount: URL, name: String) async throws -> (LibraryDatabase, TeamSync, FileID, LUTStore) {
        let libraryDir = base.appending(path: "library-\(name)", directoryHint: .isDirectory)
        let library = try LibraryDatabase(location: DatabaseLocation(directory: libraryDir))
        let volume = VolumeTraits(id: VolumeID(rawValue: "share-\(name)"), mountPoint: mount,
                                  isLocal: false, supportsPersistentIDs: false)
        try await library.registerVolume(volume, name: name)
        let shoots = mount.appending(path: "Shoots", directoryHint: .isDirectory)
        let root = try await library.registerRoot(volumeID: volume.id, path: shoots.path, displayName: "Shoots")
        let url = shoots.appending(path: "Hochzeit/IMG_1.ARW")
        let values = try url.resourceValues(forKeys: [.nameKey, .fileSizeKey, .contentModificationDateKey, .creationDateKey])
        let observed = ObservedFileBuilder.make(url: url, relativePath: "Hochzeit/IMG_1.ARW", rootID: root,
                                                volumeID: volume.id, values: values)
        let key = try ContentHasher().contentKey(for: url, size: observed.size).key
        let id: FileID
        switch try await FileIdentityMatcher(database: library).resolve([observed], withContentKeys: [key])[0] {
        case .new(let found), .existing(let found), .changed(let found), .moved(let found, _, _): id = found
        case .needsContentHash: throw CancellationError()
        }
        let luts = LUTStore(directory: base.appending(path: "luts-\(name)", directoryHint: .isDirectory))
        let sync = TeamSync(library: library, luts: luts, platform: "test", appVersion: "test")
        return (library, sync, id, luts)
    }
}

@Test func aTeamCarriesARatingBetweenTwoLibrariesThroughTheSharedFolder() async throws {
    let fixture = try TeamFixture()
    let (annaLibrary, anna, annaFile, _) = try await fixture.mac(mount: fixture.share, name: "anna")
    let (benLibrary, ben, benFile, _) = try await fixture.mac(mount: fixture.alias, name: "ben")

    // Anna rated before there was a team.
    try await annaLibrary.setRating(Rating(stars: 3), for: annaFile)

    try await anna.createTeam(in: fixture.share, name: "Studio", author: "Anna")
    let root = try await anna.addRoot(localPath: fixture.share.appending(path: "Shoots").path, name: "Shoots")
    let annaStatus = await anna.currentStatus
    #expect(annaStatus.phase == .idle)
    #expect(annaStatus.outbox == 0, "what Anna held went into the shared journal")

    // Ben joins through his own mount name; the anchor places the root.
    try await ben.joinTeam(at: fixture.alias, author: "Ben")
    let benStatus = await ben.currentStatus
    #expect(benStatus.roots.first?.id == root)
    #expect(benStatus.roots.first?.localPath == fixture.alias.appending(path: "Shoots").path)
    #expect(benStatus.roots.first?.mappedBy == .anchor)
    #expect(try await benLibrary.ratings(for: [benFile])[benFile]?.stars == 3)

    // Ben labels; Anna's next pass picks it up.
    try await benLibrary.setRating(Rating(stars: 3, label: "Green"), for: benFile)
    await ben.sync()
    await anna.sync()
    #expect(try await annaLibrary.ratings(for: [annaFile])[annaFile]?.label == "Green")
    #expect(await anna.currentStatus.members.map(\.author).sorted() == ["Anna", "Ben"])

    // Nothing beside the pictures but the team folder.
    let entries = try FileManager.default.contentsOfDirectory(atPath: fixture.share.path).sorted()
    #expect(entries == [".mirume-team", "Shoots"])
    let shoot = try FileManager.default.contentsOfDirectory(atPath: fixture.share.appending(path: "Shoots/Hochzeit").path)
    #expect(shoot == ["IMG_1.ARW"])
    #expect(try Data(contentsOf: fixture.share.appending(path: "Shoots/Hochzeit/IMG_1.ARW")) == fixture.source)
}

@Test func aReviewClaimKeepsAColleagueOutUntilItEndsOrLapses() async throws {
    let fixture = try TeamFixture()
    let (_, anna, _, _) = try await fixture.mac(mount: fixture.share, name: "anna")
    let (_, ben, _, _) = try await fixture.mac(mount: fixture.alias, name: "ben")
    try await anna.createTeam(in: fixture.share, name: "Studio", author: "Anna")
    let root = try await anna.addRoot(localPath: fixture.share.appending(path: "Shoots").path, name: "Shoots")
    try await ben.joinTeam(at: fixture.alias, author: "Ben")

    #expect(try await anna.startReview(root: root, folder: "Hochzeit") == .started)
    guard case .heldBy(let claim) = try await ben.startReview(root: root, folder: "Hochzeit") else {
        Issue.record("Ben should see Anna's claim")
        return
    }
    #expect(claim.author == "Anna")
    #expect(await ben.sync().claims.map(\.author) == ["Anna"])

    // Ben takes over on his word; Anna's next pass lets go of it.
    #expect(try await ben.startReview(root: root, folder: "Hochzeit", takeOver: true) == .started)
    await anna.sync()
    try await anna.endReview(root: root, folder: "Hochzeit")
    #expect(await ben.sync().claims.map(\.author) == ["Ben"], "Anna's End Review does not end Ben's")
    try await ben.endReview(root: root, folder: "Hochzeit")
    #expect(await anna.sync().claims.isEmpty)
}

@Test func anEditCarriesItsLUTToTheColleague() async throws {
    let fixture = try TeamFixture()
    let (annaLibrary, anna, annaFile, annaLUTs) = try await fixture.mac(mount: fixture.share, name: "anna")
    let (benLibrary, ben, benFile, benLUTs) = try await fixture.mac(mount: fixture.alias, name: "ben")
    try await anna.createTeam(in: fixture.share, name: "Studio", author: "Anna")
    try await anna.addRoot(localPath: fixture.share.appending(path: "Shoots").path, name: "Shoots")
    try await ben.joinTeam(at: fixture.alias, author: "Ben")

    // A two-point identity cube in Anna's LUT library.
    let cubeURL = fixture.base.appending(path: "Look.cube")
    try Data("LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n".utf8).write(to: cubeURL)
    let stored = try annaLUTs.importLUT(at: cubeURL)
    var recipe = EditRecipe()
    recipe.luts = [EditRecipe.LUT(digest: stored.digest, name: "Look")]
    try await annaLibrary.setRecipe(recipe, for: AssetID(annaFile))

    await anna.sync()
    await ben.sync()
    #expect(try await benLibrary.recipe(for: AssetID(benFile))?.luts?.first?.digest == stored.digest)
    #expect(try benLUTs.list().map(\.digest) == [stored.digest])
    #expect(try benLUTs.list().first?.name == "Look")
}

@Test func anUnreachableTeamFolderIsOfflineAndTheOutboxWaits() async throws {
    let fixture = try TeamFixture()
    let (annaLibrary, anna, annaFile, _) = try await fixture.mac(mount: fixture.alias, name: "anna")
    try await anna.createTeam(in: fixture.alias, name: "Studio", author: "Anna")
    try await anna.addRoot(localPath: fixture.alias.appending(path: "Shoots").path, name: "Shoots")

    // The share goes away (the symlink stands in for the mount).
    try FileManager.default.removeItem(at: fixture.alias)
    try await annaLibrary.setRating(Rating(stars: 5), for: annaFile)
    let offline = await anna.sync()
    #expect(offline.phase == .offline)
    #expect(offline.outbox == 1)

    try FileManager.default.createSymbolicLink(at: fixture.alias, withDestinationURL: fixture.share)
    let back = await anna.sync()
    #expect(back.phase == .idle)
    #expect(back.outbox == 0)
}

@Test func aTeamFolderIsNeverPutOnACameraCard() async throws {
    let fixture = try TeamFixture()
    let (library, anna, _, _) = try await fixture.mac(mount: fixture.share, name: "anna")
    let card = VolumeTraits(id: VolumeID(rawValue: "card"), mountPoint: fixture.share,
                            isLocal: true, supportsPersistentIDs: true)
    try await library.registerVolume(card, name: "Card")
    try await library.noteCardMounted(card)
    await #expect(throws: TeamSync.Refusal.forbiddenPlace(.onCard)) {
        try await anna.createTeam(in: fixture.share, name: "Studio", author: "Anna")
    }
    #expect(!FileManager.default.fileExists(atPath: fixture.share.appending(path: ".mirume-team").path))
}

@Test func aColleagueSeesWhatIsOpenInDevelopAndItClearsWhenClosed() async throws {
    let fixture = try TeamFixture()
    let (annaLibrary, anna, annaFile, _) = try await fixture.mac(mount: fixture.share, name: "anna")
    let (benLibrary, ben, benFile, _) = try await fixture.mac(mount: fixture.alias, name: "ben")
    try await anna.createTeam(in: fixture.share, name: "Studio", author: "Anna")
    _ = try await anna.addRoot(localPath: fixture.share.appending(path: "Shoots").path, name: "Shoots")
    try await ben.joinTeam(at: fixture.alias, author: "Ben")

    let items = try await annaLibrary.teamPresenceItems(for: [AssetID(annaFile)])
    await anna.setEditing(Array(items.values))
    let seen = await ben.sync().presences
    #expect(seen.map(\.author) == ["Anna"])
    let found = try await benLibrary.teamAssets(for: seen.flatMap(\.items))
    #expect(Array(found.values) == [AssetID(benFile)], "the same picture, under Ben's mount")
    #expect(await anna.sync().presences.isEmpty, "nobody else is editing")

    await anna.setEditing([])
    #expect(await ben.sync().presences.isEmpty)
}

@Test func aRootReachedThroughALinkIsSpelledAsTheLibraryReadsIt() async throws {
    let fixture = try TeamFixture()
    let (annaLibrary, anna, annaFile, _) = try await fixture.mac(mount: fixture.share, name: "anna")
    // Ben's library reads the share as Media-1, but he picks the team
    // folder by its other name: the anchor lands on Media/Shoots.
    let (benLibrary, ben, benFile, _) = try await fixture.mac(mount: fixture.alias, name: "ben")

    try await annaLibrary.setRating(Rating(stars: 4), for: annaFile)
    try await anna.createTeam(in: fixture.share, name: "Studio", author: "Anna")
    let root = try await anna.addRoot(localPath: fixture.share.appending(path: "Shoots").path, name: "Shoots")
    try await ben.joinTeam(at: fixture.share, author: "Ben")

    let placed = await ben.currentStatus.roots.first { $0.id == root }
    #expect(placed?.localPath == fixture.alias.appending(path: "Shoots").path)
    #expect(placed?.mappedBy == .anchor)
    #expect(try await benLibrary.ratings(for: [benFile])[benFile]?.stars == 4)

    // Placing it by hand through the link is respelled the same way, and a
    // parent of the library's folder keeps the library's words too.
    try await ben.mapRoot(root, to: fixture.share.appending(path: "Shoots/Hochzeit").path)
    #expect(await ben.currentStatus.roots.first?.localPath == fixture.alias.appending(path: "Shoots/Hochzeit").path)
    try await ben.mapRoot(root, to: fixture.share.path)
    #expect(await ben.currentStatus.roots.first?.localPath == fixture.alias.path)
}

@Test func libraryRespellingLeavesAPlaceOutsideTheLibraryAlone() throws {
    let base = FileManager.default.temporaryDirectory
        .appending(path: "mirume-spelling-\(UUID().uuidString)", directoryHint: .isDirectory)
    defer { try? FileManager.default.removeItem(at: base) }
    let real = base.appending(path: "Real/Kunden", directoryHint: .isDirectory)
    let other = base.appending(path: "Other", directoryHint: .isDirectory)
    try FileManager.default.createDirectory(at: real, withIntermediateDirectories: true)
    try FileManager.default.createDirectory(at: other, withIntermediateDirectories: true)
    let link = base.appending(path: "Link", directoryHint: .isDirectory)
    try FileManager.default.createSymbolicLink(at: link, withDestinationURL: base.appending(path: "Real"))

    let spelling = LibrarySpelling(roots: [link.appending(path: "Kunden").path])
    #expect(spelling.spell(real.path) == link.appending(path: "Kunden").path)
    #expect(spelling.spell(other.path) == other.path)
    #expect(spelling.spell(base.appending(path: "Missing").path) == base.appending(path: "Missing").path)
    #expect(LibrarySpelling(roots: []).spell(real.path) == real.path)
}
