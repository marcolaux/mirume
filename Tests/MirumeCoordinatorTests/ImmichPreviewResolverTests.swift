import Testing
import Foundation
import CoreGraphics
import ImageIO
import UniformTypeIdentifiers
import MirumeCore
import MirumeDB
@testable import MirumeCoordinator

/// Answers `fileExists` from a set of allowed paths and remembers every question.
private final class FakeDisk: @unchecked Sendable {
    private let lock = NSLock()
    private var allowed: Set<String>
    private var asked: [String] = []

    init(allowing paths: Set<String> = []) { allowed = paths }

    var calls: [String] { lock.withLock { asked } }
    func allow(_ path: String) { lock.withLock { _ = allowed.insert(path) } }

    func exists(_ url: URL) -> Bool {
        let path = url.path(percentEncoded: false)
        return lock.withLock {
            asked.append(path)
            return allowed.contains(path)
        }
    }
}

private let account = "acct-1"
private let owner = "owner-1"

private func previewPath(root: String, assetID: String, ext: String) -> String {
    "\(root)/thumbs/\(owner)/\(assetID.prefix(2))/\(assetID.dropFirst(2).prefix(2))/\(assetID)_preview.\(ext)"
}

private func writeTinyJPEG(to url: URL, seed: Int) throws {
    let w = 32 + seed, h = 24 + seed
    let ctx = try #require(CGContext(
        data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0,
        space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue))
    ctx.setFillColor(CGColor(red: 0.6, green: 0.2, blue: 0.2, alpha: 1))
    ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
    let image = try #require(ctx.makeImage())
    let dest = try #require(CGImageDestinationCreateWithURL(url as CFURL, UTType.jpeg.identifier as CFString, 1, nil))
    CGImageDestinationAddImage(dest, image, nil)
    _ = CGImageDestinationFinalize(dest)
}

/// A library with two scanned files, each linked to a mirrored asset of one
/// account whose media root is mapped to `/Volumes/NAS/immich`.
private func withLinkedFiles(
    assetIDs: [String],
    _ body: (LibraryDatabase, [FileID]) async throws -> Void
) async throws {
    let base = URL(fileURLWithPath: NSTemporaryDirectory())
        .appendingPathComponent("mirume-resolver-\(UUID().uuidString)")
    let root = base.appendingPathComponent("Shoot")
    let libraryDir = base.appendingPathComponent("Library")
    try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    try FileManager.default.createDirectory(at: libraryDir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: base) }
    for (index, _) in assetIDs.enumerated() {
        try writeTinyJPEG(to: root.appendingPathComponent("IMG_\(index).jpg"), seed: index)
    }

    let location = DatabaseLocation(directory: libraryDir)
    try location.prepare()
    let library = try LibraryDatabase(location: location)
    for await _ in await ScanCoordinator(library: library).ingest([root]) {}

    let items = try await library.items(GridQuery())
    #expect(items.count == assetIDs.count)
    let byName = Dictionary(uniqueKeysWithValues: items.map { ($0.filename, $0) })

    try await library.upsertImmichAccount(ImmichAccountRecord(
        id: account, serverURL: "https://immich.test", userID: "u1", displayName: "Alex"))
    try await library.replaceImmichPathMappings(accountID: account, [
        ImmichPathMappingRecord(
            accountID: account, serverPrefix: "/data", localPrefix: "/Volumes/NAS/immich", kind: .mediaRoot
        ),
    ])

    var fileIDs: [FileID] = []
    var records: [ImmichAssetRecord] = []
    for (index, assetID) in assetIDs.enumerated() {
        let item = try #require(byName["IMG_\(index).jpg"])
        fileIDs.append(item.fileID)
        records.append(ImmichAssetRecord(
            assetID: assetID, accountID: account, ownerID: owner,
            originalPath: "/data/upload/ignored-\(index).jpg",
            localPath: item.url.path(percentEncoded: false), type: "IMAGE",
            fileCreatedAt: Date(timeIntervalSince1970: 1_700_000_000),
            fileModifiedAt: Date(timeIntervalSince1970: 1_700_000_000),
            updatedAt: Date(timeIntervalSince1970: 1_700_000_000)))
    }
    try await library.upsertImmichAssets(records)
    #expect(try await library.linkImmichAssets() == assetIDs.count)
    try await body(library, fileIDs)
}

@Suite struct ImmichPreviewResolverTests {
    @Test func noMediaRootMeansNoPreviewAndNoStat() async throws {
        let disk = FakeDisk()
        try await withLinkedFiles(assetIDs: ["abcd1234-0000-4000-8000-000000000001"]) { library, ids in
            // Only an external library mapped: nowhere to look for thumbs/.
            try await library.replaceImmichPathMappings(accountID: account, [
                ImmichPathMappingRecord(accountID: account, serverPrefix: "/mnt/photos", localPrefix: "/Volumes/NAS/Photos"),
            ])
            let resolver = ImmichPreviewResolver(library: library, fileExists: { disk.exists($0) })
            #expect(await resolver.previewURL(for: ids[0]) == nil)
            #expect(disk.calls.isEmpty)
        }
    }

    @Test func findsThePreviewThenNeverAsksAgain() async throws {
        let first = "abcd1234-0000-4000-8000-000000000001"
        let second = "ef019999-0000-4000-8000-000000000002"
        let root = "/Volumes/NAS/immich"
        let disk = FakeDisk(allowing: [
            previewPath(root: root, assetID: first, ext: "webp"),
            previewPath(root: root, assetID: second, ext: "webp"),
        ])

        try await withLinkedFiles(assetIDs: [first, second]) { library, ids in
            let resolver = ImmichPreviewResolver(library: library, fileExists: { disk.exists($0) })

            let url = try #require(await resolver.previewURL(for: ids[0]))
            #expect(url.path(percentEncoded: false) == previewPath(root: root, assetID: first, ext: "webp"))
            // Searched only the media root: jpeg, then webp.
            #expect(disk.calls.count == 2)

            // Resolved: later tiles cost no filesystem access at all.
            let before = disk.calls.count
            let again = try #require(await resolver.previewURL(for: ids[1]))
            #expect(again.path(percentEncoded: false) == previewPath(root: root, assetID: second, ext: "webp"))
            #expect(disk.calls.count == before)
        }
    }

    @Test func missingPreviewExhaustsTheAccountUntilReset() async throws {
        let first = "abcd1234-0000-4000-8000-000000000001"
        let second = "ef019999-0000-4000-8000-000000000002"
        let disk = FakeDisk()

        try await withLinkedFiles(assetIDs: [first, second]) { library, ids in
            let resolver = ImmichPreviewResolver(library: library, fileExists: { disk.exists($0) })

            #expect(await resolver.previewURL(for: ids[0]) == nil)
            #expect(!disk.calls.isEmpty)

            // The mount is not there: do not ask again for every tile.
            let asked = disk.calls.count
            #expect(await resolver.previewURL(for: ids[1]) == nil)
            #expect(disk.calls.count == asked)

            // Remounted: reset makes the account eligible again.
            disk.allow(previewPath(root: "/Volumes/NAS/immich", assetID: second, ext: "jpeg"))
            await resolver.reset()
            let found = try #require(await resolver.previewURL(for: ids[1]))
            #expect(found.path(percentEncoded: false)
                == previewPath(root: "/Volumes/NAS/immich", assetID: second, ext: "jpeg"))
            #expect(disk.calls.count > asked)
        }
    }

    @Test func missingPreviewIsRetriedAfterTheInterval() async throws {
        let first = "abcd1234-0000-4000-8000-000000000001"
        let disk = FakeDisk()
        let clock = TestClock()

        try await withLinkedFiles(assetIDs: [first]) { library, ids in
            let resolver = ImmichPreviewResolver(
                library: library, retryInterval: .seconds(120), now: { clock.now }, fileExists: { disk.exists($0) }
            )
            #expect(await resolver.previewURL(for: ids[0]) == nil)
            let asked = disk.calls.count

            // Inside the interval: not asked again.
            clock.advance(.seconds(60))
            #expect(await resolver.previewURL(for: ids[0]) == nil)
            #expect(disk.calls.count == asked)

            // After it: one early miss does not cost the whole session.
            disk.allow(previewPath(root: "/Volumes/NAS/immich", assetID: first, ext: "jpeg"))
            clock.advance(.seconds(61))
            #expect(await resolver.previewURL(for: ids[0]) != nil)
        }
    }

    @Test func unlinkedFileHasNoPreviewAndCostsNoStat() async throws {
        let disk = FakeDisk()
        try await withLinkedFiles(assetIDs: ["abcd1234-0000-4000-8000-000000000001"]) { library, _ in
            let resolver = ImmichPreviewResolver(library: library, fileExists: { disk.exists($0) })
            #expect(await resolver.previewURL(for: FileID()) == nil)
            #expect(disk.calls.isEmpty)
        }
    }
}

/// A clock the test moves by hand.
private final class TestClock: @unchecked Sendable {
    private let lock = NSLock()
    private var current = ContinuousClock.now

    var now: ContinuousClock.Instant { lock.withLock { current } }
    func advance(_ by: Duration) { lock.withLock { current += by } }
}
