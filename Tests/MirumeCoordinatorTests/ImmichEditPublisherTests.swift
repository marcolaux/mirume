import CoreGraphics
import CryptoKit
import Foundation
import GRDB
import ImageIO
import MirumeCore
@testable import MirumeDB
import MirumeImmich
import Testing
import UniformTypeIdentifiers
@testable import MirumeCoordinator

// MARK: - A tiny Immich: scan and stacks

private final class PublishServer: @unchecked Sendable {
    struct Request: Sendable {
        let method: String
        let path: String
        let body: Data?
        var json: [String: Any] {
            guard let body, let object = try? JSONSerialization.jsonObject(with: body) as? [String: Any] else { return [:] }
            return object
        }
    }

    let host = "p-\(UUID().uuidString.lowercased()).immich.test"
    private let lock = NSLock()
    private var log: [Request] = []
    private var stackStatus = 201
    private var scanStatus = 204

    init() { PublishRegistry.shared.register(host: host, server: self) }
    deinit { PublishRegistry.shared.unregister(host: host) }

    var requests: [Request] { lock.withLock { log } }
    var scans: [Request] { requests.filter { $0.path.hasSuffix("/scan") } }
    var stacks: [Request] { requests.filter { $0.method == "POST" && $0.path == "/api/stacks" } }
    func setStackStatus(_ status: Int) { lock.withLock { stackStatus = status } }
    func setScanStatus(_ status: Int) { lock.withLock { scanStatus = status } }

    func makeClient() -> ImmichClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [PublishProtocol.self]
        return ImmichClient(serverURL: URL(string: "https://\(host)")!, apiKey: "key",
                            session: URLSession(configuration: config))
    }

    fileprivate func respond(_ request: Request) -> (Int, Data) {
        lock.withLock {
            log.append(request)
            if request.path.hasSuffix("/scan") { return (scanStatus, Data()) }
            if request.method == "POST", request.path == "/api/stacks" {
                if stackStatus >= 400 { return (stackStatus, Data(#"{"message":"Asset is already in a stack"}"#.utf8)) }
                let ids = request.json["assetIds"] as? [String] ?? []
                let members = ids.map { #"{"id":"\#($0)"}"# }.joined(separator: ",")
                return (stackStatus, Data(#"{"id":"stack-\#(ids.first ?? "")","primaryAssetId":"\#(ids.first ?? "")","assets":[\#(members)]}"#.utf8))
            }
            return (404, Data())
        }
    }
}

private final class PublishRegistry: @unchecked Sendable {
    static let shared = PublishRegistry()
    private let lock = NSLock()
    private var servers: [String: PublishServer] = [:]
    func register(host: String, server: PublishServer) { lock.withLock { servers[host] = server } }
    func unregister(host: String) { lock.withLock { servers[host] = nil } }
    func server(for host: String) -> PublishServer? { lock.withLock { servers[host] } }
}

private final class PublishProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        guard let url = request.url, let host = url.host, let server = PublishRegistry.shared.server(for: host) else {
            client?.urlProtocol(self, didFailWithError: URLError(.cannotFindHost))
            return
        }
        var body = request.httpBody
        if body == nil, let stream = request.httpBodyStream {
            stream.open()
            var data = Data()
            var buffer = [UInt8](repeating: 0, count: 4096)
            while stream.hasBytesAvailable {
                let n = stream.read(&buffer, maxLength: buffer.count)
                if n <= 0 { break }
                data.append(buffer, count: n)
            }
            stream.close()
            body = data
        }
        let (status, data) = server.respond(.init(method: request.httpMethod ?? "GET", path: url.path, body: body))
        let response = HTTPURLResponse(url: url, statusCode: status, httpVersion: nil,
                                       headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: data)
        client?.urlProtocolDidFinishLoading(self)
    }
    override func stopLoading() {}
}

// MARK: - Fixture

private let account = "acct-1"
private let epoch = Date(timeIntervalSince1970: 1_700_000_000)

/// A library with a scanned "Photos" source (A.jpg, Day2/B.jpg), an Immich
/// account that knows both, and an edits folder outside the source.
private final class World: @unchecked Sendable {
    let base: URL
    let photos: URL
    let edits: URL
    let database: LibraryDatabase
    let server = PublishServer()
    var fileA = FileID()
    var fileB = FileID()

    init() async throws {
        base = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("publish-\(UUID().uuidString)")
        photos = base.appendingPathComponent("Photos")
        edits = base.appendingPathComponent("Edits")
        try FileManager.default.createDirectory(at: edits, withIntermediateDirectories: true)
        try Self.writeJPEG(photos.appendingPathComponent("A.jpg"), seed: 1)
        try Self.writeJPEG(photos.appendingPathComponent("Day2/B.jpg"), seed: 2)

        let libraryDir = base.appendingPathComponent("Library")
        let location = DatabaseLocation(directory: libraryDir)
        try location.prepare()
        database = try LibraryDatabase(location: location)
        let coordinator = ScanCoordinator(library: database)
        for await _ in await coordinator.ingest([photos]) {}

        try await database.upsertImmichAccount(
            ImmichAccountRecord(id: account, serverURL: "https://\(server.host)", userID: "u", displayName: "M"))
        let rows: [(id: FileID, name: String, path: String)] = try await database.pool.read { db in
            try Row.fetchAll(db, sql: """
                SELECT f.id AS id, f.filename AS name, r.path || '/' || f.relative_path AS path
                FROM file f JOIN root r ON r.key = f.root_key
                """).compactMap { row in
                guard let id: FileID = row["id"], let name: String = row["name"], let path: String = row["path"]
                else { return nil }
                return (id, name, path)
            }
        }
        var assets: [ImmichAssetRecord] = []
        for (id, name, path) in rows {
            if name == "A.jpg" { fileA = id } else { fileB = id }
            assets.append(Self.asset("orig-\(name)", path: path))
        }
        try await database.upsertImmichAssets(assets)
        try await database.linkImmichAssets()
    }

    deinit { try? FileManager.default.removeItem(at: base) }

    static func asset(_ id: String, path: String) -> ImmichAssetRecord {
        ImmichAssetRecord(
            assetID: id, accountID: account, ownerID: "owner", originalPath: "/data" + path, localPath: path,
            type: "IMAGE", isTrashed: false, rating: nil, width: 10, height: 10,
            fileCreatedAt: epoch, fileModifiedAt: epoch, updatedAt: epoch)
    }

    static func writeJPEG(_ url: URL, seed: Int) throws {
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        let w = 96 + seed, h = 64 + seed
        let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0,
                            space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
        ctx.setFillColor(CGColor(red: 0.2 * Double(seed), green: 0.4, blue: 0.6, alpha: 1))
        ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
        let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.jpeg.identifier as CFString, 1, nil)!
        CGImageDestinationAddImage(dest, ctx.makeImage()!, nil)
        _ = CGImageDestinationFinalize(dest)
    }

    func recipe(_ exposure: Double) -> EditRecipe {
        var recipe = EditRecipe()
        recipe.exposure = .init()
        recipe.exposure?.exposure = exposure
        return recipe
    }

    /// A publisher whose "mirror sync" indexes whatever is under the edits
    /// folder, as Immich's scan and the mirror would.
    func publisher(now: @escaping @Sendable () -> Date = { Date() },
                   sourceRoots extra: [URL] = [],
                   holdVolume: ImmichEditPublisher.VolumeHold? = nil) -> ImmichEditPublisher {
        let database = self.database
        let edits = self.edits
        let photos = self.photos
        return ImmichEditPublisher(
            library: database, client: server.makeClient(), accountID: account,
            sourceRoots: { [photos] + extra },
            dataFolders: [],
            syncMirror: {
                guard let walker = FileManager.default.enumerator(at: edits, includingPropertiesForKeys: nil) else { return }
                var found: [ImmichAssetRecord] = []
                for case let url as URL in walker.allObjects where url.lastPathComponent.contains("__edit") {
                    found.append(World.asset("render-\(url.lastPathComponent)", path: url.path))
                }
                try? await database.upsertImmichAssets(found)
            },
            holdVolume: holdVolume,
            now: now,
            sleep: { _ in },
            backoff: [.seconds(0), .seconds(0)])
    }

    func config(isEnabled: Bool = true, root: URL? = nil, rest: Double = 0, format: ImmichEditPublisher.Format = .heic,
                libraryID: String? = "lib-1") -> ImmichEditPublisher.Config {
        .init(editsRoot: root ?? edits, isEnabled: isEnabled, format: format, restSeconds: rest, libraryID: libraryID)
    }

    func digest(of folder: URL) throws -> [String: String] {
        var out: [String: String] = [:]
        let walker = FileManager.default.enumerator(at: folder, includingPropertiesForKeys: [.isRegularFileKey])!
        for case let url as URL in walker.allObjects {
            guard (try url.resourceValues(forKeys: [.isRegularFileKey])).isRegularFile == true else { continue }
            let mtime = (try url.resourceValues(forKeys: [.contentModificationDateKey])).contentModificationDate
            out[url.path] = SHA256.hash(data: try Data(contentsOf: url)).map { String(format: "%02x", $0) }.joined()
                + "@\(mtime?.timeIntervalSince1970 ?? 0)"
        }
        return out
    }

    func files(under folder: URL) -> [String] {
        let walker = FileManager.default.enumerator(at: folder, includingPropertiesForKeys: [.isRegularFileKey])!
        return walker.allObjects.compactMap { ($0 as? URL).flatMap { $0.hasDirectoryPath ? nil : $0.path } }.sorted()
    }
}

// MARK: - Guards

@Suite("Immich edit publisher: guards")
struct ImmichPublishGuardTests {
    @Test("The edits root may not be, contain, or sit inside a source folder, or the app's data")
    func rootValidation() throws {
        let base = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("guard-\(UUID().uuidString)")
        let source = base.appendingPathComponent("Photos")
        let outside = base.appendingPathComponent("Edits")
        let data = base.appendingPathComponent("AppData")
        for folder in [source, outside, data, source.appendingPathComponent("Sub")] {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        }
        defer { try? FileManager.default.removeItem(at: base) }

        #expect(ImmichPublishGuard.validate(editsRoot: outside, sourceRoots: [source], dataFolders: [data]) == nil)
        #expect(ImmichPublishGuard.validate(editsRoot: source, sourceRoots: [source], dataFolders: [data])
            == .insideSourceRoot(source.path))
        #expect(ImmichPublishGuard.validate(editsRoot: source.appendingPathComponent("Sub"),
                                            sourceRoots: [source], dataFolders: []) == .insideSourceRoot(source.path))
        #expect(ImmichPublishGuard.validate(editsRoot: base, sourceRoots: [source], dataFolders: [])
            == .containsSourceRoot(source.path))
        #expect(ImmichPublishGuard.validate(editsRoot: data, sourceRoots: [], dataFolders: [data]) == .insideAppData)
        #expect(ImmichPublishGuard.validate(editsRoot: base.appendingPathComponent("Nope"),
                                            sourceRoots: [], dataFolders: []) == .notAFolder)
        // A lookalike name is not inside.
        let lookalike = base.appendingPathComponent("PhotosEdits")
        try FileManager.default.createDirectory(at: lookalike, withIntermediateDirectories: true)
        #expect(ImmichPublishGuard.validate(editsRoot: lookalike, sourceRoots: [source], dataFolders: []) == nil)
    }

    @Test("Render paths are built under the root, never climb out, and name copies")
    func renderURLs() throws {
        let root = URL(fileURLWithPath: "/Volumes/NAS/Edits")
        func candidate(_ relative: String, copy: Int = 0, rootPath: String = "/Users/m/Photos/Japan") -> PublishCandidate {
            PublishCandidate(version: AssetID(FileID()), copyNumber: copy, recipeHash: "h", editedAt: epoch,
                             rootPath: rootPath, relativePath: relative, kind: "photo", isMissing: false,
                             immichAssetID: "a")
        }
        #expect(ImmichPublishGuard.renderURL(editsRoot: root, candidate: candidate("Day1/IMG_1.CR3"), fileExtension: "heic")?.path
            == "/Volumes/NAS/Edits/Japan/Day1/IMG_1__edit.heic")
        #expect(ImmichPublishGuard.renderURL(editsRoot: root, candidate: candidate("IMG_1.CR3", copy: 1), fileExtension: "jpg")?.path
            == "/Volumes/NAS/Edits/Japan/IMG_1__edit-2.jpg")
        #expect(ImmichPublishGuard.renderURL(editsRoot: root, candidate: candidate("IMG_1.CR3", copy: 3), fileExtension: "jpg")?.path
            == "/Volumes/NAS/Edits/Japan/IMG_1__edit-4.jpg")
        #expect(ImmichPublishGuard.renderURL(editsRoot: root, candidate: candidate("../../etc/passwd"), fileExtension: "heic") == nil)
        #expect(ImmichPublishGuard.renderURL(editsRoot: root, candidate: candidate("a/../b.jpg"), fileExtension: "heic") == nil)
        #expect(ImmichPublishGuard.renderURL(editsRoot: root, candidate: candidate("/abs.jpg"), fileExtension: "heic") == nil)
        #expect(ImmichPublishGuard.renderURL(editsRoot: root, candidate: candidate("x.jpg", rootPath: "/"), fileExtension: "heic") == nil)
    }

    @Test("mayWrite: only render-named files under the root and clear of every source")
    func mayWrite() {
        let root = URL(fileURLWithPath: "/Volumes/NAS/Edits")
        let sources = [URL(fileURLWithPath: "/Volumes/NAS/Photos")]
        func ok(_ path: String) -> Bool { ImmichPublishGuard.mayWrite(URL(fileURLWithPath: path), editsRoot: root, sourceRoots: sources) }
        #expect(ok("/Volumes/NAS/Edits/Photos/A__edit.heic"))
        #expect(ok("/Volumes/NAS/Edits/Photos/A__edit-2.jpg"))
        #expect(!ok("/Volumes/NAS/Edits/Photos/A.heic"))
        #expect(!ok("/Volumes/NAS/Photos/A__edit.heic"))
        #expect(!ok("/Volumes/NAS/Elsewhere/A__edit.heic"))
        #expect(!ok("/Volumes/NAS/Edits/../Photos/A__edit.heic".replacingOccurrences(of: "/Edits/..", with: "")))
        // A source folder inside the root would put a render among originals.
        #expect(!ImmichPublishGuard.mayWrite(
            URL(fileURLWithPath: "/Volumes/NAS/Edits/Photos/A__edit.heic"), editsRoot: root,
            sourceRoots: [URL(fileURLWithPath: "/Volumes/NAS/Edits/Photos")]))
    }
}

// MARK: - Publishing

@Suite("Immich edit publisher")
struct ImmichEditPublisherTests {
    @Test("Off by default: nothing is written and nothing is asked of the server")
    func offByDefault() async throws {
        let world = try await World()
        try await world.database.setRecipe(world.recipe(0.5), for: AssetID(world.fileA))
        let publisher = world.publisher()

        await publisher.tick()                              // default config
        await publisher.configure(world.config(isEnabled: false))
        await publisher.tick()                              // root chosen, switch off
        var paused = world.config()
        paused.isPaused = true
        await publisher.configure(paused)
        await publisher.tick()

        #expect(world.files(under: world.edits).isEmpty)
        #expect(world.server.requests.isEmpty)
        #expect(await publisher.publishedCount() == 0)
    }

    @Test("A rested edit is rendered under the edits root, recorded, scanned and stacked; originals untouched")
    func publishesAndStacks() async throws {
        let world = try await World()
        let before = try world.digest(of: world.photos)
        try await world.database.setRecipe(world.recipe(0.5), for: AssetID(world.fileA))
        try await world.database.setRecipe(world.recipe(-0.5), for: AssetID(world.fileB))
        let publisher = world.publisher()
        await publisher.configure(world.config())
        await publisher.tick()

        let expected = [
            world.edits.appendingPathComponent("Photos/A__edit.heic").path,
            world.edits.appendingPathComponent("Photos/Day2/B__edit.heic").path,
        ]
        let written = world.files(under: world.edits)
        #expect(written.map { URL(fileURLWithPath: $0).resolvingSymlinksInPath().path }
            == expected.map { URL(fileURLWithPath: $0).resolvingSymlinksInPath().path }.sorted())
        // Only renders, no temporary leftovers.
        #expect(written.allSatisfy { !URL(fileURLWithPath: $0).lastPathComponent.hasPrefix(".") })

        let ledger = try await world.database.publishedRenders(accountID: account)
        #expect(ledger.count == 2)
        #expect(ledger.allSatisfy { $0.stackState == .stacked && $0.assetID != nil && $0.stackID != nil })

        // Scanned, and stacked with the render first.
        #expect(!world.server.scans.isEmpty)
        #expect(world.server.scans.allSatisfy { $0.path == "/api/libraries/lib-1/scan" })
        let stack = try #require(world.server.stacks.first(where: {
            ($0.json["assetIds"] as? [String])?.last == "orig-A.jpg"
        }))
        let ids = stack.json["assetIds"] as? [String] ?? []
        #expect(ids.count == 2 && ids[0].hasPrefix("render-") && ids[1] == "orig-A.jpg")

        // The originals' bytes and mtimes are what they were.
        #expect(try world.digest(of: world.photos) == before)
        let status = await publisher.status
        #expect(status.published == 2 && status.pending == 0)
    }

    @Test("INVARIANT: a publish run changes no original, and adds only render files under the edits root")
    func publishNeverTouchesSourceMedia() async throws {
        let world = try await World()
        let sourcesBefore = try world.digest(of: world.photos)
        let everythingBefore = Set(world.files(under: world.base))

        try await world.database.setRecipe(world.recipe(0.6), for: AssetID(world.fileA))
        try await world.database.setRecipe(world.recipe(-0.4), for: AssetID(world.fileB))
        let copy = try #require(try await world.database.createVirtualCopy(of: AssetID(world.fileA)))
        try await world.database.setRecipe(world.recipe(1.2), for: copy.assetID)
        let publisher = world.publisher()
        await publisher.configure(world.config())
        await publisher.tick()
        // Re-edit and reset in the same session, too.
        try await world.database.setRecipe(world.recipe(0.9), for: AssetID(world.fileA))
        try await world.database.setRecipe(nil, for: AssetID(world.fileB))
        await publisher.tick()

        // Every source byte and mtime as it was.
        #expect(try world.digest(of: world.photos) == sourcesBefore)
        // New files anywhere: only renders, only under the edits root (the
        // library's own database folder is not a source or an edit).
        let added = Set(world.files(under: world.base)).subtracting(everythingBefore)
        let library = world.base.appendingPathComponent("Library").path
        for path in added where !path.hasPrefix(library) && !path.hasPrefix("/private" + library) {
            let resolved = URL(fileURLWithPath: path).resolvingSymlinksInPath().path
            let edits = world.edits.resolvingSymlinksInPath().path
            #expect(resolved.hasPrefix(edits + "/"), "\(path) is outside the edits root")
            #expect(URL(fileURLWithPath: path).lastPathComponent.contains("__edit"), "\(path) is not a render")
        }
        #expect(!added.isEmpty)
    }

    @Test("Each read of an original is held on its volume and released, success or failure")
    func readsHoldTheVolume() async throws {
        let world = try await World()
        let log = HoldLog()
        let publisher = world.publisher(holdVolume: { url in
            log.began(url)
            return { log.ended(url) }
        })
        await publisher.configure(world.config())
        try await world.database.setRecipe(world.recipe(0.5), for: AssetID(world.fileA))
        try await world.database.setRecipe(world.recipe(0.5), for: AssetID(world.fileB))
        await publisher.tick()

        #expect(log.began.count == 2)
        #expect(log.began.sorted() == log.ended.sorted())
        #expect(Set(log.began.map { URL(fileURLWithPath: $0).lastPathComponent }) == ["A.jpg", "B.jpg"])

        // An original that can't be read still releases its hold.
        try await world.database.setRecipe(world.recipe(0.9), for: AssetID(world.fileA))
        try FileManager.default.removeItem(at: world.photos.appendingPathComponent("A.jpg"))
        await publisher.tick()
        #expect(log.began.count == 3 && log.ended.count == 3)
        #expect(await publisher.status.lastError != nil)
    }

    @Test("A recipe must rest first; leaving the photo or Publish Now skips the wait")
    func restPeriod() async throws {
        let world = try await World()
        try await world.database.setRecipe(world.recipe(0.5), for: AssetID(world.fileA))
        let start = Date()
        // The publisher's clock, advanced by hand.
        let clock = ClockBox(start)
        let publisher = world.publisher(now: { clock.date })
        await publisher.configure(world.config(rest: 30))

        clock.date = start.addingTimeInterval(5)
        await publisher.tick()
        #expect(world.files(under: world.edits).isEmpty)

        await publisher.noteIdle(AssetID(world.fileA))
        await publisher.tick()
        #expect(world.files(under: world.edits).count == 1)

        // Publish Now, for a second photo still inside its rest.
        try await world.database.setRecipe(world.recipe(0.7), for: AssetID(world.fileB))
        await publisher.tick()
        #expect(world.files(under: world.edits).count == 1)
        await publisher.publishNow()
        await publisher.tick()
        #expect(world.files(under: world.edits).count == 2)

        // And by the clock alone.
        try await world.database.setRecipe(world.recipe(0.9), for: AssetID(world.fileA))
        clock.date = start.addingTimeInterval(500)
        await publisher.tick()
        let row = try #require(try await world.database.publishedRenders(accountID: account)
            .first { $0.fileID == world.fileA })
        #expect(row.recipeHash == world.recipe(0.9).contentHash)
    }

    @Test("A file at the target that is not in the ledger is never touched, and is reported")
    func foreignFileIsLeftAlone() async throws {
        let world = try await World()
        let target = world.edits.appendingPathComponent("Photos/A__edit.heic")
        try FileManager.default.createDirectory(at: target.deletingLastPathComponent(), withIntermediateDirectories: true)
        let theirs = Data("someone else's file".utf8)
        try theirs.write(to: target)

        try await world.database.setRecipe(world.recipe(0.5), for: AssetID(world.fileA))
        let publisher = world.publisher()
        await publisher.configure(world.config())
        await publisher.tick()

        #expect(try Data(contentsOf: target) == theirs)
        #expect(try await world.database.publishedRenders(accountID: account).isEmpty)
        let message = try #require(await publisher.status.lastError)
        #expect(message.contains("A__edit.heic") && message.contains("left alone"))
        #expect(world.server.stacks.isEmpty)
    }

    @Test("A re-edit overwrites the recorded file in place; the asset and the stack survive")
    func reEditKeepsStack() async throws {
        let world = try await World()
        try await world.database.setRecipe(world.recipe(0.5), for: AssetID(world.fileA))
        let publisher = world.publisher()
        await publisher.configure(world.config())
        await publisher.tick()
        let first = try #require(try await world.database.publishedRenders(accountID: account).first)
        let firstBytes = try Data(contentsOf: URL(fileURLWithPath: first.path))
        #expect(world.server.stacks.count == 1)

        try await world.database.setRecipe(world.recipe(1.5), for: AssetID(world.fileA))
        await publisher.tick()

        let second = try #require(try await world.database.publishedRenders(accountID: account).first)
        #expect(second.path == first.path)
        #expect(second.recipeHash == world.recipe(1.5).contentHash)
        #expect(second.assetID == first.assetID && second.stackID == first.stackID)
        #expect(try Data(contentsOf: URL(fileURLWithPath: second.path)) != firstBytes)
        // No second stack for the same pair.
        #expect(world.server.stacks.count == 1)
        #expect(world.files(under: world.edits).count == 1)
    }

    @Test("Resetting an edit to identity removes our render, and only ours")
    func resetDeletesOurRender() async throws {
        let world = try await World()
        try await world.database.setRecipe(world.recipe(0.5), for: AssetID(world.fileA))
        let publisher = world.publisher()
        await publisher.configure(world.config())
        await publisher.tick()
        let row = try #require(try await world.database.publishedRenders(accountID: account).first)
        let neighbour = URL(fileURLWithPath: row.path).deletingLastPathComponent().appendingPathComponent("keep.txt")
        try Data("mine".utf8).write(to: neighbour)

        try await world.database.setRecipe(nil, for: AssetID(world.fileA))
        await publisher.tick()

        #expect(!FileManager.default.fileExists(atPath: row.path))
        #expect(try await world.database.publishedRenders(accountID: account).isEmpty)
        #expect(FileManager.default.fileExists(atPath: neighbour.path))
    }

    @Test("A photo removed from the library keeps its render: that was not an edit")
    func removedPhotoKeepsRender() async throws {
        let world = try await World()
        try await world.database.setRecipe(world.recipe(0.5), for: AssetID(world.fileA))
        let publisher = world.publisher()
        await publisher.configure(world.config())
        await publisher.tick()
        let row = try #require(try await world.database.publishedRenders(accountID: account).first)

        try await world.database.pool.write { db in
            try db.execute(sql: "DELETE FROM file WHERE id = ?", arguments: [world.fileA])
        }
        await publisher.tick()
        #expect(FileManager.default.fileExists(atPath: row.path))
        #expect(try await world.database.publishedRenders(accountID: account).count == 1)
    }

    @Test("Turning publishing off stops new work and deletes nothing")
    func offKeepsEverything() async throws {
        let world = try await World()
        try await world.database.setRecipe(world.recipe(0.5), for: AssetID(world.fileA))
        let publisher = world.publisher()
        await publisher.configure(world.config())
        await publisher.tick()
        let row = try #require(try await world.database.publishedRenders(accountID: account).first)

        await publisher.configure(world.config(isEnabled: false))
        // Even a reset edit does not delete while it is off.
        try await world.database.setRecipe(nil, for: AssetID(world.fileA))
        try await world.database.setRecipe(world.recipe(0.5), for: AssetID(world.fileB))
        await publisher.tick()

        #expect(FileManager.default.fileExists(atPath: row.path))
        #expect(try await world.database.publishedRenders(accountID: account).count == 1)
        #expect(world.files(under: world.edits).count == 1)
    }

    @Test("An edits root inside a source folder is refused; nothing is written there")
    func rootInsideSourceIsRefused() async throws {
        let world = try await World()
        let inside = world.photos.appendingPathComponent("Edits")
        try FileManager.default.createDirectory(at: inside, withIntermediateDirectories: true)
        try await world.database.setRecipe(world.recipe(0.5), for: AssetID(world.fileA))
        let before = try world.digest(of: world.photos)

        let publisher = world.publisher()
        await publisher.configure(world.config(root: inside))
        await publisher.tick()

        #expect(world.files(under: inside).isEmpty)
        #expect(try world.digest(of: world.photos) == before)
        #expect(await publisher.status.lastError != nil)
        #expect(world.server.requests.isEmpty)
    }

    @Test("A source folder added later that contains the root stops publishing")
    func laterSourceRootStopsPublishing() async throws {
        let world = try await World()
        try await world.database.setRecipe(world.recipe(0.5), for: AssetID(world.fileA))
        let publisher = world.publisher(sourceRoots: [world.base])      // contains Edits
        await publisher.configure(world.config())
        await publisher.tick()
        #expect(world.files(under: world.edits).isEmpty)
    }

    @Test("An original already in another stack is reported, not touched")
    func stackConflict() async throws {
        let world = try await World()
        world.server.setStackStatus(400)
        try await world.database.setRecipe(world.recipe(0.5), for: AssetID(world.fileA))
        let publisher = world.publisher()
        await publisher.configure(world.config())
        await publisher.tick()

        let row = try #require(try await world.database.publishedRenders(accountID: account).first)
        #expect(row.stackState == .notStacked)
        #expect(row.stackID == nil && row.assetID != nil)
        #expect(await publisher.status.notStacked == 1)
        // Not retried every pass.
        let count = world.server.stacks.count
        await publisher.tick()
        #expect(world.server.stacks.count == count)
    }

    @Test("Virtual copies publish as __edit-2…, beside the original's render")
    func virtualCopies() async throws {
        let world = try await World()
        try await world.database.setRecipe(world.recipe(0.5), for: AssetID(world.fileA))
        let copy = try #require(try await world.database.createVirtualCopy(of: AssetID(world.fileA)))
        try await world.database.setRecipe(world.recipe(-1), for: copy.assetID)
        let publisher = world.publisher()
        await publisher.configure(world.config(format: .jpeg))
        await publisher.tick()

        let names = world.files(under: world.edits).map { URL(fileURLWithPath: $0).lastPathComponent }.sorted()
        #expect(names == ["A__edit-2.jpg", "A__edit.jpg"])
        // Both stack onto the original's asset.
        let stacks = world.server.stacks.compactMap { ($0.json["assetIds"] as? [String])?.last }
        #expect(stacks.filter { $0 == "orig-A.jpg" }.count == 2)
    }

    @Test("Remove Published Renders deletes the ledger's files and nothing else")
    func removeAll() async throws {
        let world = try await World()
        try await world.database.setRecipe(world.recipe(0.5), for: AssetID(world.fileA))
        try await world.database.setRecipe(world.recipe(0.5), for: AssetID(world.fileB))
        let publisher = world.publisher()
        await publisher.configure(world.config())
        await publisher.tick()
        let stranger = world.edits.appendingPathComponent("Photos/other__edit.heic")
        try Data("not ours".utf8).write(to: stranger)

        let removed = try await publisher.removeAllPublished()
        #expect(removed == 2)
        #expect(FileManager.default.fileExists(atPath: stranger.path))
        #expect(try await world.database.publishedRenders(accountID: account).isEmpty)
    }

    @Test("A photo Immich doesn't know is not published")
    func unknownToImmich() async throws {
        let world = try await World()
        try await world.database.pool.write { db in
            try db.execute(
                sql: "UPDATE immich_asset SET file_key = NULL WHERE file_key = (SELECT key FROM file WHERE id = ?)",
                arguments: [world.fileA]
            )
        }
        try await world.database.setRecipe(world.recipe(0.5), for: AssetID(world.fileA))
        let publisher = world.publisher()
        await publisher.configure(world.config())
        await publisher.tick()
        #expect(world.files(under: world.edits).isEmpty)
        #expect(await publisher.status.pending == 0)
    }
}

private final class ClockBox: @unchecked Sendable {
    private let lock = NSLock()
    private var value: Date
    init(_ date: Date) { value = date }
    var date: Date {
        get { lock.withLock { value } }
        set { lock.withLock { value = newValue } }
    }
}

private final class HoldLog: @unchecked Sendable {
    private let lock = NSLock()
    private var starts: [String] = []
    private var stops: [String] = []
    var began: [String] { lock.withLock { starts } }
    var ended: [String] { lock.withLock { stops } }
    func began(_ url: URL) { lock.withLock { starts.append(url.path) } }
    func ended(_ url: URL) { lock.withLock { stops.append(url.path) } }
}
