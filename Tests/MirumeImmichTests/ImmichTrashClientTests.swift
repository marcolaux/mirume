import Foundation
import Testing
@testable import MirumeImmich

private func data(_ text: String) -> Data { Data(text.utf8) }

/// The id inside `Fixtures.photoWithExif`.
private let photoWithExifID = "0a1b2c3d-1111-4222-8333-444455556666"

@Suite struct ImmichTrashClientTests {
    @Test func trashAssetsDeletesWithTheIdsAndNoForceKey() async throws {
        let server = MockImmichServer { _ in (204, Data()) }
        try await server.makeClient().trashAssets(["a-1", "b-2"])
        let request = try #require(server.requests.first)
        #expect(request.method == "DELETE" && request.path == "/api/assets")
        #expect(request.json["ids"] as? [String] == ["a-1", "b-2"])
        // The permanent delete must not be reachable: no force anywhere.
        #expect(!request.json.keys.contains("force"))
    }

    @Test func trashAssetsSurfacesA400AsAServerError() async throws {
        let server = MockImmichServer {
            _ in (400, data(#"{"message":"Not found or no asset.delete access"}"#))
        }
        do {
            try await server.makeClient().trashAssets(["missing"])
            Issue.record("expected a 400")
        } catch ImmichError.server(400, let body) {
            #expect(body.contains("asset.delete"))
        } catch {
            Issue.record("expected a 400 .server, got \(error)")
        }
    }

    @Test func restoreAssetsPostsTheIdsAndReturnsTheCount() async throws {
        let server = MockImmichServer { _ in (200, data(#"{"count":2}"#)) }
        let count = try await server.makeClient().restoreAssets(["a-1", "b-2"])
        #expect(count == 2)
        let request = try #require(server.requests.first)
        #expect(request.method == "POST" && request.path == "/api/trash/restore/assets")
        #expect(request.json["ids"] as? [String] == ["a-1", "b-2"])
    }

    @Test func restoreDecodesAnEmptyCount() async throws {
        let server = MockImmichServer { _ in (200, data(#"{"count":0}"#)) }
        let count = try await server.makeClient().restoreAssets(["never-trashed"])
        #expect(count == 0) // a no-op restore still answers 2xx; the count is informational
    }

    @Test func serverFeaturesDecodesTrashAndToleratesTheOtherFlags() async throws {
        let server = MockImmichServer { _ in
            (200, data(#"{"smartSearch":true,"trash":true,"map":false,"sidecar":true}"#))
        }
        let features = try await server.makeClient().serverFeatures()
        #expect(features.trashEnabled == true)
        let request = try #require(server.requests.first)
        #expect(request.method == "GET" && request.path == "/api/server/features")
    }

    @Test func aMissingTrashFlagDecodesAsUnreadableNotOff() async throws {
        // Fail safe: absent field is `nil`, and callers must treat `nil` as off —
        // the decode must not invent a plausible `false`.
        let server = MockImmichServer { _ in
            (200, data(#"{"smartSearch":false,"map":false}"#))
        }
        let features = try await server.makeClient().serverFeatures()
        #expect(features.trashEnabled == nil)
    }

    @Test func assetFetchesOneAsset() async throws {
        let server = MockImmichServer { _ in (200, data(Fixtures.photoWithExif)) }
        let asset = try await server.makeClient().asset(id: photoWithExifID)
        #expect(asset.id == photoWithExifID)
        let request = try #require(server.requests.first)
        #expect(request.method == "GET" && request.path == "/api/assets/\(photoWithExifID)")
    }

    @Test func anUnknownAssetIsNotFound() async throws {
        let server = MockImmichServer { _ in (404, Data()) }
        do {
            _ = try await server.makeClient().asset(id: "gone")
            Issue.record("expected a 404")
        } catch ImmichError.notFound {}
        catch {
            Issue.record("expected a 404, got \(error)")
        }
    }
}