import Foundation

/// The one rule for where an export may write: stills and clips (File ▸
/// Export…), a look baked to a `.cube`, a style file. Each only ever creates
/// new files, but where a new file lands still matters (PLAN.md, write
/// inventory): nothing is ever written to a camera card, an Immich library's
/// folders are the server's to scan, and the app's own folders are not the
/// user's.
///
/// A library source folder is the caller's choice to forbid. A look or a
/// style file never goes there. Photos and clips may, since the user's
/// decision of 2026-11-16, into a folder the scan then never enters
/// (`ExportPlan`'s registrations), so the caller leaves sources out.
///
/// Pure apart from symlink resolution, which is injectable: the caller
/// gathers the folders (library, mounted volumes, the app's own locations)
/// and probes the destination itself (exists, is a folder, is writable).
///
/// Paths are compared component-wise, after resolving symlinks, folding case
/// and Unicode normalization. Default macOS volumes are case-insensitive and
/// SMB hands back either Unicode form, so a fold can only turn a false
/// "outside" into a true "inside"; the reverse mistake would be the harmful one.
public enum ExportDestination {
    /// Why a folder can't take an export. Declared most specific first: a
    /// source folder on a card is refused as a card.
    public enum Problem: Int, Sendable, Equatable, CaseIterable {
        /// On a camera card, which is only ever read.
        case onCard
        /// Inside a folder an Immich server scans: its media root (uploads
        /// and per-user folders), an external library's import path, or a
        /// source that belongs to an Immich account.
        case insideImmichLibrary
        /// Inside one of the library's source folders, in any project.
        case insideSource
        /// Inside the app's own data.
        case insideAppData
    }

    /// The folders nothing may be written under, kept as comparison keys so a
    /// check costs one resolution of the destination and no more.
    public struct Forbidden: Sendable, Equatable {
        public struct Folder: Sendable, Equatable {
            public var key: String
            public var reason: Problem
        }

        public private(set) var folders: [Folder] = []

        public init() {}

        public mutating func insert(
            _ url: URL, _ reason: Problem,
            resolve: (URL) -> URL = ExportDestination.resolvingSymlinks
        ) {
            folders.append(Folder(key: ExportDestination.key(url, resolve: resolve), reason: reason))
        }

        /// An empty path names no folder (as a URL it would be the working
        /// directory), so it is skipped rather than guessed at.
        public mutating func insert(
            path: String, _ reason: Problem,
            resolve: (URL) -> URL = ExportDestination.resolvingSymlinks
        ) {
            guard !path.isEmpty else { return }
            insert(URL(fileURLWithPath: path, isDirectory: true), reason, resolve: resolve)
        }

        public mutating func formUnion(_ other: Forbidden) {
            folders += other.folders
        }
    }

    /// Why `folder` can't take an export, or nil. When several forbidden
    /// folders hold it, the most specific reason wins.
    public static func problem(
        for folder: URL, in forbidden: Forbidden,
        resolve: (URL) -> URL = resolvingSymlinks
    ) -> Problem? {
        let path = key(folder, resolve: resolve)
        return forbidden.folders
            .filter { isInside(path, $0.key) }
            .map(\.reason)
            .min { $0.rawValue < $1.rawValue }
    }

    /// The real file system's resolution, the default everywhere.
    public static func resolvingSymlinks(_ url: URL) -> URL {
        url.resolvingSymlinksInPath()
    }

    /// The comparison key: resolved, standardized, without a trailing slash,
    /// precomposed and lower-cased, with the system's firmlinked spellings
    /// folded onto the short one.
    public static func key(_ url: URL, resolve: (URL) -> URL = resolvingSymlinks) -> String {
        var path = resolve(url).standardizedFileURL.path(percentEncoded: false)
        while path.count > 1, path.hasSuffix("/") { path.removeLast() }
        path = path.precomposedStringWithCanonicalMapping.lowercased()
        // `/tmp` and `/private/tmp` are one folder, and so is anything under
        // the data volume's own mount; `resolvingSymlinksInPath` drops the
        // `/private` only when the short form exists, so one side may keep it.
        for alias in ["/system/volumes/data", "/private"] {
            for short in ["/private", "/var", "/tmp", "/etc", "/users", "/volumes"]
            where path == alias + short || path.hasPrefix(alias + short + "/") {
                path.removeFirst(alias.count)
            }
        }
        return path
    }

    /// Whether the key `path` is the key `parent` or lies under it, by whole
    /// components: `/volumes/a` holds `/volumes/a/b`, never `/volumes/ab`.
    public static func isInside(_ path: String, _ parent: String) -> Bool {
        guard !parent.isEmpty else { return false }
        if parent == "/" { return path.hasPrefix("/") }
        return path == parent || path.hasPrefix(parent + "/")
    }
}
