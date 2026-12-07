import Foundation
import Testing
@testable import MirumeImmich

private func data(_ text: String) -> Data { Data(text.utf8) }

/// The response shape `POST /albums` and `PATCH /albums/{id}` return.
private let albumJSON = #"""
    {"id":"alb-1","albumName":"Hike","ownerId":"u1","assetCount":0,
     "updatedAt":"2026-10-12T10:00:00.000Z","shared":false}
    """#

@Suite struct ImmichAlbumClientTests {
    @Test func createAlbumPostsTheNameAndDecodes() async throws {
        let server = MockImmichServer { _ in (201, data(albumJSON)) }
        let album = try await server.makeClient().createAlbum(name: "Hike")
        #expect(album.id == "alb-1" && album.albumName == "Hike")
        let request = try #require(server.requests.first)
        #expect(request.method == "POST" && request.path == "/api/albums")
        #expect(request.json["albumName"] as? String == "Hike")
        #expect(request.json["description"] == nil)
    }

    @Test func createAlbumSendsADescriptionWhenGiven() async throws {
        let server = MockImmichServer { _ in (201, data(albumJSON)) }
        _ = try await server.makeClient().createAlbum(name: "Hike", description: "Best of")
        let request = try #require(server.requests.first)
        #expect(request.json["description"] as? String == "Best of")
    }

    @Test func renameAlbumPatchesTheName() async throws {
        let server = MockImmichServer { _ in (200, data(albumJSON)) }
        let album = try await server.makeClient().renameAlbum(id: "alb 1", to: "Renamed")
        #expect(album.albumName == "Hike") // the mock answers with the fixture; the request is the point
        let request = try #require(server.requests.first)
        #expect(request.method == "PATCH" && request.path == "/api/albums/alb 1")
        #expect(request.json["albumName"] as? String == "Renamed")
    }

    @Test func deleteAlbumSendsDeleteAndTakesAnEmpty204() async throws {
        let server = MockImmichServer { _ in (204, Data()) }
        try await server.makeClient().deleteAlbum(id: "alb/1 x")
        let request = try #require(server.requests.first)
        #expect(request.method == "DELETE" && request.path == "/api/albums/alb/1 x")
        #expect(request.body == nil)
    }

    @Test func addAssetsPutsTheIdsNotAssetIds() async throws {
        let server = MockImmichServer { _ in
            (200, data(#"[{"id":"a","success":true},{"id":"b","success":false,"error":"duplicate"}]"#))
        }
        let rows = try await server.makeClient().addAssets(["a", "b"], toAlbum: "alb-1")
        #expect(rows == [
            ImmichBulkAssetResultDTO(id: "a", success: true),
            ImmichBulkAssetResultDTO(id: "b", success: false, error: "duplicate"),
        ])
        let request = try #require(server.requests.first)
        #expect(request.method == "PUT" && request.path == "/api/albums/alb-1/assets")
        #expect(request.json["ids"] as? [String] == ["a", "b"])
        #expect(request.json["assetIds"] == nil)
    }

    @Test func removeAssetsDeletesWithTheIdsInTheBody() async throws {
        let server = MockImmichServer { _ in
            (200, data(#"[{"id":"a","success":true},{"id":"c","success":false,"error":"not_found"}]"#))
        }
        let rows = try await server.makeClient().removeAssets(["a", "c"], fromAlbum: "alb-1")
        #expect(rows.count == 2 && rows[1].error == "not_found")
        let request = try #require(server.requests.first)
        #expect(request.method == "DELETE" && request.path == "/api/albums/alb-1/assets")
        #expect(request.json["ids"] as? [String] == ["a", "c"])
    }

    @Test func albumWritesMapForbiddenToTheTypedError() async throws {
        let server = MockImmichServer { _ in (403, data(#"{"message":"Missing permission"}"#)) }
        await #expect(throws: ImmichError.self) { try await server.makeClient().renameAlbum(id: "a", to: "b") }
        await #expect(throws: ImmichError.self) { try await server.makeClient().deleteAlbum(id: "a") }
    }
}