import Foundation
import MirumeCore
import MirumeDB
import MirumeIngest

/// Where an import puts its copies inside the chosen folder, and what it calls
/// them. Applies to the copies only; the card is only ever read.
public struct ImportPreset: Sendable, Hashable, Codable {
    public enum Folders: String, Sendable, CaseIterable, Codable {
        /// Straight into the chosen folder.
        case none
        /// `2026-11-04`
        case day
        /// `2026/2026-11-04`
        case yearAndDay
        /// `2026/11/2026-11-04`
        case yearMonthDay
        /// Whatever `folderPattern` says.
        case custom
    }

    public enum Names: String, Sendable, CaseIterable, Codable {
        /// `P1000001`
        case original
        /// `20261104_P1000001`
        case datePrefix
    }

    public var folders: Folders
    public var names: Names
    /// The user's own folder scheme, used by `.custom`: `/` starts a new
    /// folder, `{year}` is `2026`, `{month}` is `11`, `{day}` is always the
    /// whole date, `2026-11-04`, so a day folder still says what it is when it
    /// is looked at on its own. Any other text is kept, which is how a shoot
    /// gets its name.
    public var folderPattern: String

    public static let defaultFolderPattern = "{year}/{month}/{day}"

    public init(folders: Folders = .day, names: Names = .original, folderPattern: String = Self.defaultFolderPattern) {
        self.folders = folders
        self.names = names
        self.folderPattern = folderPattern
    }

    /// The folder inside the chosen one, or empty for none. Always relative and
    /// always inside: see `folderName`.
    public func subfolder(for date: Date?, in calendar: Calendar = .current) -> String {
        let pattern = switch folders {
        case .none: ""
        case .day: "{day}"
        case .yearAndDay: "{year}/{day}"
        case .yearMonthDay: "{year}/{month}/{day}"
        case .custom: folderPattern
        }
        var text = pattern
        if ["{year}", "{month}", "{day}"].contains(where: text.contains) {
            guard let date else { return Self.undated }
            let parts = calendar.dateComponents([.year, .month, .day], from: date)
            let year = String(format: "%04d", parts.year ?? 0)
            let month = String(format: "%02d", parts.month ?? 0)
            text = text
                .replacingOccurrences(of: "{year}", with: year)
                .replacingOccurrences(of: "{month}", with: month)
                .replacingOccurrences(of: "{day}", with: "\(year)-\(month)-\(String(format: "%02d", parts.day ?? 0))")
        }
        return text.split(separator: "/").compactMap(Self.folderName).joined(separator: "/")
    }

    public func baseName(stem: String, date: Date?, in calendar: Calendar = .current) -> String {
        guard names == .datePrefix, let date else { return stem }
        let parts = calendar.dateComponents([.year, .month, .day], from: date)
        return String(format: "%04d%02d%02d_", parts.year ?? 0, parts.month ?? 0, parts.day ?? 0) + stem
    }

    /// One folder of a typed pattern, made safe to create, or nil if nothing is
    /// left of it.
    ///
    /// Dots come off both ends, so `..` can never climb out of the chosen
    /// folder (the checks on that folder would mean nothing if it could), and
    /// `.name` cannot make a shoot invisible in Finder. A trailing dot and the
    /// replaced characters are ones exFAT and SMB shares refuse.
    private static func folderName(_ part: Substring) -> String? {
        let refused = CharacterSet(charactersIn: "\\:*?\"<>|").union(.controlCharacters)
        let replaced = String(String.UnicodeScalarView(part.unicodeScalars.map { refused.contains($0) ? "-" : $0 }))
        let name = replaced.trimmingCharacters(in: CharacterSet.whitespacesAndNewlines.union(CharacterSet(charactersIn: ".")))
        return name.isEmpty ? nil : name
    }

    private static let undated = "Undated"
}

/// Why a folder cannot take an import.
public enum ImportDestinationProblem: Sendable, Equatable {
    /// Nothing is ever written to a card.
    case onCard
    /// Immich lays that tree out itself, and nothing here writes into it.
    case insideImmichMedia
    /// The app's own data folders are not a place for photos.
    case insideAppData
    /// An export folder inside a source (the user, 2026-11-16): no scan ever
    /// reads it, so photos copied there would never show up.
    case insideExportFolder
    /// A folder the import session reads from (PLAN.md, "Import sessions").
    /// Copies landing there would join the session they came from, and the
    /// session's folder would become a source of the project.
    case insideImportSession

    public static func check(
        _ folder: URL, cardMountPoints: [String], immichMediaRoots: [String], appDataFolders: [URL],
        exportFolders: [String] = [], importSessionFolders: [String] = []
    ) -> ImportDestinationProblem? {
        let path = canonical(folder)
        func inside(_ parent: String) -> Bool {
            let base = canonical(URL(filePath: parent, directoryHint: .isDirectory))
            return path == base || path.hasPrefix(base + "/")
        }
        if cardMountPoints.contains(where: inside) { return .onCard }
        if immichMediaRoots.contains(where: inside) { return .insideImmichMedia }
        if appDataFolders.contains(where: { inside($0.path(percentEncoded: false)) }) { return .insideAppData }
        if exportFolders.contains(where: inside) { return .insideExportFolder }
        if importSessionFolders.contains(where: inside) { return .insideImportSession }
        return nil
    }

    private static func canonical(_ url: URL) -> String {
        var path = url.resolvingSymlinksInPath().standardizedFileURL.path(percentEncoded: false)
        while path.count > 1, path.hasSuffix("/") { path.removeLast() }
        return path
    }
}

/// One photo as an import treats it: the frame and whatever belongs to it,
/// which are the files sharing its folder and name. A RAW and its JPEG travel
/// together, and so do a `.xmp`, a `.THM` or a `.LRV`.
struct ImportGroup: Sendable, Equatable {
    var directory: String
    var stem: String
    var members: [CardFile]
    /// The folder `members`' relative paths are relative to: the card, or one
    /// folder of an import session. Nil means the request's card.
    var base: URL?

    /// Earliest capture date, or modification date where there is none yet.
    var date: Date? {
        members.compactMap { $0.captureDate ?? $0.modificationDate }.min()
    }

    /// What still has to be copied, or empty when the frame is already safe.
    /// A companion has no fingerprint worth comparing, so it goes when its
    /// frame goes.
    var outstanding: [CardFile] {
        guard members.contains(where: { $0.kind.isDisplayable && !$0.isImported }) else { return [] }
        return members.filter { !$0.isImported }
    }

    /// Groups the card's files. With `selected`, only frames holding a selected
    /// file are kept, and every file belonging to them comes along.
    static func groups(of files: [CardFile], selected: Set<FileID>?) -> [ImportGroup] {
        var byKey: [String: ImportGroup] = [:]
        for file in files where file.kind != .unsupported {
            let (directory, stem) = location(of: file)
            let key = "\(directory.lowercased())/\(stem.lowercased())"
            byKey[key, default: ImportGroup(directory: directory, stem: stem, members: [], base: nil)].members.append(file)
        }
        return byKey.values
            .filter { group in
                guard group.members.contains(where: \.kind.isDisplayable) else { return false }
                guard let selected else { return true }
                return group.members.contains { selected.contains($0.id) }
            }
            .sorted { ($0.date ?? .distantPast, $0.stem) < ($1.date ?? .distantPast, $1.stem) }
    }

    /// The stem is everything before the first dot, so `P1.RW2.xmp` and
    /// `P1.xmp` both belong to `P1`.
    private static func location(of file: CardFile) -> (directory: String, stem: String) {
        let directory = (file.relativePath as NSString).deletingLastPathComponent
        let stem = file.filename.prefix { $0 != "." }
        return (directory, stem.isEmpty ? file.filename : String(stem))
    }
}

/// Copies a card's files into a folder and tells the library what it did
/// (PLAN.md, "Card importer and Move").
///
/// Not part of `ScanCoordinator`: a copy can take hours, and that actor serves
/// every scan. Runs one file at a time, because a card and a NAS both do better
/// reading one thing than seeking between several.
public struct CardImporter: Sendable {
    public struct Request: Sendable {
        public var rootID: RootID
        public var cardVolumeID: VolumeID
        public var cardURL: URL
        /// Nil imports everything on the card.
        public var files: Set<FileID>?
        public var destination: URL
        public var preset: ImportPreset
        /// An import session's folders, read in place of the card when not
        /// empty (PLAN.md, "Import sessions"). The card fields then name the
        /// first of them and are otherwise unused.
        public var sessionParts: [SessionPart] = []
        /// Folders no copy may land in, beyond the fixed refusals: the
        /// folders of the import session, which a card import must not
        /// write into either.
        public var sessionFolders: [String] = []

        public init(
            rootID: RootID, cardVolumeID: VolumeID, cardURL: URL, files: Set<FileID>?,
            destination: URL, preset: ImportPreset
        ) {
            self.rootID = rootID
            self.cardVolumeID = cardVolumeID
            self.cardURL = cardURL
            self.files = files
            self.destination = destination
            self.preset = preset
        }

        /// Imports from an import session: files on ordinary disks, from any
        /// number of folders, each only ever read.
        public init(session parts: [SessionPart], files: Set<FileID>?, destination: URL, preset: ImportPreset) {
            let first = parts.first
            self.rootID = first?.rootID ?? RootID()
            self.cardVolumeID = first?.volumeID ?? VolumeID(rawValue: "")
            self.cardURL = first?.url ?? destination
            self.files = files
            self.destination = destination
            self.preset = preset
            self.sessionParts = parts
        }

        public var isSession: Bool { !sessionParts.isEmpty }

        /// Every folder the run reads from: the card alone, or the session's
        /// folders with one entry per root.
        var parts: [SessionPart] {
            guard isSession else {
                return [SessionPart(rootID: rootID, url: cardURL, volumeID: cardVolumeID, names: nil)]
            }
            return SessionPart.merged(sessionParts)
        }
    }

    /// One folder an import session reads from: a library root, and the files
    /// of it the session holds.
    public struct SessionPart: Sendable, Hashable {
        public var rootID: RootID
        /// The root's folder; every file's relative path is relative to it.
        public var url: URL
        public var volumeID: VolumeID
        /// Paths relative to `url`, for files dropped one by one; nil for a
        /// folder, which brings everything in it.
        public var names: Set<String>?

        public init(rootID: RootID, url: URL, volumeID: VolumeID, names: Set<String>?) {
            self.rootID = rootID
            self.url = url
            self.volumeID = volumeID
            self.names = names
        }

        /// One part per root. Two files dropped from one folder are one root;
        /// a whole folder wins over files picked from it.
        static func merged(_ parts: [SessionPart]) -> [SessionPart] {
            var order: [RootID] = []
            var byRoot: [RootID: SessionPart] = [:]
            for part in parts {
                guard var existing = byRoot[part.rootID] else {
                    byRoot[part.rootID] = part
                    order.append(part.rootID)
                    continue
                }
                if let mine = existing.names, let theirs = part.names {
                    existing.names = mine.union(theirs)
                } else {
                    existing.names = nil
                }
                byRoot[part.rootID] = existing
            }
            return order.compactMap { byRoot[$0] }
        }

        func holds(_ file: CardFile) -> Bool {
            names?.contains(file.relativePath) ?? true
        }
    }

    public struct Progress: Sendable, Equatable {
        public var framesDone = 0
        public var framesTotal = 0
        public var bytesDone: Int64 = 0
        public var bytesTotal: Int64 = 0
        public var current: String?

        public init() {}

        init(framesTotal: Int, bytesTotal: Int64) {
            self.framesTotal = framesTotal
            self.bytesTotal = bytesTotal
        }
    }

    /// An import that never started, and left no file behind.
    public enum Refusal: Error, Sendable, Equatable {
        case destination(ImportDestinationProblem)
        /// A different card is now where this one was.
        case wrongCard
        case destinationUnreachable
        case notEnoughSpace(needed: Int64, available: Int64)
        /// No folder of the import session can be read right now: its disk
        /// is not connected.
        case sourceUnavailable
    }

    public struct Summary: Sendable, Equatable {
        public var framesCopied = 0
        /// Frames already safe somewhere else in the library.
        public var framesSkipped = 0
        /// By file name, with what went wrong.
        public var failures: [Failure] = []
        public var wasCancelled = false
        /// The card went away partway. What was finished stays.
        public var cardRemoved = false
        /// Copies whose card file had no metadata yet, for a follow-up read,
        /// relative to `rootURL`.
        public var needsMetadata: Set<String> = []
        public var rootURL: URL?
    }

    public struct Failure: Sendable, Equatable {
        public var filename: String
        public var reason: String
    }

    public enum Event: Sendable {
        /// The folder the copies landed under, for the project to hold.
        case rootReady(RootID, URL)
        case progress(Progress)
        /// Copies now in the library, for the project to hold.
        case ingested([FileID])
        case refused(Refusal)
        case finished(Summary)
    }

    private let library: LibraryDatabase
    private let matcher: FileIdentityMatcher
    private let hasher: ContentHasher
    private let calendar: Calendar
    private let appDataFolders: [URL]

    public init(
        library: LibraryDatabase,
        hasher: ContentHasher = ContentHasher(),
        calendar: Calendar = .current,
        appDataFolders: [URL] = []
    ) {
        self.library = library
        self.matcher = FileIdentityMatcher(database: library)
        self.hasher = hasher
        self.calendar = calendar
        self.appDataFolders = appDataFolders
    }

    /// Stopping is separate from no longer listening. A stopped run still
    /// reports everything it finished and then `.finished`, so a copy that
    /// landed in the moment of stopping still reaches the project.
    public func run(_ request: Request) -> (events: AsyncStream<Event>, stop: @Sendable () -> Void) {
        let (events, continuation) = AsyncStream<Event>.makeStream(bufferingPolicy: .unbounded)
        let task = Task.detached {
            await perform(request, continuation)
            continuation.finish()
        }
        return (events, { task.cancel() })
    }

    /// Fingerprints what has none yet, so already-imported files can be told
    /// apart. Reads about 192 KiB per file. Stops early if the card leaves.
    ///
    /// - Parameter names: only these files of the root, by relative path — an
    ///   import session's files picked one by one from a bigger folder.
    public func fingerprint(rootID: RootID, cardURL: URL, volumeID: VolumeID, names: Set<String>? = nil) async {
        guard VolumeProbe.traits(for: cardURL)?.id == volumeID,
              let files = try? await library.cardFiles(in: rootID)
        else { return }
        let hasher = self.hasher
        var keys: [FileID: ContentKey] = [:]
        for file in files where !file.hasFingerprint && file.kind.isDisplayable
            && (names?.contains(file.relativePath) ?? true) {
            guard !Task.isCancelled else { break }
            let url = cardURL.appending(path: file.relativePath, directoryHint: .notDirectory)
            guard let outcome = try? hasher.contentKey(for: url, size: file.size) else { continue }
            keys[file.id] = outcome.key
        }
        try? await library.storeContentKeys(keys)
    }

    // MARK: - The run

    private func perform(_ request: Request, _ continuation: AsyncStream<Event>.Continuation) async {
        func refuse(_ refusal: Refusal) { continuation.yield(.refused(refusal)) }

        let mounts = (try? await library.cardMountPoints()) ?? []
        let mediaRoots = (try? await library.immichMediaRootPaths()) ?? []
        let exportFolders = (try? await library.exportFolderPaths()) ?? []
        let parts = request.parts
        let sessionFolders = request.sessionFolders
            + (request.isSession ? parts.map { $0.url.path(percentEncoded: false) } : [])
        if let problem = ImportDestinationProblem.check(
            request.destination, cardMountPoints: mounts, immichMediaRoots: mediaRoots,
            appDataFolders: appDataFolders, exportFolders: exportFolders,
            importSessionFolders: sessionFolders
        ) {
            return refuse(.destination(problem))
        }

        // A card is one folder, and a different card in its place stops the
        // run. A session's folders come and go one by one: what is connected
        // is imported, and what is not says so.
        var readable: [SessionPart] = []
        var unreadable: [SessionPart] = []
        for part in parts {
            if Self.isReachable(part) { readable.append(part) } else { unreadable.append(part) }
        }
        guard !readable.isEmpty else {
            return refuse(request.isSession ? .sourceUnavailable : .wrongCard)
        }

        var groups: [ImportGroup] = []
        var sessionFiles: [(part: SessionPart, files: [CardFile])] = []
        for part in readable {
            guard let files = try? await library.cardFiles(in: part.rootID) else {
                if request.isSession { unreadable.append(part); continue }
                return refuse(.wrongCard)
            }
            sessionFiles.append((part, files.filter(part.holds)))
        }
        if request.isSession {
            // Imported means the bytes are somewhere in the library *outside*
            // the session: two copies of a shot dropped from two folders are
            // still both waiting.
            let ids = Set(sessionFiles.flatMap { $0.files.map(\.id) })
            let imported = (try? await library.filesAlreadyImported(ids)) ?? []
            for index in sessionFiles.indices {
                for fileIndex in sessionFiles[index].files.indices {
                    let id = sessionFiles[index].files[fileIndex].id
                    sessionFiles[index].files[fileIndex].isImported = imported.contains(id)
                }
            }
        }
        for (part, files) in sessionFiles {
            // Grouped per folder, so `IMG_0001` from two folders stays two
            // frames and each copy reads from its own folder.
            groups += ImportGroup.groups(of: files, selected: request.files).map { group in
                var group = group
                group.base = part.url
                return group
            }
        }
        groups.sort { ($0.date ?? .distantPast, $0.stem) < ($1.date ?? .distantPast, $1.stem) }

        let pending = groups.filter { !$0.outstanding.isEmpty }
        var summary = Summary(framesSkipped: groups.count - pending.count)
        for part in unreadable {
            summary.failures.append(Failure(
                filename: part.url.lastPathComponent,
                reason: "not connected"
            ))
        }
        var progress = Progress(
            framesTotal: pending.count,
            bytesTotal: pending.reduce(0) { $0 + $1.outstanding.reduce(0) { $0 + $1.size } }
        )
        guard !pending.isEmpty else {
            continuation.yield(.finished(summary))
            return
        }

        do {
            try FileManager.default.createDirectory(at: request.destination, withIntermediateDirectories: true)
        } catch {
            return refuse(.destinationUnreachable)
        }
        if let available = Self.availableCapacity(at: request.destination), available < progress.bytesTotal {
            return refuse(.notEnoughSpace(needed: progress.bytesTotal, available: available))
        }
        guard let traits = VolumeProbe.traits(for: request.destination),
              let root = try? await destinationRoot(for: request.destination, on: traits)
        else {
            return refuse(.destinationUnreachable)
        }
        summary.rootURL = root.url
        continuation.yield(.rootReady(root.id, root.url))
        continuation.yield(.progress(progress))

        var cleanedFolders: Set<String> = []
        for group in pending {
            if Task.isCancelled {
                summary.wasCancelled = true
                break
            }
            let names = await copy(
                group, request: request, root: root, volume: traits,
                progress: &progress, summary: &summary, cleanedFolders: &cleanedFolders,
                continuation: continuation
            )
            if !names.isEmpty { continuation.yield(.ingested(names)) }
            progress.framesDone += 1
            progress.current = nil
            continuation.yield(.progress(progress))

            if Task.isCancelled {
                summary.wasCancelled = true
                break
            }
            // One unreadable file is that file. A card that has gone away would
            // otherwise report a failure for every frame left on it, and so
            // would a session's disk.
            if !summary.failures.isEmpty,
               let part = readable.first(where: { $0.url == (group.base ?? request.cardURL) }),
               !Self.isReachable(part) {
                summary.cardRemoved = true
                break
            }
        }
        continuation.yield(.finished(summary))
    }

    /// Copies one frame and its companions. Answers with the library's ids for
    /// what arrived.
    private func copy(
        _ group: ImportGroup,
        request: Request,
        root: (id: RootID, url: URL),
        volume: VolumeTraits,
        progress: inout Progress,
        summary: inout Summary,
        cleanedFolders: inout Set<String>,
        continuation: AsyncStream<Event>.Continuation
    ) async -> [FileID] {
        let fm = FileManager.default
        let subfolder = request.preset.subfolder(for: group.date, in: calendar)
        let folder = subfolder.isEmpty
            ? request.destination
            : request.destination.appending(path: subfolder, directoryHint: .isDirectory)
        let members = group.outstanding
        do {
            try fm.createDirectory(at: folder, withIntermediateDirectories: true)
        } catch {
            summary.failures.append(Failure(filename: group.stem, reason: error.localizedDescription))
            return []
        }
        if cleanedFolders.insert(folder.path(percentEncoded: false)).inserted {
            Self.removeAbandonedTemporaries(in: folder)
        }

        let base = Self.freeBaseName(
            request.preset.baseName(stem: group.stem, date: group.date, in: calendar),
            stem: group.stem, members: members, in: folder
        )
        var arrived: [FileID] = []
        var frameFailed = false

        let sourceFolder = group.base ?? request.cardURL
        for member in members {
            let source = sourceFolder.appending(path: member.relativePath, directoryHint: .notDirectory)
            let suffix = String(member.filename.dropFirst(group.stem.count))
            let target = folder.appending(path: base + suffix, directoryHint: .notDirectory)
            progress.current = member.filename
            let before = progress
            do {
                try ImportCopier.copy(from: source, to: target) { written in
                    // Not every chunk: a 4 MiB tick on a fast card is a flood.
                    guard written % (64 * 1024 * 1024) == 0 else { return }
                    var running = before
                    running.bytesDone += written
                    continuation.yield(.progress(running))
                }
                progress.bytesDone += member.size
                let id = try await record(member, source: source, target: target, root: root, volume: volume)
                arrived.append(id.fileID)
                if id.needsMetadata, member.kind.isDisplayable {
                    summary.needsMetadata.insert(Self.relativePath(of: target, under: root.url))
                }
            } catch is CancellationError {
                break
            } catch {
                frameFailed = true
                summary.failures.append(Failure(filename: member.filename, reason: "\(error)"))
            }
        }
        if !frameFailed, !arrived.isEmpty { summary.framesCopied += 1 }
        return arrived
    }

    /// The copy enters the library with everything said about the card's file.
    /// Its fingerprint is read off the card, since the two are now verified
    /// identical and the card is usually the faster of the two.
    private func record(
        _ member: CardFile, source: URL, target: URL,
        root: (id: RootID, url: URL), volume: VolumeTraits
    ) async throws -> (fileID: FileID, needsMetadata: Bool) {
        let key = try hasher.contentKey(for: source, size: member.size).key
        try await library.storeContentKeys([member.id: key])

        let values = try target.resourceValues(forKeys: Self.observationKeys)
        let observed = ObservedFileBuilder.make(
            url: target,
            relativePath: Self.relativePath(of: target, under: root.url),
            rootID: root.id,
            volumeID: volume.id,
            values: values
        )
        let id: FileID
        switch try await matcher.resolve([observed], withContentKeys: [key]).first {
        case .new(let found), .existing(let found), .changed(let found), .moved(let found, _, _):
            id = found
        case .needsContentHash, nil:
            // Not reachable with a key in hand; a real answer to "what is this".
            throw ImportCopier.Failure.verificationFailed
        }
        let hadMetadata = try await library.carryOver(from: member.id, to: id)
        return (id, !hadMetadata)
    }

    /// The library folder already holding this destination, or a new source.
    /// A folder inside a source is that source: registering it as well would
    /// make one file two rows, because two roots could see it.
    private func destinationRoot(
        for destination: URL, on traits: VolumeTraits
    ) async throws -> (id: RootID, url: URL) {
        try await library.registerVolume(traits, name: destination.lastPathComponent)
        let path = Self.canonicalPath(destination)
        let containing = try await library.sources()
            .filter { source in
                guard source.volume.id == traits.id else { return false }
                let root = Self.canonicalPath(source.url)
                return path == root || path.hasPrefix(root + "/")
            }
            .max { Self.canonicalPath($0.url).count < Self.canonicalPath($1.url).count }
        if let containing { return (containing.id, containing.url) }

        let id = try await library.registerRoot(
            volumeID: traits.id,
            path: destination.path(percentEncoded: false),
            displayName: destination.lastPathComponent
        )
        return (id, destination)
    }

    // MARK: - Helpers

    private static let observationKeys: Set<URLResourceKey> = [
        .nameKey, .fileSizeKey, .contentModificationDateKey, .creationDateKey,
        .fileIdentifierKey, .documentIdentifierKey, .generationIdentifierKey,
    ]

    /// A base name free for every file of the frame, so a pair stays a pair:
    /// `P1000001`, then `P1000001-2`. Nothing existing is ever replaced.
    static func freeBaseName(_ base: String, stem: String, members: [CardFile], in folder: URL) -> String {
        let suffixes = members.map { String($0.filename.dropFirst(stem.count)) }
        for number in 1..<10_000 {
            let candidate = number == 1 ? base : "\(base)-\(number)"
            let taken = suffixes.contains { suffix in
                FileManager.default.fileExists(
                    atPath: folder.appending(path: candidate + suffix).path(percentEncoded: false))
            }
            if !taken { return candidate }
        }
        return "\(base)-\(UUID().uuidString)"
    }

    /// Our own hidden temporary files, left behind if a crash ended a copy.
    /// Matches only the suffix this importer writes.
    private static func removeAbandonedTemporaries(in folder: URL) {
        let fm = FileManager.default
        for name in (try? fm.contentsOfDirectory(atPath: folder.path(percentEncoded: false))) ?? []
        where name.hasPrefix(".") && name.hasSuffix(ImportCopier.temporarySuffix) {
            try? fm.removeItem(at: folder.appending(path: name))
        }
    }

    /// The folder is there, on the disk it was read from.
    private static func isReachable(_ part: SessionPart) -> Bool {
        VolumeProbe.traits(for: part.url)?.id == part.volumeID
    }

    /// Nil where the volume does not say, which is common on a NAS.
    private static func availableCapacity(at folder: URL) -> Int64? {
        let values = try? folder.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey])
        guard let capacity = values?.volumeAvailableCapacityForImportantUsage, capacity > 0 else { return nil }
        return capacity
    }

    private static func canonicalPath(_ url: URL) -> String {
        var path = url.standardizedFileURL.path(percentEncoded: false)
        while path.count > 1, path.hasSuffix("/") { path.removeLast() }
        return path
    }

    private static func relativePath(of file: URL, under root: URL) -> String {
        let base = canonicalPath(root)
        let path = canonicalPath(file)
        return path.hasPrefix(base + "/") ? String(path.dropFirst(base.count + 1)) : file.lastPathComponent
    }
}
