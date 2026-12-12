import Foundation

/// The one way a path inside a team root is written down, on every machine
/// and platform (docs/TEAM-SYNC.md, "Path canonical form").
///
/// A team journal never holds an absolute path: a file is a team root plus a
/// path relative to it, and that relative path must come out byte-identical
/// whether a Mac, a Windows PC or a Linux box read the directory. Four things
/// differ between them and are settled here:
///
/// - **Separators.** Always `/`. A client splits its own native path into
///   components (this one at `/`; a Windows client at `\`) and hands the
///   components here.
/// - **Unicode.** Always NFC. macOS returns decomposed names (NFD) from some
///   volumes and Windows and Linux composed ones, and "Müller" in the two
///   forms is two different strings.
/// - **Windows-forbidden characters.** macOS and Samba carry `" * : < > ? \ |`,
///   control characters and a trailing space or dot over SMB as private-use
///   characters (the Services-for-Macintosh table). They are mapped back to
///   the plain character so every client names the server's file alike.
/// - **Case.** Kept exactly; `foldKey` gives the case-insensitive form for
///   the fallback match only.
public enum TeamPath {

    /// The canonical form of one path component, or nil for one that may not
    /// appear in a team path (empty, `.` or `..`).
    public static func canonicalComponent(_ component: some StringProtocol) -> String? {
        var scalars = String.UnicodeScalarView()
        for scalar in String(component).unicodeScalars {
            scalars.append(unmapSFM(scalar))
        }
        let composed = String(scalars).precomposedStringWithCanonicalMapping
        guard !composed.isEmpty, composed != ".", composed != ".." else { return nil }
        return composed
    }

    /// The canonical path for components already split by the platform.
    /// Nil when any component is unusable or there are none.
    public static func canonical(components: [some StringProtocol]) -> String? {
        var parts: [String] = []
        parts.reserveCapacity(components.count)
        for component in components where !component.isEmpty {
            guard let part = canonicalComponent(component) else { return nil }
            parts.append(part)
        }
        guard !parts.isEmpty else { return nil }
        return parts.joined(separator: "/")
    }

    /// The canonical form of a POSIX relative path (this platform's): split
    /// at `/`, empty components from doubled or edge slashes dropped.
    public static func canonical(posixRelative path: String) -> String? {
        canonical(components: path.split(separator: "/", omittingEmptySubsequences: true))
    }

    /// The canonical path of `absolute` relative to the folder `base`, both
    /// absolute POSIX paths on this machine; nil when `absolute` is not inside
    /// `base`. Equal paths are not "inside": a root is a folder, a file is in
    /// it. Compared component by component after canonicalisation, so a base
    /// written in NFD still contains a file written in NFC.
    public static func relative(_ absolute: String, under base: String) -> String? {
        let fileParts = absolute.split(separator: "/", omittingEmptySubsequences: true)
        let baseParts = base.split(separator: "/", omittingEmptySubsequences: true)
        guard fileParts.count > baseParts.count else { return nil }
        for (lhs, rhs) in zip(fileParts, baseParts) {
            guard canonicalComponent(lhs) == canonicalComponent(rhs) else { return nil }
        }
        return canonical(components: Array(fileParts[baseParts.count...]))
    }

    /// The case-insensitive comparison key of a canonical path. Used only for
    /// the fallback match: the stored path keeps its case.
    public static func foldKey(_ canonicalPath: String) -> String {
        canonicalPath.lowercased()
    }

    /// The canonical path of `target` as seen from the folder `from` — "../X"
    /// for a sibling. Both absolute POSIX paths; nil when they share nothing
    /// but the filesystem root (two volumes), where an anchor would point
    /// across shares and mean nothing on another machine.
    public static func anchor(of target: String, from: String) -> String? {
        let targetParts = target.split(separator: "/", omittingEmptySubsequences: true).map(String.init)
        let fromParts = from.split(separator: "/", omittingEmptySubsequences: true).map(String.init)
        var common = 0
        while common < targetParts.count, common < fromParts.count,
              canonicalComponent(targetParts[common]) == canonicalComponent(fromParts[common]) {
            common += 1
        }
        // On macOS every share is /Volumes/<name>: sharing only "/Volumes" is
        // sharing nothing.
        let minimumShared = fromParts.first == "Volumes" ? 2 : 1
        guard common >= minimumShared else { return nil }
        let ups = Array(repeating: "..", count: fromParts.count - common)
        let downs = targetParts[common...].compactMap { canonicalComponent($0) }
        guard downs.count == targetParts.count - common else { return nil }
        let all = ups + downs
        return all.isEmpty ? "." : all.joined(separator: "/")
    }

    /// Resolves an anchor written by `anchor(of:from:)` against `from` on this
    /// machine. Nil for an anchor that is not a relative path.
    public static func resolve(anchor: String, from: String) -> String? {
        guard !anchor.hasPrefix("/") else { return nil }
        var parts = from.split(separator: "/", omittingEmptySubsequences: true).map(String.init)
        for part in anchor.split(separator: "/", omittingEmptySubsequences: true) {
            switch part {
            case ".": continue
            case "..":
                guard !parts.isEmpty else { return nil }
                parts.removeLast()
            default: parts.append(String(part))
            }
        }
        return "/" + parts.joined(separator: "/")
    }

    // MARK: - Services for Macintosh

    /// The private-use characters SMB clients and servers use for characters
    /// Windows forbids in names, mapped back to the character itself.
    /// U+F001…U+F01F are the control characters 0x01…0x1F; U+F028 and U+F029
    /// stand for a trailing space and a trailing dot.
    static func unmapSFM(_ scalar: Unicode.Scalar) -> Unicode.Scalar {
        switch scalar.value {
        case 0xF001...0xF01F: return Unicode.Scalar(scalar.value - 0xF000) ?? scalar
        case 0xF020: return "\""
        case 0xF021: return "*"
        case 0xF022: return ":"
        case 0xF023: return "<"
        case 0xF024: return ">"
        case 0xF025: return "?"
        case 0xF026: return "\\"
        case 0xF027: return "|"
        case 0xF028: return " "
        case 0xF029: return "."
        default: return scalar
        }
    }
}
