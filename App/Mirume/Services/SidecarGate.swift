import Foundation
import MirumeDB

/// The one gate both sidecar writers share: never write beside a file that
/// lives in one of Immich's own mediaRoot folders, or on a camera card (PLAN.md,
/// write inventory).
///
/// Immich's folders are Immich's — the mirror reads sidecars there, and a
/// write from this side would race the server's own bookkeeping. An
/// *external* library (the user's own layout, wherever they keep it) is not
/// gated: that is exactly where the keywords are meant to interoperate.
///
/// A card is only ever read. What is said about its files lives in the library
/// and carries over when they are imported.
enum SidecarGate {
    /// True when `url` falls under one of the folders that gets no sidecars.
    static func isBlocked(_ url: URL, roots: [String]) -> Bool {
        let path = url.path
        for root in roots {
            let base = root.hasSuffix("/") ? String(root.dropLast()) : root
            if path == base || path.hasPrefix(base + "/") { return true }
        }
        return false
    }

    /// The mirror's mediaRoot folders and every known card, fetched per write:
    /// adding one is rare, an indexed read is cheap, and a cached copy would be
    /// wrong the moment a source is added.
    static func blockedFolders(of library: LibraryDatabase) async -> [String] {
        let immich = (try? await library.immichMediaRootPaths()) ?? []
        let cards = (try? await library.cardMountPoints()) ?? []
        return immich + cards
    }
}