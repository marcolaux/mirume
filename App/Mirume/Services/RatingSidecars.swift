import Foundation
import MirumeCore
import MirumeDB
import MirumeMedia

/// Writes star/reject ratings and color labels as `xmp:Rating` and `xmp:Label`
/// into the `.xmp` sidecar beside each rated original when enabled in Settings.
/// Off by default; never touches originals, Immich folders, or camera cards.
@MainActor
final class RatingSidecars {
    private let library: LibraryDatabase
    private var pending: [FileID: Task<Void, Never>] = [:]

    private static let rest: Duration = .seconds(2)

    static var isEnabled: Bool { UserDefaults.standard.bool(forKey: AppSettings.Key.writeRatingSidecars) }

    init(library: LibraryDatabase) {
        self.library = library
    }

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
        guard FileManager.default.fileExists(atPath: location.url.path) else {
            Trace.note("rating sidecar skipped — \(location.relativePath) missing")
            return
        }
        let roots = await SidecarGate.blockedFolders(of: library)
        guard !SidecarGate.isBlocked(location.url, roots: roots) else {
            Trace.note("rating sidecar skipped — \(location.relativePath) is in an Immich folder or on a card")
            return
        }
        let rating = (try? await library.ratings(for: [fileID])[fileID]) ?? Rating()
        let outcome = await Self.write(rating, beside: location.url)
        Trace.note("rating sidecar \(location.relativePath) \(outcome.map { "\($0)" } ?? "failed")")
    }

    @concurrent
    private static func write(_ rating: Rating, beside media: URL) async -> XMPSidecar.Outcome? {
        try? XMPSidecar.writeRating(rating, for: media)
    }
}
