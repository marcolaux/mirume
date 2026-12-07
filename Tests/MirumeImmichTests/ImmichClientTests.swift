import Foundation
import Testing
@testable import MirumeImmich

private func data(_ text: String) -> Data { Data(text.utf8) }

@Suite struct ImmichClientTests {
    @Test func versionIsPublicAndSendsNoKey() async throws {
        let server = MockImmichServer { _ in (200, data(Fixtures.version)) }
        let version = try await server.makeClient().version()

        #expect(version == ImmichServerVersion(major: 3, minor: 3, patch: 0, prerelease: 0))
        let request = try #require(server.requests.first)
        #expect(request.path == "/api/server/version")
        #expect(request.headers["x-api-key"] == nil)
    }

    @Test func serverURLWithTrailingSlashOrApiSuffixIsNormalised() async throws {
        let server = MockImmichServer { _ in (200, data(Fixtures.version)) }
        for suffix in ["/", "/api", "/api/"] {
            let url = try #require(URL(string: server.serverURL.absoluteString + suffix))
            _ = try await server.makeClient(serverURL: url).version()
        }
        #expect(server.requests.map(\.path) == Array(repeating: "/api/server/version", count: 3))
    }

    @Test func aboutReportsAdminAndVersionString() async throws {
        let server = MockImmichServer { request in
            switch request.path {
            case "/api/server/version": (200, data(Fixtures.version))
            case "/api/server/about": (200, data(Fixtures.about))
            case "/api/libraries": (200, data("[]"))
            default: (404, Data())
            }
        }
        let about = try await server.makeClient().about()
        #expect(about.isAdmin)
        #expect(about.versionString == "v3.3.0-rc.0")
        #expect(server.requests.allSatisfy { $0.path == "/api/server/version" || $0.headers["x-api-key"] == "test-key" })
    }

    @Test func aboutTreatsForbiddenLibrariesAsNonAdminAndForbiddenAboutAsNoString() async throws {
        let server = MockImmichServer { request in
            request.path == "/api/server/version" ? (200, data(Fixtures.version)) : (403, data(#"{"message":"Missing permission"}"#))
        }
        let about = try await server.makeClient().about()
        #expect(!about.isAdmin)
        #expect(about.versionString == nil)
    }

    @Test func aboutRejectsAnAncientServer() async throws {
        let server = MockImmichServer { _ in (200, data(#"{"major":1,"minor":99,"patch":0}"#)) }
        await #expect {
            try await server.makeClient().about()
        } throws: { error in
            guard case ImmichError.unsupportedVersion(let version) = error else { return false }
            return version.major == 1 && version.prerelease == nil
        }
    }

    @Test func aboutPropagatesUnauthorized() async throws {
        let server = MockImmichServer { request in
            request.path == "/api/server/version" ? (200, data(Fixtures.version)) : (401, Data())
        }
        await #expect { try await server.makeClient().about() } throws: {
            if case ImmichError.unauthorized = $0 { true } else { false }
        }
    }

    // MARK: search

    @Test func searchSendsFilterBodyAndDecodesPage() async throws {
        let server = MockImmichServer { _ in
            (200, data(Fixtures.filterPage(items: [Fixtures.photoWithExif, Fixtures.videoNoExif], nextCursor: "1000")))
        }
        let since = Date(timeIntervalSince1970: 1_717_228_800.5)   // fractional seconds survive
        let window = Date(timeIntervalSince1970: 1_714_521_600)...Date(timeIntervalSince1970: 1_717_199_999.999)
        let page = try await server.makeClient().searchAssets(ImmichAssetQuery(
            updatedAtGTE: since, takenAt: window, includeTrashed: false, size: 5000, cursor: "0"))

        let request = try #require(server.requests.first)
        #expect(request.method == "POST")
        #expect(request.path == "/api/search/metadata")
        #expect(request.headers["x-api-key"] == "test-key")
        #expect(request.headers["Content-Type"] == "application/json")

        let body = request.json
        #expect(body["size"] as? Int == 1000)          // clamped
        #expect(body["cursor"] as? String == "0")
        #expect(body["withExif"] as? Bool == true)
        let filter = try #require(body["filter"] as? [String: Any])
        let updated = try #require(filter["updatedAt"] as? [String: String])
        #expect(updated["gte"] == "2024-06-01T08:00:00.500Z")
        let taken = try #require(filter["takenAt"] as? [String: String])
        #expect(taken["gte"] == "2024-05-01T00:00:00.000Z")
        #expect(taken["lte"] == "2024-05-31T23:59:59.999Z")
        let trashed = try #require(filter["trashedAt"] as? [String: Any])
        #expect(trashed["eq"] is NSNull)

        #expect(page.nextCursor == "1000")
        #expect(page.items.count == 2)
        let photo = page.items[0]
        #expect(photo.originalPath == "/usr/src/app/upload/upload/f0e1d2c3/ab/cd/abcd.dng")
        #expect(photo.isFavorite && !photo.isTrashed)
        #expect(photo.fileCreatedAt == Date(timeIntervalSince1970: 1_714_746_131))
        #expect(photo.fileModifiedAt.timeIntervalSince(photo.fileCreatedAt) == 0.25)
        #expect(photo.durationMS == nil)
        let exif = try #require(photo.exifInfo)
        #expect(exif.model == "ILCE-7M4" && exif.rating == 4 && exif.timeZone == "UTC+2")
        #expect(exif.exposureTimeSeconds == 0.004)
        #expect(exif.dateTimeOriginal == photo.fileCreatedAt)

        let video = page.items[1]
        #expect(video.type == "VIDEO" && video.isTrashed && video.libraryId == "lib-1")
        #expect(video.durationMS == 62_500)
        #expect(video.exifInfo == nil)
        #expect(video.fileCreatedAt == Date(timeIntervalSince1970: 1_714_813_200))   // no fractional part
    }

    @Test func includeTrashedOmitsTheTrashFilter() async throws {
        let server = MockImmichServer { _ in (200, data(Fixtures.filterPage(items: [], nextCursor: nil))) }
        _ = try await server.makeClient().searchAssets(ImmichAssetQuery(includeTrashed: true))
        let filter = try #require(server.requests.first?.json["filter"] as? [String: Any])
        #expect(filter["trashedAt"] == nil)
    }

    @Test func albumFilterUsesAlbumIdsAny() async throws {
        let server = MockImmichServer { _ in (200, data(Fixtures.filterPage(items: [], nextCursor: nil))) }
        _ = try await server.makeClient().searchAssets(ImmichAssetQuery(albumID: "alb-1"))
        let filter = try #require(server.requests.first?.json["filter"] as? [String: Any])
        let albumIds = try #require(filter["albumIds"] as? [String: [String]])
        #expect(albumIds["any"] == ["alb-1"])
    }

    @Test func numericDurationIsDecodedAsMilliseconds() throws {
        let json = Fixtures.videoNoExif.replacingOccurrences(of: #""duration": "0:01:02.500000""#, with: #""duration": 62500"#)
        let dto = try ImmichJSON.makeDecoder().decode(ImmichAssetDTO.self, from: data(json))
        #expect(dto.duration == "62500")
        #expect(dto.durationMS == 62_500)
    }

    @Test func legacyFallbackWhenFilterShapeReturnsNoExif() async throws {
        let server = MockImmichServer { request in
            let legacy = request.json["filter"] == nil
            let item = legacy ? Fixtures.photoWithExif : Fixtures.photoWithExif.replacingOccurrences(
                of: #""exifInfo": {"#, with: #""exifInfo": null, "_dropped": {"#)
            return (200, data(legacy
                ? Fixtures.legacyPage(items: [item], nextPage: "3")
                : Fixtures.filterPage(items: [item], nextCursor: "1000")))
        }
        let client = server.makeClient()
        let window = Date(timeIntervalSince1970: 1_714_521_600)...Date(timeIntervalSince1970: 1_717_199_999)

        let first = try await client.searchAssets(ImmichAssetQuery(
            takenAt: window, includeTrashed: true, size: 100, cursor: "200"))
        #expect(first.items.first?.exifInfo != nil)
        #expect(first.nextCursor == "3")
        #expect(await client.usesLegacySearch)

        #expect(server.requests.count == 2)
        let flat = server.requests[1].json
        #expect(flat["filter"] == nil)
        #expect(flat["withExif"] as? Bool == true)
        #expect(flat["withDeleted"] as? Bool == true)
        #expect(flat["page"] as? Int == 3)                       // offset 200 / size 100 + 1
        #expect(flat["takenAfter"] as? String == "2024-05-01T00:00:00.000Z")
        #expect(flat["takenBefore"] as? String == "2024-05-31T23:59:59.000Z")

        // Remembered: the next call goes straight to the flat body, with the page number as given.
        _ = try await client.searchAssets(ImmichAssetQuery(cursor: "3"))
        #expect(server.requests.count == 3)
        #expect(server.requests[2].json["filter"] == nil)
        #expect(server.requests[2].json["page"] as? Int == 3)
    }

    @Test func rejectedFilterShapeFallsBackToLegacyAndRemembersWhy() async throws {
        let server = MockImmichServer { request in
            request.json["filter"] != nil
                ? (400, data(#"{"message":["property filter should not exist"]}"#))
                : (200, data(Fixtures.legacyPage(items: [Fixtures.photoWithExif], nextPage: nil)))
        }
        let client = server.makeClient()
        let page = try await client.searchAssets(ImmichAssetQuery())
        #expect(page.items.count == 1)
        #expect(await client.usesLegacySearch)
        let rejection = try #require(await client.filterShapeRejection)
        #expect(rejection.status == 400)
        #expect(rejection.body.contains("property filter should not exist"))

        _ = try await client.searchAssets(ImmichAssetQuery())
        #expect(server.requests.count == 3)          // filter, legacy, legacy — no re-try of the filter body
    }

    @Test func unauthorizedSearchIsNotRetriedAsLegacy() async throws {
        let server = MockImmichServer { _ in (401, Data()) }
        await #expect { try await server.makeClient().searchAssets(ImmichAssetQuery()) } throws: {
            if case ImmichError.unauthorized = $0 { true } else { false }
        }
        #expect(server.requests.count == 1)
    }

    @Test func probesLegacyOnlyOnceWhenNeitherShapeHasExif() async throws {
        let bare = Fixtures.videoNoExif
        let server = MockImmichServer { request in
            (200, data(request.json["filter"] == nil
                ? Fixtures.legacyPage(items: [bare], nextPage: nil)
                : Fixtures.filterPage(items: [bare], nextCursor: nil)))
        }
        let client = server.makeClient()
        let page = try await client.searchAssets(ImmichAssetQuery())
        #expect(page.items.count == 1)
        #expect(!(await client.usesLegacySearch))
        #expect(server.requests.count == 2)

        _ = try await client.searchAssets(ImmichAssetQuery())
        #expect(server.requests.count == 3)                     // no second probe
    }

    @Test func noFallbackProbeWhenExifWasNotRequested() async throws {
        let server = MockImmichServer { _ in
            (200, data(Fixtures.filterPage(items: [Fixtures.videoNoExif], nextCursor: nil)))
        }
        _ = try await server.makeClient().searchAssets(ImmichAssetQuery(withExif: false))
        #expect(server.requests.count == 1)
    }

    @Test func albumAssetIDsPagesUntilNoCursor() async throws {
        let server = MockImmichServer { request in
            let cursor = request.json["cursor"] as? String
            let body = cursor == nil
                ? Fixtures.filterPage(items: [Fixtures.photoWithExif], nextCursor: "1000")
                : Fixtures.filterPage(items: [Fixtures.videoNoExif], nextCursor: nil)
            return (200, data(body))
        }
        let ids = try await server.makeClient().albumAssetIDs("alb-1")
        #expect(ids == ["0a1b2c3d-1111-4222-8333-444455556666", "9f8e7d6c-1111-4222-8333-444455556666"])
        #expect(server.requests.count == 2)
        #expect(server.requests.allSatisfy { $0.json["withExif"] as? Bool == false })
    }

    // MARK: other endpoints

    @Test func albumsDecodeOwnAndShared() async throws {
        let server = MockImmichServer { _ in (200, data(Fixtures.albums)) }
        let albums = try await server.makeClient().albums(owned: true, shared: false)

        let request = try #require(server.requests.first)
        #expect(request.path == "/api/albums")
        #expect(request.query == ["isOwned": "true", "isShared": "false"])

        #expect(albums.count == 2)
        #expect(albums[0].albumName == "Italy 2024" && albums[0].assetCount == 430 && !albums[0].shared)
        #expect(albums[0].lastModifiedAssetTimestamp != nil)
        #expect(albums[1].shared && albums[1].albumUsers.first?.role == "editor")
        #expect(albums[1].owner?.name == "Anna")
        #expect(albums[1].lastModifiedAssetTimestamp == nil)
    }

    @Test func albumsWithoutFlagsSendNoQuery() async throws {
        let server = MockImmichServer { _ in (200, data("[]")) }
        _ = try await server.makeClient().albums()
        #expect(server.requests.first?.query.isEmpty == true)
    }

    @Test func librariesAndTagsDecode() async throws {
        let server = MockImmichServer { request in
            (200, data(request.path == "/api/libraries" ? Fixtures.libraries : Fixtures.tags))
        }
        let client = server.makeClient()
        let libraries = try await client.libraries()
        #expect(libraries.first?.importPaths == ["/mnt/photos", "/mnt/video"])
        #expect(libraries.first?.exclusionPatterns == ["**/@eaDir/**"])

        let tags = try await client.tags()
        #expect(tags.map(\.value) == ["Travel/Italy", "Travel"])
        #expect(tags[0].parentId == "t0" && tags[1].parentId == nil)
    }

    @Test func meDecodesTheKeysUserAndIgnoresTheRest() async throws {
        let server = MockImmichServer { _ in (200, data(Fixtures.me)) }
        let user = try await server.makeClient().me()

        #expect(user == ImmichUserDTO(id: "u1", name: "Alex", email: "m@example.test"))
        let request = try #require(server.requests.first)
        #expect(request.method == "GET")
        #expect(request.path == "/api/users/me")
        #expect(request.headers["x-api-key"] == "test-key")
    }

    @Test func previewDataReturnsRawBytes() async throws {
        let bytes = Data([0xFF, 0xD8, 0xFF, 0xE0, 0x00])
        let server = MockImmichServer { _ in (200, bytes) }
        let result = try await server.makeClient().previewData(assetID: "0a1b2c3d-1111")
        #expect(result == bytes)
        let request = try #require(server.requests.first)
        #expect(request.method == "GET")
        #expect(request.path == "/api/assets/0a1b2c3d-1111/thumbnail")
        #expect(request.query == ["size": "preview"])
    }

    // MARK: errors

    @Test(arguments: [
        (401, "unauthorized"), (403, "forbidden"), (404, "notFound"), (500, "server"), (429, "server"),
    ])
    func statusCodesMapToTypedErrors(status: Int, expected: String) async throws {
        let server = MockImmichServer { _ in (status, data(#"{"message":"nope"}"#)) }
        do {
            _ = try await server.makeClient().tags()
            Issue.record("expected a throw for \(status)")
        } catch let error as ImmichError {
            switch error {
            case .unauthorized: #expect(expected == "unauthorized")
            case .forbidden: #expect(expected == "forbidden")
            case .notFound: #expect(expected == "notFound")
            case .server(let code, let body):
                #expect(expected == "server")
                #expect(code == status)
                #expect(body.contains("nope"))
            default: Issue.record("unexpected \(error)")
            }
        }
    }

    @Test func malformedBodyIsADecodingError() async throws {
        let server = MockImmichServer { _ in (200, data(#"{"not":"an array"}"#)) }
        await #expect { try await server.makeClient().albums() } throws: {
            if case ImmichError.decoding = $0 { true } else { false }
        }
    }

    @Test func transportFailuresPropagateUnwrapped() async throws {
        let server = MockImmichServer()
        let client = server.makeClient(serverURL: URL(string: "https://unregistered.immich.test"))
        await #expect { try await client.tags() } throws: { ($0 as? URLError)?.code == .cannotFindHost }
    }

    @Test func visibilityDecodesWithTheLegacyFlagAsFallback() throws {
        func decode(_ extra: String) throws -> ImmichAssetDTO {
            let json = Fixtures.photoWithExif.replacingOccurrences(
                of: "\"isTrashed\": false,", with: "\"isTrashed\": false, \(extra)"
            )
            let decoder = JSONDecoder()
            decoder.dateDecodingStrategy = .custom { decoder in
                let text = try decoder.singleValueContainer().decode(String.self)
                let formatter = ISO8601DateFormatter()
                formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
                return formatter.date(from: text) ?? Date(timeIntervalSince1970: 0)
            }
            return try decoder.decode(ImmichAssetDTO.self, from: Data(json.utf8))
        }
        #expect(try decode(#""visibility": "archive","#).visibility == "archive")
        #expect(try decode(#""visibility": "locked","#).visibility == "locked")
        #expect(try decode(#""isArchived": true,"#).visibility == "archive")
        #expect(try decode("").visibility == "timeline")
    }
}

// MARK: faces

@Suite struct ImmichFaceTests {
    private static let body = """
        [
          {"id":"f1","imageWidth":1000,"imageHeight":500,"boundingBoxX1":100,"boundingBoxY1":50,
           "boundingBoxX2":300,"boundingBoxY2":250,"sourceType":"machine-learning",
           "person":{"id":"p1","name":"Ada","birthDate":null,"isHidden":false,"thumbnailPath":"/x"}},
          {"id":"f2","imageWidth":1000,"imageHeight":500,"boundingBoxX1":600,"boundingBoxY1":50,
           "boundingBoxX2":800,"boundingBoxY2":250,"person":{"id":"p2","name":""}},
          {"id":"f3","imageWidth":1000,"imageHeight":500,"boundingBoxX1":0,"boundingBoxY1":0,
           "boundingBoxX2":10,"boundingBoxY2":10,"person":null}
        ]
        """

    @Test func facesAsksByAssetIDAndDecodes() async throws {
        let server = MockImmichServer { _ in (200, data(Self.body)) }
        let faces = try await server.makeClient().faces(assetID: "asset-1")

        let request = try #require(server.requests.first)
        #expect(request.method == "GET")
        #expect(request.path == "/api/faces")
        #expect(request.query["id"] == "asset-1")
        #expect(request.headers["x-api-key"] == "test-key")
        #expect(faces.count == 3)
        #expect(faces[0].person == .init(id: "p1", name: "Ada"))
        #expect(faces[1].person?.name == "")
        #expect(faces[2].person == nil)
        #expect(faces[0].normalizedBox == CGRect(x: 0.1, y: 0.1, width: 0.2, height: 0.4))
    }

    @Test func facesPropagatesNotFound() async throws {
        let server = MockImmichServer { _ in (404, Data()) }
        await #expect { try await server.makeClient().faces(assetID: "x") } throws: {
            if case ImmichError.notFound = $0 { true } else { false }
        }
    }

    @Test func matcherPairsByOverlapAndSkipsUnnamed() async throws {
        let server = MockImmichServer { _ in (200, data(Self.body)) }
        let faces = try await server.makeClient().faces(assetID: "a")
        // Vision's boxes: slightly off Ada's, spot on the unnamed one's, plus a stray.
        let boxes = [
            CGRect(x: 0.62, y: 0.12, width: 0.2, height: 0.4),    // 0: the unnamed face
            CGRect(x: 0.11, y: 0.11, width: 0.19, height: 0.38),  // 1: Ada
            CGRect(x: 0.4, y: 0.6, width: 0.1, height: 0.1),      // 2: nothing there
        ]
        let names = ImmichFaceMatcher.names(boxes: boxes, faces: faces)
        #expect(names == [1: "Ada"])
    }

    @Test func matcherGivesEachRemoteFaceToOneLocalFaceOnly() {
        let face = ImmichFaceDTO(
            id: "f", imageWidth: 100, imageHeight: 100, boundingBoxX1: 10, boundingBoxY1: 10,
            boundingBoxX2: 50, boundingBoxY2: 50, person: .init(id: "p", name: "Bo"))
        let names = ImmichFaceMatcher.names(
            boxes: [CGRect(x: 0.14, y: 0.14, width: 0.4, height: 0.4), CGRect(x: 0.1, y: 0.1, width: 0.4, height: 0.4)],
            faces: [face])
        #expect(names == [1: "Bo"])
    }
}
