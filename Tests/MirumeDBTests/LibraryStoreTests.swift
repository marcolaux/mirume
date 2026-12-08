import Foundation
import GRDB
import Testing
import MirumeCore
@testable import MirumeDB

// MARK: - Metadata validity

@Test func metadataSurvivesARescanThatChangedNothing() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_1000.CR3", inode: 100)
        let id = try #require(try await library.matcher.resolve([file])[0].fileID)

        var metadata = FileMetadata()
        metadata.cameraModel = "A7 IV"
        metadata.captureDate = CaptureDate(date: referenceModificationDate, source: .exifOriginal, utcOffsetSeconds: 7200)
        try await library.database.storeMetadata(metadata, for: id)

        #expect(try await library.database.filesNeedingMetadata(among: [id]).isEmpty)

        _ = try await library.matcher.resolve([file])
        let stored = try #require(try await library.database.metadata(for: [id])[id])
        #expect(stored.cameraModel == "A7 IV")
        #expect(stored.captureDate?.source == .exifOriginal)
        #expect(stored.captureDate?.utcOffsetSeconds == 7200, "timezone must survive: multi-camera merges drift hours without it")
    }
}

@Test func metadataForSupersededContentReadsAsAbsent() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_1001.JPG", size: 4_000, inode: 101)
        let id = try #require(try await library.matcher.resolve([file])[0].fileID)

        var metadata = FileMetadata()
        metadata.cameraModel = "R5"
        try await library.database.storeMetadata(metadata, for: id)

        // The file is re-exported over the same name. The stored row now
        // describes bytes that no longer exist.
        let edited = observedFile(
            root: library.rootA, volume: library.local, path: "IMG_1001.JPG",
            size: 9_000, modified: referenceModificationDate.addingTimeInterval(120), inode: 101
        )
        #expect(try await library.matcher.resolve([edited])[0].isChanged)

        // Nothing actively deleted the row, and nothing needs to: it simply
        // stops being an answer.
        #expect(try await library.database.metadata(for: [id]).isEmpty)
        #expect(try await library.database.filesNeedingMetadata(among: [id]) == [id])
    }
}

@Test func filesNeedingMetadataCatchesAFileThatMovedAndChanged() async throws {
    try await withLibrary { library in
        // The case no single FileResolution can express. The resolution reports
        // the move, because the location is the more useful half; this query is
        // what stops Pass B being skipped.
        let original = observedFile(
            root: library.rootA, volume: library.local, path: "IMG_1002.CR3",
            size: 20_000, documentID: 1002
        )
        let id = try #require(try await library.matcher.resolve([original])[0].fileID)
        try await library.database.storeMetadata(FileMetadata(), for: id)
        #expect(try await library.database.filesNeedingMetadata(among: [id]).isEmpty)

        let movedAndEdited = observedFile(
            root: library.rootB, volume: library.local, path: "Selects/IMG_1002.CR3",
            size: 31_000, modified: referenceModificationDate.addingTimeInterval(600), documentID: 1002
        )
        let resolution = try await library.matcher.resolve([movedAndEdited])[0]

        #expect(resolution.movedFrom != nil, "the location change is what the resolution reports")
        #expect(try await library.database.filesNeedingMetadata(among: [id]) == [id], "and the staleness is what the query reports")
    }
}

// MARK: - Ratings

@Test func ratingsRoundTripAndDistinguishUnratedFromZero() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_1003.JPG", inode: 103)
        let id = try #require(try await library.matcher.resolve([file])[0].fileID)

        #expect(try await library.database.ratings(for: [id]).isEmpty)

        try await library.database.setRating(Rating(stars: 0), for: id)
        let zero = try #require(try await library.database.ratings(for: [id])[id])
        #expect(zero.stars == 0, "zero stars is a rating the user gave, not the absence of one")

        try await library.database.setRating(Rating(stars: 3, isRejected: true, label: "Second"), for: id)
        let rejected = try #require(try await library.database.ratings(for: [id])[id])
        #expect(rejected.isRejected)
        #expect(rejected.stars == 3, "un-rejecting must give the stars back, so they are kept alongside the flag")
        #expect(rejected.xmpRatingValue == -1, "but XMP still sees a reject")
    }
}

// MARK: - Log profiles

@Test func passBDetectionNeverOverwritesAUsersChoice() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootN, volume: library.network, path: "DCIM/C001.MOV")
        let id = try #require(try await library.matcher.resolve([file], withContentKeys: [contentKey(1)])[0].fileID)

        // The user corrected a wrong guess by hand.
        try await library.database.setLogAssessment(
            .log(LogDetection(profile: .panasonicVLog, confidence: .high, origin: .userPerClip)),
            for: id
        )

        // Detection runs again — a rescan, a better tier, anything — and
        // re-reports its heuristic. It must lose.
        try await library.database.recordLogAssessment(
            .log(LogDetection(profile: .sonySLog3, confidence: .medium, origin: .heuristic)), for: id
        )

        let stored = try #require(try await library.database.logAssessment(for: id))
        #expect(stored.profile == .panasonicVLog)
        #expect(stored.origin == .userPerClip)
    }
}

@Test func automaticDetectionStillUpdatesItself() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootN, volume: library.network, path: "DCIM/C002.MOV")
        let id = try #require(try await library.matcher.resolve([file], withContentKeys: [contentKey(2)])[0].fileID)

        try await library.database.recordLogAssessment(
            .log(LogDetection(profile: .sonySLog2, confidence: .low, origin: .heuristic)), for: id
        )

        // A better tier ran later — the Sony XML sidecar is definitive where the
        // colr heuristic was a guess.
        try await library.database.recordLogAssessment(
            .log(LogDetection(profile: .sonySLog3, confidence: .high, origin: .vendorSidecar)), for: id
        )

        let stored = try #require(try await library.database.logAssessment(for: id))
        #expect(stored.profile == .sonySLog3)
        #expect(stored.confidence == .high)
    }
}

@Test func aCameraDeclaredNotLogIsDifferentFromACameraNobodyHasJudged() async throws {
    try await withLibrary { library in
        #expect(try await library.database.cameraLogOverrides().isEmpty)

        try await library.database.setCameraLogOverride(profile: .canonCLog3, cameraModel: "R5 C", cameraMake: "Canon")
        try await library.database.setCameraLogOverride(profile: nil, cameraModel: "A7 IV", cameraMake: "Sony")

        let overrides = try await library.database.cameraLogOverrides()
        #expect(overrides["R5 C"] == .canonCLog3)
        #expect(overrides["A7 IV"] == LogProfile?.none, "an explicit 'this body is not log'")
        #expect(overrides.keys.contains("A7 IV"), "which is not the same as having no opinion")
        #expect(overrides["GH6"] == nil, "no row at all")
    }
}

@Test func lookedAndItIsNotLogIsDifferentFromNobodyHavingLooked() async throws {
    try await withLibrary { library in
        let files = ["DCIM/C010.MOV", "DCIM/C011.MOV"].enumerated().map { index, path in
            observedFile(root: library.rootN, volume: library.network, path: path)
        }
        let ids = try await library.matcher
            .resolve(files, withContentKeys: [contentKey(10), contentKey(11)])
            .compactMap(\.fileID)
        let examined = try #require(ids.first)
        let untouched = try #require(ids.last)

        try await library.database.recordLogAssessment(
            .notLog(origin: .formatDescriptionTag, confidence: .high), for: examined
        )

        let assessments = try await library.database.logAssessments(for: ids)
        // The whole point: ordinary footage is examined once, not every launch.
        #expect(assessments[examined] == .notLog(origin: .formatDescriptionTag, confidence: .high))
        #expect(assessments[untouched] == nil, "nobody has looked at this one")
        #expect(assessments[examined]?.profile == nil)

        // Metadata carries no gamma at all — a conclusion is not a fact read
        // off the file, and a carrier that can express only two of the three
        // states is how the ambiguity comes back.
        var metadata = FileMetadata()
        metadata.cameraModel = "A7 IV"
        try await library.database.storeMetadata(metadata, for: examined)
        #expect(try await library.database.metadata(for: [examined])[examined]?.cameraModel == "A7 IV")
        #expect(try await library.database.logAssessment(for: examined) != nil, "and the library still knows")
    }
}

@Test func aUsersNotLogSurvivesALaterAutomaticPass() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootN, volume: library.network, path: "DCIM/C012.MOV")
        let id = try #require(try await library.matcher.resolve([file], withContentKeys: [contentKey(12)])[0].fileID)

        // "Stop correcting this clip, it is not log" — the correction a user
        // makes after a Rec.709 clip was wrongly auto-detected.
        try await library.database.setLogAssessment(
            .notLog(origin: .userPerClip, confidence: .high), for: id
        )
        try await library.database.recordLogAssessment(
            .log(LogDetection(profile: .sonySLog3, confidence: .medium, origin: .heuristic)), for: id
        )

        #expect(try await library.database.logAssessment(for: id)?.profile == nil)
        #expect(try await library.database.logAssessment(for: id)?.origin == .userPerClip)
    }
}

@Test func clearingAClipsOwnAnswerReturnsItToTheLayerBelow() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootN, volume: library.network, path: "DCIM/C013.MOV")
        let id = try #require(try await library.matcher.resolve([file], withContentKeys: [contentKey(13)])[0].fileID)

        // Last week the user answered for this one clip. It is now immune to
        // everything automatic — correctly, and invisibly.
        try await library.database.setLogAssessment(
            .notLog(origin: .userPerClip, confidence: .high), for: id
        )
        try await library.database.recordLogAssessment(
            .log(LogDetection(profile: .sonySLog3, confidence: .high, origin: .vendorSidecar)), for: id
        )
        #expect(try await library.database.logAssessment(for: id)?.profile == nil, "still immune")

        // "Use the camera's setting instead" removes the answer rather than
        // overwriting it — an overwrite would need detection to have something
        // to say, and an inconclusive pass would leave the clip immune.
        try await library.database.clearLogAssessment(for: id)
        #expect(try await library.database.logAssessment(for: id) == nil, "back to nobody having looked")

        // And the immunity is genuinely gone: automatic detection now lands.
        try await library.database.recordLogAssessment(
            .log(LogDetection(profile: .sonySLog3, confidence: .high, origin: .vendorSidecar)), for: id
        )
        #expect(try await library.database.logAssessment(for: id)?.profile == .sonySLog3)
    }
}

@Test func clearingACameraOverrideIsNotTheSameAsDeclaringItNotLog() async throws {
    try await withLibrary { library in
        try await library.database.setCameraLogOverride(profile: nil, cameraModel: "A7 IV")
        let declared = try #require(try await library.database.cameraLogOverride(forCameraModel: "A7 IV"))
        #expect(declared.profile == nil, "the user said: not log")

        try await library.database.clearCameraLogOverride(forCameraModel: "A7 IV")
        #expect(try await library.database.cameraLogOverride(forCameraModel: "A7 IV") == nil, "back to automatic")
        #expect(try await library.database.cameraLogOverrides()["A7 IV"] == nil)
    }
}

@Test func theNullableProfileMigrationKeepsWhatV1Stored() async throws {
    // Fresh databases run both migrations in sequence, so they never exercise
    // the copy. A developer's library from yesterday does, and a detection lost
    // in the rebuild is a network read per clip to earn back.
    let directory = FileManager.default.temporaryDirectory
        .appending(path: "mirume-migration-\(UUID().uuidString)", directoryHint: .isDirectory)
    defer { try? FileManager.default.removeItem(at: directory) }
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)

    let path = directory.appending(path: "library.sqlite").path(percentEncoded: false)
    let pool = try DatabasePool(path: path, configuration: MirumeDatabaseConfiguration.make(label: "migration"))
    let fileID = FileID()

    try LibrarySchema.migrator().migrate(pool, upTo: "v1.initial")
    try await pool.write { db in
        try db.execute(sql: """
            INSERT INTO volume (id, mount_point, is_local, supports_persistent_ids, first_seen_at, last_seen_at)
            VALUES ('v', '/Volumes/NAS', 0, 0, 0, 0)
            """)
        try db.execute(sql: """
            INSERT INTO root (id, volume_id, path, added_at) VALUES ('r', 'v', '/Volumes/NAS/Trip', 0)
            """)
        try db.execute(sql: """
            INSERT INTO file (id, root_id, relative_path, filename, filename_lower, file_extension,
                              kind, volume_id, size, first_seen_at, last_seen_at)
            VALUES (?, 'r', 'C001.MOV', 'C001.MOV', 'c001.mov', 'MOV', 'video', 'v', 1, 0, 0)
            """, arguments: [fileID])
        try db.execute(sql: """
            INSERT INTO log_detection (file_id, profile, confidence, origin, detected_at)
            VALUES (?, 'sonySLog3', 2, 'vendorSidecar', 0)
            """, arguments: [fileID])
    }

    try LibrarySchema.migrator().migrate(pool)

    let database = try LibraryDatabase(location: DatabaseLocation(directory: directory))
    let assessment = try await database.logAssessment(for: fileID)
    #expect(assessment?.profile == .sonySLog3)
    #expect(assessment?.origin == .vendorSidecar)

    // And the column it could not hold before now holds it.
    try await database.recordLogAssessment(.notLog(origin: .histogram, confidence: .medium), for: fileID)
    #expect(try await database.logAssessment(for: fileID)?.profile == nil)
}

// MARK: - Presence

@Test func markingFilesMissingKeepsTheirRowsAndRatings() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootA, volume: library.local, path: "IMG_1004.CR3", inode: 104)
        let id = try #require(try await library.matcher.resolve([file])[0].fileID)
        try await library.database.setRating(Rating(stars: 5), for: id)

        try await library.database.markFilesMissing([id])
        #expect(try await library.database.missingFileIDs() == [id])
        // Membership is never silently dropped, and the rating hangs off the row.
        #expect(try await library.database.ratings(for: [id])[id]?.stars == 5)

        // Seeing it again clears the flag.
        _ = try await library.matcher.resolve([file])
        #expect(try await library.database.missingFileIDs().isEmpty)
    }
}

// MARK: - Root identity

@Test func registeringTheSameFolderTwiceIsTheSameRoot() async throws {
    try await withLibrary { library in
        // A scanner minting a fresh RootID per scan would otherwise create a
        // parallel root row, and since tier 1 keys on (rootID, relativePath),
        // every file under it would resolve `.new` — "a rescan is nearly free"
        // silently gone.
        let first = try await library.database.registerRoot(volumeID: library.local, path: "/Users/example/Shoot")
        let second = try await library.database.registerRoot(volumeID: library.local, path: "/Users/example/Shoot")
        #expect(first == second)

        let observed = observedFile(root: first, volume: library.local, path: "IMG_1.CR3", inode: 950)
        let id = try #require(try await library.matcher.resolve([observed])[0].fileID)

        let rescanned = observedFile(root: second, volume: library.local, path: "IMG_1.CR3", inode: 950)
        let resolution = try await library.matcher.resolve([rescanned])[0]
        #expect(resolution.isExisting)
        #expect(resolution.fileID == id)
    }
}

@Test func rootPathsAreCanonicalisedBeforeComparison() async throws {
    try await withLibrary { library in
        let plain = try await library.database.registerRoot(volumeID: library.local, path: "/Users/example/Trip")
        let trailing = try await library.database.registerRoot(volumeID: library.local, path: "/Users/example/Trip/")
        let indirect = try await library.database.registerRoot(volumeID: library.local, path: "/Users/example/CamA/../Trip")
        #expect(plain == trailing)
        #expect(plain == indirect)
        let byPath = try await library.database.rootID(forPath: "/Users/example/Trip/", volumeID: library.local)
        #expect(byPath == plain)
    }
}

@Test func theSameRelativePathOnTwoVolumesIsTwoRoots() async throws {
    try await withLibrary { library in
        let local = try await library.database.registerRoot(volumeID: library.local, path: "/Volumes/Trip")
        let other = try await library.database.registerRoot(volumeID: library.secondLocal, path: "/Volumes/Trip")
        #expect(local != other, "identity is the location, and a location includes its volume")
    }
}

@Test func aRootThatMovedKeepsItsIdentity() async throws {
    try await withLibrary { library in
        let id = try await library.database.registerRoot(volumeID: library.local, path: "/Users/example/Trip")
        // The relink case: same root, new location. Projects reference the id.
        let relinked = try await library.database.registerRoot(
            id: id,
            volumeID: library.local,
            path: "/Users/example/Archive/Trip"
        )
        #expect(relinked == id)
        let atNewPath = try await library.database.rootID(forPath: "/Users/example/Archive/Trip", volumeID: library.local)
        let atOldPath = try await library.database.rootID(forPath: "/Users/example/Trip", volumeID: library.local)
        #expect(atNewPath == id)
        #expect(atOldPath == nil)
    }
}

@Test func relinkingARootMovesItAndItsFilesToTheNewVolume() async throws {
    try await withLibrary { library in
        // A local root, so the file resolves without a content hash.
        let file = observedFile(root: library.rootA, volume: library.local, path: "Day1/IMG_0001.JPG", inode: 42)
        let id = try #require(try await library.matcher.resolve([file])[0].fileID)

        // Moved onto a share, mounted at a separate NFS mount point.
        let nfs = VolumeTraits(
            id: VolumeID(mountPoint: URL(filePath: "/Volumes/NFS")),
            mountPoint: URL(filePath: "/Volumes/NFS"),
            isLocal: false,
            supportsPersistentIDs: false
        )
        try await library.database.relinkRoot(library.rootA, to: "/Volumes/NFS/Shoots/Trip", on: nfs)

        let source = try #require(try await library.database.sources().first { $0.id == library.rootA })
        #expect(source.url.path(percentEncoded: false).hasPrefix("/Volumes/NFS/Shoots/Trip"))
        #expect(source.volume.id == nfs.id)

        // The file kept its identity and now resolves at the new place.
        let items = try await library.database.items(GridQuery(scope: GridScope(roots: [library.rootA])))
        #expect(items.map(\.fileID) == [id])
        #expect(items[0].url.path(percentEncoded: false) == "/Volumes/NFS/Shoots/Trip/Day1/IMG_0001.JPG")
    }
}

@Test func relinkingOntoAnotherRootIsRefused() async throws {
    try await withLibrary { library in
        await #expect(throws: RelinkError.locationTaken(library.rootB)) {
            try await library.database.relinkRoot(
                library.rootA, to: "/Users/example/Trip/CamB",
                on: VolumeTraits(id: library.local, mountPoint: URL(filePath: "/"), isLocal: true, supportsPersistentIDs: true)
            )
        }
    }
}

// MARK: - Companion files

@Test func sidecarsGetRowsButNeverAppearAsGridItems() async throws {
    try await withLibrary { library in
        // The ingest layer gives companions file rows on purpose: we read
        // ratings out of .xmp and log gammas out of Sony XML.
        let batch = [
            observedFile(root: library.rootA, volume: library.local, path: "IMG_1.CR3", inode: 960),
            observedFile(root: library.rootA, volume: library.local, path: "IMG_1.xmp", inode: 961),
            observedFile(root: library.rootA, volume: library.local, path: "C001M01.XML", inode: 962),
            observedFile(root: library.rootA, volume: library.local, path: "DJI_0001.LRV", inode: 963),
        ]
        let resolutions = try await library.matcher.resolve(batch)
        let allNew = resolutions.allSatisfy(\.isNew)
        #expect(allNew, "all four are stored")

        let items = try await library.database.items(GridQuery())
        #expect(items.map(\.filename) == ["IMG_1.CR3"], "but only one is an item")

        // And an empty kind set cannot be used to sneak them back in.
        let empty = GridQuery(filter: GridFilter(kinds: []))
        #expect(try await library.database.items(empty).isEmpty)
    }
}
