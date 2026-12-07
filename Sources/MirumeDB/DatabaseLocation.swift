import Foundation

/// Where the app's databases live on disk, and the rules about what "on disk"
/// is allowed to mean.
///
/// This type exists mostly for one guard. SQLite's WAL mode relies on shared
/// memory and POSIX advisory locking that SMB and AFP do not provide, so a
/// database opened over a network mount does not merely run slowly — it
/// corrupts. `~/Library/Application Support` is local on a normal Mac, but
/// network home directories exist, so the path is verified rather than
/// trusted (see `prepare()`).
public struct DatabaseLocation: Sendable, Hashable {
    /// The directory holding every file this module writes.
    public let directory: URL

    public init(directory: URL) {
        self.directory = directory
    }

    /// The standard location: `~/Library/Application Support/Mirume`.
    ///
    /// Application Support, deliberately not Caches: the system purges Caches
    /// under disk pressure, and hours of RAW thumbnailing over a slow NAS is
    /// not "discardable". Derived files here are excluded from backup instead.
    public static func applicationSupport(folderName: String = "Mirume") throws -> DatabaseLocation {
        let base: URL
        do {
            base = try FileManager.default.url(
                for: .applicationSupportDirectory,
                in: .userDomainMask,
                appropriateFor: nil,
                create: true
            )
        } catch {
            throw DatabaseSetupError.directoryUnavailable(
                path: "~/Library/Application Support",
                reason: error.localizedDescription
            )
        }
        return DatabaseLocation(directory: base.appending(path: folderName, directoryHint: .isDirectory))
    }

    /// Metadata, identity, ratings, log profiles. User data — backed up.
    public var libraryDatabaseURL: URL {
        directory.appending(path: "library.sqlite", directoryHint: .notDirectory)
    }

    /// Grid thumbnail blobs and loupe-preview bookkeeping. Derived and
    /// regenerable, so excluded from backup. Separate from the library database
    /// because it churns constantly while scrolling and the library must stay
    /// small and quick to checkpoint.
    public var thumbnailDatabaseURL: URL {
        directory.appending(path: "thumbs.sqlite", directoryHint: .notDirectory)
    }

    /// Sharded loupe-tier preview files: `Thumbnails/<ab>/<cd>/<name>`.
    /// Too large to want as SQLite blobs, too few to hurt the filesystem.
    public var previewDirectory: URL {
        directory.appending(path: "Thumbnails", directoryHint: .isDirectory)
    }

    /// Creates the directories and enforces the local-volume rule.
    ///
    /// Call once before opening any database. Throws rather than degrading:
    /// per `PLAN.md` a database on a network volume is a corruption risk, not a
    /// slow path, so refusing to open is the correct outcome and the error
    /// names the offending path.
    public func prepare() throws {
        try createDirectory(directory)
        try requireLocalVolume(directory)
        try createDirectory(previewDirectory)
        Self.excludeFromBackup(previewDirectory)
    }

    private func createDirectory(_ url: URL) throws {
        do {
            try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        } catch {
            throw DatabaseSetupError.directoryUnavailable(
                path: url.path(percentEncoded: false),
                reason: error.localizedDescription
            )
        }
    }

    /// Fails closed. A missing `volumeIsLocalKey` is reported separately from a
    /// confirmed network volume, because the two need different fixes and
    /// collapsing them into one message would send whoever hits it hunting in
    /// the wrong direction. Both refuse to open: on a machine where the home
    /// directory cannot even be identified as local, opening a WAL database
    /// there is not a risk worth taking silently.
    private func requireLocalVolume(_ url: URL) throws {
        let path = url.path(percentEncoded: false)
        let values: URLResourceValues
        do {
            values = try url.resourceValues(forKeys: [.volumeIsLocalKey, .volumeNameKey])
        } catch {
            throw DatabaseSetupError.volumeLocalityUnknown(path: path, reason: error.localizedDescription)
        }
        guard let isLocal = values.volumeIsLocal else {
            throw DatabaseSetupError.volumeLocalityUnknown(
                path: path,
                reason: "the volume did not report whether it is local"
            )
        }
        guard isLocal else {
            throw DatabaseSetupError.notOnLocalVolume(path: path, volumeName: values.volumeName)
        }
    }

    /// Best-effort: derived data should not consume Time Machine space, but
    /// failing to mark it is not a reason to refuse to run.
    static func excludeFromBackup(_ url: URL) {
        var url = url
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try? url.setResourceValues(values)
    }
}

/// Failures raised before or instead of reaching SQLite.
public enum DatabaseSetupError: Error, CustomStringConvertible, Sendable {
    /// The database directory resolved onto a network volume. WAL mode cannot
    /// work over SMB/AFP and would corrupt the file.
    case notOnLocalVolume(path: String, volumeName: String?)
    /// The volume would not say whether it is local. Treated as disqualifying.
    case volumeLocalityUnknown(path: String, reason: String)
    case directoryUnavailable(path: String, reason: String)
    /// A newer build has already updated this library. Refused here rather than
    /// opened, because every query this build ran on it would throw.
    case libraryIsNewer

    public var description: String {
        switch self {
        case let .notOnLocalVolume(path, volumeName):
            let volume = volumeName.map { " (volume \"\($0)\")" } ?? ""
            return """
                Refusing to open the Mirume database at \(path)\(volume): it is not on a local volume. \
                SQLite's write-ahead log cannot work over a network filesystem and would corrupt the database. \
                Point the app at a local directory.
                """
        case let .volumeLocalityUnknown(path, reason):
            return """
                Refusing to open the Mirume database at \(path): could not determine whether it is on a \
                local volume (\(reason)). The database is only safe on local storage, so this is treated as a failure.
                """
        case let .directoryUnavailable(path, reason):
            return "Could not create or access the Mirume database directory at \(path): \(reason)"
        case .libraryIsNewer:
            return "This library was updated by a newer version of Mirume. Open it with that version."
        }
    }
}
