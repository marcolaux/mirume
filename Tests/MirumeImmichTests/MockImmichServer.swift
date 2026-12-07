import Foundation
@testable import MirumeImmich

/// URLProtocol-backed fake server. Each `MockImmichServer` owns a unique host,
/// so suites running in parallel never see each other's traffic.
final class MockImmichServer: @unchecked Sendable {
    struct Recorded: Sendable {
        let method: String
        let url: URL
        let headers: [String: String]
        let body: Data?

        var path: String { url.path }
        var query: [String: String] {
            let items = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
            return Dictionary(items.map { ($0.name, $0.value ?? "") }, uniquingKeysWith: { a, _ in a })
        }
        var json: [String: Any] {
            guard let body, let object = try? JSONSerialization.jsonObject(with: body) as? [String: Any] else { return [:] }
            return object
        }
    }

    typealias Handler = @Sendable (Recorded) -> (status: Int, body: Data)

    let host = "t-\(UUID().uuidString.lowercased()).immich.test"
    private let lock = NSLock()
    private var handler: Handler
    private var log: [Recorded] = []

    init(_ handler: @escaping Handler = { _ in (404, Data()) }) {
        self.handler = handler
        Registry.shared.register(host: host, server: self)
    }

    deinit { Registry.shared.unregister(host: host) }

    var requests: [Recorded] { lock.withLock { log } }

    var serverURL: URL { URL(string: "https://\(host)")! }

    func makeClient(apiKey: String = "test-key", serverURL: URL? = nil) -> ImmichClient {
        let config = URLSessionConfiguration.ephemeral
        config.protocolClasses = [MockProtocol.self]
        return ImmichClient(
            serverURL: serverURL ?? self.serverURL, apiKey: apiKey, session: URLSession(configuration: config))
    }

    fileprivate func respond(to request: Recorded) -> (status: Int, body: Data) {
        let current = lock.withLock { () -> Handler in
            log.append(request)
            return handler
        }
        return current(request)
    }
}

private final class Registry: @unchecked Sendable {
    static let shared = Registry()
    private let lock = NSLock()
    private var servers: [String: MockImmichServer] = [:]

    func register(host: String, server: MockImmichServer) { lock.withLock { servers[host] = server } }
    func unregister(host: String) { lock.withLock { servers[host] = nil } }
    func server(for host: String) -> MockImmichServer? { lock.withLock { servers[host] } }
}

private final class MockProtocol: URLProtocol, @unchecked Sendable {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        guard let url = request.url, let host = url.host,
              let server = Registry.shared.server(for: host) else {
            client?.urlProtocol(self, didFailWithError: URLError(.cannotFindHost))
            return
        }
        let recorded = MockImmichServer.Recorded(
            method: request.httpMethod ?? "GET",
            url: url,
            headers: request.allHTTPHeaderFields ?? [:],
            body: request.httpBody ?? Self.read(request.httpBodyStream))
        let reply = server.respond(to: recorded)
        let response = HTTPURLResponse(
            url: url, statusCode: reply.status, httpVersion: "HTTP/1.1",
            headerFields: ["Content-Type": "application/json"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: reply.body)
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
