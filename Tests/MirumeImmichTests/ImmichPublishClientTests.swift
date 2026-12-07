import Foundation
import Testing
@testable import MirumeImmich

private func data(_ text: String) -> Data { Data(text.utf8) }

@Suite struct ImmichPublishClientTests {
    @Test func scanPostsToTheLibraryWithTheKey() async throws {
        let server = MockImmichServer { _ in (204, Data()) }
        try await server.makeClient().scanLibrary(id: "lib/1 x")
        let request = try #require(server.requests.first)
        #expect(request.method == "POST")
        #expect(request.path == "/api/libraries/lib/1 x/scan")
        #expect(request.headers["x-api-key"] == "test-key")
    }

    @Test func scanMapsForbiddenForANonAdminKey() async throws {
        let server = MockImmichServer { _ in (403, data(#"{"message":"Missing permission"}"#)) }
        await #expect(throws: ImmichError.self) { try await server.makeClient().scanLibrary(id: "L") }
    }

    @Test func createStackSendsTheRenderFirstAndDecodes() async throws {
        let server = MockImmichServer { _ in
            (201, data(#"{"id":"stack-1","primaryAssetId":"render","assets":[{"id":"render"},{"id":"orig"}]}"#))
        }
        let stack = try await server.makeClient().createStack(assetIDs: ["render", "orig"])
        #expect(stack == ImmichStackDTO(id: "stack-1", primaryAssetId: "render", assetIds: ["render", "orig"]))
        let request = try #require(server.requests.first)
        #expect(request.method == "POST" && request.path == "/api/stacks")
        #expect(request.json["assetIds"] as? [String] == ["render", "orig"])
    }

    @Test func aStackConflictIsAServerError() async throws {
        let server = MockImmichServer { _ in (400, data(#"{"message":"Asset already in a stack"}"#)) }
        do {
            _ = try await server.makeClient().createStack(assetIDs: ["r", "o"])
            Issue.record("expected a conflict")
        } catch ImmichError.server(let status, let body) {
            #expect(status == 400)
            #expect(body.contains("stack"))
        }
    }

    @Test func setStackPrimaryPutsThePrimary() async throws {
        let server = MockImmichServer { _ in
            (200, data(#"{"id":"s","primaryAssetId":"b","assets":[{"id":"a"},{"id":"b"}]}"#))
        }
        let stack = try await server.makeClient().setStackPrimary(id: "s", primaryAssetID: "b")
        #expect(stack.primaryAssetId == "b")
        let request = try #require(server.requests.first)
        #expect(request.method == "PUT" && request.path == "/api/stacks/s")
        #expect(request.json["primaryAssetId"] as? String == "b")
    }

    @Test func inverseMappingFindsTheServerSideOfALocalFolder() {
        let mapper = ImmichPathMapper(mappings: [
            ("/usr/src/app/upload", "/Volumes/immich"),
            ("/mnt/photos", "/Volumes/nas/Photos/"),
            ("/mnt/photos/2024", "/Volumes/fast/2024"),
        ])
        #expect(mapper.serverPath(forLocalPath: "/Volumes/nas/Photos/Edits/a") == "/mnt/photos/Edits/a")
        #expect(mapper.serverPath(forLocalPath: "/Volumes/fast/2024/x") == "/mnt/photos/2024/x")
        #expect(mapper.serverPath(forLocalPath: "/Volumes/nas/Photos") == "/mnt/photos")
        #expect(mapper.serverPath(forLocalPath: "/Volumes/nas/Photos2/a") == nil)
        #expect(mapper.serverPath(forLocalPath: "/elsewhere") == nil)
    }
}
