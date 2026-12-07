import Foundation
import GRDB
import Testing
import MirumeCore
@testable import MirumeDB

@Suite("Thumbnail cache limits")
struct ThumbnailCacheTests {
    private static let gigabyte: Int64 = 1024 * 1024 * 1024
    private let policy = ThumbnailCachePolicy(
        previewBudget: 1000, minimumFreeSpace: 10 * Self.gigabyte, tileMaxAge: 100
    )
    private let plenty = 500 * Self.gigabyte
    private let source = ThumbnailSource(size: 24_000_000, modificationDate: Date(timeIntervalSince1970: 1_699_000_000))

    private func withStore(
        clock: MutableClock = MutableClock(),
        _ body: (ThumbnailStore, URL) async throws -> Void
    ) async throws {
        let directory = FileManager.default.temporaryDirectory
            .appending(path: "mirume-cache-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: directory) }
        let location = DatabaseLocation(directory: directory)
        try await body(try ThumbnailStore(location: location, now: clock.closure), location.thumbnailDatabaseURL)
    }

    private func preview(_ store: ThumbnailStore, _ name: String, bytes: Int64) async throws {
        try await store.store(
            .file(relativePath: name, byteCount: bytes),
            for: ThumbnailKey(fileID: FileID(), tier: .loupe2048), source: source,
            pixelWidth: 2048, pixelHeight: 1365, format: "heic", schemaVersion: 1
        )
    }

    private func tile(_ store: ThumbnailStore, bytes: Int = 2048) async throws -> ThumbnailKey {
        let key = ThumbnailKey(fileID: FileID(), tier: .grid512)
        try await store.store(
            .inline(Data(repeating: 0x42, count: bytes)), for: key, source: source,
            pixelWidth: 512, pixelHeight: 341, format: "heic", schemaVersion: 1
        )
        return key
    }

    // MARK: The rules

    @Test("New previews stop below the minimum, and exactly at it they do not")
    func allowsNewPreview() {
        #expect(policy.allowsNewPreview(freeBytes: plenty))
        #expect(policy.allowsNewPreview(freeBytes: 10 * Self.gigabyte))
        #expect(!policy.allowsNewPreview(freeBytes: 10 * Self.gigabyte - 1))
    }

    @Test("A volume that will not say does not stop the cache")
    func unknownFreeSpace() {
        #expect(policy.allowsNewPreview(freeBytes: nil))
        #expect(policy.previewTarget(usedBytes: 5000, freeBytes: nil) == 1000)
    }

    @Test("With room, the budget is the limit")
    func budget() {
        #expect(policy.previewTarget(usedBytes: 5000, freeBytes: plenty) == 1000)
        #expect(policy.previewTarget(usedBytes: 500, freeBytes: plenty) == 500)
    }

    @Test("Short of space, previews give back what the disk is short of")
    func shortfall() {
        let policy = ThumbnailCachePolicy(previewBudget: 8 * Self.gigabyte, minimumFreeSpace: 10 * Self.gigabyte, tileMaxAge: 1)
        // 7 GB of previews, 8 GB free: 2 GB short, so 5 GB stay.
        #expect(policy.previewTarget(usedBytes: 7 * Self.gigabyte, freeBytes: 8 * Self.gigabyte) == 5 * Self.gigabyte)
        // More short than there are previews: all of them, and never below zero.
        #expect(policy.previewTarget(usedBytes: 1 * Self.gigabyte, freeBytes: 1 * Self.gigabyte) == 0)
    }

    @Test("The standard limits are the agreed ones")
    func standard() {
        #expect(ThumbnailCachePolicy.standard.previewBudget == 8 * Self.gigabyte)
        #expect(ThumbnailCachePolicy.standard.minimumFreeSpace == 10 * Self.gigabyte)
        #expect(ThumbnailCachePolicy.standard.tileMaxAge == 180 * 24 * 60 * 60)
    }

    // MARK: Trimming

    @Test("Trimming removes the oldest previews and names their files")
    func trimsOldestFirst() async throws {
        let clock = MutableClock()
        try await withStore(clock: clock) { store, _ in
            try await preview(store, "old", bytes: 600)
            clock.advance(10)
            try await preview(store, "new", bytes: 600)
            let dropped = try await store.trim(policy: policy, freeBytes: plenty, includingTiles: false)
            #expect(dropped == ["old"])
            #expect(try await store.usage().previewBytes == 600)
        }
    }

    @Test("Short of disk, previews go even within budget")
    func trimsForDisk() async throws {
        let policy = ThumbnailCachePolicy(previewBudget: 10_000, minimumFreeSpace: 2000, tileMaxAge: 100)
        let clock = MutableClock()
        try await withStore(clock: clock) { store, _ in
            try await preview(store, "old", bytes: 600)
            clock.advance(10)
            try await preview(store, "new", bytes: 600)
            // 1500 free of the 2000 wanted: 500 short.
            let dropped = try await store.trim(policy: policy, freeBytes: 1500, includingTiles: false)
            #expect(dropped == ["old"])
        }
    }

    @Test("Grid tiles go by age, and only when asked")
    func tileAge() async throws {
        let clock = MutableClock()
        try await withStore(clock: clock) { store, _ in
            let old = try await tile(store)
            clock.advance(101)
            let recent = try await tile(store)
            _ = try await store.trim(policy: policy, freeBytes: plenty, includingTiles: false)
            #expect(try await store.fetch([ThumbnailRequest(key: old, source: source)])[old] != nil)

            _ = try await store.trim(policy: policy, freeBytes: plenty, includingTiles: true)
            #expect(try await store.fetch([ThumbnailRequest(key: old, source: source)])[old] == nil)
            #expect(try await store.fetch([ThumbnailRequest(key: recent, source: source)])[recent] != nil)
        }
    }

    @Test("A tile looked at recently survives, once the access is flushed")
    func tileViewedSurvives() async throws {
        let clock = MutableClock()
        try await withStore(clock: clock) { store, _ in
            let key = try await tile(store)
            clock.advance(90)
            _ = try await store.fetch([ThumbnailRequest(key: key, source: source)])
            try await store.flushAccessLog()
            clock.advance(50)
            _ = try await store.trim(policy: policy, freeBytes: plenty, includingTiles: true)
            #expect(try await store.fetch([ThumbnailRequest(key: key, source: source)])[key] != nil)
        }
    }

    // MARK: Giving the space back

    /// SQLite keeps freed pages for reuse, so without this deleting tiles frees
    /// nothing on the disk.
    @Test("Compacting shrinks the file once enough has been freed")
    func compacts() async throws {
        let clock = MutableClock()
        try await withStore(clock: clock) { store, url in
            for _ in 0..<40 { _ = try await tile(store, bytes: 256 * 1024) }
            try await store.flushAccessLog()
            clock.advance(101)
            let fresh = try await tile(store)
            _ = try await store.trim(policy: policy, freeBytes: plenty, includingTiles: true)

            // Too little reclaimable for the threshold: left alone.
            #expect(try store.compactIfWorthwhile(freeBytes: plenty, minimumReclaim: 1 << 40) == false)
            let before = try await store.usage().tileDatabaseBytes
            #expect(try store.compactIfWorthwhile(freeBytes: plenty, minimumReclaim: 1024))
            let after = try await store.usage().tileDatabaseBytes
            #expect(after < before / 4, "\(before) → \(after)")
            let size = try url.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? .max
            #expect(Int64(size) < before / 4, "the file itself: \(size)")
            #expect(try await store.fetch([ThumbnailRequest(key: fresh, source: source)])[fresh] != nil)
        }
    }

    /// VACUUM writes a new copy before it can free the old one: on a nearly full
    /// disk the cure would be what fills it.
    @Test("Compacting does not start without the room to do it")
    func compactNeedsRoom() async throws {
        let clock = MutableClock()
        try await withStore(clock: clock) { store, _ in
            for _ in 0..<40 { _ = try await tile(store, bytes: 256 * 1024) }
            try await store.flushAccessLog()
            clock.advance(101)
            _ = try await tile(store, bytes: 256 * 1024)
            _ = try await store.trim(policy: policy, freeBytes: plenty, includingTiles: true)
            #expect(try store.compactIfWorthwhile(freeBytes: 1024, minimumReclaim: 1024) == false)
        }
    }

    // MARK: Clearing

    @Test("Clearing removes every tile and names every preview file")
    func clears() async throws {
        try await withStore { store, _ in
            try await preview(store, "a", bytes: 100)
            try await preview(store, "b", bytes: 100)
            let key = try await tile(store)
            let dropped = try await store.removeEverything()
            #expect(Set(dropped) == ["a", "b"])
            #expect(try await store.fetch([ThumbnailRequest(key: key, source: source)])[key] == nil)
            #expect(try await store.usage().previewBytes == 0)
        }
    }

    /// A pending access must not resurrect or fail on a row that has gone, and the
    /// schema marker has to survive, or the next launch purges for nothing.
    @Test("Clearing keeps the store's own settings and tolerates pending accesses")
    func clearKeepsMeta() async throws {
        try await withStore { store, _ in
            try await store.setMetaValue("7", forKey: ThumbnailStore.schemaVersionKey)
            let key = try await tile(store)
            _ = try await store.fetch([ThumbnailRequest(key: key, source: source)])
            _ = try await store.removeEverything()
            try await store.flushAccessLog()
            #expect(try await store.metaValue(forKey: ThumbnailStore.schemaVersionKey) == "7")
        }
    }
}
