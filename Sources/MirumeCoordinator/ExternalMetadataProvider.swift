import Foundation
import MirumeCore

/// Somewhere other than the file that already knows the file's metadata.
///
/// Pass B exists because capture date, camera and dimensions live inside the
/// file and reading them off a NAS costs a header round trip per file. When a
/// server has already done that work — Immich has EXIF for every asset it
/// holds — the scan asks here first and only reads what nobody can answer.
///
/// Implementations answer from local state only. This is called on the scan
/// path for every batch; a network request here would put the server's latency
/// in front of the grid, which is the opposite of the point.
public protocol ExternalMetadataProvider: Sendable {
    /// Metadata for whichever of `urls` the provider knows. Absent keys mean
    /// "no idea", and the scan reads those files itself.
    func metadata(for urls: [URL]) async -> [URL: FileMetadata]
}
