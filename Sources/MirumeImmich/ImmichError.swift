import Foundation

/// Typed failures of the Immich client. Transport errors (offline, TLS, timeout)
/// are not wrapped: they propagate as the `URLError` they are.
public enum ImmichError: Error, Sendable {
    /// 401 — the API key is missing, revoked or mistyped.
    case unauthorized
    /// 403 — the key is valid but lacks the permission (or is not an admin key).
    case forbidden
    /// 404 — unknown asset/album, or the endpoint does not exist on this server.
    case notFound
    /// Any other non-2xx status, with the start of the response body.
    case server(Int, String)
    /// The server answered 2xx with a body that is not the shape we expect.
    case decoding(Error)
    case unsupportedVersion(ImmichServerVersion)
}
