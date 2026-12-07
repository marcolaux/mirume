import Foundation

/// Release and Debug are two separate apps that share nothing.
///
/// The bundle identifier already gives Debug its own preferences (see
/// `App/project.yml`). This covers everything else either one keeps: the
/// library, the thumbnail and preview caches, LUTs and the untitled project in
/// Application Support; the Immich API key in the Keychain; the diagnostic logs.
/// A Debug build experimenting with a migration, a source or an Immich account
/// can never touch the library the Release app works from.
///
/// Every name that would otherwise collide is defined here, so a new kind of
/// stored state has one obvious place to pick its name from.
nonisolated enum BuildFlavor {
    #if DEBUG
    /// `~/Library/Application Support/Mirume Debug`.
    static let supportFolderName = "Mirume Debug"
    static let legacySupportFolderName = "Imagelancer Debug"
    static let keychainPrefix = "wtf.laux.mirume.debug"
    static let logPrefix = "Mirume Debug"
    #else
    /// `~/Library/Application Support/Mirume`.
    static let supportFolderName = "Mirume"
    static let legacySupportFolderName = "Imagelancer"
    static let keychainPrefix = "wtf.laux.mirume"
    static let logPrefix = "Mirume"
    #endif

    /// One-time move of `~/Library/Application Support/Imagelancer[ Debug]`
    /// to `Mirume[ Debug]` when the new folder does not exist yet.
    static func migrateLegacySupportFolderIfNeeded() {
        let fm = FileManager.default
        let target = supportFolder
        guard !fm.fileExists(atPath: target.path) else { return }
        let legacy = URL(fileURLWithPath: NSHomeDirectory())
            .appending(path: "Library/Application Support/\(legacySupportFolderName)")
        guard fm.fileExists(atPath: legacy.path) else { return }
        try? fm.moveItem(at: legacy, to: target)
    }

    /// `~/Library/Logs/<prefix>-<name>.log`.
    static func logFile(_ name: String) -> URL {
        URL(fileURLWithPath: NSHomeDirectory())
            .appending(path: "Library/Logs/\(logPrefix)-\(name).log")
    }

    /// `~/Library/Application Support/<supportFolderName>` — the root the
    /// app's stores are rooted at, so a Debug build's LUT library, caches and
    /// projects are never the Release app's.
    static var supportFolder: URL {
        URL(fileURLWithPath: NSHomeDirectory())
            .appending(path: "Library/Application Support/\(supportFolderName)")
    }
}
