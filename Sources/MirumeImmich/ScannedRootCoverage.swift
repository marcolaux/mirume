import Foundation

/// Whether the library's scanned roots reach a folder, and how completely —
/// the rule behind "scan it" hints: a folder a scan has never reached can be
/// scanned; a folder a scan reached and matched nothing cannot be fixed by
/// offering the same scan again.
///
/// Pure path logic, so the album hints and their tests ask the same question
/// the scan would.
public enum ScannedRootCoverage {
    public enum State: Equatable, Sendable {
        /// Some root is the folder or an ancestor of it — a scan of that root
        /// walks the folder whole.
        case covered
        /// Some root lies *inside* the folder — a scan walked part of it, and
        /// may return to the rest. Read as not covered by the album hint,
        /// since "never scanned" is the falsy half of the two sentences and
        /// the fix (the folder relay with the exact missing files) works
        /// either way. But only if no root reaches the folder from outside:
        /// a root inside never outranks an ancestor, and that ordering is
        /// why the answer is deferred to after the whole pass — returning on
        /// the first inside-root would let it outrank a covering ancestor
        /// just because `sources()` listed it first.
        case partially
        /// No root touches the folder.
        case notCovered
    }

    /// One folder's local path against the scanned roots' local paths, all
    /// trimmed (no trailing slash), by whole components.
    public static func state(of folderPath: String, in rootPaths: [String]) -> State {
        var partial = false
        for root in rootPaths {
            if root == folderPath || folderPath.hasPrefix(root + "/") { return .covered }
            if root.hasPrefix(folderPath + "/") { partial = true }
        }
        return partial ? .partially : .notCovered
    }
}