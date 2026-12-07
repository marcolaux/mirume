import Foundation
import Testing
import MirumeCore
@testable import MirumeDB

/// A clock the test can move forward, so access ordering is deterministic
/// rather than dependent on how fast the machine runs.
final class MutableClock: @unchecked Sendable {
    private let lock = NSLock()
    private var current: Date

    init(_ date: Date = Date(timeIntervalSince1970: 1_700_000_000)) { current = date }

    var date: Date {
        get { lock.withLock { current } }
        set { lock.withLock { current = newValue } }
    }

    func advance(_ seconds: TimeInterval) { date = date.addingTimeInterval(seconds) }

    var closure: @Sendable () -> Date { { [self] in date } }
}

private func withThumbnailStore(
    clock: MutableClock = MutableClock(),
    _ body: (ThumbnailStore) async throws -> Void
) async throws {
    let directory = FileManager.default.temporaryDirectory
        .appending(path: "mirume-thumbs-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
    defer { try? FileManager.default.removeItem(at: directory) }
    let store = try ThumbnailStore(location: DatabaseLocation(directory: directory), now: clock.closure)
    try await body(store)
}

private let source = ThumbnailSource(size: 24_000_000, modificationDate: referenceModificationDate)

@Test func storedThumbnailComesBack() async throws {
    try await withThumbnailStore { store in
        let key = ThumbnailKey(fileID: FileID(), tier: .grid512)
        let bytes = Data(repeating: 0x42, count: 2_048)

        try await store.store(
            .inline(bytes), for: key, source: source,
            pixelWidth: 512, pixelHeight: 341, format: "heic", schemaVersion: 1
        )

        let found = try await store.fetch([ThumbnailRequest(key: key, source: source)])
        let entry = try #require(found[key])
        #expect(entry.payload == .inline(bytes))
        #expect(entry.pixelWidth == 512)
        #expect(entry.format == "heic")
    }
}

@Test func aThumbnailOfSupersededBytesReadsAsAbsent() async throws {
    try await withThumbnailStore { store in
        let key = ThumbnailKey(fileID: FileID(), tier: .grid512)
        try await store.store(
            .inline(Data([1, 2, 3])), for: key, source: source,
            pixelWidth: 512, pixelHeight: 512, format: "heic", schemaVersion: 1
        )

        // The file was re-exported. Serving the old tile would show the previous
        // image under the current filename.
        let newer = ThumbnailSource(
            size: 25_000_000,
            modificationDate: referenceModificationDate.addingTimeInterval(90)
        )
        #expect(try await store.fetch([ThumbnailRequest(key: key, source: newer)]).isEmpty)
    }
}

@Test func generationIDDecidesWhenBothSidesHaveOne() async throws {
    try await withThumbnailStore { store in
        let key = ThumbnailKey(fileID: FileID(), tier: .grid256)
        let generation = Data([0xAA, 0xBB])
        let stored = ThumbnailSource(size: 100, modificationDate: referenceModificationDate, generationID: generation)
        try await store.store(
            .inline(Data([9])), for: key, source: stored,
            pixelWidth: 256, pixelHeight: 256, format: "jpeg", schemaVersion: 1
        )

        // A touch, or a restore that reset the timestamp, moves mtime without
        // changing a byte. Regenerating here would be wasted work.
        let touchedMetadataOnly = ThumbnailSource(
            size: 100,
            modificationDate: referenceModificationDate.addingTimeInterval(500),
            generationID: generation
        )
        #expect(try await store.fetch([ThumbnailRequest(key: key, source: touchedMetadataOnly)]).count == 1)

        // A data-fork write changes it, and must invalidate — this is the case
        // size+mtime can miss entirely, since a same-second rewrite at the same
        // byte count looks identical to them.
        let rewritten = ThumbnailSource(
            size: 100,
            modificationDate: referenceModificationDate,
            generationID: Data([0xCC])
        )
        #expect(try await store.fetch([ThumbnailRequest(key: key, source: rewritten)]).isEmpty)
    }
}

@Test func colourInterpretationIsPartOfTheIdentityOfATile() async throws {
    try await withThumbnailStore { store in
        let fileID = FileID()
        let flat = ThumbnailKey(fileID: fileID, tier: .grid512, colorInterpretationID: .none)
        let corrected = ThumbnailKey(fileID: fileID, tier: .grid512, colorInterpretationID: .log(.sonySLog3))

        try await store.store(
            .inline(Data([0])), for: flat, source: source,
            pixelWidth: 512, pixelHeight: 288, format: "heic", schemaVersion: 1
        )
        try await store.store(
            .inline(Data([1])), for: corrected, source: source,
            pixelWidth: 512, pixelHeight: 288, format: "heic", schemaVersion: 1
        )

        // Two renderings of one clip coexist. Changing a camera's profile makes
        // the old one unreachable instead of showing a flat tile beside a
        // corrected player.
        let found = try await store.fetch([
            ThumbnailRequest(key: flat, source: source),
            ThumbnailRequest(key: corrected, source: source),
        ])
        #expect(found[flat]?.payload == .inline(Data([0])))
        #expect(found[corrected]?.payload == .inline(Data([1])))
    }
}

@Test func accessTimesAreBufferedUntilFlushed() async throws {
    let clock = MutableClock()
    try await withThumbnailStore(clock: clock) { store in
        let key = ThumbnailKey(fileID: FileID(), tier: .loupe2048)
        try await store.store(
            .file(relativePath: "ab/cd/one.heic", byteCount: 900_000), for: key, source: source,
            pixelWidth: 2048, pixelHeight: 1365, format: "heic", schemaVersion: 1
        )

        clock.advance(3600)
        _ = try await store.fetch([ThumbnailRequest(key: key, source: source)])

        // Recording an access per cell per scroll frame would flood the WAL, so
        // nothing is written until the periodic flush.
        let beforeFlush = try await store.lastAccess(of: key)
        #expect(beforeFlush == clock.date.addingTimeInterval(-3600).timeIntervalSince1970)

        try await store.flushAccessLog()
        let afterFlush = try await store.lastAccess(of: key)
        #expect(afterFlush == clock.date.timeIntervalSince1970)
    }
}

@Test func evictionDropsLeastRecentlyUsedPreviewsAndNamesTheirFiles() async throws {
    let clock = MutableClock()
    try await withThumbnailStore(clock: clock) { store in
        let oldest = ThumbnailKey(fileID: FileID(), tier: .loupe2048)
        let newest = ThumbnailKey(fileID: FileID(), tier: .loupe2048)

        try await store.store(
            .file(relativePath: "aa/bb/old.heic", byteCount: 100), for: oldest, source: source,
            pixelWidth: 2048, pixelHeight: 1365, format: "heic", schemaVersion: 1
        )
        clock.advance(60)
        try await store.store(
            .file(relativePath: "cc/dd/new.heic", byteCount: 100), for: newest, source: source,
            pixelWidth: 2048, pixelHeight: 1365, format: "heic", schemaVersion: 1
        )

        #expect(try await store.totalBytes() == 200)

        let evicted = try await store.evictFileBackedEntries(toBudget: 150)
        #expect(evicted == ["aa/bb/old.heic"], "the caller unlinks these; rows go first so a crash leaves an orphan, not a blank cell")
        #expect(try await store.totalBytes() == 100)
        #expect(try await store.fetch([ThumbnailRequest(key: newest, source: source)]).count == 1)
        #expect(try await store.fetch([ThumbnailRequest(key: oldest, source: source)]).isEmpty)
    }
}

@Test func inlineTilesAreEvictedByAgeNotByBudget() async throws {
    let clock = MutableClock()
    try await withThumbnailStore(clock: clock) { store in
        let stale = ThumbnailKey(fileID: FileID(), tier: .grid512)
        let fresh = ThumbnailKey(fileID: FileID(), tier: .grid512)
        try await store.store(
            .inline(Data([1])), for: stale, source: source,
            pixelWidth: 512, pixelHeight: 512, format: "heic", schemaVersion: 1
        )
        clock.advance(86_400 * 200)
        try await store.store(
            .inline(Data([2])), for: fresh, source: source,
            pixelWidth: 512, pixelHeight: 512, format: "heic", schemaVersion: 1
        )

        try await store.evictInlineEntries(notAccessedSince: clock.date.addingTimeInterval(-86_400 * 180))
        #expect(try await store.fetch([ThumbnailRequest(key: stale, source: source)]).isEmpty)
        #expect(try await store.fetch([ThumbnailRequest(key: fresh, source: source)]).count == 1)
    }
}

@Test func bumpingTheSchemaVersionInvalidatesEverythingOlder() async throws {
    try await withThumbnailStore { store in
        let old = ThumbnailKey(fileID: FileID(), tier: .loupe2048)
        let new = ThumbnailKey(fileID: FileID(), tier: .loupe2048)
        try await store.store(
            .file(relativePath: "aa/bb/v1.heic", byteCount: 10), for: old, source: source,
            pixelWidth: 2048, pixelHeight: 2048, format: "heic", schemaVersion: 1
        )
        try await store.store(
            .file(relativePath: "cc/dd/v2.heic", byteCount: 10), for: new, source: source,
            pixelWidth: 2048, pixelHeight: 2048, format: "heic", schemaVersion: 2
        )

        // The conversion maths changed, so every tile rendered by the old code
        // is wrong regardless of whether its source file moved.
        let removed = try await store.purgeEntries(olderThanSchemaVersion: 2)
        #expect(removed == ["aa/bb/v1.heic"])
        #expect(try await store.fetch([ThumbnailRequest(key: new, source: source)]).count == 1)
    }
}

@Test func schemaVersionMetadataRoundTrips() async throws {
    try await withThumbnailStore { store in
        #expect(try await store.metaValue(forKey: ThumbnailStore.schemaVersionKey) == nil)
        try await store.setMetaValue("3", forKey: ThumbnailStore.schemaVersionKey)
        #expect(try await store.metaValue(forKey: ThumbnailStore.schemaVersionKey) == "3")
    }
}

@Test func correctingAProfileDropsTheTilesRenderedUnderTheOldOne() async throws {
    try await withThumbnailStore { store in
        let clip = FileID()
        let other = FileID()
        let wrong = ColorInterpretationID.log(.sonySLog3)
        let right = ColorInterpretationID.log(.panasonicVLog)

        for (file, interpretation) in [(clip, wrong), (clip, right), (other, wrong)] {
            try await store.store(
                .inline(Data([7])), for: ThumbnailKey(fileID: file, tier: .grid512, colorInterpretationID: interpretation),
                source: source, pixelWidth: 512, pixelHeight: 512, format: "heic", schemaVersion: 1
            )
        }
        // A file-backed tier too, since those are the ones whose bytes the
        // caller has to unlink itself.
        try await store.store(
            .file(relativePath: "ab/cd.heic", byteCount: 900_000),
            for: ThumbnailKey(fileID: clip, tier: .loupe2048, colorInterpretationID: wrong),
            source: source, pixelWidth: 2048, pixelHeight: 1365, format: "heic", schemaVersion: 1
        )

        let unlink = try await store.discardEntries(forFiles: [clip], supersededBy: right)
        #expect(unlink == ["ab/cd.heic"], "the caller unlinks what the rows pointed at")

        let keptKey = ThumbnailKey(fileID: clip, tier: .grid512, colorInterpretationID: right)
        #expect(try await store.fetch([ThumbnailRequest(key: keptKey, source: source)])[keptKey] != nil)

        let goneKey = ThumbnailKey(fileID: clip, tier: .grid512, colorInterpretationID: wrong)
        #expect(try await store.fetch([ThumbnailRequest(key: goneKey, source: source)])[goneKey] == nil)

        // Only the files named: another clip still awaiting the same correction
        // keeps its tiles until it is corrected too.
        let untouched = ThumbnailKey(fileID: other, tier: .grid512, colorInterpretationID: wrong)
        #expect(try await store.fetch([ThumbnailRequest(key: untouched, source: source)])[untouched] != nil)
    }
}
