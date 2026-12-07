import Foundation

/// Immich drops a `.immich` file in each folder of its media root (`upload`,
/// `library`, `thumbs`, …) to check its own storage is mounted. Seen from
/// here it marks the server's files without asking the library: it is still
/// there after the account is removed from this app, and when a broader
/// source was added around the media root.
///
/// One value per batch. Answers are kept by folder, since a shoot is many
/// files in few folders and on a NAS each look is a round trip.
public struct ImmichMediaMarker {
    private var known: [String: Bool] = [:]

    public init() {}

    /// Whether `folder`, or any folder above it short of the volume list,
    /// holds the marker.
    public mutating func isAbove(_ folder: URL) -> Bool {
        let manager = FileManager.default
        var visited: [String] = []
        var found = false
        var current = folder.standardizedFileURL
        while current.pathComponents.count > 2 {
            let key = current.path(percentEncoded: false)
            if let answer = known[key] {
                found = answer
                break
            }
            visited.append(key)
            if manager.fileExists(atPath: current.appending(path: ".immich").path(percentEncoded: false)) {
                found = true
                break
            }
            current = current.deletingLastPathComponent()
        }
        for key in visited { known[key] = found }
        return found
    }
}
