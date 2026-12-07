import Foundation

public struct ImmichAssetQuery: Sendable, Equatable {
    /// Only assets whose `updatedAt` is at or after this instant (delta sync).
    public var updatedAtGTE: Date?
    /// Only assets taken inside this window (initial sync pages month by month).
    public var takenAt: ClosedRange<Date>?
    /// Only members of this album.
    public var albumID: String?
    /// Immich includes trashed assets unless told otherwise; false filters them out.
    public var includeTrashed: Bool
    public var withExif: Bool
    /// Page size, clamped to 1...1000.
    public var size: Int
    /// Opaque; pass back the previous page's `nextCursor`.
    public var cursor: String?

    public init(
        updatedAtGTE: Date? = nil,
        takenAt: ClosedRange<Date>? = nil,
        albumID: String? = nil,
        includeTrashed: Bool = false,
        withExif: Bool = true,
        size: Int = 1000,
        cursor: String? = nil
    ) {
        self.updatedAtGTE = updatedAtGTE
        self.takenAt = takenAt
        self.albumID = albumID
        self.includeTrashed = includeTrashed
        self.withExif = withExif
        self.size = size
        self.cursor = cursor
    }
}

public struct ImmichPreviewInfo: Sendable, Equatable {
    /// The `Content-Type` header, e.g. "image/jpeg" or "image/webp".
    public var contentType: String?
    public var byteCount: Int

    public init(contentType: String?, byteCount: Int) {
        self.contentType = contentType
        self.byteCount = byteCount
    }
}

public struct ImmichAssetPage: Sendable, Equatable {
    public var items: [ImmichAssetDTO]
    /// nil on the last page.
    public var nextCursor: String?

    public init(items: [ImmichAssetDTO], nextCursor: String?) {
        self.items = items
        self.nextCursor = nextCursor
    }
}

/// Thin Immich HTTP client: one request per call, typed errors, no retries,
/// no caching, nothing persisted. Auth is the `x-api-key` header.
public actor ImmichClient {
    /// Servers older than this are refused by `about()`. Conservative: the
    /// search endpoint and API-key permissions this client uses are all older.
    public static let minimumSupportedMajor = 2

    private let baseURL: URL
    private let apiKey: String
    private let session: URLSession
    private let decoder = ImmichJSON.makeDecoder()

    /// True once the server has shown it only returns EXIF on the deprecated
    /// flat search body (see `searchAssets`). Kept for the connection probe.
    public private(set) var usesLegacySearch = false
    /// Status and body of the 4xx that made the client give up on the filter
    /// shape, when that is why `usesLegacySearch` is set. For diagnostics.
    public private(set) var filterShapeRejection: (status: Int, body: String)?
    private var legacyProbed = false

    /// `serverURL` may be the bare host (`https://immich.lan`), with a trailing
    /// slash, or already end in `/api`.
    public init(serverURL: URL, apiKey: String, session: URLSession = .shared) {
        var text = serverURL.absoluteString
        while text.hasSuffix("/") { text.removeLast() }
        if !text.hasSuffix("/api") { text += "/api" }
        self.baseURL = URL(string: text) ?? serverURL
        self.apiKey = apiKey
        self.session = session
    }

    // MARK: Server

    /// Public endpoint: no key is sent.
    public func version() async throws -> ImmichServerVersion {
        let data = try await send("GET", "/server/version", authenticated: false)
        return try decode(ImmichServerVersion.self, from: data)
    }

    /// Version, the server's version string and whether the key is an admin key.
    /// Throws `.unauthorized` for a bad key and `.unsupportedVersion` for a
    /// server older than `minimumSupportedMajor`.
    public func about() async throws -> ImmichAbout {
        let version = try await version()
        guard version.major >= Self.minimumSupportedMajor else {
            throw ImmichError.unsupportedVersion(version)
        }

        // `/server/about` needs the server.about permission; a key without it
        // still works for everything else, so 403 only drops the string.
        var versionString: String?
        do {
            struct About: Decodable { let version: String? }
            let data = try await send("GET", "/server/about")
            versionString = try decode(About.self, from: data).version
        } catch ImmichError.forbidden {
            versionString = nil
        }

        let isAdmin: Bool
        do {
            _ = try await send("GET", "/libraries")
            isAdmin = true
        } catch ImmichError.forbidden {
            isAdmin = false
        }
        return ImmichAbout(version: version, versionString: versionString, isAdmin: isAdmin)
    }

    /// The user the API key belongs to (`GET /users/me`; any valid key may call it).
    public func me() async throws -> ImmichUserDTO {
        try decode(ImmichUserDTO.self, from: try await send("GET", "/users/me"))
    }

    /// `GET /server/features` — public on the server (`public: true`), so any
    /// key and even none of them can read it. Only `trash` is decoded, as
    /// `trashEnabled`; callers must treat `nil` as off (see the type). Not
    /// verified against a server: written from the Immich server source on
    /// main; re-check with `immichprobe`.
    public func serverFeatures() async throws -> ImmichServerFeatures {
        try decode(ImmichServerFeatures.self, from: try await send("GET", "/server/features"))
    }

    // MARK: Assets

    /// One page of `POST /search/metadata`.
    ///
    /// Uses the `filter` body. Some servers ignore `withExif` on that shape and
    /// return `exifInfo: null` for everything; when a non-empty page comes back
    /// with no EXIF at all, the same page is retried once on the deprecated flat
    /// body (removed in Immich v4). If that returns EXIF, the client sticks with
    /// the flat body from then on. A 400-class rejection of the filter body
    /// (an older server) switches to the flat body the same way.
    public func searchAssets(_ query: ImmichAssetQuery) async throws -> ImmichAssetPage {
        if usesLegacySearch {
            return try await legacySearch(query, page: query.cursor)
        }

        let page: ImmichAssetPage
        do {
            page = try await filterSearch(query)
        } catch ImmichError.server(let status, let body) where (400..<500).contains(status) {
            // Validation error: this server does not know the filter body.
            // (401/403/404 map to their own cases and are not retried.)
            let legacy = try await legacySearch(query, page: query.cursor)
            usesLegacySearch = true
            filterShapeRejection = (status, body)
            return legacy
        }
        let missingExif = query.withExif && !page.items.isEmpty && page.items.allSatisfy { $0.exifInfo == nil }
        guard missingExif, !legacyProbed else { return page }
        legacyProbed = true

        // The cursor of the filter shape is an offset; the flat shape pages by number.
        let size = Self.clamp(query.size)
        let offset = query.cursor.flatMap(Int.init) ?? 0
        let legacy = try await legacySearch(query, page: String(offset / size + 1))
        if legacy.items.contains(where: { $0.exifInfo != nil }) {
            usesLegacySearch = true
            return legacy
        }
        return page
    }

    /// Every asset id in an album, paged through search. IDs only: no EXIF.
    public func albumAssetIDs(_ albumID: String) async throws -> [String] {
        try await albumAssets(albumID, withExif: false).map(\.id)
    }

    /// Every asset in an album, whoever owns it.
    ///
    /// A search by album is the one way to reach another user's assets: the
    /// server checks the album's access and does not narrow it to the caller
    /// and their timeline partners, which is what every other search does.
    public func albumAssets(_ albumID: String, withExif: Bool = true) async throws -> [ImmichAssetDTO] {
        var assets: [ImmichAssetDTO] = []
        var cursor: String?
        while true {
            let page = try await searchAssets(ImmichAssetQuery(
                albumID: albumID, includeTrashed: false, withExif: withExif, size: 1000, cursor: cursor))
            assets.append(contentsOf: page.items)
            guard let next = page.nextCursor, next != cursor, !page.items.isEmpty else { break }
            cursor = next
        }
        return assets
    }

    /// `GET /assets/{id}/thumbnail?size=preview` — the 1440px preview, as JPEG or WebP bytes.
    public func previewData(assetID: String) async throws -> Data {
        try await send(
            "GET", "/assets/\(try Self.escapePathComponent(assetID))/thumbnail",
            query: [URLQueryItem(name: "size", value: "preview")])
    }

    /// Like `previewData`, but keeps the response's `Content-Type` so a caller
    /// can tell JPEG from WebP without sniffing bytes.
    public func previewInfo(assetID: String) async throws -> ImmichPreviewInfo {
        let (data, response) = try await sendRaw(
            "GET", "/assets/\(try Self.escapePathComponent(assetID))/thumbnail",
            query: [URLQueryItem(name: "size", value: "preview")])
        return ImmichPreviewInfo(
            contentType: response.value(forHTTPHeaderField: "Content-Type"), byteCount: data.count)
    }

    /// `GET /faces?id=<assetID>` — the faces Immich detected in an asset, with
    /// the person each belongs to. (The spec words the `id` parameter "Face
    /// ID"; the server reads it as the asset's.) Needs `face.read`.
    public func faces(assetID: String) async throws -> [ImmichFaceDTO] {
        let data = try await send("GET", "/faces", query: [URLQueryItem(name: "id", value: assetID)])
        return try decode([ImmichFaceDTO].self, from: data)
    }

    /// `GET /assets/{id}` — one asset. Probe-facing: `immichprobe
    /// --trash-write-probe` reads `updatedAt` around a trash/restore round
    /// trip; the sync path uses search. Needs `asset.read`. Not verified
    /// against a server.
    public func asset(id: String) async throws -> ImmichAssetDTO {
        try decode(
            ImmichAssetDTO.self,
            from: try await send("GET", "/assets/\(try Self.escapePathComponent(id))"))
    }

    /// One page on the deprecated flat body, regardless of what `searchAssets`
    /// has settled on. For diagnostics (`immichprobe`); the sync path uses `searchAssets`.
    public func searchAssetsLegacyShape(_ query: ImmichAssetQuery) async throws -> ImmichAssetPage {
        try await legacySearch(query, page: query.cursor)
    }

    // MARK: Albums, libraries, tags

    /// Nil for either flag leaves it out, which returns own and shared albums.
    public func albums(owned: Bool? = nil, shared: Bool? = nil) async throws -> [ImmichAlbumDTO] {
        var items: [URLQueryItem] = []
        if let owned { items.append(URLQueryItem(name: "isOwned", value: owned ? "true" : "false")) }
        if let shared { items.append(URLQueryItem(name: "isShared", value: shared ? "true" : "false")) }
        let data = try await send("GET", "/albums", query: items)
        return try decode([ImmichAlbumDTO].self, from: data)
    }

    /// Admin keys only; `.forbidden` otherwise.
    public func libraries() async throws -> [ImmichLibraryDTO] {
        try decode([ImmichLibraryDTO].self, from: try await send("GET", "/libraries"))
    }

    /// Asks the server to scan an external library now (`POST /libraries/{id}/scan`).
    /// Admin keys only. Not verified against a server: written from the
    /// v3 API description.
    public func scanLibrary(id: String) async throws {
        _ = try await send("POST", "/libraries/\(try Self.escapePathComponent(id))/scan", body: Data("{}".utf8))
    }

    // MARK: Stacks

    /// `POST /stacks`: the first asset is the primary. Fails with a 4xx
    /// `.server` when an asset is already in another stack. Not verified
    /// against a server.
    public func createStack(assetIDs: [String]) async throws -> ImmichStackDTO {
        let body = try JSONSerialization.data(withJSONObject: ["assetIds": assetIDs], options: [.sortedKeys])
        return try decode(ImmichStackDTO.self, from: try await send("POST", "/stacks", body: body))
    }

    /// `GET /stacks/{id}`.
    public func stack(id: String) async throws -> ImmichStackDTO {
        try decode(ImmichStackDTO.self, from: try await send("GET", "/stacks/\(try Self.escapePathComponent(id))"))
    }

    /// `PUT /stacks/{id}`: makes `primaryAssetID` the one the timeline shows.
    public func setStackPrimary(id: String, primaryAssetID: String) async throws -> ImmichStackDTO {
        let body = try JSONSerialization.data(withJSONObject: ["primaryAssetId": primaryAssetID], options: [.sortedKeys])
        return try decode(
            ImmichStackDTO.self,
            from: try await send("PUT", "/stacks/\(try Self.escapePathComponent(id))", body: body))
    }

    public func tags() async throws -> [ImmichTagDTO] {
        try decode([ImmichTagDTO].self, from: try await send("GET", "/tags"))
    }

    // MARK: Album writes

    /// `POST /albums`. Needs `album.create`; the response decodes like the
    /// albums the mirror lists. Not verified against a server: written from
    /// the v3 API source (`album.controller.ts` @ 3.3.x); re-check with
    /// `immichprobe --album-write-probe`.
    public func createAlbum(name: String, description: String? = nil) async throws -> ImmichAlbumDTO {
        var object: [String: Any] = ["albumName": name]
        if let description { object["description"] = description }
        let body = try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        return try decode(ImmichAlbumDTO.self, from: try await send("POST", "/albums", body: body))
    }

    /// `PATCH /albums/{id}` — the rename. Owner or editor; needs
    /// `album.update`. Not verified against a server.
    public func renameAlbum(id: String, to name: String) async throws -> ImmichAlbumDTO {
        let body = try JSONSerialization.data(withJSONObject: ["albumName": name], options: [.sortedKeys])
        return try decode(
            ImmichAlbumDTO.self,
            from: try await send("PATCH", "/albums/\(try Self.escapePathComponent(id))", body: body))
    }

    /// `DELETE /albums/{id}`. Owner only; needs `album.delete`. The server
    /// trashes the album and a background job finishes the deletion — the
    /// photos themselves are never touched. Not verified against a server.
    public func deleteAlbum(id: String) async throws {
        _ = try await send("DELETE", "/albums/\(try Self.escapePathComponent(id))")
    }

    /// `PUT /albums/{id}/assets` — add. The body is `{"ids": […]}` (v3
    /// renamed the old `assetIds`). Needs `albumAsset.create`, and
    /// `asset.share` for assets that are not ours. Not verified against a
    /// server.
    public func addAssets(_ assetIDs: [String], toAlbum id: String) async throws -> [ImmichBulkAssetResultDTO] {
        try await bulkAlbumAssets(assetIDs, method: "PUT", albumID: id)
    }

    /// `DELETE /albums/{id}/assets` — remove, with the ids in the body.
    /// Needs `albumAsset.delete`. Not verified against a server.
    public func removeAssets(_ assetIDs: [String], fromAlbum id: String) async throws -> [ImmichBulkAssetResultDTO] {
        try await bulkAlbumAssets(assetIDs, method: "DELETE", albumID: id)
    }

    private func bulkAlbumAssets(
        _ assetIDs: [String],
        method: String,
        albumID: String
    ) async throws -> [ImmichBulkAssetResultDTO] {
        let body = try JSONSerialization.data(withJSONObject: ["ids": assetIDs], options: [.sortedKeys])
        let data = try await send(method, "/albums/\(try Self.escapePathComponent(albumID))/assets", body: body)
        return try decode([ImmichBulkAssetResultDTO].self, from: data)
    }

    // MARK: Trash

    /// `DELETE /assets` — soft-delete to the server's bin; the server answers
    /// 204 with no body. There is deliberately **no `force` parameter anywhere
    /// in this client**: `force: true` is a permanent delete and this app never
    /// performs one (PLAN.md's bin paragraph). For the same reason the caller
    /// must have checked `serverFeatures().trashEnabled == true` first — with
    /// trash disabled on the server this call IS the permanent delete. Needs
    /// `asset.delete`. A 400 ("Not found or no asset.delete access") surfaces
    /// as `.server(400, …)`. Not verified against a server; re-check with
    /// `immichprobe --trash-write-probe`.
    public func trashAssets(_ assetIDs: [String]) async throws {
        let body = try JSONSerialization.data(withJSONObject: ["ids": assetIDs], options: [.sortedKeys])
        _ = try await send("DELETE", "/assets", body: body)
    }

    /// `POST /trash/restore/assets` — the undo of `trashAssets`, same ids in
    /// the body. Needs `asset.delete`. Returns the server's count; note a
    /// restore of ids that were not trashed still answers 2xx, so the count is
    /// informational, not a success/failure signal. Not verified against a
    /// server.
    public func restoreAssets(_ assetIDs: [String]) async throws -> Int {
        let body = try JSONSerialization.data(withJSONObject: ["ids": assetIDs], options: [.sortedKeys])
        return try decode(
            TrashRestoreCount.self,
            from: try await send("POST", "/trash/restore/assets", body: body)).count
    }

    // MARK: Search bodies

    private func filterSearch(_ query: ImmichAssetQuery) async throws -> ImmichAssetPage {
        var filter: [String: Any] = [:]
        if let updated = query.updatedAtGTE {
            filter["updatedAt"] = ["gte": ImmichJSON.string(from: updated)]
        }
        if let taken = query.takenAt {
            filter["takenAt"] = [
                "gte": ImmichJSON.string(from: taken.lowerBound),
                "lte": ImmichJSON.string(from: taken.upperBound),
            ]
        }
        if let album = query.albumID {
            filter["albumIds"] = ["any": [album]]
        }
        if !query.includeTrashed {
            filter["trashedAt"] = ["eq": NSNull()]
        }

        var body: [String: Any] = [
            "filter": filter,
            "orderBy": ["field": "fileCreatedAt", "direction": "desc"],
            "size": Self.clamp(query.size),
            "withExif": query.withExif,
        ]
        if let cursor = query.cursor { body["cursor"] = cursor }
        return try await postSearch(body)
    }

    private func legacySearch(_ query: ImmichAssetQuery, page: String?) async throws -> ImmichAssetPage {
        var body: [String: Any] = [
            "size": Self.clamp(query.size),
            "withExif": query.withExif,
            "withDeleted": query.includeTrashed,
            "order": "desc",
        ]
        if let updated = query.updatedAtGTE { body["updatedAfter"] = ImmichJSON.string(from: updated) }
        if let taken = query.takenAt {
            body["takenAfter"] = ImmichJSON.string(from: taken.lowerBound)
            body["takenBefore"] = ImmichJSON.string(from: taken.upperBound)
        }
        if let album = query.albumID { body["albumIds"] = [album] }
        if let page, let number = Int(page) { body["page"] = number }
        return try await postSearch(body)
    }

    private func postSearch(_ body: [String: Any]) async throws -> ImmichAssetPage {
        let payload = try JSONSerialization.data(withJSONObject: body, options: [.sortedKeys])
        let data = try await send("POST", "/search/metadata", body: payload)
        let response = try decode(SearchResponse.self, from: data)
        return ImmichAssetPage(items: response.items, nextCursor: response.nextCursor)
    }

    private static func clamp(_ size: Int) -> Int { min(max(size, 1), 1000) }

    private static func escapePathComponent(_ text: String) throws -> String {
        let allowed = CharacterSet.alphanumerics.union(CharacterSet(charactersIn: "-._~"))
        guard let escaped = text.addingPercentEncoding(withAllowedCharacters: allowed) else {
            throw ImmichError.server(0, "invalid path component")
        }
        return escaped
    }

    // MARK: Transport

    private func send(
        _ method: String,
        _ path: String,
        query: [URLQueryItem] = [],
        body: Data? = nil,
        authenticated: Bool = true
    ) async throws -> Data {
        try await sendRaw(method, path, query: query, body: body, authenticated: authenticated).0
    }

    private func sendRaw(
        _ method: String,
        _ path: String,
        query: [URLQueryItem] = [],
        body: Data? = nil,
        authenticated: Bool = true
    ) async throws -> (Data, HTTPURLResponse) {
        guard var components = URLComponents(string: baseURL.absoluteString + path) else {
            throw ImmichError.server(0, "invalid URL for \(path)")
        }
        if !query.isEmpty { components.queryItems = query }
        guard let url = components.url else {
            throw ImmichError.server(0, "invalid URL for \(path)")
        }

        var request = URLRequest(url: url)
        request.httpMethod = method
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        if authenticated { request.setValue(apiKey, forHTTPHeaderField: "x-api-key") }
        if let body {
            request.httpBody = body
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }

        let (data, response) = try await session.data(for: request)
        guard let http = response as? HTTPURLResponse else {
            throw ImmichError.server(0, "non-HTTP response")
        }
        switch http.statusCode {
        case 200..<300: return (data, http)
        case 401: throw ImmichError.unauthorized
        case 403: throw ImmichError.forbidden
        case 404: throw ImmichError.notFound
        default:
            throw ImmichError.server(http.statusCode, String(decoding: data.prefix(512), as: UTF8.self))
        }
    }

    private func decode<T: Decodable>(_ type: T.Type, from data: Data) throws -> T {
        do {
            return try decoder.decode(type, from: data)
        } catch {
            throw ImmichError.decoding(error)
        }
    }
}

/// `{"count": N}`, the answer of `POST /trash/restore/assets`.
private struct TrashRestoreCount: Decodable {
    let count: Int
}

/// `{assets: {items, nextCursor | nextPage}}`, also accepted without the
/// `assets` wrapper. The filter shape names the continuation `nextCursor`, the
/// flat shape `nextPage`; an empty string means "no more".
private struct SearchResponse: Decodable {
    let items: [ImmichAssetDTO]
    let nextCursor: String?

    private enum Keys: String, CodingKey { case assets, items, nextCursor, nextPage }

    init(from decoder: Decoder) throws {
        let root = try decoder.container(keyedBy: Keys.self)
        let box = root.contains(.assets)
            ? try root.nestedContainer(keyedBy: Keys.self, forKey: .assets)
            : root
        items = try box.decode([ImmichAssetDTO].self, forKey: .items)
        let next = try box.decodeIfPresent(FlexibleString.self, forKey: .nextCursor)?.value
            ?? box.decodeIfPresent(FlexibleString.self, forKey: .nextPage)?.value
        nextCursor = (next?.isEmpty ?? true) ? nil : next
    }
}
