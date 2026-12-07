import Foundation
import MirumeCore
import MirumeDB
import MirumeMedia

/// Writes tags as XMP `dc:subject` keywords into the `.xmp` sidecar of each
/// tagged original, when the user has turned that on (Settings ▸ General).
/// Off by default: the sidecar is the one file this app may place in the
/// user's folders (PLAN.md, write inventory).
///
/// Triggered by user edits only — never by the scan's reconciliation, which
/// would ping-pong with Lightroom or Immich rewriting the same bag. The
/// database is the canonical tag set; the sidecar is the interchange copy,
/// and this is the interchange's writer: keywords carry no ownership guard
/// (`XMPSidecar`'s type comment), and never inside Immich's own folders
/// (`SidecarGate`).
///
/// A RAW+JPEG pair shares one sidecar by Adobe's naming (`IMG_1234.xmp`
/// beside both), so the write is the **union** of the pair's tag sets — the
/// file's keywords are the pair's keywords, and the next scan converges both
/// rows to what one sidecar says.
@MainActor
final class TagSidecars {
    private let library: LibraryDatabase
    private var pending: [FileID: Task<Void, Never>] = [:]

    /// Long enough that a run of adds in the editor lands as one write.
    private static let rest: Duration = .seconds(2)

    static var isEnabled: Bool { UserDefaults.standard.bool(forKey: AppSettings.Key.writeTagSidecars) }

    init(library: LibraryDatabase) {
        self.library = library
    }

    /// A user edit has settled on this file. Fire and forget: the database
    /// write has already happened — this is the interchange copy, and a
    /// refused or failed one costs nothing the next edit does not fix.
    func schedule(for fileID: FileID) {
        guard Self.isEnabled else { return }
        pending[fileID]?.cancel()
        pending[fileID] = Task { [weak self] in
            try? await Task.sleep(for: Self.rest)
            guard !Task.isCancelled, let self else { return }
            await self.write(fileID)
            self.pending[fileID] = nil
        }
    }

    private func write(_ fileID: FileID) async {
        guard let location = try? await library.fileLocation(fileID) else { return }
        // The folder being away is not an error state here: the media, the
        // sidecar and the volume all went together, and there is no
        // interchange to make while the other machine cannot read it.
        guard FileManager.default.fileExists(atPath: location.url.path) else {
            Trace.note("tag sidecar skipped — \(location.relativePath) missing")
            return
        }
        let roots = await SidecarGate.blockedFolders(of: library)
        guard !SidecarGate.isBlocked(location.url, roots: roots) else {
            Trace.note("tag sidecar skipped — \(location.relativePath) is in an Immich folder or on a card")
            return
        }

        // Which files share this sidecar decides what goes in it: the union
        // of every sharer's set, so a pair never writes one half's tags over
        // the other's. The sidecar's own path is resolved the way the reader
        // resolves it, so the writer and the scan agree on which file is
        // "the" sidecar.
        let sidecar = XMPSidecar.url(for: location.url)
        guard let rootPath = Self.rootPath(of: location.url, relativePath: location.relativePath),
              let sidecarRelative = Self.relative(sidecar, underRootAt: rootPath) else { return }
        let sharers = (try? await library.fileIDs(forSidecarAt: location.rootID, relativePath: sidecarRelative)) ?? []
        var union: Set<String> = []
        for id in sharers.isEmpty ? [fileID] : sharers {
            for tag in (try? await library.tags(for: id)) ?? [] {
                union.insert(tag.tag.name)
            }
        }

        let outcome = await Self.write(Array(union), beside: location.url)
        Trace.note("tag sidecar \(location.relativePath) \(outcome.map { "\($0)" } ?? "failed")")
    }

    @concurrent
    private static func write(_ keywords: [String], beside media: URL) async -> XMPSidecar.Outcome? {
        try? XMPSidecar.writeKeywords(keywords, for: media)
    }

    /// The root's absolute path, taken back off the joined URL by the
    /// relative path it was built from.
    private static func rootPath(of url: URL, relativePath: String) -> String? {
        let path = url.path
        guard path.hasSuffix(relativePath) else { return nil }
        return String(path.dropLast(relativePath.count + 1))
    }

    private static func relative(_ url: URL, underRootAt rootPath: String) -> String? {
        let path = url.path
        guard path.hasPrefix(rootPath + "/") else { return nil }
        return String(path.dropFirst(rootPath.count + 1))
    }
}