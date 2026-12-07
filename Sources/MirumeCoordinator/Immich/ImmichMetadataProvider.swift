import Foundation
import MirumeCore
import MirumeDB

/// Pass B's answers, from the Immich mirror.
///
/// One indexed lookup per batch against `immich_asset.local_path`, nothing
/// else: the scan path never waits on the server. With no account configured
/// the table is empty and this answers nothing, which is why the coordinator
/// can be given it unconditionally.
public struct ImmichMetadataProvider: ExternalMetadataProvider {
    private let library: LibraryDatabase

    public init(library: LibraryDatabase) {
        self.library = library
    }

    public func metadata(for urls: [URL]) async -> [URL: FileMetadata] {
        var urlsByPath: [String: URL] = [:]
        for url in urls {
            urlsByPath[ImmichPaths.key(for: url)] = url
        }
        guard let found = try? await library.immichMetadata(forLocalPaths: Array(urlsByPath.keys)) else {
            return [:]
        }
        var result: [URL: FileMetadata] = [:]
        for (path, metadata) in found {
            if let url = urlsByPath[path] { result[url] = metadata }
        }
        return result
    }
}

/// The one spelling of a local path the mirror and the scan agree on.
///
/// `local_path` is written by the mirror from a mapping the user typed; the
/// scan builds its URLs from a root the user dropped. Both go through here so a
/// trailing slash or a `file://` percent-escape cannot make the same file look
/// like two.
enum ImmichPaths {
    static func key(for url: URL) -> String {
        normalize(url.standardizedFileURL.path(percentEncoded: false))
    }

    static func normalize(_ path: String) -> String {
        var p = path.precomposedStringWithCanonicalMapping
        while p.count > 1, p.hasSuffix("/") { p.removeLast() }
        return p
    }
}
