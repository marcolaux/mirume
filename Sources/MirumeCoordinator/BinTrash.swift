import Foundation
import MirumeCore
import MirumeDB
import MirumeIngest

/// One file's trip to the macOS Trash, kept for ⌘Z.
public struct TrashedFile: Sendable, Hashable {
    public var trashed: URL
    public var original: URL

    public init(trashed: URL, original: URL) {
        self.trashed = trashed
        self.original = original
    }
}

/// Move to Trash from Mirume's own bin: the second exception to "the app
/// never touches source media" (CLAUDE.md, invariant 1; PLAN.md, "The bins").
///
/// A binned row is only a path the library remembers, and what answers at
/// that path today need not be the file that was binned. So every file is
/// checked again here, against the disk rather than the library, right before
/// it goes. A file that fails a check stays in the bin.
public enum BinTrash {
    public struct Outcome: Sendable {
        /// Rows to forget: trashed, or already gone from a folder that is there.
        public var forget: [FileID] = []
        /// Originals and sidecars, where each one landed.
        public var moves: [TrashedFile] = []
        /// Offline, or on a disk with no Trash.
        public var failed = 0
        /// Not this bin's to trash: a card, Immich's folder, or another disk
        /// answering at the binned file's path.
        public var refused = 0
    }

    /// The two things that reach outside the process, so tests can stand in
    /// for them: nothing in a test should land in the real Trash.
    public struct Probes: Sendable {
        public var volumeID: @Sendable (URL) -> VolumeID?
        /// Moves to the Trash and says where it went, when the system tells.
        public var trash: @Sendable (URL) throws -> URL?

        public init(
            volumeID: @escaping @Sendable (URL) -> VolumeID?,
            trash: @escaping @Sendable (URL) throws -> URL?
        ) {
            self.volumeID = volumeID
            self.trash = trash
        }

        public static let live = Probes(
            volumeID: { VolumeProbe.traits(for: $0)?.id },
            trash: { url in
                var resulting: NSURL?
                try FileManager.default.trashItem(at: url, resultingItemURL: &resulting)
                return resulting as URL?
            }
        )
    }

    /// Moves each file to the Trash with its sidecar: `IMG_1.RW2.xmp` always,
    /// `IMG_1.xmp` once nothing left in the folder shares the name. Never
    /// deletes: a disk without a Trash refuses, and the file stays.
    ///
    /// - Parameters:
    ///   - protectedFolders: Immich's media roots and every known card's mount
    ///     point. Nothing under them goes, whatever its row says.
    ///   - cardVolumes: the cards mounted right now.
    public static func moveToTrash(
        _ files: [BinnedFile],
        protectedFolders: [String],
        cardVolumes: Set<VolumeID>,
        probes: Probes = .live
    ) -> Outcome {
        let manager = FileManager.default
        var outcome = Outcome()
        var stems: [URL: Set<String>] = [:]
        var volumes: [String: VolumeID?] = [:]
        var markers = ImmichMediaMarker()
        let protected = protectedFolders.map { canonical(URL(filePath: $0, directoryHint: .isDirectory)) }

        func trash(_ url: URL) -> Bool {
            do {
                if let resulting = try probes.trash(url) {
                    outcome.moves.append(TrashedFile(trashed: resulting, original: url))
                }
                return true
            } catch {
                return false
            }
        }

        // Cached by folder: a shoot is thousands of files in a handful of
        // folders, and on a NAS each probe is a round trip.
        func volume(of folder: URL) -> VolumeID? {
            let key = folder.path(percentEncoded: false)
            if let known = volumes[key] { return known }
            let id = probes.volumeID(folder)
            volumes[key] = id
            return id
        }

        for file in files {
            let folder = file.url.deletingLastPathComponent()
            guard file.placement == .local, !isInside(file.url, anyOf: protected) else {
                outcome.refused += 1
                continue
            }
            guard manager.fileExists(atPath: file.rootURL.path(percentEncoded: false)) else {
                outcome.failed += 1
                continue
            }
            // The disk before anything else, even before "is the file there":
            // a different disk at the same path says nothing about this file.
            let folderExists = manager.fileExists(atPath: folder.path(percentEncoded: false))
            guard let mounted = volume(of: folderExists ? folder : file.rootURL),
                  mounted == file.volumeID, !cardVolumes.contains(mounted),
                  !markers.isAbove(folderExists ? folder : file.rootURL)
            else {
                outcome.refused += 1
                continue
            }
            guard manager.fileExists(atPath: file.url.path(percentEncoded: false)) else {
                outcome.forget.append(file.id)
                continue
            }
            guard trash(file.url) else {
                outcome.failed += 1
                continue
            }
            outcome.forget.append(file.id)
            let own = file.url.appendingPathExtension("xmp")
            if manager.fileExists(atPath: own.path(percentEncoded: false)) { _ = trash(own) }
            stems[folder, default: []].insert(file.url.deletingPathExtension().lastPathComponent)
        }

        // One listing per folder, not one per file: on a NAS each is a round trip.
        for (folder, names) in stems {
            let siblings = (try? manager.contentsOfDirectory(atPath: folder.path(percentEncoded: false))) ?? []
            for stem in names {
                let sharing = siblings.contains { name in
                    let url = URL(filePath: name)
                    return url.deletingPathExtension().lastPathComponent == stem
                        && url.pathExtension.lowercased() != "xmp"
                }
                guard !sharing else { continue }
                for sidecar in siblings where sidecar.lowercased() == (stem + ".xmp").lowercased() {
                    _ = trash(folder.appending(path: sidecar, directoryHint: .notDirectory))
                }
            }
        }
        return outcome
    }

    /// ⌘Z after Move to Trash: each file back where it was, unless something
    /// has since taken its place. Returns the ones still in the Trash.
    public static func putBack(_ moves: [TrashedFile]) -> [TrashedFile] {
        let manager = FileManager.default
        var failed: [TrashedFile] = []
        for move in moves {
            guard !manager.fileExists(atPath: move.original.path(percentEncoded: false)) else {
                failed.append(move)
                continue
            }
            do {
                try manager.moveItem(at: move.trashed, to: move.original)
            } catch {
                failed.append(move)
            }
        }
        return failed
    }

    /// Whole path components, and without regard to case: most Mac volumes
    /// ignore it, and a wrong "inside" only leaves a file in the bin.
    static func isInside(_ url: URL, anyOf parents: [String]) -> Bool {
        let path = canonical(url)
        return parents.contains { path == $0 || path.hasPrefix($0 + "/") }
    }

    static func canonical(_ url: URL) -> String {
        var path = url.resolvingSymlinksInPath().standardizedFileURL.path(percentEncoded: false)
        while path.count > 1, path.hasSuffix("/") { path.removeLast() }
        return path.lowercased()
    }
}
