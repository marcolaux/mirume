import Foundation
import MirumeCore

/// What one export writes, and where: every ticked preset for every photo
/// and clip, each file's folder and name, what is skipped and why, and the
/// folders inside library sources to record before the first byte, so no
/// scan ever reads the exports back in (the user, 2026-11-16).
///
/// Three steps, so the rules are tested without a disk or a library:
/// `draft` works out folders and names (pure); `facts` asks the file
/// system and the library about each distinct folder (through `Probe`, off
/// the main actor); `finish` decides (pure).
public enum ExportPlan {
    /// One photo or clip to export.
    public struct Item: Sendable, Hashable {
        public var id: AssetID
        /// The original. Its folder is where "next to the original" writes.
        public var url: URL
        /// `{name}`: the original's name without extension; a virtual
        /// copy's carries `_copyN`.
        public var name: String
        public var captureDate: Date?
        public var isClip: Bool

        public init(id: AssetID, url: URL, name: String, captureDate: Date?, isClip: Bool) {
            self.id = id
            self.url = url
            self.name = name
            self.captureDate = captureDate
            self.isClip = isClip
        }
    }

    /// One file to write.
    public struct Output: Sendable, Hashable {
        /// Index into the plan's items.
        public var item: Int
        public var preset: UUID
        public var folder: URL
        /// The file name without extension; a number is added if it is taken.
        public var base: String
        public var ext: String
        public var isClip: Bool
    }

    /// Why a file isn't written.
    public enum Problem: Sendable, Hashable {
        /// The preset saves to the folder chosen when exporting, and none is.
        case noFolderChosen
        /// "Next to the original" without a subfolder would write beside the
        /// originals themselves.
        case noSubfolder
        case subfolder(ExportTemplate.FolderProblem)
        case destination(ExportDestination.Problem)
        /// The folder to write under isn't there: an offline volume, a
        /// folder since deleted.
        case missing
        case readOnly
        /// An existing folder inside a source that holds photos the library
        /// has, or media the scan hasn't reached: hiding it from scans would
        /// lose them, so nothing is written there.
        case holdsLibraryFiles
        /// The library couldn't say what it holds; nothing is written.
        case unchecked
    }

    public struct Skip: Sendable, Hashable {
        public var item: Int
        public var preset: UUID
        public var problem: Problem
    }

    /// An export folder as one source sees it: recorded before writing, and
    /// never scanned from then on.
    public struct Registration: Sendable, Hashable {
        public var rootPath: String
        public var relativePath: String

        public init(rootPath: String, relativePath: String) {
            self.rootPath = rootPath
            self.relativePath = relativePath
        }
    }

    // MARK: - Draft

    public struct Draft: Sendable {
        public var items: [Item]
        public var outputs: [Output]
        public var skips: [Skip]
        /// For each output folder, the folder above it the export doesn't
        /// create: it must already be there.
        public var bases: [URL: URL]

        public var folders: Set<URL> { Set(outputs.map(\.folder)) }
    }

    /// Folders and names for every ticked preset on every item, in item order
    /// then list order. A clip under a preset that leaves clips out is
    /// simply not part of it.
    public static func draft(items: [Item], presets: [ExportPreset], chosenFolder: URL?, today: Date) -> Draft {
        var draft = Draft(items: items, outputs: [], skips: [], bases: [:])
        for (index, item) in items.enumerated() {
            for preset in presets {
                if item.isClip, preset.clips == .skip { continue }
                func skip(_ problem: Problem) {
                    draft.skips.append(Skip(item: index, preset: preset.id, problem: problem))
                }
                let base: URL
                switch preset.location.base {
                case .chosenWhenExporting:
                    guard let chosenFolder else { skip(.noFolderChosen); continue }
                    base = chosenFolder
                case .nextToOriginal:
                    guard !preset.location.subfolder.trimmingCharacters(in: .whitespaces).isEmpty else {
                        skip(.noSubfolder); continue
                    }
                    base = item.url.deletingLastPathComponent()
                case .folder(let path):
                    guard !path.isEmpty else { skip(.noFolderChosen); continue }
                    base = URL(fileURLWithPath: path, isDirectory: true)
                }
                let values = ExportTemplate.Values(name: item.name, preset: preset.fileTag,
                                                   captureDate: item.captureDate, today: today, counter: index + 1)
                guard let components = ExportTemplate.expandFolder(preset.location.subfolder, values) else {
                    skip(.subfolder(ExportTemplate.problem(inFolder: preset.location.subfolder) ?? .emptyPart))
                    continue
                }
                let folder = components.reduce(base.standardizedFileURL) {
                    $0.appending(path: $1, directoryHint: .isDirectory)
                }
                draft.bases[folder] = draft.bases[folder] ?? base.standardizedFileURL
                draft.outputs.append(Output(
                    item: index, preset: preset.id, folder: folder,
                    base: ExportTemplate.expandName(preset.options.naming, values),
                    ext: item.isClip ? "mov" : preset.options.format.fileExtension,
                    isClip: item.isClip))
            }
        }
        return draft
    }

    // MARK: - Facts

    /// What the plan asks of the outside world. Every answer may touch a NAS:
    /// call `facts` off the main actor.
    public struct Probe: Sendable {
        public var resolve: @Sendable (URL) -> URL
        /// Whether a folder is there.
        public var exists: @Sendable (URL) -> Bool
        public var isWritable: @Sendable (URL) -> Bool
        /// Whether the library holds files under this folder of this source.
        public var holdsLibraryFiles: @Sendable (Registration) async -> Bool?
        /// Whether the folder holds media files, which a scan would read.
        public var holdsMedia: @Sendable (URL) -> Bool
        /// Whether Immich's own marker sits above the folder: its media root
        /// with or without a path mapping in this library.
        public var isMarkedImmich: @Sendable (URL) -> Bool

        public init(resolve: @escaping @Sendable (URL) -> URL = ExportDestination.resolvingSymlinks,
                    exists: @escaping @Sendable (URL) -> Bool,
                    isWritable: @escaping @Sendable (URL) -> Bool,
                    holdsLibraryFiles: @escaping @Sendable (Registration) async -> Bool?,
                    holdsMedia: @escaping @Sendable (URL) -> Bool,
                    isMarkedImmich: @escaping @Sendable (URL) -> Bool = { _ in false }) {
            self.resolve = resolve
            self.exists = exists
            self.isWritable = isWritable
            self.holdsLibraryFiles = holdsLibraryFiles
            self.holdsMedia = holdsMedia
            self.isMarkedImmich = isMarkedImmich
        }

        /// The real file system; the library and Immich questions are the caller's.
        public static func fileSystem(holdsLibraryFiles: @escaping @Sendable (Registration) async -> Bool?,
                                      isMarkedImmich: @escaping @Sendable (URL) -> Bool) -> Probe {
            Probe(
                exists: { url in
                    var isDirectory: ObjCBool = false
                    return FileManager.default.fileExists(atPath: url.path, isDirectory: &isDirectory) && isDirectory.boolValue
                },
                isWritable: { FileManager.default.isWritableFile(atPath: $0.path) },
                holdsLibraryFiles: holdsLibraryFiles,
                holdsMedia: ExportPlan.containsMedia,
                isMarkedImmich: isMarkedImmich)
        }
    }

    public struct FolderFacts: Sendable, Hashable {
        public var problem: Problem?
        public var registrations: [Registration]

        public init(problem: Problem? = nil, registrations: [Registration] = []) {
            self.problem = problem
            self.registrations = registrations
        }
    }

    /// The facts for every folder of the draft.
    ///
    /// - Parameters:
    ///   - forbidden: cards, Immich's folders, the app's data — never sources.
    ///   - sources: every library source's path, as the library spells it.
    ///   - registered: every recorded export folder, as an absolute path.
    public static func facts(for draft: Draft, forbidden: ExportDestination.Forbidden, sources: [String],
                             registered: [String], probe: Probe) async -> [URL: FolderFacts] {
        var result: [URL: FolderFacts] = [:]
        let sourceKeys = sources.map { ($0, ExportDestination.key(URL(fileURLWithPath: $0, isDirectory: true), resolve: probe.resolve)) }
        let registeredKeys = registered.map { ExportDestination.key(URL(fileURLWithPath: $0, isDirectory: true), resolve: probe.resolve) }
        for folder in draft.folders.sorted(by: { $0.path < $1.path }) {
            if Task.isCancelled { break }
            if let problem = ExportDestination.problem(for: folder, in: forbidden, resolve: probe.resolve) {
                result[folder] = FolderFacts(problem: .destination(problem))
                continue
            }
            if probe.isMarkedImmich(folder) {
                result[folder] = FolderFacts(problem: .destination(.insideImmichLibrary))
                continue
            }
            let base = draft.bases[folder] ?? folder
            guard probe.exists(base) else {
                result[folder] = FolderFacts(problem: .missing)
                continue
            }
            switch placement(of: folder, sources: sourceKeys, registered: registeredKeys, probe: probe) {
            case .outsideSources, .covered:
                result[folder] = FolderFacts()
            case .register(let candidate, let exists, let registrations):
                if exists {
                    var holds = probe.holdsMedia(candidate)
                    for registration in registrations where !holds {
                        guard let answer = await probe.holdsLibraryFiles(registration) else {
                            result[folder] = FolderFacts(problem: .unchecked)
                            break
                        }
                        holds = answer
                    }
                    if result[folder] != nil { continue }
                    if holds || sourceKeys.contains(where: { ExportDestination.isInside($0.1, key(candidate, probe)) }) {
                        result[folder] = FolderFacts(problem: .holdsLibraryFiles)
                        continue
                    }
                }
                result[folder] = FolderFacts(registrations: registrations)
            }
            // The folder the file goes into, or the nearest one that exists,
            // must take new files.
            if result[folder]?.problem == nil, !probe.isWritable(nearestExisting(folder, probe)) {
                result[folder] = FolderFacts(problem: .readOnly)
            }
        }
        return result
    }

    enum Placement: Equatable {
        case outsideSources
        /// Under an export folder already recorded.
        case covered
        /// Inside a source: `folder` is to be recorded. When it doesn't exist
        /// the export creates it, so it is empty; when it does, the caller
        /// checks it holds nothing the library reads.
        case register(folder: URL, exists: Bool, registrations: [Registration])
    }

    /// Which folder an export into `folder` records: the shallowest one below
    /// every source holding it that the export creates — or, if it creates
    /// none, `folder` itself. Never a folder that is already there above the
    /// export: recording `/Photos/2026` would hide every shoot later copied in.
    static func placement(of folder: URL, sources: [(path: String, key: String)], registered: [String],
                          probe: Probe) -> Placement {
        let folderKey = key(folder, probe)
        let holding = sources.filter { ExportDestination.isInside(folderKey, $0.key) }
        guard let nearest = holding.max(by: { $0.key.count < $1.key.count }) else { return .outsideSources }
        if registered.contains(where: { ExportDestination.isInside(folderKey, $0) }) { return .covered }

        // Walk down from the nearest source to the folder.
        let spelled = folder.standardizedFileURL.pathComponents
        let below = folderKey.split(separator: "/").count - nearest.key.split(separator: "/").count
        var candidate = folder
        var exists = true
        if below > 0 {
            for depth in stride(from: spelled.count - below + 1, through: spelled.count, by: 1) {
                let partial = URL(fileURLWithPath: NSString.path(withComponents: Array(spelled.prefix(depth))),
                                  isDirectory: true)
                if !probe.exists(partial) {
                    candidate = partial
                    exists = false
                    break
                }
            }
        }
        let candidateKey = key(candidate, probe)
        let registrations = holding.map { source in
            Registration(rootPath: source.path, relativePath: relative(candidate, candidateKey, to: source))
        }
        return .register(folder: candidate, exists: exists, registrations: registrations)
    }

    /// `folder` below a source, as spelled where the spelling allows (the
    /// library's own files are matched by exact case), else as compared.
    private static func relative(_ folder: URL, _ folderKey: String, to source: (path: String, key: String)) -> String {
        let path = folder.standardizedFileURL.path(percentEncoded: false)
        var root = source.path
        while root.count > 1, root.hasSuffix("/") { root.removeLast() }
        if path.hasPrefix(root + "/") { return String(path.dropFirst(root.count + 1)).trimmingSlashes }
        let depth = source.key.split(separator: "/").count
        return folderKey.split(separator: "/").dropFirst(depth).joined(separator: "/")
    }

    private static func key(_ url: URL, _ probe: Probe) -> String {
        ExportDestination.key(url, resolve: probe.resolve)
    }

    private static func nearestExisting(_ folder: URL, _ probe: Probe) -> URL {
        var current = folder
        while !probe.exists(current), current.pathComponents.count > 1 {
            current = current.deletingLastPathComponent()
        }
        return current
    }

    /// Whether a folder holds a file the scanner would take as media, at
    /// any depth; stops at the first.
    @Sendable
    public static func containsMedia(_ folder: URL) -> Bool {
        guard let walk = FileManager.default.enumerator(
            at: folder, includingPropertiesForKeys: [.isRegularFileKey], options: [.skipsHiddenFiles, .skipsPackageDescendants])
        else { return false }
        for case let url as URL in walk {
            let kind = MediaClassifier.kind(forExtension: url.pathExtension)
            if kind.isStill || kind == .video { return true }
        }
        return false
    }

    // MARK: - Finish

    public struct Plan: Sendable {
        public var items: [Item]
        public var outputs: [Output]
        public var skips: [Skip]
        public var registrations: Set<Registration>

        public var folders: Set<URL> { Set(outputs.map(\.folder)) }
        /// Each problem once, with the presets and how many files it stops.
        public func skipCounts(by preset: UUID) -> [Problem: Int] {
            skips.filter { $0.preset == preset }.reduce(into: [:]) { $0[$1.problem, default: 0] += 1 }
        }
    }

    public static func finish(_ draft: Draft, facts: [URL: FolderFacts]) -> Plan {
        var plan = Plan(items: draft.items, outputs: [], skips: draft.skips, registrations: [])
        for output in draft.outputs {
            let fact = facts[output.folder] ?? FolderFacts(problem: .unchecked)
            if let problem = fact.problem {
                plan.skips.append(Skip(item: output.item, preset: output.preset, problem: problem))
            } else {
                plan.outputs.append(output)
                plan.registrations.formUnion(fact.registrations)
            }
        }
        return plan
    }
}

private extension String {
    var trimmingSlashes: String {
        var text = self
        while text.hasSuffix("/") { text.removeLast() }
        return text
    }
}
