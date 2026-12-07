import Testing
import Foundation
import CoreGraphics
import ImageIO
import UniformTypeIdentifiers
import GRDB
import MirumeCore
@testable import MirumeDB
import MirumeImmich
@testable import MirumeCoordinator

// MARK: - Mock Immich server

/// URLProtocol-backed server with its own host, so suites running in
/// parallel never see each other's traffic. Same technique as the other
/// Immich suites; the handler is set per test.
private final class AlbumServer: @unchecked Sendable {
    struct Request: Sendable {
        let method: String
        let path: String
        let body: Data?

        var json: [String: Any] {
            guard let body, let object = try? JSONSerialization.jsonObject(with: body) as? [String: Any] else { return [:] }
            return object
        }
        var ids: [String] { json["ids"] as? [String] ?? [] }
    }

    let host = "aw-\(UUID().uuidString.lowercased()).immich.test"
    private let lock = NSLock()
    private var handler: @Sendable (Request) -> (Int, Data)
    private var log: [Request] = []

    init(handler: @escaping @Sendable (Request) -> (Int, Data) = { _ in (404, Data()) }) {
        self.handler = handler
        AlbumWriterRegistry.shared.register(host: host, server: self)
    }

    deinit { AlbumWriterRegistry.shared.unregister(host: self.host) }

    var requests: [Request] { lock.withLock { log } }

    func makeClient() -> ImmichClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [AlbumWriterProtocol.self]
        guard let url = URL(string: "https://\(host)") else { preconditionFailure("host") }
        return ImmichClient(serverURL: url, apiKey: "key", session: URLSession(configuration: config))
    }

    fileprivate func respond(_ request: Request) -> (Int, Data) {
        let current = lock.withLock {
            log.append(request)
            return handler
        }
        return current(request)
    }
}

private final class AlbumWriterRegistry: @unchecked Sendable {
    static let shared = AlbumWriterRegistry()
    private let lock = NSLock()
    private var servers: [String: AlbumServer] = [:]
    func register(host: String, server: AlbumServer) { lock.withLock { servers[host] = server } }
    func unregister(host: String) { lock.withLock { servers[host] = nil } }
    func server(for host: String) -> AlbumServer? { lock.withLock { servers[host] } }
}

private final class AlbumWriterProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        guard let url = request.url, let host = url.host,
              let server = AlbumWriterRegistry.shared.server(for: host) else {
            client?.urlProtocol(self, didFailWithError: URLError(.cannotFindHost))
            return
        }
        let body = request.httpBody ?? Self.read(request.httpBodyStream)
        let (status, data) = server.respond(
            .init(method: request.httpMethod ?? "GET", path: url.path, body: body))
        guard let response = HTTPURLResponse(
            url: url, statusCode: status, httpVersion: nil, headerFields: ["Content-Type": "application/json"])
        else {
            client?.urlProtocol(self, didFailWithError: URLError(.badServerResponse))
            return
        }
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: data)
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}

    private static func read(_ stream: InputStream?) -> Data? {
        guard let stream else { return nil }
        stream.open()
        defer { stream.close() }
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 4096)
        while stream.hasBytesAvailable {
            let count = stream.read(&buffer, maxLength: buffer.count)
            if count <= 0 { break }
            data.append(buffer, count: count)
        }
        return data
    }
}

// MARK: - Fixtures

private let account = "acct-1"
private let epoch = Date(timeIntervalSince1970: 1_700_000_000)

private func iso(_ date: Date) -> String {
    Date.ISO8601FormatStyle(includingFractionalSeconds: true).format(date)
}

/// The album the server answers with on create and rename.
private let albumJSON = #"{"id":"alb-1","albumName":"Trip","updatedAt":"\#(iso(epoch))"}"#

/// The per-asset answer rows of a bulk membership request, as a 200 reply.
private func rows(_ rows: String) -> (Int, Data) { (200, Data(rows.utf8)) }

/// A sendable count of how often the writer converged the mirror.
private final class Syncs: @unchecked Sendable {
    private let lock = NSLock()
    private var count = 0
    func bump() { lock.withLock { count += 1 } }
    var value: Int { lock.withLock { count } }
}

/// A library with a scanned "Photos" source (A.jpg, B.jpg, C.jpg), an Immich
/// account that knows A and B — C is the selected file the server has never
/// seen — and a mock server. Same shape as the publisher tests' `World`.
private final class AlbumWorld: @unchecked Sendable {
    let base: URL
    let database: LibraryDatabase
    let server: AlbumServer
    var fileA = FileID()
    var fileB = FileID()
    var fileC = FileID()

    init(server: AlbumServer) async throws {
        base = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("albums-\(UUID().uuidString)")
        let photos = base.appendingPathComponent("Photos")
        for (name, seed) in [("A.jpg", 1), ("B.jpg", 2), ("C.jpg", 3)] {
            try Self.writeJPEG(photos.appendingPathComponent(name), seed: seed)
        }

        let libraryDir = base.appendingPathComponent("Library")
        let location = DatabaseLocation(directory: libraryDir)
        try location.prepare()
        database = try LibraryDatabase(location: location)
        let coordinator = ScanCoordinator(library: database)
        for await _ in await coordinator.ingest([photos]) {}

        try await database.upsertImmichAccount(
            ImmichAccountRecord(id: account, serverURL: "https://\(server.host)", userID: "u1", displayName: "M"))
        let scanned: [(id: FileID, name: String, path: String)] = try await database.pool.read { db in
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
        for (id, name, path) in scanned {
            if name == "A.jpg" { fileA = id } else if name == "B.jpg" { fileB = id } else { fileC = id }
            // C.jpg is deliberately not mirrored: the unselected-file case.
            guard name != "C.jpg" else { continue }
            assets.append(Self.asset("asset-\(name)", path: path))
        }
        try await database.upsertImmichAssets(assets)
        try await database.linkImmichAssets()
        self.server = server
    }

    deinit { try? FileManager.default.removeItem(at: base) }

    static func asset(_ id: String, path: String) -> ImmichAssetRecord {
        ImmichAssetRecord(
            assetID: id, accountID: account, ownerID: "u1", originalPath: "/data" + path, localPath: path,
            type: "IMAGE", isTrashed: false, rating: nil, width: 10, height: 10,
            fileCreatedAt: epoch, fileModifiedAt: epoch, updatedAt: epoch)
    }

    static func writeJPEG(_ url: URL, seed: Int) throws {
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        let w = 96 + seed, h = 64 + seed
        let ctx = try #require(CGContext(
            data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue))
        ctx.setFillColor(CGColor(red: 0.2 * Double(seed), green: 0.4, blue: 0.6, alpha: 1))
        ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
        let dest = try #require(CGImageDestinationCreateWithURL(url as CFURL, UTType.jpeg.identifier as CFString, 1, nil))
        CGImageDestinationAddImage(dest, try #require(ctx.makeImage()), nil)
        _ = CGImageDestinationFinalize(dest)
    }

    func writer(syncs: Syncs) -> ImmichAlbumWriter {
        ImmichAlbumWriter(library: database, client: server.makeClient(), accountID: account) {
            syncs.bump()
        }
    }
}

// MARK: - Tests

@Suite struct ImmichAlbumWriterTests {
    @Test func addCountsPerAssetAnswersAndSkipsUnmirroredFiles() async throws {
        let server = AlbumServer { _ in rows(#"[{"id":"asset-A.jpg","success":true},{"id":"asset-B.jpg","success":false,"error":"duplicate"}]"#) }
        let world = try await AlbumWorld(server: server)
        let outcome = await world.writer(syncs: Syncs())
            .add([AssetID(world.fileA), AssetID(world.fileB), AssetID(world.fileC)], toAlbum: "alb-1")
        #expect(outcome.succeeded == 1)
        #expect(outcome.already == 1)
        #expect(outcome.skipped == 1, "a file Immich has never seen is reported, not fatal")
        #expect(outcome.error == nil)
        let request = try #require(server.requests.first)
        #expect(request.method == "PUT" && request.path == "/api/albums/alb-1/assets")
        #expect(request.ids.sorted() == ["asset-A.jpg", "asset-B.jpg"])
    }

    @Test func virtualCopiesOfOneFileAreOneRequest() async throws {
        let server = AlbumServer { _ in rows(#"[{"id":"asset-A.jpg","success":true}]"#) }
        let world = try await AlbumWorld(server: server)
        let outcome = await world.writer(syncs: Syncs())
            .add([AssetID(world.fileA), AssetID(world.fileA, copy: VirtualCopyID())], toAlbum: "alb-1")
        #expect(outcome.succeeded == 1)
        #expect(outcome.skipped == 0)
        let request = try #require(server.requests.first)
        #expect(request.ids == ["asset-A.jpg"], "membership is the file's, not a version's")
    }

    @Test func removeCountsWhatWasNotThereAsNothingToDo() async throws {
        let server = AlbumServer { _ in
            rows(#"[{"id":"asset-A.jpg","success":true},{"id":"asset-B.jpg","success":false,"error":"not_found"}]"#)
        }
        let world = try await AlbumWorld(server: server)
        let outcome = await world.writer(syncs: Syncs())
            .remove([AssetID(world.fileA), AssetID(world.fileB)], fromAlbum: "alb-1")
        #expect(outcome.succeeded == 1)
        #expect(outcome.already == 1)
        #expect(outcome.error == nil)
        let request = try #require(server.requests.first)
        #expect(request.method == "DELETE" && request.path == "/api/albums/alb-1/assets")
        #expect(request.ids.count == 2)
    }

    @Test func aForbiddenAnswerIsReportedNotThrown() async throws {
        let server = AlbumServer { _ in (403, Data(#"{"message":"Missing permission"}"#.utf8)) }
        let world = try await AlbumWorld(server: server)
        let syncs = Syncs()
        let outcome = await world.writer(syncs: syncs).add([AssetID(world.fileA)], toAlbum: "alb-1")
        #expect(outcome.error == .forbidden)
        #expect(outcome.succeeded == 0 && outcome.skipped == 0)
        #expect(syncs.value == 0, "a failed write does not converge the mirror")
    }

    @Test func anAllSkippedSelectionSendsNothingAndSyncsNothing() async throws {
        let server = AlbumServer { _ in rows("[]") }
        let world = try await AlbumWorld(server: server)
        let syncs = Syncs()
        let outcome = await ImmichAlbumWriter(library: world.database, client: world.server.makeClient(), accountID: account) {
            syncs.bump()
        }.add([AssetID(world.fileC)], toAlbum: "alb-1")
        #expect(outcome.skipped == 1)
        #expect(outcome.error == nil)
        #expect(server.requests.isEmpty)
        #expect(syncs.value == 0)
    }

    @Test func createAlbumFoldsItsAddsIntoOneOutcome() async throws {
        let server = AlbumServer { request in
            request.path == "/api/albums" && request.method == "POST"
                ? (201, Data(albumJSON.utf8))
                : rows(#"[{"id":"asset-A.jpg","success":true},{"id":"asset-B.jpg","success":false,"error":"no_permission"}]"#)
        }
        let world = try await AlbumWorld(server: server)
        let outcome = await world.writer(syncs: Syncs())
            .createAlbum(name: "Trip", adding: [AssetID(world.fileA), AssetID(world.fileB)])
        #expect(outcome.albumName == "Trip")
        #expect(outcome.succeeded == 2, "the album and the one added photo")
        #expect(outcome.noPermission == 1)
        #expect(outcome.error == nil)
        #expect(server.requests.count == 2)
        #expect(server.requests[0].method == "POST" && server.requests[0].path == "/api/albums")
        #expect(server.requests[0].json["albumName"] as? String == "Trip")
        #expect(server.requests[1].method == "PUT" && server.requests[1].path == "/api/albums/alb-1/assets")
    }

    @Test func renameAndDeleteSpeakPATCHAndDELETEAndConverge() async throws {
        let server = AlbumServer { request in
            request.method == "DELETE" ? (204, Data()) : (200, Data(albumJSON.utf8))
        }
        let world = try await AlbumWorld(server: server)
        let syncs = Syncs()
        let writer = ImmichAlbumWriter(library: world.database, client: world.server.makeClient(), accountID: account) {
            syncs.bump()
        }
        let renamed = await writer.renameAlbum(id: "alb-1", to: "New name")
        #expect(renamed.albumName == "Trip")
        #expect(renamed.succeeded == 1 && renamed.error == nil)
        #expect(server.requests.last?.method == "PATCH")

        let deleted = await writer.deleteAlbum(id: "alb-1")
        #expect(deleted.succeeded == 1 && deleted.error == nil)
        #expect(server.requests.last?.method == "DELETE" && server.requests.last?.path == "/api/albums/alb-1")
        #expect(syncs.value == 2, "each successful command converges once")
    }

    @Test func addSendsMoreThanTheChunkLimitInTwoRequests() async throws {
        let server = AlbumServer { _ in rows("[]") }
        // A library with 501 files linked to 501 mirrored assets, seeded
        // directly: the scan path is not what this test is about.
        let dir = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("albums-chunk-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let location = DatabaseLocation(directory: dir)
        try location.prepare()
        let database = try LibraryDatabase(location: location)
        try await database.upsertImmichAccount(
            ImmichAccountRecord(id: account, serverURL: "https://\(server.host)", userID: "u1", displayName: "M"))
        let ids = (0..<501).map { _ in FileID() }
        try await database.pool.write { db in
            try db.execute(sql: """
                INSERT INTO volume (id, mount_point, name, is_local, supports_persistent_ids, first_seen_at, last_seen_at)
                VALUES ('v', '/', 'V', 1, 1, 0, 0)
                """)
            try db.execute(sql: "INSERT INTO root (id, volume_id, path, added_at) VALUES ('r', 'v', '/Photos', 0)")
            for (n, id) in ids.enumerated() {
                try db.execute(sql: """
                    INSERT INTO file (id, root_key, relative_path, filename, filename_lower, file_extension, kind,
                                      volume_id, size, first_seen_at, last_seen_at)
                    VALUES (?, (SELECT key FROM root WHERE id = 'r'), ?, ?, ?, 'jpg', 'photo', 'v', 10, 0, 0)
                    """, arguments: [id.rawValue.uuidString, "\(n).jpg", "\(n).jpg", "\(n).jpg"])
            }
        }
        try await database.upsertImmichAssets(
            ids.enumerated().map { n, id in
                AlbumWorld.asset("asset-\(id.rawValue)", path: "/Photos/\(n).jpg")
            })
        try await database.linkImmichAssets()

        let outcome = await ImmichAlbumWriter(library: database, client: server.makeClient(), accountID: account) {}
            .add(ids.map { AssetID($0) }, toAlbum: "alb-1")
        #expect(outcome.error == nil)
        #expect(outcome.skipped == 0)
        let puts = server.requests.filter { $0.method == "PUT" }
        #expect(puts.count == 2, "501 ids go out as 500 and then 1")
        #expect(puts[0].ids.count == ImmichAlbumWriter.chunkLimit)
        #expect(puts[1].ids.count == 1)
    }
}