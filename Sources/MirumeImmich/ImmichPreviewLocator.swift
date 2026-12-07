import Foundation

/// Where Immich's pre-rendered preview of an asset sits on the mounted media
/// folder: `<mount>/thumbs/<ownerId>/<id[0..<2]>/<id[2..<4]>/<id>_preview.<ext>`.
/// Not exposed by any API; the layout is derived from the server's storage
/// template, so callers should treat a missing file as "fall back", not as an error.
public enum ImmichPreviewLocator {
    /// Candidate preview files, most likely first (the default format is JPEG).
    /// Empty when the asset id is too short to shard.
    public static func candidates(mediaRootLocal: String, ownerID: String, assetID: String) -> [URL] {
        guard assetID.count >= 4, !ownerID.isEmpty else { return [] }
        let first = String(assetID.prefix(2))
        let second = String(assetID.dropFirst(2).prefix(2))
        let directory = URL(fileURLWithPath: mediaRootLocal, isDirectory: true)
            .appending(path: "thumbs", directoryHint: .isDirectory)
            .appending(path: ownerID, directoryHint: .isDirectory)
            .appending(path: first, directoryHint: .isDirectory)
            .appending(path: second, directoryHint: .isDirectory)
        return ["jpeg", "webp"].map {
            directory.appending(path: "\(assetID)_preview.\($0)", directoryHint: .notDirectory)
        }
    }
}
