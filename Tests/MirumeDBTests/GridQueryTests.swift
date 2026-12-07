import Foundation
import Testing
import MirumeCore
@testable import MirumeDB

/// Files land in the library the way a scan would put them there, then get
/// Pass B metadata only where a test wants EXIF to have arrived.
private struct Fixture {
    let library: TestLibrary
    var ids: [String: FileID] = [:]

    subscript(_ path: String) -> FileID { ids[path]! }
}

private func makeFixture(_ library: TestLibrary) async throws -> Fixture {
    var fixture = Fixture(library: library)

    // Two roots on the local volume, one camera each, plus a video.
    let files: [(root: RootID, path: String, inode: UInt64, mtime: TimeInterval)] = [
        (library.rootA, "100CANON/IMG_0001.CR3", 1, 300),
        (library.rootA, "100CANON/IMG_0002.CR3", 2, 200),
        (library.rootA, "101CANON/IMG_0003.CR3", 3, 100),
        (library.rootB, "A7IV/DSC_0001.ARW", 4, 250),
        (library.rootB, "A7IV/CLIP_0001.MOV", 5, 50),
    ]
    for file in files {
        let observed = observedFile(
            root: file.root,
            volume: library.local,
            path: file.path,
            modified: referenceModificationDate.addingTimeInterval(file.mtime),
            inode: file.inode
        )
        let id = try #require(try await library.matcher.resolve([observed])[0].fileID)
        fixture.ids[file.path] = id
    }
    return fixture
}

private func storeCamera(_ model: String, captureOffset: TimeInterval?, for id: FileID, in library: TestLibrary) async throws {
    var metadata = FileMetadata()
    metadata.cameraModel = model
    if let captureOffset {
        metadata.captureDate = CaptureDate(
            date: referenceModificationDate.addingTimeInterval(captureOffset),
            source: .exifOriginal
        )
    }
    try await library.database.storeMetadata(metadata, for: id)
}

// MARK: - Ordering

@Test func gridIsOrderedByModificationDateBeforeAnyEXIFHasLanded() async throws {
    try await withLibrary { library in
        let fixture = try await makeFixture(library)
        let items = try await library.database.items(GridQuery())

        // The whole ingest story: ordering is already right seconds after a
        // drop, from data that came free with the directory read.
        #expect(items.map(\.filename) == [
            "CLIP_0001.MOV", "IMG_0003.CR3", "IMG_0002.CR3", "DSC_0001.ARW", "IMG_0001.CR3",
        ])
        #expect(items.allSatisfy { $0.captureDate?.source == .filesystemModification })
        #expect(items.allSatisfy { $0.captureDate?.isProvisional == true })
        _ = fixture
    }
}

@Test func exifRefinesTheOrderRatherThanEstablishingIt() async throws {
    try await withLibrary { library in
        let fixture = try await makeFixture(library)

        // The camera's clock disagreed with the filesystem: this frame was
        // actually shot first, and EXIF moves it to the front.
        try await storeCamera("R5", captureOffset: 10, for: fixture["100CANON/IMG_0001.CR3"], in: library)

        let items = try await library.database.items(GridQuery())
        #expect(items.first?.filename == "IMG_0001.CR3")
        #expect(items.first?.captureDate?.source == .exifOriginal)
        #expect(items.first?.captureDate?.isProvisional == false)
    }
}

@Test func framesSharingATimestampKeepAStableOrder() async throws {
    try await withLibrary { library in
        // A burst: cameras write whole-second EXIF times, so ties are the norm,
        // not an edge case. Without a stable total order the grid would
        // reshuffle every time Pass B commits a batch.
        for index in 1...5 {
            let observed = observedFile(
                root: library.rootA,
                volume: library.local,
                path: "BURST/IMG_\(index).CR3",
                modified: referenceModificationDate,
                inode: UInt64(900 + index)
            )
            _ = try await library.matcher.resolve([observed])
        }

        let first = try await library.database.items(GridQuery()).map(\.filename)
        let second = try await library.database.items(GridQuery()).map(\.filename)
        #expect(first == second)
        #expect(first == ["IMG_1.CR3", "IMG_2.CR3", "IMG_3.CR3", "IMG_4.CR3", "IMG_5.CR3"])
    }
}

@Test func undatedFilesSortLastInBothDirections() async throws {
    try await withLibrary { library in
        _ = try await makeFixture(library)
        var undated = observedFile(root: library.rootA, volume: library.local, path: "NODATE.JPG", inode: 99)
        undated.modificationDate = nil
        undated.creationDate = nil
        _ = try await library.matcher.resolve([undated])

        // A file we know nothing about belongs at the end, never silently at the
        // top of the user's shoot.
        let ascending = try await library.database.items(GridQuery(sort: .captureDate(ascending: true)))
        #expect(ascending.last?.filename == "NODATE.JPG")
        let descending = try await library.database.items(GridQuery(sort: .captureDate(ascending: false)))
        #expect(descending.last?.filename == "NODATE.JPG")
    }
}

// MARK: - Scope

@Test func sourcesUnionAndCamerasIntersect() async throws {
    try await withLibrary { library in
        let fixture = try await makeFixture(library)
        try await storeCamera("R5", captureOffset: nil, for: fixture["100CANON/IMG_0001.CR3"], in: library)
        try await storeCamera("R5", captureOffset: nil, for: fixture["100CANON/IMG_0002.CR3"], in: library)
        try await storeCamera("R5", captureOffset: nil, for: fixture["101CANON/IMG_0003.CR3"], in: library)
        try await storeCamera("A7 IV", captureOffset: nil, for: fixture["A7IV/DSC_0001.ARW"], in: library)

        // Union within a section.
        let bothRoots = GridScope(roots: [library.rootA, library.rootB])
        #expect(try await library.database.items(GridQuery(scope: bothRoots)).count == 5)

        // Intersect across sections: "the R5 shots inside root A".
        let intersected = GridScope(roots: [library.rootA], cameraModels: ["R5"])
        let items = try await library.database.items(GridQuery(scope: intersected))
        #expect(items.count == 3)

        // An intersection that legitimately produces nothing.
        let empty = GridScope(roots: [library.rootB], cameraModels: ["R5"])
        #expect(try await library.database.items(GridQuery(scope: empty)).isEmpty)
    }
}

@Test func aSubfolderScopesToItsSubtree() async throws {
    try await withLibrary { library in
        _ = try await makeFixture(library)
        let scope = GridScope(folders: [FolderScope(rootID: library.rootA, relativePath: "100CANON")])
        let items = try await library.database.items(GridQuery(scope: scope))
        #expect(items.map(\.filename).sorted() == ["IMG_0001.CR3", "IMG_0002.CR3"])
    }
}

@Test func folderPrefixesDoNotTreatWildcardsAsPatterns() async throws {
    try await withLibrary { library in
        // A folder literally called "50%_keepers". Under LIKE 'x%' matching,
        // `%` and `_` are wildcards and this would also match "50-keepersX".
        for (index, path) in ["50%_keepers/A.JPG", "50-keepersX/B.JPG"].enumerated() {
            _ = try await library.matcher.resolve([
                observedFile(root: library.rootA, volume: library.local, path: path, inode: UInt64(700 + index))
            ])
        }

        let scope = GridScope(folders: [FolderScope(rootID: library.rootA, relativePath: "50%_keepers")])
        let items = try await library.database.items(GridQuery(scope: scope))
        #expect(items.map(\.filename) == ["A.JPG"])
    }
}

@Test func anEmptyCollectionShowsNothingRatherThanEverything() async throws {
    try await withLibrary { library in
        let fixture = try await makeFixture(library)

        let selected = GridScope(collectionMembers: [fixture["A7IV/CLIP_0001.MOV"]])
        #expect(try await library.database.items(GridQuery(scope: selected)).count == 1)

        // nil means "no collection selected"; empty means "an empty collection
        // is selected", and conflating them would show the whole library.
        let emptyCollection = GridScope(collectionMembers: [])
        #expect(try await library.database.items(GridQuery(scope: emptyCollection)).isEmpty)
        #expect(try await library.database.items(GridQuery(scope: GridScope())).count == 5)
    }
}

// MARK: - Filters

@Test func ratingFilterSeparatesUnratedFromZeroAndFromRejected() async throws {
    try await withLibrary { library in
        let fixture = try await makeFixture(library)
        try await library.database.setRating(Rating(stars: 5), for: fixture["100CANON/IMG_0001.CR3"])
        try await library.database.setRating(Rating(stars: 0), for: fixture["100CANON/IMG_0002.CR3"])
        try await library.database.setRating(Rating(stars: 4, isRejected: true), for: fixture["101CANON/IMG_0003.CR3"])

        let atLeastThree = GridFilter(rating: .atLeast(3))
        let keepers = try await library.database.items(GridQuery(filter: atLeastThree))
        #expect(keepers.map(\.filename) == ["IMG_0001.CR3"], "a rejected four-star is not a keeper")

        let rejected = try await library.database.items(GridQuery(filter: GridFilter(rating: .rejected)))
        #expect(rejected.map(\.filename) == ["IMG_0003.CR3"])

        let unrated = try await library.database.items(GridQuery(filter: GridFilter(rating: .unrated)))
        #expect(unrated.count == 2, "zero stars is a judgement; unrated is the absence of one")
        #expect(!unrated.map(\.filename).contains("IMG_0002.CR3"))
    }
}

@Test func kindFilterAndFilenameSearchCompose() async throws {
    try await withLibrary { library in
        _ = try await makeFixture(library)

        let videos = try await library.database.items(GridQuery(filter: GridFilter(kinds: [.video])))
        #expect(videos.map(\.filename) == ["CLIP_0001.MOV"])

        let raws = try await library.database.items(GridQuery(filter: GridFilter(kinds: [.raw])))
        #expect(raws.count == 4)

        let search = GridFilter(filenameSearch: "img_000")
        #expect(try await library.database.items(GridQuery(filter: search)).count == 3)
    }
}

@Test func filtersComposeWithScopeAndPersistAcrossIt() async throws {
    try await withLibrary { library in
        let fixture = try await makeFixture(library)
        try await library.database.setRating(Rating(stars: 5), for: fixture["100CANON/IMG_0001.CR3"])
        try await library.database.setRating(Rating(stars: 5), for: fixture["A7IV/DSC_0001.ARW"])

        let filter = GridFilter(rating: .atLeast(5))
        #expect(try await library.database.items(GridQuery(filter: filter)).count == 2)

        let scoped = GridQuery(scope: GridScope(roots: [library.rootA]), filter: filter)
        #expect(try await library.database.items(scoped).map(\.filename) == ["IMG_0001.CR3"])
    }
}

@Test func missingFilesStayVisibleAndBadged() async throws {
    try await withLibrary { library in
        let fixture = try await makeFixture(library)
        try await library.database.markFilesMissing([fixture["100CANON/IMG_0001.CR3"]])

        // Hiding them by default would make an unmounted volume look like data loss.
        let items = try await library.database.items(GridQuery())
        #expect(items.count == 5)
        #expect(items.first { $0.filename == "IMG_0001.CR3" }?.isMissing == true)

        let hidden = GridFilter(missing: .excluded)
        #expect(try await library.database.items(GridQuery(filter: hidden)).count == 4)
    }
}

@Test func missingFilesAreSelectableAsAScopeOfTheirOwn() async throws {
    try await withLibrary { library in
        let fixture = try await makeFixture(library)
        try await library.database.markFilesMissing([
            fixture["100CANON/IMG_0001.CR3"], fixture["A7IV/DSC_0001.ARW"],
        ])

        // The sidebar's conditional "Missing files" row, and the relink flow.
        let onlyMissing = GridQuery(filter: GridFilter(missing: .only))
        #expect(
            try await library.database.items(onlyMissing).map(\.filename).sorted()
                == ["DSC_0001.ARW", "IMG_0001.CR3"]
        )
        #expect(try await library.database.items(onlyMissing).allSatisfy(\.isMissing))

        // It composes with the rest of the scope rather than replacing it:
        // "the missing files in this folder" is a question worth asking.
        let inRootA = GridQuery(
            scope: GridScope(roots: [library.rootA]), filter: GridFilter(missing: .only)
        )
        #expect(try await library.database.items(inRootA).map(\.filename) == ["IMG_0001.CR3"])
    }
}

@Test func theMissingCountSurvivesHavingMissingFilesHidden() async throws {
    try await withLibrary { library in
        let fixture = try await makeFixture(library)
        try await library.database.markFilesMissing([fixture["100CANON/IMG_0001.CR3"]])

        // Counted like any other facet: with its own section neutralised, so the
        // row that offers the missing files back does not vanish the moment the
        // user hides them.
        let hidden = GridQuery(filter: GridFilter(missing: .excluded))
        let counts = try await library.database.counts(for: hidden)
        #expect(counts.total == 4, "the grid itself honours the filter")
        #expect(counts.missing == 1)
    }
}

@Test func aFilterFromAnOlderDocumentStillDecodes() throws {
    // The workspace blob is restored with `try?`, so a filter that refuses to
    // decode costs the user every tab rather than one toolbar setting.
    let legacy = Data(#"{"includesMissing": false}"#.utf8)
    let restored = try JSONDecoder().decode(GridFilter.self, from: legacy)
    #expect(restored.missing == .excluded, "the pre-MissingFilter spelling is honoured")
    #expect(restored.rating == .any)
    #expect(restored.kinds == GridFilter.none.kinds)

    #expect(try JSONDecoder().decode(GridFilter.self, from: Data("{}".utf8)) == .none)

    var filter = GridFilter(rating: .atLeast(3), kinds: [.video], missing: .only)
    filter.filenameSearch = "IMG"
    let roundTripped = try JSONDecoder().decode(
        GridFilter.self, from: JSONEncoder().encode(filter)
    )
    #expect(roundTripped == filter)
}

// MARK: - Item shape

@Test func eachItemCarriesWhatTheCellNeeds() async throws {
    try await withLibrary { library in
        let fixture = try await makeFixture(library)
        let id = fixture["A7IV/CLIP_0001.MOV"]
        try await storeCamera("A7 IV", captureOffset: 500, for: id, in: library)

        let item = try #require(try await library.database.items(GridQuery()).first { $0.fileID == id })
        #expect(item.url.path(percentEncoded: false) == "/Users/example/Trip/CamB/A7IV/CLIP_0001.MOV")
        #expect(item.kind == .video)
        #expect(item.cameraModel == "A7 IV")
        // Enough to ask the thumbnail store for a tile without a second trip.
        #expect(item.thumbnailSource.size == item.size)
        #expect(item.thumbnailSource.modificationDate != nil)
    }
}

// MARK: - Sidebar

@Test func facetCountsAreComputedAgainstTheOtherFacetsNotTheirOwn() async throws {
    try await withLibrary { library in
        let fixture = try await makeFixture(library)
        try await storeCamera("R5", captureOffset: nil, for: fixture["100CANON/IMG_0001.CR3"], in: library)
        try await storeCamera("R5", captureOffset: nil, for: fixture["100CANON/IMG_0002.CR3"], in: library)
        try await storeCamera("R5", captureOffset: nil, for: fixture["101CANON/IMG_0003.CR3"], in: library)
        try await storeCamera("A7 IV", captureOffset: nil, for: fixture["A7IV/DSC_0001.ARW"], in: library)

        let query = GridQuery(scope: GridScope(roots: [library.rootA]))
        let counts = try await library.database.counts(for: query)

        #expect(counts.total == 3, "the grid itself is scoped")
        // But the sibling source still shows its own count, or there would be no
        // way to see what clicking it would give you.
        #expect(counts.byRoot[library.rootA] == 3)
        #expect(counts.byRoot[library.rootB] == 2)
        // Cameras are counted within the selected source.
        #expect(counts.byCameraModel["R5"] == 3)
        #expect(counts.byCameraModel["A7 IV"] == nil)
        #expect(counts.unknownCamera == 0)
    }
}

@Test func allMediaCountsTheLibraryNotTheSelection() async throws {
    try await withLibrary { library in
        _ = try await makeFixture(library)

        let scoped = GridQuery(
            scope: GridScope(folders: [FolderScope(rootID: library.rootA, relativePath: "100CANON")])
        )
        let counts = try await library.database.counts(for: scoped)

        #expect(counts.total == 2, "the subfolder")
        #expect(counts.unscoped == 5, "and the row above it, which is the way back out")

        // The filter is not scope, so All Media honours it.
        var filtered = scoped
        filtered.filter = GridFilter(kinds: [.video])
        #expect(try await library.database.counts(for: filtered).unscoped == 1)
    }
}

@Test func allMediaClearsTheMissingSelectionButNotTheMissingFilter() async throws {
    try await withLibrary { library in
        let fixture = try await makeFixture(library)
        try await library.database.markFilesMissing([fixture["100CANON/IMG_0001.CR3"]])

        // Selecting the sidebar's missing row is a selection, and All Media is
        // the row that undoes it — otherwise it advertises the count of the very
        // thing you clicked it to get out of.
        let selected = GridQuery(filter: GridFilter(missing: .only))
        let counts = try await library.database.counts(for: selected)
        #expect(counts.total == 1)
        #expect(counts.unscoped == 5, "what clicking All Media actually gives you")

        // Hiding them is a filter, and All Media does not re-admit what the
        // toolbar is hiding.
        let hidden = GridQuery(filter: GridFilter(missing: .excluded))
        #expect(try await library.database.counts(for: hidden).unscoped == 4)
    }
}

@Test func unknownCameraCollectsFilesPassBHasNotReached() async throws {
    try await withLibrary { library in
        let fixture = try await makeFixture(library)
        try await storeCamera("R5", captureOffset: nil, for: fixture["100CANON/IMG_0001.CR3"], in: library)

        let counts = try await library.database.counts(for: GridQuery())
        #expect(counts.byCameraModel["R5"] == 1)
        #expect(counts.unknownCamera == 4, "the section fills in progressively rather than being wrong")
    }
}

@Test func missingCountDrivesTheConditionalSidebarRow() async throws {
    try await withLibrary { library in
        let fixture = try await makeFixture(library)
        #expect(try await library.database.counts(for: GridQuery()).missing == 0)

        try await library.database.markFilesMissing([fixture["100CANON/IMG_0001.CR3"]])
        #expect(try await library.database.counts(for: GridQuery()).missing == 1)
    }
}

@Test func folderTreeComesFromTheDatabaseWithRecursiveCounts() async throws {
    try await withLibrary { library in
        _ = try await makeFixture(library)
        _ = try await library.matcher.resolve([
            observedFile(root: library.rootA, volume: library.local, path: "100CANON/SUB/IMG_0009.CR3", inode: 800)
        ])

        let tree = try await library.database.folderTree(forRoot: library.rootA)
        #expect(tree.fileCount == 4)
        #expect(tree.children.map(\.name) == ["100CANON", "101CANON"])

        let hundred = try #require(tree.children.first { $0.name == "100CANON" })
        #expect(hundred.fileCount == 3, "recursive: includes the subfolder")
        #expect(hundred.relativePath == "100CANON")
        #expect(hundred.children.map(\.name) == ["SUB"])
        #expect(hundred.children.first?.relativePath == "100CANON/SUB")
        #expect(hundred.children.first?.fileCount == 1)
    }
}

// MARK: - Observation

@Test func theGridObservationEmitsAgainWhenPassBLands() async throws {
    try await withLibrary { library in
        let fixture = try await makeFixture(library)
        var iterator = library.database.observeItems(GridQuery()).makeAsyncIterator()

        let initial = try #require(try await iterator.next())
        #expect(initial.first?.filename == "CLIP_0001.MOV")

        // EXIF arrives and moves a frame to the front. Nobody invalidates
        // anything; the observation is what re-sorts the grid.
        try await storeCamera("R5", captureOffset: 10, for: fixture["100CANON/IMG_0001.CR3"], in: library)

        let updated = try #require(try await iterator.next())
        #expect(updated.first?.filename == "IMG_0001.CR3")
        #expect(updated.first?.captureDate?.source == .exifOriginal)
    }
}
