import Foundation
import MirumeCore

/// One folder the user dropped, after canonicalization.
///
/// Always a folder, even when what the user dropped was a file: a dropped file
/// becomes its containing folder plus a `selection` naming it. A root that *was*
/// the file would break location identity, which is stored as
/// `(root, relative path)` and rebuilt by appending — `…/clip.mov/clip.mov`.
public struct DroppedRoot: Sendable, Hashable, Identifiable {
    public let id: RootID
    /// Symlinks resolved and path standardized, so two spellings of the same
    /// folder are recognised as one before any I/O happens.
    public let url: URL
    /// Entry names to scan directly inside `url`, or nil to walk the whole tree.
    ///
    /// Non-nil only for dropped files. Three clips dragged out of a 4,000-file
    /// card produce one root with three names, not three roots and not a scan
    /// of the card.
    public let selection: Set<String>?
    public let volume: VolumeTraits?

    public init(
        id: RootID = RootID(),
        url: URL,
        selection: Set<String>? = nil,
        volume: VolumeTraits?
    ) {
        self.id = id
        self.url = url
        self.selection = selection
        self.volume = volume
    }

    public var path: String { url.path }
}

/// Reduces a drop to the set of roots actually worth scanning.
///
/// Dropping `/Trip` and `/Trip/CamA` together must scan and display the tree
/// once, not twice. Identity-level dedup in the persistence layer would
/// eventually catch the duplicates, but only after paying to enumerate and
/// stat every file a second time — on a NAS that is the expensive half of the
/// whole operation, so it is caught here, before any I/O.
public enum RootDeduplicator {
    public struct Result: Sendable {
        public var roots: [DroppedRoot] = []
        /// Discarded because another dropped root already contains them. Worth
        /// surfacing: a user who drags a parent and a child expects to be told
        /// why only one source row appeared.
        public var nested: [(discarded: URL, containedBy: URL)] = []
        public var duplicates: [URL] = []
        public var unreachable: [URL] = []
    }

    public static func reduce(_ urls: [URL]) -> Result {
        var result = Result()
        var canonical: [(url: URL, components: [String], isDirectory: Bool)] = []
        var seen = Set<String>()

        for url in urls {
            // `resolvingSymlinksInPath` matters here: /Volumes/NAS and a
            // symlinked shortcut to it are the same tree, and a scan of both
            // would double every file on screen.
            let resolved = url.resolvingSymlinksInPath().standardizedFileURL
            guard let values = try? resolved.resourceValues(forKeys: [.isDirectoryKey]) else {
                result.unreachable.append(url)
                continue
            }
            if !seen.insert(resolved.path).inserted {
                result.duplicates.append(url)
                continue
            }
            canonical.append((resolved, pathComponents(of: resolved), values.isDirectory ?? false))
        }

        // Shortest paths first, so a parent is always considered before the
        // children it would absorb.
        canonical.sort { $0.components.count < $1.components.count }

        var kept: [(url: URL, components: [String], isDirectory: Bool)] = []
        for candidate in canonical {
            if let container = kept.first(where: { isAncestor($0.components, of: candidate.components) }) {
                result.nested.append((candidate.url, container.url))
                continue
            }
            kept.append(candidate)
        }

        // Folders become roots as they are; files become a root for the folder
        // holding them, carrying the names actually dropped. Grouping matters:
        // dragging in ten clips from one card must not register ten sources.
        //
        // A file whose parent folder was also dropped is already gone — the
        // nesting pass above discards it — so a group can never collide with a
        // folder root here.
        var roots: [DroppedRoot] = []
        var groups: [String: (url: URL, names: Set<String>)] = [:]
        var groupOrder: [String] = []

        for item in kept where item.isDirectory {
            roots.append(DroppedRoot(url: item.url, volume: VolumeProbe.traits(for: item.url)))
        }
        for item in kept where !item.isDirectory {
            let parent = item.url.deletingLastPathComponent()
            if groups[parent.path] == nil {
                groups[parent.path] = (parent, [])
                groupOrder.append(parent.path)
            }
            groups[parent.path]?.names.insert(item.url.lastPathComponent)
        }
        for path in groupOrder {
            guard let group = groups[path] else { continue }
            roots.append(DroppedRoot(
                url: group.url, selection: group.names,
                volume: VolumeProbe.traits(for: group.url)
            ))
        }

        result.roots = roots
        return result
    }

    /// Component-wise containment, never string prefix: `/Trip` does not contain
    /// `/TripOther`, however similar the two paths look.
    static func isAncestor(_ ancestor: [String], of descendant: [String]) -> Bool {
        guard ancestor.count < descendant.count else { return false }
        return Array(descendant.prefix(ancestor.count)) == ancestor
    }

    static func pathComponents(of url: URL) -> [String] {
        url.standardizedFileURL.path.split(separator: "/").map(String.init)
    }
}
