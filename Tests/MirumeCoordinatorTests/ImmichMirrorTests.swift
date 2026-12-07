import Testing
import Foundation
import CoreGraphics
import ImageIO
import UniformTypeIdentifiers
import GRDB
import MirumeCore
import MirumeDB
import MirumeImmich
@testable import MirumeCoordinator

// MARK: - Mock Immich server

/// URLProtocol-backed server with its own host, so suites in parallel never
/// see each other's traffic. Same technique as the MirumeImmich tests.
private final class MirrorServer: @unchecked Sendable {
    struct Request: Sendable {
        let method: String
        let path: String
        let body: Data?

        var json: [String: Any] {
            guard let body, let object = try? JSONSerialization.jsonObject(with: body) as? [String: Any] else { return [:] }
            return object
        }
        var filter: [String: Any] { json["filter"] as? [String: Any] ?? [:] }
        /// The album id of a membership search, nil for an asset listing.
        var albumID: String? { ((filter["albumIds"] as? [String: Any])?["any"] as? [String])?.first }
    }

    let host = "m-\(UUID().uuidString.lowercased()).immich.test"
    private let lock = NSLock()
    private var log: [Request] = []
    private var assetPages: [String: String] = [:]      // cursor ("" = first page) → response JSON
    private var albumsJSON = "[]"
    private var members: [String: [String]] = [:]

    init() { MirrorRegistry.shared.register(host: host, server: self) }
    deinit { MirrorRegistry.shared.unregister(host: host) }

    var requests: [Request] { lock.withLock { log } }
    var listingRequests: [Request] { requests.filter { $0.method == "POST" && $0.albumID == nil } }
    var membershipRequests: [Request] { requests.filter { $0.method == "POST" && $0.albumID != nil } }

    func setAssetPages(_ pages: [String: String]) { lock.withLock { assetPages = pages } }
    func setAlbums(_ json: String) { lock.withLock { albumsJSON = json } }
    func setMembers(_ value: [String: [String]]) { lock.withLock { members = value } }

    func makeClient() -> ImmichClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [MirrorProtocol.self]
        guard let url = URL(string: "https://\(host)") else { preconditionFailure("host") }
        return ImmichClient(serverURL: url, apiKey: "key", session: URLSession(configuration: config))
    }

    fileprivate func respond(_ request: Request) -> (Int, Data) {
        lock.lock()
        defer { lock.unlock() }
        log.append(request)
        switch (request.method, request.path) {
        case ("POST", "/api/search/metadata"):
            if let album = request.albumID {
                let items = (members[album] ?? []).map { assetJSON(id: $0, path: "/data/upload/members/\($0).jpg", updated: epoch) }
                return (200, Data(page(items, next: nil).utf8))
            }
            let cursor = request.json["cursor"] as? String ?? ""
            return (200, Data((assetPages[cursor] ?? page([], next: nil)).utf8))
        case ("GET", "/api/albums"):
            return (200, Data(albumsJSON.utf8))
        default:
            return (404, Data())
        }
    }
}

private final class MirrorRegistry: @unchecked Sendable {
    static let shared = MirrorRegistry()
    private let lock = NSLock()
    private var servers: [String: MirrorServer] = [:]
    func register(host: String, server: MirrorServer) { lock.withLock { servers[host] = server } }
    func unregister(host: String) { lock.withLock { servers[host] = nil } }
    func server(for host: String) -> MirrorServer? { lock.withLock { servers[host] } }
}

private final class MirrorProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        guard let url = request.url, let host = url.host, let server = MirrorRegistry.shared.server(for: host) else {
            client?.urlProtocol(self, didFailWithError: URLError(.cannotFindHost))
            return
        }
        let body = request.httpBody ?? Self.read(request.httpBodyStream)
        let (status, data) = server.respond(.init(method: request.httpMethod ?? "GET", path: url.path, body: body))
        guard let response = HTTPURLResponse(url: url, statusCode: status, httpVersion: "HTTP/1.1", headerFields: nil) else {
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

private let epoch = Date(timeIntervalSince1970: 1_700_000_000)
private let accountID = "acct-1"
private let userID = "u1"
private let checksumBytes = Data(repeating: 0xAB, count: 20)

private func iso(_ date: Date) -> String {
    Date.ISO8601FormatStyle(includingFractionalSeconds: true).format(date)
}

private func jsonString(_ object: Any) -> String {
    guard let data = try? JSONSerialization.data(withJSONObject: object, options: [.sortedKeys]) else { return "null" }
    return String(decoding: data, as: UTF8.self)
}

private func assetJSON(
    id: String,
    owner: String = "o1",
    path: String,
    updated: Date,
    type: String = "IMAGE",
    duration: String = "0:00:00.000000",
    exif: Bool = true
) -> String {
    var object: [String: Any] = [
        "id": id, "ownerId": owner, "type": type,
        "originalPath": path, "originalFileName": (path as NSString).lastPathComponent,
        "checksum": checksumBytes.base64EncodedString(),
        "fileCreatedAt": iso(epoch), "fileModifiedAt": iso(epoch), "updatedAt": iso(updated),
        "isTrashed": false, "isFavorite": true, "width": 1000, "height": 800, "duration": duration,
    ]
    object["exifInfo"] = exif
        ? [
            "make": "SONY", "model": "ILCE-7M4", "lensModel": "FE 35mm", "timeZone": "UTC+2",
            "description": "Harbour", "exifImageWidth": 6000, "exifImageHeight": 4000,
            "iso": 400, "rating": 4, "fNumber": 2.8, "focalLength": 35.0, "exposureTime": "1/250",
            "dateTimeOriginal": iso(epoch),
        ] as [String: Any]
        : NSNull()
    return jsonString(object)
}

private func page(_ items: [String], next: String?) -> String {
    let cursor = next.map { "\"\($0)\"" } ?? "null"
    return "{\"assets\":{\"items\":[\(items.joined(separator: ","))],\"nextCursor\":\(cursor)}}"
}

private func albumJSON(
    id: String, name: String, owner: String, shared: Bool = false,
    users: [(id: String, role: String)] = [], count: Int, updated: Date = epoch
) -> [String: Any] {
    [
        "id": id, "albumName": name, "ownerId": owner,
        "owner": ["id": owner, "name": "Owner \(owner)", "email": "\(owner)@example.test"],
        "albumUsers": users.map { ["user": ["id": $0.id, "name": "User \($0.id)", "email": "x@example.test"], "role": $0.role] },
        "assetCount": count, "shared": shared, "updatedAt": iso(updated),
    ]
}

private func writeTinyJPEG(to url: URL, seed: Int) throws {
    let w = 32 + seed, h = 24 + seed
    let ctx = try #require(CGContext(
        data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0,
        space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue))
    ctx.setFillColor(CGColor(red: 0.3, green: 0.5, blue: 0.2, alpha: 1))
    ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
    let image = try #require(ctx.makeImage())
    let dest = try #require(CGImageDestinationCreateWithURL(url as CFURL, UTType.jpeg.identifier as CFString, 1, nil))
    CGImageDestinationAddImage(dest, image, nil)
    _ = CGImageDestinationFinalize(dest)
}

/// A temp library with one Immich account and the given path mappings.
private func withLibrary(
    mappings: [(server: String, local: String)] = [("/data/upload", "/Volumes/NAS/immich/upload")],
    lastAssetUpdatedAt: Date? = nil,
    _ body: (LibraryDatabase) async throws -> Void
) async throws {
    let dir = URL(fileURLWithPath: NSTemporaryDirectory())
        .appendingPathComponent("mirume-mirror-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: dir) }
    let location = DatabaseLocation(directory: dir)
    try location.prepare()
    let library = try LibraryDatabase(location: location)
    try await library.upsertImmichAccount(ImmichAccountRecord(
        id: accountID, serverURL: "https://immich.test", userID: userID, displayName: "Alex",
        lastAssetUpdatedAt: lastAssetUpdatedAt))
    try await library.replaceImmichPathMappings(
        accountID: accountID,
        mappings.map { ImmichPathMappingRecord(accountID: accountID, serverPrefix: $0.server, localPrefix: $0.local) })
    try await body(library)
}

private func storedAssets(_ library: LibraryDatabase) async throws -> [String: ImmichAssetRecord] {
    try await library.reader.read { db in
        Dictionary(uniqueKeysWithValues: try ImmichAssetRecord.fetchAll(db).map { ($0.assetID, $0) })
    }
}

private func storedAccount(_ library: LibraryDatabase) async throws -> ImmichAccountRecord {
    try #require(try await library.immichAccounts().first { $0.id == accountID })
}

// MARK: - Tests

@Suite struct ImmichMirrorTests {
    private let fixedNow = Date(timeIntervalSince1970: 1_800_000_000)

    private func mirror(_ server: MirrorServer, _ library: LibraryDatabase) -> ImmichMirror {
        ImmichMirror(library: library, client: server.makeClient(), accountID: accountID, now: { [fixedNow] in fixedNow })
    }

    @Test func initialSyncMirrorsEveryPage() async throws {
        let newest = Date(timeIntervalSince1970: 1_717_000_000.25)
        let server = MirrorServer()
        server.setAssetPages([
            "": page([
                assetJSON(id: "photo-a", path: "/data/upload/o1/ab/a.jpg", updated: epoch),
                assetJSON(id: "video-b", path: "/data/upload/o1/cd/b.mp4", updated: newest,
                          type: "VIDEO", duration: "0:00:10.500000", exif: false),
            ], next: "2"),
            "2": page([
                assetJSON(id: "ext-c", path: "/mnt/photos/c.jpg", updated: epoch.addingTimeInterval(5)),
            ], next: nil),
        ])

        try await withLibrary { library in
            let report = try await mirror(server, library).sync()
            #expect(report.assetsSeen == 3)
            #expect(report.wasInitialSync)
            #expect(!report.usedLegacySearch)

            let assets = try await storedAssets(library)
            #expect(assets.count == 3)

            let photo = try #require(assets["photo-a"])
            #expect(photo.localPath == "/Volumes/NAS/immich/upload/o1/ab/a.jpg")
            #expect(photo.originalPath == "/data/upload/o1/ab/a.jpg")
            #expect(photo.checksum == checksumBytes)
            #expect(photo.ownerID == "o1" && photo.type == "IMAGE" && photo.isFavorite && !photo.isTrashed)
            #expect(photo.make == "SONY" && photo.model == "ILCE-7M4" && photo.lensModel == "FE 35mm")
            #expect(photo.timeZone == "UTC+2" && photo.rating == 4 && photo.iso == 400)
            #expect(photo.width == 6000 && photo.height == 4000)
            #expect(photo.fNumber == 2.8 && photo.focalLengthMM == 35 && photo.exposureTimeSeconds == 0.004)
            #expect(photo.dateTimeOriginal == epoch)
            #expect(photo.durationMS == nil)

            let video = try #require(assets["video-b"])
            #expect(video.type == "VIDEO")
            #expect(video.durationMS == 10_500)
            #expect(video.localPath == "/Volumes/NAS/immich/upload/o1/cd/b.mp4")

            let external = try #require(assets["ext-c"])
            #expect(external.localPath == nil)
            #expect(external.originalPath == "/mnt/photos/c.jpg")

            let account = try await storedAccount(library)
            #expect(account.lastAssetUpdatedAt == newest)
            #expect(account.lastSyncAt == fixedNow)
        }

        // Two listing pages, trashed assets asked for, no delta filter.
        let listings = server.listingRequests
        #expect(listings.count == 2)
        let first = try #require(listings.first)
        #expect(first.filter["trashedAt"] == nil)           // includeTrashed on
        #expect(first.filter["updatedAt"] == nil)
        #expect(first.json["withExif"] as? Bool == true)
        #expect(first.json["cursor"] == nil)
        #expect(listings[1].json["cursor"] as? String == "2")
    }

    @Test func deltaReadsFromLastUpdateMinusOverlap() async throws {
        let last = Date(timeIntervalSince1970: 1_717_000_000)
        let server = MirrorServer()
        try await withLibrary(lastAssetUpdatedAt: last) { library in
            let report = try await mirror(server, library).sync()
            #expect(!report.wasInitialSync)
            #expect(report.assetsSeen == 0)
        }

        let request = try #require(server.listingRequests.first)
        let gte = try #require((request.filter["updatedAt"] as? [String: String])?["gte"])
        #expect(gte == iso(last.addingTimeInterval(-ImmichMirror.deltaOverlap)))
        #expect(request.filter["trashedAt"] == nil)
    }

    @Test func albumMembershipIsRefetchedOnlyForChangedAlbums() async throws {
        let server = MirrorServer()
        server.setAssetPages(["": page([
            assetJSON(id: "photo-a", path: "/data/upload/a.jpg", updated: epoch),
            assetJSON(id: "photo-b", path: "/data/upload/b.jpg", updated: epoch),
        ], next: nil)])
        server.setMembers(["alb-own": ["photo-a", "photo-b"], "alb-edit": ["photo-a"], "alb-view": ["photo-b"]])

        func albums(editCount: Int) -> String {
            jsonString([
                albumJSON(id: "alb-own", name: "Mine", owner: userID, count: 2),
                albumJSON(id: "alb-edit", name: "Family", owner: "u2", shared: true,
                          users: [(userID, "editor")], count: editCount),
                albumJSON(id: "alb-view", name: "Theirs", owner: "u3", count: 1),
            ])
        }
        server.setAlbums(albums(editCount: 1))

        try await withLibrary { library in
            let mirror = mirror(server, library)

            let first = try await mirror.sync()
            #expect(first.albums == 3)
            #expect(first.albumsRefreshed == 3)
            #expect(Set(server.membershipRequests.compactMap(\.albumID)) == ["alb-own", "alb-edit", "alb-view"])

            let stored = Dictionary(uniqueKeysWithValues: try await library.immichAlbums(accountID: accountID).map { ($0.id, $0) })
            let own = try #require(stored["alb-own"])
            #expect(own.role == "owner" && !own.isShared && own.ownerUserID == userID && own.assetCount == 2)
            let edit = try #require(stored["alb-edit"])
            #expect(edit.role == "editor" && edit.isShared && edit.ownerUserID == "u2")
            let view = try #require(stored["alb-view"])
            #expect(view.role == "viewer" && view.isShared)          // owned by someone else, not flagged shared
            #expect(try await library.immichLinkedCount(inAlbum: "alb-own").total == 2)
            #expect(try await library.immichLinkedCount(inAlbum: "alb-edit").total == 1)

            // Same list again: nothing looks changed, so no membership search.
            let before = server.membershipRequests.count
            let second = try await mirror.sync()
            #expect(second.albums == 3)
            #expect(second.albumsRefreshed == 0)
            #expect(server.membershipRequests.count == before)

            // One album gains an asset: exactly that one is re-read.
            server.setAlbums(albums(editCount: 2))
            server.setMembers(["alb-own": ["photo-a", "photo-b"], "alb-edit": ["photo-a", "photo-b"], "alb-view": ["photo-b"]])
            let third = try await mirror.sync()
            #expect(third.albumsRefreshed == 1)
            #expect(server.membershipRequests.count == before + 1)
            #expect(server.membershipRequests.last?.albumID == "alb-edit")
            #expect(try await library.immichLinkedCount(inAlbum: "alb-edit").total == 2)
        }
    }

    /// A membership read that lost its answer cannot freeze itself in place:
    /// the skip trusts the timestamps the upsert already advanced, so the
    /// stored member count is what breaks the tie. An album whose membership
    /// disagrees with the server's count is re-read however unchanged it
    /// looks.
    @Test func shrunkenMembershipIsRefetchedDespiteUnchangedAlbum() async throws {
        let server = MirrorServer()
        server.setAssetPages(["": page([
            assetJSON(id: "photo-a", path: "/data/upload/a.jpg", updated: epoch),
            assetJSON(id: "photo-b", path: "/data/upload/b.jpg", updated: epoch),
        ], next: nil)])
        server.setMembers(["alb-own": ["photo-a", "photo-b"]])
        server.setAlbums(jsonString([
            albumJSON(id: "alb-own", name: "Mine", owner: userID, count: 2),
        ]))

        try await withLibrary { library in
            let mirror = mirror(server, library)
            try await mirror.sync()
            let before = server.membershipRequests.count

            // What an interrupted or short read leaves behind: same album on
            // the server, fewer members stored than it has.
            try await library.replaceImmichAlbumMembership(albumID: "alb-own", assetIDs: ["photo-a"])

            let second = try await mirror.sync()
            #expect(second.albumsRefreshed == 1)
            #expect(server.membershipRequests.count == before + 1)
            #expect(try await library.immichLinkedCount(inAlbum: "alb-own").total == 2)
        }
    }

    /// The asset search returns only the account's and its timeline partners'
    /// assets; another user's photo in an album shared with us arrives only
    /// through the album, and has to be mirrored from there to be found on disk.
    @Test func sharedAlbumAssetsOfOtherUsersAreMirrored() async throws {
        let server = MirrorServer()
        server.setAssetPages(["": page([], next: nil)])
        server.setMembers(["alb-shared": ["theirs-1"]])
        server.setAlbums(jsonString([
            albumJSON(id: "alb-shared", name: "Holiday", owner: "o1", shared: true,
                      users: [(userID, "viewer")], count: 1),
        ]))

        try await withLibrary { library in
            try await mirror(server, library).sync()
            let foreign = try await library.immichForeignAssetPaths(accountID: accountID, userID: userID)
            #expect(foreign["o1"]?.count == 1)
            #expect(foreign["o1"]?.first?.hasSuffix("/members/theirs-1.jpg") == true)
        }
    }

    @Test func syncLinksAssetsToScannedFiles() async throws {
        let base = URL(fileURLWithPath: NSTemporaryDirectory())
            .appendingPathComponent("mirume-mirror-scan-\(UUID().uuidString)")
        let root = base.appendingPathComponent("Shoot")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: base) }
        try writeTinyJPEG(to: root.appendingPathComponent("IMG_0001.jpg"), seed: 0)

        try await withLibrary(mappings: []) { library in
            var finished = false
            for await event in await ScanCoordinator(library: library).ingest([root]) {
                if case .finished = event { finished = true }
            }
            #expect(finished)
            let item = try #require(try await library.items(GridQuery()).first)

            // The asset's server path maps onto exactly the scanned file.
            let directory = item.url.deletingLastPathComponent().path(percentEncoded: false)
            try await library.replaceImmichPathMappings(
                accountID: accountID,
                [ImmichPathMappingRecord(accountID: accountID, serverPrefix: "/data/upload", localPrefix: directory)])

            let server = MirrorServer()
            server.setAssetPages(["": page([
                assetJSON(id: "linked-1", owner: "owner-9", path: "/data/upload/IMG_0001.jpg", updated: epoch),
                assetJSON(id: "unlinked-2", path: "/data/upload/missing.jpg", updated: epoch),
            ], next: nil)])

            let report = try await mirror(server, library).sync()
            #expect(report.filesLinked == 1)

            let locator = try #require(try await library.immichPreviewLocator(for: item.fileID))
            #expect(locator.accountID == accountID)
            #expect(locator.assetID == "linked-1")
            #expect(locator.ownerID == "owner-9")

            let assets = try await storedAssets(library)
            #expect(assets["linked-1"]?.fileID == item.fileID)
            #expect(assets["unlinked-2"]?.fileID == nil)
        }
    }

    @Test func cancellationLeavesTheAccountCursorUntouched() async throws {
        let previous = Date(timeIntervalSince1970: 1_600_000_000)
        let later = Date(timeIntervalSince1970: 1_717_000_000)
        let server = MirrorServer()
        server.setAssetPages([
            "": page([assetJSON(id: "photo-a", path: "/data/upload/a.jpg", updated: later)], next: "1"),
            "1": page([assetJSON(id: "photo-b", path: "/data/upload/b.jpg", updated: later)], next: nil),
        ])

        try await withLibrary(lastAssetUpdatedAt: previous) { library in
            let mirror = mirror(server, library)
            // The progress callback runs inline in the task that called `sync`,
            // so cancelling "the current task" there is a cancel between page 1
            // and page 2. `sync` gets its own task so only it is cancelled.
            let sync = Task {
                try await mirror.sync(progress: { phase in
                    if case .assets = phase { withUnsafeCurrentTask { $0?.cancel() } }
                })
            }
            let outcome = await sync.result
            guard case .failure(let error) = outcome else {
                Issue.record("sync completed despite cancellation")
                return
            }
            #expect(error is CancellationError)

            #expect(server.listingRequests.count == 1)
            let account = try await storedAccount(library)
            #expect(account.lastAssetUpdatedAt == previous)
            #expect(account.lastSyncAt == nil)
        }
    }
}
