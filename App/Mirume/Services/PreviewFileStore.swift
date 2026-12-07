import Foundation
import MirumeCore
import MirumeDB
import MirumeMedia

/// Loupe-tier previews on disk.
///
/// `ThumbnailStore` records where these live and which are coldest, but never
/// touches the files themselves — it hands back relative paths on eviction and
/// expects the caller to unlink them. This is that caller.
///
/// Two shard levels off the file's UUID, because a shoot-sized library is tens
/// of thousands of previews and a single flat directory makes every lookup in it
/// a linear scan. Grid tiles stay as blobs in SQLite for the opposite reason:
/// 100,000 tiny files would punish APFS and Time Machine far more than the rows.
/// `nonisolated` in full, and every file operation `@concurrent`: the app
/// target defaults to `MainActor`, and under `NonisolatedNonsendingByDefault` a
/// plain nonisolated call runs on whichever actor called it — the pipeline
/// actor for reads and writes, which serialised every other thumbnail behind a
/// 40 MB write, and the main actor for the launch-time trim, which unlinked
/// thousands of files on the UI thread. `@concurrent` is what actually moves
/// the work to the thread pool.
nonisolated struct PreviewFileStore: Sendable {
    let root: URL

    init(location: DatabaseLocation) {
        root = location.previewDirectory
    }

    func relativePath(for key: ThumbnailKey, format: ThumbnailFormat) -> String {
        let id = key.fileID.rawValue.uuidString.replacingOccurrences(of: "-", with: "").lowercased()
        let first = String(id.prefix(2))
        let second = String(id.dropFirst(2).prefix(2))
        let interp = key.colorInterpretationID.rawValue
        return "\(first)/\(second)/\(id)-\(key.tier.rawValue)-\(interp).\(format.rawValue)"
    }

    func url(for relativePath: String) -> URL {
        root.appending(path: relativePath, directoryHint: .notDirectory)
    }

    @concurrent
    func write(_ data: Data, to relativePath: String) async throws {
        let destination = url(for: relativePath)
        try FileManager.default.createDirectory(
            at: destination.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )
        try data.write(to: destination, options: .atomic)
    }

    @concurrent
    func read(_ relativePath: String) async -> Data? {
        try? Data(contentsOf: url(for: relativePath), options: .mappedIfSafe)
    }

    /// Called with whatever `evictFileBackedEntries` just dropped from the
    /// index. A file left behind after its row is gone is unreachable forever.
    @concurrent
    func remove(_ relativePaths: [String]) async {
        for path in relativePaths {
            try? FileManager.default.removeItem(at: url(for: path))
        }
    }
}
