import Foundation
import MirumeCore
import MirumeDB
import MirumeIngest

// The import session (PLAN.md, "Import sessions"): photos and folders dropped
// on "Import Session" are browsed like a card in the slot, outside every
// project, and join the library only as the copies an import makes. The
// session itself is a list of what was dropped; the files are ordinary library
// rows under the roots the scan registered for them, read only.

/// One thing dropped into the import session: a folder, or a single file.
public struct ImportSessionEntry: Sendable, Hashable, Codable {
    /// Symlinks resolved and standardized, without a trailing slash — the
    /// spelling the scanner registers its roots under.
    public var path: String
    public var isDirectory: Bool
    /// The disk it is on, when known. A session entry on a disk that is not
    /// connected is skipped by an import, never mistaken for another.
    public var volumeID: VolumeID?
    /// The library root holding it once the scan registered one: the folder
    /// itself, or for a file the folder it sits in.
    public var rootID: RootID?

    public init(path: String, isDirectory: Bool, volumeID: VolumeID? = nil, rootID: RootID? = nil) {
        self.path = Self.normalized(path)
        self.isDirectory = isDirectory
        self.volumeID = volumeID
        self.rootID = rootID
    }

    /// Reads what a URL is. Nil when it cannot be reached.
    public static func make(_ url: URL) -> ImportSessionEntry? {
        guard url.isFileURL else { return nil }
        let resolved = url.resolvingSymlinksInPath().standardizedFileURL
        guard let values = try? resolved.resourceValues(forKeys: [.isDirectoryKey]) else { return nil }
        let isDirectory = values.isDirectory ?? false
        let folder = isDirectory ? resolved : resolved.deletingLastPathComponent()
        return ImportSessionEntry(
            path: resolved.path(percentEncoded: false),
            isDirectory: isDirectory,
            volumeID: VolumeProbe.traits(for: folder)?.id
        )
    }

    public var url: URL { URL(filePath: path, directoryHint: isDirectory ? .isDirectory : .notDirectory) }

    /// The folder its root is: itself, or for a file the one holding it.
    public var folderPath: String {
        isDirectory ? path : Self.normalized((path as NSString).deletingLastPathComponent)
    }

    public var folderURL: URL { URL(filePath: folderPath, directoryHint: .isDirectory) }

    /// A file's name within its folder; nil for a folder.
    public var name: String? { isDirectory ? nil : (path as NSString).lastPathComponent }

    var components: [String] { path.split(separator: "/").map(String.init) }

    /// Whether `other` lies inside this folder. Component-wise, never by
    /// string prefix: `/Trip` does not hold `/TripOther`.
    func contains(_ other: ImportSessionEntry) -> Bool {
        guard isDirectory else { return false }
        let mine = components
        let theirs = other.components
        return mine.count < theirs.count && Array(theirs.prefix(mine.count)) == mine
    }

    public static func normalized(_ path: String) -> String {
        var result = URL(filePath: path).standardizedFileURL.path(percentEncoded: false)
        while result.count > 1, result.hasSuffix("/") { result.removeLast() }
        return result
    }
}

/// What adding to the session does, decided before any disk is read.
public enum ImportSessionPlan {
    public struct Result: Sendable, Equatable {
        /// The session afterwards, oldest first.
        public var entries: [ImportSessionEntry]
        /// What the scan has to read: new entries, and folders dropped again,
        /// which may have gained files since.
        public var toScan: [ImportSessionEntry]
        /// Dropped, but already in the session or inside a folder that is.
        public var alreadyIn: [ImportSessionEntry]
    }

    /// Appends `incoming` to `existing`.
    ///
    /// Nothing is held twice. A file or folder inside a folder the session
    /// already has is already in it — and scanning it as a root of its own
    /// would make each of its files a second library row, shown twice. A
    /// folder holding entries the session already has takes their place.
    public static func adding(
        _ incoming: [ImportSessionEntry], to existing: [ImportSessionEntry]
    ) -> Result {
        var entries = existing
        var toScan: [ImportSessionEntry] = []
        var alreadyIn: [ImportSessionEntry] = []
        var seen = Set<String>()
        // Parents first, so a folder dropped with something inside it covers
        // that something whatever order the drag listed them in.
        let ordered = incoming.enumerated().sorted { lhs, rhs in
            let (l, r) = (lhs.element.components.count, rhs.element.components.count)
            return l != r ? l < r : lhs.offset < rhs.offset
        }.map(\.element)

        for candidate in ordered {
            guard seen.insert(candidate.path).inserted else { continue }
            if let same = entries.first(where: { $0.path == candidate.path }) {
                alreadyIn.append(candidate)
                // A folder dropped again is read again: new shots join, and
                // the root is the same one, so nothing is doubled.
                if same.isDirectory, candidate.isDirectory {
                    toScan.append(same)
                }
                continue
            }
            if entries.contains(where: { $0.contains(candidate) }) {
                alreadyIn.append(candidate)
                continue
            }
            if candidate.isDirectory {
                entries.removeAll { candidate.contains($0) }
                toScan.removeAll { candidate.contains($0) }
            }
            entries.append(candidate)
            toScan.append(candidate)
        }
        return Result(entries: entries, toScan: toScan, alreadyIn: alreadyIn)
    }

    /// Fills in the roots a scan registered, by the folder each entry is in.
    public static func assigning(
        roots registered: [String: RootID], to entries: [ImportSessionEntry]
    ) -> [ImportSessionEntry] {
        entries.map { entry in
            var entry = entry
            if let root = registered[entry.folderPath] { entry.rootID = root }
            return entry
        }
    }

    /// The parts an import reads, one per root, for the entries whose root
    /// and disk are known.
    public static func parts(of entries: [ImportSessionEntry]) -> [CardImporter.SessionPart] {
        let parts = entries.compactMap { entry -> CardImporter.SessionPart? in
            guard let rootID = entry.rootID, let volumeID = entry.volumeID else { return nil }
            return CardImporter.SessionPart(
                rootID: rootID, url: entry.folderURL, volumeID: volumeID,
                names: entry.name.map { [$0] }
            )
        }
        return CardImporter.SessionPart.merged(parts)
    }
}

/// What the session holds right now, as the library knows it.
public struct ImportSessionContents: Sendable, Equatable {
    /// Every file, companions included: the grid's scope.
    public var files: Set<FileID> = []
    /// Of those, the photos and clips a tile shows.
    public var shown: Set<FileID> = []
    /// Shown files whose bytes are already in the library outside the session.
    public var imported: Set<FileID> = []

    public init(files: Set<FileID> = [], shown: Set<FileID> = [], imported: Set<FileID> = []) {
        self.files = files
        self.shown = shown
        self.imported = imported
    }

    /// The sidebar row's badge: what is still waiting to be imported.
    public var newCount: Int { shown.subtracting(imported).count }

    /// Reads the session's files from the library. No disk is touched.
    public static func read(
        _ parts: [CardImporter.SessionPart], from library: LibraryDatabase
    ) async throws -> ImportSessionContents {
        var contents = ImportSessionContents()
        for part in CardImporter.SessionPart.merged(parts) {
            for file in try await library.cardFiles(in: part.rootID) where part.holds(file) {
                contents.files.insert(file.id)
                if file.kind.isDisplayable { contents.shown.insert(file.id) }
            }
        }
        contents.imported = try await library.filesAlreadyImported(contents.files)
            .intersection(contents.shown)
        return contents
    }
}
