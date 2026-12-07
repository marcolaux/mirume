import Foundation
import MirumeCore
import MirumeDB
import MirumeImmich

/// Where, on this Mac, Immich's rendered preview of a file is.
///
/// Immich keeps previews under `<mediaRoot>/thumbs/…`, beside the `upload/`
/// tree the originals live in — for external-library assets too. The media
/// root is the account's `mediaRoot` mapping, which Settings asks for first;
/// only the preview's extension is discovered, once per account. After that
/// a lookup is one indexed row and no filesystem access at all.
public actor ImmichPreviewResolver {
    private let library: LibraryDatabase
    private let fileExists: @Sendable (URL) -> Bool
    private let now: @Sendable () -> ContinuousClock.Instant
    private let retryInterval: Duration

    /// Per account: the media root and preview extension that worked.
    private var resolved: [String: (mediaRootLocal: String, extension: String)] = [:]
    /// Accounts whose mappings produced no preview, and when to look again.
    ///
    /// Not asked per tile — a mount that is not there would cost a round of
    /// `stat`s for every cell — but not given up on for the whole session
    /// either. One early miss (the share still mounting, the first linked
    /// asset simply having no preview yet) used to turn previews off until
    /// relaunch, and every tile after it read its original over the NAS.
    private var exhaustedUntil: [String: ContinuousClock.Instant] = [:]

    public init(
        library: LibraryDatabase,
        retryInterval: Duration = .seconds(120),
        now: @Sendable @escaping () -> ContinuousClock.Instant = { .now },
        fileExists: @Sendable @escaping (URL) -> Bool = { FileManager.default.fileExists(atPath: $0.path(percentEncoded: false)) }
    ) {
        self.library = library
        self.retryInterval = retryInterval
        self.now = now
        self.fileExists = fileExists
    }

    /// Lets a newly configured or re-mounted account be tried again.
    public func reset() {
        resolved.removeAll()
        exhaustedUntil.removeAll()
    }

    public func previewURL(for fileID: FileID) async -> URL? {
        guard let hit = try? await library.immichPreviewLocator(for: fileID) else { return nil }
        if let known = resolved[hit.accountID] {
            // No `stat`. Every tile used to ask the NAS whether its preview
            // existed, one at a time through this actor, before its read could
            // even queue. The read itself finds out soon enough, and a missing
            // preview falls back to the original there.
            return URL(filePath: known.mediaRootLocal, directoryHint: .isDirectory)
                .appending(path: "thumbs/\(hit.ownerID)/\(hit.assetID.prefix(2))/\(hit.assetID.dropFirst(2).prefix(2))/\(hit.assetID)_preview.\(known.extension)")
        }
        if let until = exhaustedUntil[hit.accountID], now() < until { return nil }

        // The media root, as the user set it: previews live in its `thumbs/`
        // for every asset, external libraries' included. No mapping of that
        // kind means nowhere to look — not a guess at each mapping's parent.
        guard let mappings = try? await library.immichPathMappings(accountID: hit.accountID),
              let media = mappings.first(where: { $0.kind == .mediaRoot })
        else { return nil }
        let root = ImmichPaths.normalize(media.localPrefix)
        for url in ImmichPreviewLocator.candidates(mediaRootLocal: root, ownerID: hit.ownerID, assetID: hit.assetID)
        where fileExists(url) {
            resolved[hit.accountID] = (root, url.pathExtension)
            return url
        }
        exhaustedUntil[hit.accountID] = now() + retryInterval
        return nil
    }
}
