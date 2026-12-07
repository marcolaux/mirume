import Foundation

extension URL {
    /// The path with `.`, `..`, repeated and trailing slashes removed, worked
    /// out from the text alone.
    ///
    /// `standardizedFileURL` looks the same but goes through
    /// `+[NSURL fileURLWithPath:]`, which `stat`s the path to learn whether
    /// it is a directory. On a mount point that is a round trip to the
    /// volume, and a stalled NFS or WebDAV mount holds the caller there
    /// indefinitely: on 2026-10-11 the app hung at launch, main thread
    /// parked in that `stat`, from comparing mount points. Use this wherever
    /// paths are only compared or keyed, and never touch the disk to spell
    /// one.
    public var lexicalPath: String {
        let raw = path(percentEncoded: false)
        var parts: [Substring] = []
        for part in raw.split(separator: "/", omittingEmptySubsequences: true) {
            switch part {
            case ".": continue
            case "..": if !parts.isEmpty { parts.removeLast() }
            default: parts.append(part)
            }
        }
        let joined = parts.joined(separator: "/")
        return raw.hasPrefix("/") ? "/" + joined : joined
    }

    /// `lexicalPath`, split: `["/", "Volumes", "NAS"]`, the shape
    /// `pathComponents` has.
    public var lexicalPathComponents: [String] {
        let path = lexicalPath
        let parts = path.split(separator: "/").map(String.init)
        return path.hasPrefix("/") ? ["/"] + parts : parts
    }
}
