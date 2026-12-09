import Foundation
import GRDB
import Testing
import MirumeCore
@testable import MirumeDB

// Flat tags: the user edit, the scan's reconciliation, and how they meet.

private func resolveFiles(
    inLibrary library: TestLibrary, root: RootID, paths: [String], startingInode: UInt64 = 1
) async throws -> [FileID] {
    let observed = paths.enumerated().map { index, path in
        observedFile(root: root, volume: library.local, path: path, inode: startingInode + UInt64(index))
    }
    return try await library.matcher.resolve(observed).compactMap(\.fileID)
}

/// `tagCounts` is keyed by `LibraryTag`, whose hash includes the name; the
/// tests read it back by name, which is unique in every fixture here.
private func byName(_ counts: [LibraryTag: Int]) -> [String: Int] {
    counts.reduce(into: [:]) { result, entry in result[entry.key.name] = entry.value }
}

@Test func setTagsReplacesTheSetAndKeepsSources() async throws {
    try await withLibrary { library in
        let id = try await resolveFiles(inLibrary: library, root: library.rootA, paths: ["IMG_1.JPG"])[0]

        // The sidecar said these two first — `.sidecar` rows.
        try await library.database.reconcileTags([
            (fileID: id, keywords: ["Hawaii", "sunset"]),
        ])

        // The user adds one keyword and types an existing one in a different
        // case: "hawaii" links to the row, which keeps its source and its
        // spelling; "trip" is new and lands as `.user`.
        var tags = try await library.database.setTags(["hawaii", "trip"], for: id)
        #expect(tags.map(\.tag.name) == ["Hawaii", "trip"], "alphabetical, spelling preserved")
        #expect(tags.map(\.source) == [.sidecar, .user])

        // The user removes Hawaii: the row goes, whatever its provenance, and
        // with it the tag itself — this file was its last holder.
        tags = try await library.database.setTags(["trip"], for: id)
        #expect(tags.map(\.tag.name) == ["trip"])
        #expect(try await library.database.allTags().map(\.name) == ["trip"])
    }
}

@Test func aUserTagSurvivesTheScanAndIsNeverDemoted() async throws {
    try await withLibrary { library in
        let id = try await resolveFiles(inLibrary: library, root: library.rootA, paths: ["IMG_1.JPG"])[0]

        try await library.database.setTags(["vacation"], for: id)
        // Lightroom rewrote the sidecar with one keyword the user also has.
        try await library.database.reconcileTags([
            (fileID: id, keywords: ["beach"]),
        ])

        var tags = try await library.database.tags(for: id)
        #expect(tags.map(\.tag.name) == ["beach", "vacation"], "the user row survives the scan")
        #expect(tags.map(\.source) == [.sidecar, .user])

        // And re-reading the same keyword again still never demotes.
        try await library.database.reconcileTags([
            (fileID: id, keywords: ["vacation", "beach"]),
        ])
        tags = try await library.database.tags(for: id)
        #expect(tags.map(\.tag.name) == ["beach", "vacation"])
        #expect(tags.map(\.source) == [.sidecar, .user])
    }
}

@Test func aRemovedSidecarTagReimportsWhenTheSidecarSaysItAgain() async throws {
    try await withLibrary { library in
        let id = try await resolveFiles(inLibrary: library, root: library.rootA, paths: ["IMG_1.JPG"])[0]
        try await library.database.reconcileTags([(fileID: id, keywords: ["a", "b"])])

        // The user removes b. The row (sidecar-sourced) goes.
        try await library.database.setTags(["a"], for: id)
        #expect(try await library.database.tags(for: id).map(\.tag.name) == ["a"])

        // Lightroom later rewrites the sidecar still carrying b: the sidecar
        // freshly says so, so it re-imports honestly as `.sidecar`.
        try await library.database.reconcileTags([(fileID: id, keywords: ["a", "b"])])
        let tags = try await library.database.tags(for: id)
        #expect(tags.map(\.tag.name).sorted() == ["a", "b"])
        #expect(Set(tags.map(\.source)) == [.sidecar])
    }
}

@Test func spellingsShareOneTagAcrossFiles() async throws {
    try await withLibrary { library in
        let ids = try await resolveFiles(inLibrary: library, root: library.rootA, paths: ["IMG_1.JPG", "IMG_2.JPG"])

        try await library.database.reconcileTags([
            (fileID: ids[0], keywords: ["Beach"]),
            (fileID: ids[1], keywords: ["beach"]),
        ])

        let all = try await library.database.allTags()
        #expect(all.count == 1, "case-insensitive identity")
        #expect(all.first?.name == "Beach", "the first spelling written is the display one")

        // The second file's keyword links to the first's row.
        let second = try await library.database.tags(for: ids[1])
        #expect(second.count == 1)
        #expect(second.first?.tag.id == all.first?.id)
        #expect(second.first?.source == .sidecar)
    }
}

@Test func emptyKeywordsAreARealAnswer() async throws {
    try await withLibrary { library in
        let id = try await resolveFiles(inLibrary: library, root: library.rootA, paths: ["IMG_1.JPG"])[0]
        try await library.database.reconcileTags([(fileID: id, keywords: ["a", "b"])])

        // The sidecar exists and names none: the sidecar-sourced rows go.
        try await library.database.reconcileTags([(fileID: id, keywords: [])])
        #expect(try await library.database.tags(for: id).isEmpty)
        #expect(try await library.database.allTags().isEmpty, "nothing else held them")
    }
}

@Test func orphanCleanupSparesTagsOtherFilesStillHold() async throws {
    try await withLibrary { library in
        let ids = try await resolveFiles(inLibrary: library, root: library.rootA, paths: ["IMG_1.JPG", "IMG_2.JPG"])
        try await library.database.reconcileTags([
            (fileID: ids[0], keywords: ["shared", "only-mine"]),
            (fileID: ids[1], keywords: ["shared"]),
        ])

        try await library.database.reconcileTags([(fileID: ids[0], keywords: [])])

        let all = try await library.database.allTags().map(\.name)
        #expect(all == ["shared"], "'only-mine' went; 'shared' still has a holder")
    }
}

// MARK: - The grid

@Test func theTagsFilterFiltersBothVersionsHalves() async throws {
    try await withLibrary { library in
        let taggedID = try await resolveFiles(inLibrary: library, root: library.rootA, paths: ["IMG_1.JPG"])[0]
        let untaggedID = try await resolveFiles(
            inLibrary: library, root: library.rootA, paths: ["IMG_2.JPG"], startingInode: 500
        )[0]
        try await library.database.setTags(["keepers"], for: taggedID)
        let tagged = try #require(try await library.database.allTags().first { $0.name == "keepers" })

        // A copy of the tagged original passes the filter through its file; an
        // untagged original, and the untagged copy below it, do not.
        let copy = try #require(try await library.database.createVirtualCopy(of: AssetID(taggedID)))
        let untaggedCopy = try #require(try await library.database.createVirtualCopy(of: AssetID(untaggedID)))

        let query = GridQuery(filter: GridFilter(tags: Set([tagged.id])))
        let items = try await library.database.items(query)
        #expect(Set(items.map(\.id)) == Set([AssetID(taggedID), copy.assetID]))
        #expect(!items.map(\.id).contains(untaggedCopy.assetID))

        // The empty set is an answer: nothing shows.
        let empty = try await library.database.items(GridQuery(filter: GridFilter(tags: Set())))
        #expect(empty.isEmpty)
    }
}

@Test func tagCountsNeutralizeTheirOwnFacetOnly() async throws {
    try await withLibrary { library in
        let ids = try await resolveFiles(
            inLibrary: library, root: library.rootA, paths: ["IMG_1.JPG", "IMG_2.JPG", "IMG_3.JPG"]
        )
        try await library.database.setTags(["a", "b"], for: ids[0])
        try await library.database.setTags(["a"], for: ids[1])
        try await library.database.setTags(["c"], for: ids[2])

        let allTags = try await library.database.allTags()
        let idsByName = [String: TagID](uniqueKeysWithValues: allTags.map { ($0.name, $0.id) })

        // With the "a" filter on, every tag is counted with that filter
        // neutralized: "b" and "c" still read what turning them on would show.
        let selectedTag = try #require(idsByName["a"])
        let whileASelected = byName(try await library.database.tagCounts(matching: GridQuery(
            filter: GridFilter(tags: Set([selectedTag]))
        )))
        #expect(whileASelected == ["a": 2, "b": 1, "c": 1])

        // Counts respect the rest of the query: a search that answers for
        // IMG_1 only counts IMG_1's tags.
        let scoped = byName(try await library.database.tagCounts(matching: GridQuery(
            scope: GridScope(roots: [library.rootA]),
            filter: GridFilter(filenameSearch: "IMG_1")
        )))
        #expect(scoped == ["a": 1, "b": 1])
    }
}

@Test func theSidecarPathAnswersForThePairItNames() async throws {
    try await withLibrary { library in
        let ids = try await resolveFiles(inLibrary: library, root: library.rootA, paths: [
            "IMG_1.CR3", "IMG_1.jpg", "IMG_2.ARW", "IMG_1.CR3.xmp", "unrelated.xmp",
        ])

        let parents = try await library.database.fileIDs(forSidecarAt: library.rootA, relativePath: "IMG_1.xmp")
        // A RAW+JPEG pair sharing one sidecar: both named files answer, the
        // differently-numbered and double-extensioned ones do not.
        #expect(Set(parents) == Set([ids[0], ids[1]]))

        // A sidecar that names a media file with its own extension: the exact
        // stem answers for the file.
        let exact = try await library.database.fileIDs(forSidecarAt: library.rootA, relativePath: "IMG_2.ARW.xmp")
        #expect(exact == [ids[2]])
    }
}

@Test func fileLocationResolvesTheMediaFileUnderItsRoot() async throws {
    try await withLibrary { library in
        let id = try await resolveFiles(inLibrary: library, root: library.rootA, paths: ["IMG_1.CR3"])[0]

        let location = try #require(try await library.database.fileLocation(id))
        #expect(location.rootID == library.rootA)
        #expect(location.relativePath == "IMG_1.CR3")
        #expect(location.url == URL(filePath: "/Users/example/Trip/CamA", directoryHint: .isDirectory)
            .appending(path: "IMG_1.CR3", directoryHint: .notDirectory))

        // An id nothing answers for: nil, not a crash.
        #expect(try await library.database.fileLocation(FileID()) == nil)
    }
}

// MARK: - Migration

@Test func theV11MigrationAddsItsTablesToAPreV11Library() async throws {
    let directory = FileManager.default.temporaryDirectory
        .appending(path: "mirume-tags-migration-\(UUID().uuidString)", directoryHint: .isDirectory)
    defer { try? FileManager.default.removeItem(at: directory) }
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)

    let pool = try DatabasePool(
        path: directory.appending(path: "library.sqlite").path(percentEncoded: false),
        configuration: MirumeDatabaseConfiguration.make(label: "migration")
    )
    try LibrarySchema.migrator().migrate(pool, upTo: "v10.immich-bin")
    let fixtureFile = FileID()
    try await pool.write { db in
        try db.execute(sql: """
            INSERT INTO volume (id, mount_point, is_local, supports_persistent_ids, first_seen_at, last_seen_at)
            VALUES ('v', '/', 1, 1, 0, 0)
            """)
        try db.execute(sql: """
            INSERT INTO root (id, volume_id, path, added_at) VALUES ('r', 'v', '/Users/example/Trip', 0)
            """)
        try db.execute(sql: """
            INSERT INTO file (id, root_id, relative_path, filename, filename_lower, file_extension,
                              kind, volume_id, size, first_seen_at, last_seen_at)
            VALUES (?, 'r', 'IMG_1.JPG', 'IMG_1.JPG', 'img_1.jpg', 'JPG', 'photo', 'v', 1, 0, 0)
            """, arguments: [fixtureFile])
    }
    #expect(try await pool.read { db in try !db.tableExists("album") })
    #expect(try await pool.read { db in try !db.tableExists("tag") })

    try LibrarySchema.migrator().migrate(pool)
    #expect(try await pool.read { db in try db.tableExists("album") })
    #expect(try await pool.read { db in try db.tableExists("album_member") })
    #expect(try await pool.read { db in try db.tableExists("tag") })
    #expect(try await pool.read { db in try db.tableExists("file_tag") })

    // The migrated library serves the new API from the tables it now has: the
    // fixture file takes tags, an album takes it as a member.
    let database = try LibraryDatabase(location: DatabaseLocation(directory: directory))
    try await database.reconcileTags([(fileID: fixtureFile, keywords: ["works"])])
    let album = try await database.createAlbum(name: "After the migration")
    let added = try await database.addFiles([fixtureFile], toAlbum: album.id)
    #expect(try await database.albums().map(\.name) == ["After the migration"])
    #expect(try await database.albums().map(\.memberCount) == [1])
    #expect(added == 1)
    #expect(try await database.allTags().map(\.name) == ["works"])
    _ = album
}

// MARK: - Workspace persistence

@Test func aPreTagsWorkspaceBlobDecodesWithTagsNilAndTheRestIntact() async throws {
    var filter = GridFilter.none
    filter.rating = .atLeast(3)
    filter.kinds = [.raw]
    filter.filenameSearch = "beach"
    filter.missing = .excluded
    let pane = Pane(viewState: ProjectViewState(
        filter: filter,
        selectedRoots: [RootID()],
        scrollAnchor: AssetID(FileID())
    ))
    let data = try JSONEncoder().encode(Workspace(tabs: [.single(pane)]))

    // What a pre-v11 build wrote: the same blob, without a "tags" key — the
    // encoding only ever grows, and the field-by-field decoder exists so one
    // grown field never costs the whole workspace.
    var object = try JSONSerialization.jsonObject(with: data)
    strip(tagsKeyFrom: &object)
    let stripped = try JSONSerialization.data(withJSONObject: object)

    let workspace = try JSONDecoder().decode(Workspace.self, from: stripped)
    let restoredPane = try #require(workspace.tabs.first?.panes.first)
    #expect(restoredPane.viewState.filter.tags == nil)
    #expect(restoredPane.viewState.filter.rating == .atLeast(3))
    #expect(restoredPane.viewState.filter.kinds == [.raw])
    #expect(restoredPane.viewState.filter.filenameSearch == "beach")
    #expect(restoredPane.viewState.filter.missing == .excluded)

    // And the current spelling round-trips: a set of tags comes back as sent.
    var withTags = GridFilter.none
    withTags.tags = Set([TagID()])
    let encoded = try JSONEncoder().encode(Workspace(tabs: [.single(Pane(viewState: ProjectViewState(filter: withTags)))]))
    let roundTripped = try JSONDecoder().decode(Workspace.self, from: encoded)
    #expect(try #require(roundTripped.tabs.first?.panes.first).viewState.filter.tags == withTags.tags)
}

private func strip(tagsKeyFrom object: inout Any) {
    if var dict = object as? [String: Any] {
        dict.removeValue(forKey: "tags")
        for key in dict.keys {
            var value = dict[key] ?? NSNull()
            strip(tagsKeyFrom: &value)
            dict[key] = value
        }
        object = dict
    } else if var array = object as? [Any] {
        for index in array.indices {
            var value = array[index]
            strip(tagsKeyFrom: &value)
            array[index] = value
        }
        object = array
    }
}

@Test func tagSummaryCountsSharedAndPartialTagsDeduplicatingFileIDs() async throws {
    try await withLibrary { library in
        let ids = try await resolveFiles(
            inLibrary: library,
            root: library.rootA,
            paths: ["A.JPG", "B.JPG", "C.JPG"]
        )
        try await library.database.setTags(["Trip", "Sunset"], for: ids[0])
        try await library.database.setTags(["trip", "Beach"], for: ids[1])
        try await library.database.setTags(["TRIP"], for: ids[2])

        // Duplicate fileID (as from a virtual copy) must not double-count.
        let summary = try await library.database.tagSummary(for: [ids[0], ids[0], ids[1], ids[2]])
        #expect(summary.map(\.tag.name) == ["Beach", "Sunset", "Trip"])
        #expect(summary.map(\.count) == [1, 1, 3])
    }
}

@Test func addTagsAndRemoveTagModifyMultipleFilesAndCleanOrphans() async throws {
    try await withLibrary { library in
        let ids = try await resolveFiles(
            inLibrary: library,
            root: library.rootA,
            paths: ["A.JPG", "B.JPG", "C.JPG"]
        )
        try await library.database.setTags(["Existing"], for: ids[0])
        try await library.database.setTags(["Keep"], for: ids[1])

        // Add "Summer" and "Existing" to all three files; ids[0] already had "Existing".
        let added = try await library.database.addTags(["Summer", "existing"], to: ids)
        #expect(Set(added) == Set(ids))

        let afterAdd = try await library.database.tagSummary(for: ids)
        #expect(afterAdd.map(\.tag.name) == ["Existing", "Keep", "Summer"])
        #expect(afterAdd.map(\.count) == [3, 1, 3])

        // Adding an already-present tag changes nothing.
        let addedAgain = try await library.database.addTags(["summer"], to: ids)
        #expect(addedAgain.isEmpty)

        // Removing "Summer" clears it from all three and deletes the orphan tag row.
        let removed = try await library.database.removeTag("SUMMER", from: ids)
        #expect(Set(removed) == Set(ids))

        let afterRemove = try await library.database.tagSummary(for: ids)
        #expect(afterRemove.map(\.tag.name) == ["Existing", "Keep"])
        #expect(try await library.database.allTags().map(\.name) == ["Existing", "Keep"])
    }
}

@Test func metadataReadHandlesMoreThan400FilesChunked() async throws {
    try await withLibrary { library in
        let paths = (0..<420).map { String(format: "IMG_%04d.JPG", $0) }
        let ids = try await resolveFiles(inLibrary: library, root: library.rootA, paths: paths)
        var meta = FileMetadata()
        meta.iso = 400
        try await library.database.storeMetadata([(fileID: ids[0], metadata: meta), (fileID: ids[419], metadata: meta)])

        let fetched = try await library.database.metadata(for: ids)
        #expect(fetched.count == 2)
        #expect(fetched[ids[0]]?.iso == 400)
        #expect(fetched[ids[419]]?.iso == 400)
    }
}
