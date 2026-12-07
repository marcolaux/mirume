import Foundation

/// Which remembered project paths a build may treat as its own.
///
/// Debug and Release are separate apps with separate working folders
/// (`BuildFlavor`), but for one day they shared Application Support, and a
/// `lastProjectPath` default or a recent list written then can still name the
/// *other* flavour's session. The untitled session is app-managed — it lives
/// in the folder the app chooses — so an untitled-named path outside the
/// flavour's own directory is refused: one build reading and writing the
/// other's working state is exactly the leak the flavour split put an end
/// to. The caller falls back to its own untitled session, which remembering
/// again (through `open`) heals the default for the launches after.
///
/// The refusal is by name, not by document identity: a project somewhere in
/// another folder called `Untitled.mirume` is refused with the leak, and
/// a user who deliberately names a project even that loses its
/// cross-flavour restorability — the trade `isUntitled`'s comparison by
/// location already makes for recognition, and here it errs closed. A
/// project *named* anything else, anywhere, is a legitimate user choice and
/// passes: opening a project of one's own from either flavour is what File ▸
/// Open Project is for.
public enum ProjectRestore {
    /// The file name the app gives an unnamed session.
    public static let untitledName = "Untitled.mirume"

    /// `true` when `url` may be restored by the build whose own untitled
    /// session lives at `ownUntitled`.
    public static func mayRestore(_ url: URL, ownUntitled: URL) -> Bool {
        let path = url.standardizedFileURL
        guard path.lastPathComponent == untitledName else { return true }
        let untitledFolder = ownUntitled.deletingLastPathComponent().standardizedFileURL
        return path.deletingLastPathComponent() == untitledFolder
    }
}