import Foundation

/// How Immich lays out its storage, as far as this app needs to know it.
///
/// Verified against Immich's documentation and server source (2026-10):
///
/// - One media root, `UPLOAD_LOCATION`, holds everything Immich imported:
///   `upload/<userID>/xx/yy/<uuid>.<ext>` with the storage template off (the
///   default), or `library/<storageLabel or userID>/…` with it on. Every
///   user has their own folder in each.
/// - Previews are `thumbs/<ownerID>/xx/yy/<assetID>_preview.<ext>` under the
///   same root — for external-library assets too.
/// - An external library is a folder elsewhere, owned by exactly one user,
///   indexed in place and never copied.
public enum ImmichLayout {
    /// The media root and the asset owner's own folder beneath it, read off an
    /// internal asset's server path.
    public struct MediaRoot: Sendable, Equatable {
        /// The server's `UPLOAD_LOCATION`, e.g. `/data`.
        public var root: String
        /// The owner's folder relative to `root`: `upload/<userID>` or
        /// `library/<label>`.
        public var ownFolder: String
    }

    /// Finds the media root in an internal asset's `originalPath`.
    ///
    /// `upload/<ownerID>/` is matched on the owner's id, so a folder that
    /// happens to be called `upload` higher up cannot be mistaken for it.
    /// `library/<label>/` cannot be matched on the id — the label replaces it
    /// — so the *last* `/library/` with at least one more component is taken.
    public static func mediaRoot(fromOriginalPath path: String, ownerID: String) -> MediaRoot? {
        let marker = "/upload/\(ownerID)/"
        if let range = path.range(of: marker, options: .backwards) {
            let root = String(path[..<range.lowerBound])
            return MediaRoot(root: root.isEmpty ? "/" : root, ownFolder: "upload/\(ownerID)")
        }
        if let range = path.range(of: "/library/", options: .backwards) {
            let rest = path[range.upperBound...]
            guard let label = rest.split(separator: "/").first, rest.contains("/") else { return nil }
            let root = String(path[..<range.lowerBound])
            return MediaRoot(root: root.isEmpty ? "/" : root, ownFolder: "library/\(label)")
        }
        return nil
    }

    /// The local media root for a folder the user picked: the root itself
    /// (it has `upload/` or `thumbs/` in it), or its `upload/` folder, whose
    /// parent is the root. Nil when it is neither.
    ///
    /// - Parameter isDirectory: asked only about the candidate subfolders, so
    ///   the picked folder's contents are never listed.
    public static func localMediaRoot(forPicked picked: String, isDirectory: (String) -> Bool) -> String? {
        let folder = normalized(picked)
        if isDirectory(folder + "/upload") || isDirectory(folder + "/thumbs") || isDirectory(folder + "/library") {
            return folder
        }
        if (folder as NSString).lastPathComponent == "upload" {
            let parent = (folder as NSString).deletingLastPathComponent
            return parent.isEmpty ? "/" : parent
        }
        return nil
    }

    /// The deepest folder every path lies in, by whole components.
    public static func commonDirectory(of paths: [String]) -> String? {
        guard let first = paths.first else { return nil }
        var common = Array(first.split(separator: "/").dropLast())
        for path in paths.dropFirst() {
            let components = Array(path.split(separator: "/").dropLast())
            var shared = 0
            while shared < min(common.count, components.count), common[shared] == components[shared] {
                shared += 1
            }
            common = Array(common.prefix(shared))
            if common.isEmpty { return nil }
        }
        return "/" + common.joined(separator: "/")
    }

    private static func normalized(_ path: String) -> String {
        var text = path
        while text.count > 1, text.hasSuffix("/") { text.removeLast() }
        return text
    }
}
