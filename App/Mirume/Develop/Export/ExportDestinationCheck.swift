import Foundation
import MirumeCoordinator
import MirumeDB
import MirumeDevelop
import MirumeIngest
import Synchronization

/// Feeds the export rules from the library and the file system, and puts
/// their answers into words.
///
/// - Export Look as LUT… and Export Style… write one file where the user
///   points: never on a card, in an Immich library, in a source folder or in
///   the app's data (`problem(forFolder:library:)`).
/// - File ▸ Export… writes photos and clips, which may go inside a source
///   since the user's decision of 2026-11-16, into a folder no scan enters
///   (`facts(for:library:)`, for `ExportPlan`).
///
/// The folders are fetched per check, like `SidecarGate`'s: a check is rare,
/// the reads are indexed, and a cached list is wrong the moment a source is
/// added or a card goes in.
@MainActor
enum ExportDestinationCheck {
    /// Why `folder` can't take a look or a style file, or nil. Fails closed:
    /// if the library can't say what it holds, nothing is written.
    static func problem(forFolder folder: URL, library: LibraryProjectModel) async -> String? {
        let verdict = await check(folder, database: library.database, liveCards: library.mountedCards.map(\.url))
        switch verdict {
        case .allowed: return nil
        case .forbidden(let problem): return message(for: problem)
        case .unchecked: return String(localized: "The folder couldn't be checked against your library.")
        case .missing: return String(localized: "The folder doesn't exist.")
        case .readOnly: return String(localized: "The folder isn't writable.")
        }
    }

    /// The facts `ExportPlan.finish` decides on, for every folder of the
    /// draft; nil when the library can't say what it holds.
    static func facts(for draft: ExportPlan.Draft, library: LibraryProjectModel) async -> [URL: ExportPlan.FolderFacts]? {
        await gatherFacts(draft, database: library.database, liveCards: library.mountedCards.map(\.url))
    }

    static func message(for problem: ExportDestination.Problem) -> String {
        switch problem {
        case .onCard: String(localized: "Choose a folder that isn't on a camera card.")
        case .insideImmichLibrary: String(localized: "Choose a folder outside your Immich libraries.")
        case .insideSource: String(localized: "Choose a folder outside your library's source folders.")
        case .insideAppData: String(localized: "Choose a folder outside the app's own data.")
        }
    }

    /// Why files of one preset aren't written, as the sheet and the banner say it.
    static func message(for problem: ExportPlan.Problem) -> String {
        switch problem {
        case .noFolderChosen: String(localized: "no folder chosen")
        case .noSubfolder: String(localized: "next to the original needs a subfolder")
        case .subfolder(.absolute), .subfolder(.relativeStep): String(localized: "the subfolder must stay inside its folder")
        case .subfolder(.emptyPart): String(localized: "a subfolder has no name")
        case .destination(.onCard): String(localized: "on a camera card")
        case .destination(.insideImmichLibrary): String(localized: "in an Immich library")
        case .destination(.insideSource): String(localized: "in a source folder")
        case .destination(.insideAppData): String(localized: "in the app's own data")
        case .missing: String(localized: "the folder isn't there; is the disk connected?")
        case .readOnly: String(localized: "the folder isn't writable")
        case .holdsLibraryFiles: String(localized: "the folder already holds photos of your library")
        case .unchecked: String(localized: "couldn't be checked against your library")
        }
    }

    private enum Verdict: Sendable {
        case allowed, forbidden(ExportDestination.Problem), unchecked, missing, readOnly
    }

    /// Off the main actor: resolving symlinks and probing the folder touch
    /// the file system, and the destination may be on the NAS.
    @concurrent
    private static func check(_ folder: URL, database: LibraryDatabase, liveCards: [URL]) async -> Verdict {
        guard let forbidden = try? await forbiddenFolders(database: database, liveCards: liveCards, sources: true) else {
            return .unchecked
        }
        if let problem = ExportDestination.problem(for: folder, in: forbidden) { return .forbidden(problem) }
        // By Immich's own marker too: the mapping goes with the account, and
        // the server's folder is the server's with or without one.
        var marker = ImmichMediaMarker()
        if marker.isAbove(folder) { return .forbidden(.insideImmichLibrary) }
        let fm = FileManager.default
        var isDirectory: ObjCBool = false
        guard fm.fileExists(atPath: folder.path, isDirectory: &isDirectory), isDirectory.boolValue else {
            return .missing
        }
        return fm.isWritableFile(atPath: folder.path) ? .allowed : .readOnly
    }

    @concurrent
    private static func gatherFacts(_ draft: ExportPlan.Draft, database: LibraryDatabase,
                                    liveCards: [URL]) async -> [URL: ExportPlan.FolderFacts]? {
        guard let forbidden = try? await forbiddenFolders(database: database, liveCards: liveCards, sources: false),
              let sources = try? await database.sources(),
              let registered = try? await database.exportFolderPaths()
        else { return nil }
        let marker = MarkerBox()
        let probe = ExportPlan.Probe.fileSystem(
            holdsLibraryFiles: { registration in
                try? await database.hasLibraryFiles(under: ExportFolderPlacement(
                    rootPath: registration.rootPath, relativePath: registration.relativePath))
            },
            isMarkedImmich: { marker.isAbove($0) })
        // The library's own spelling of each source, the one export folders are recorded under.
        let sourcePaths = sources.map { source in
            var path = source.url.path(percentEncoded: false)
            while path.count > 1, path.hasSuffix("/") { path.removeLast() }
            return path
        }
        return await ExportPlan.facts(for: draft, forbidden: forbidden, sources: sourcePaths,
                                      registered: registered, probe: probe)
    }

    /// Immich's marker, asked from the planner's probe; it caches what it
    /// has seen, so one lock around it.
    nonisolated private final class MarkerBox: Sendable {
        private let marker = Mutex(ImmichMediaMarker())
        func isAbove(_ folder: URL) -> Bool { marker.withLock { $0.isAbove(folder) } }
    }

    /// Every card the library has met and every card in a slot now (one that
    /// was never opened isn't in the library yet); every folder of an Immich
    /// library — media roots and external libraries by the account's path
    /// mapping, and the sources that are Immich's; with `sources`, every
    /// source of every project, since another project's folder is scanned
    /// just the same; and our own data.
    @concurrent
    private static func forbiddenFolders(database: LibraryDatabase, liveCards: [URL], sources: Bool) async throws
        -> ExportDestination.Forbidden {
        var forbidden = ExportDestination.Forbidden()
        for path in try await database.cardMountPoints() { forbidden.insert(path: path, .onCard) }
        for card in liveCards { forbidden.insert(card, .onCard) }
        for path in try await database.immichLocalPrefixes() { forbidden.insert(path: path, .insideImmichLibrary) }
        for path in try await database.immichSourceRootPaths() { forbidden.insert(path: path, .insideImmichLibrary) }
        if sources {
            for source in try await database.sources() { forbidden.insert(source.url, .insideSource) }
        }
        for folder in appDataFolders(library: database.location.directory) {
            forbidden.insert(folder, .insideAppData)
        }
        return forbidden
    }

    /// Both flavours' folders whichever build is asking, and anything else in
    /// Application Support or Caches named like ours (thumbnail service, an
    /// older layout).
    nonisolated private static func appDataFolders(library: URL) -> [URL] {
        let fm = FileManager.default
        var folders = [library, BuildFlavor.supportFolder]
        let bases = [fm.urls(for: .applicationSupportDirectory, in: .userDomainMask).first,
                     fm.urls(for: .cachesDirectory, in: .userDomainMask).first].compactMap { $0 }
        for base in bases {
            let names = (try? fm.contentsOfDirectory(atPath: base.path)) ?? []
            for name in names {
                let lower = name.lowercased()
                if lower.hasPrefix("mirume") || lower.hasPrefix("wtf.laux") {
                    folders.append(base.appending(path: name, directoryHint: .isDirectory))
                }
            }
            folders.append(base.appending(path: "Mirume", directoryHint: .isDirectory))
            folders.append(base.appending(path: "Mirume Debug", directoryHint: .isDirectory))
            if let bundle = Bundle.main.bundleIdentifier {
                folders.append(base.appending(path: bundle, directoryHint: .isDirectory))
            }
        }
        return folders
    }
}
