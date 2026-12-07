import Foundation
import MirumeCore
import MirumeDB
import MirumeIngest

/// The rules that keep publishing from ever touching anything it didn't
/// write: where the edits root may be, and what a render's path may be.
/// Pure and synchronous, so each rule has a test.
public enum ImmichPublishGuard {
    public enum RootProblem: Sendable, Equatable {
        /// The folder is, or is inside, a library source folder.
        case insideSourceRoot(String)
        /// A library source folder is inside it: renders would land among originals.
        case containsSourceRoot(String)
        /// The app's own data folders.
        case insideAppData
        case notAFolder
        case notWritable
    }

    /// Why `root` can't be the edits root, or nil when it can.
    ///
    /// Checked on every enable and again before every write, because
    /// sources are added and removed while publishing is on.
    public static func validate(editsRoot root: URL, sourceRoots: [URL], dataFolders: [URL],
                                fileManager: FileManager = .default) -> RootProblem? {
        let path = FolderExclusion.normalize(root.path)
        for source in sourceRoots {
            let other = FolderExclusion.normalize(source.path)
            if path == other || path.hasPrefix(other + "/") { return .insideSourceRoot(source.path) }
            if other.hasPrefix(path + "/") { return .containsSourceRoot(source.path) }
        }
        for folder in dataFolders {
            let other = FolderExclusion.normalize(folder.path)
            if path == other || path.hasPrefix(other + "/") { return .insideAppData }
        }
        var isDirectory: ObjCBool = false
        guard fileManager.fileExists(atPath: root.path, isDirectory: &isDirectory), isDirectory.boolValue else {
            return .notAFolder
        }
        guard fileManager.isWritableFile(atPath: root.path) else { return .notWritable }
        return nil
    }

    /// Where a version's render goes:
    /// `<editsRoot>/<source folder name>/<directory in source>/<stem>__edit[-N].<ext>`.
    /// Copy n is `__edit-(n+1)`. Nil when the original's path has a component
    /// that could climb out (`..`) or is empty.
    public static func renderURL(editsRoot: URL, candidate: PublishCandidate, fileExtension: String,
                                 stemSuffix: String = "") -> URL? {
        let rootName = (candidate.rootPath as NSString).lastPathComponent
        let parts = candidate.relativePath.split(separator: "/", omittingEmptySubsequences: false).map(String.init)
        guard let file = parts.last, !rootName.isEmpty else { return nil }
        let folders = Array(parts.dropLast())
        for component in [rootName] + folders + [file] {
            if component.isEmpty || component == "." || component == ".." || component.contains("/") { return nil }
        }
        let stem = (file as NSString).deletingPathExtension
        guard !stem.isEmpty else { return nil }
        let copy = candidate.copyNumber > 0 ? "-\(candidate.copyNumber + 1)" : ""
        var url = editsRoot.appendingPathComponent(rootName, isDirectory: true)
        for folder in folders { url.appendPathComponent(folder, isDirectory: true) }
        return url.appendingPathComponent("\(stem)\(stemSuffix)__edit\(copy).\(fileExtension)", isDirectory: false)
    }

    /// Whether `url` is a file this app may create or replace: under the
    /// edits root, named like a render, and not under any source folder.
    public static func mayWrite(_ url: URL, editsRoot: URL, sourceRoots: [URL]) -> Bool {
        let path = FolderExclusion.normalize(url.path)
        let root = FolderExclusion.normalize(editsRoot.path)
        guard path.hasPrefix(root + "/"), url.lastPathComponent.contains("__edit") else { return false }
        for source in sourceRoots {
            let other = FolderExclusion.normalize(source.path)
            if path == other || path.hasPrefix(other + "/") || other.hasPrefix(root + "/") || other == root {
                return false
            }
        }
        return true
    }
}
