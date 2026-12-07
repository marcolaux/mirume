import Darwin
import Foundation

/// Puts an export's bytes into a folder under a name that did not exist:
/// "name", "name-2", "name-3"… Never over any file (PLAN.md, write inventory).
///
/// The bytes go to a hidden temporary file in the same folder first, then are
/// moved in with a call that fails if the name is taken, so a file that
/// appears between the check and the move is never replaced. Where the file
/// system has no exclusive rename (some SMB servers), a hard link — which
/// fails on an existing name too — and last a non-replacing move stand in.
public enum ExportFileWriter {
    /// The two calls that differ between file systems, so tests can play one
    /// without an exclusive rename or hard links. Each returns 0 or an errno.
    public struct FileSystem: Sendable {
        public var renameExclusive: @Sendable (_ from: String, _ to: String) -> Int32
        public var link: @Sendable (_ from: String, _ to: String) -> Int32

        public init(renameExclusive: @escaping @Sendable (String, String) -> Int32,
                    link: @escaping @Sendable (String, String) -> Int32) {
            self.renameExclusive = renameExclusive
            self.link = link
        }

        public static let live = FileSystem(
            renameExclusive: { renamex_np($0, $1, UInt32(RENAME_EXCL)) == 0 ? 0 : errno },
            link: { Darwin.link($0, $1) == 0 ? 0 : errno }
        )
    }

    /// The longest name a file system takes, in UTF-8 bytes.
    static let maximumNameBytes = 255
    /// Room for "-9999" and the extension's dot.
    private static let suffixAllowance = 6

    /// A hidden name in `folder` for a file being written.
    public static func temporaryURL(in folder: URL, extension ext: String? = nil) -> URL {
        let name = ".\(UUID().uuidString).mirume-export" + (ext.map { ".\($0)" } ?? "")
        return folder.appendingPathComponent(name)
    }

    /// Writes `data` as `base.ext`, or the first free numbered name.
    public static func writeNew(_ data: Data, base: String, ext: String, in folder: URL,
                                fileSystem: FileSystem = .live) throws -> URL {
        let temporary = temporaryURL(in: folder)
        try data.write(to: temporary, options: .withoutOverwriting)
        defer { try? FileManager.default.removeItem(at: temporary) }
        return try place(temporary, base: base, ext: ext, in: folder, fileSystem: fileSystem)
    }

    /// Moves a finished temporary file (in `folder`) to "base.ext",
    /// "base-2.ext"…, whichever did not exist, with a move that fails rather
    /// than replace. The caller removes the temporary file if this throws; a
    /// link leaves it behind for the caller to remove as well.
    public static func place(_ temporary: URL, base: String, ext: String, in folder: URL,
                             fileSystem: FileSystem = .live) throws -> URL {
        let fm = FileManager.default
        let base = fitted(base, ext: ext)
        for number in 1..<10_000 {
            let name = number == 1 ? "\(base).\(ext)" : "\(base)-\(number).\(ext)"
            let target = folder.appendingPathComponent(name)
            if fm.fileExists(atPath: target.path) { continue }
            let renamed = fileSystem.renameExclusive(temporary.path, target.path)
            if renamed == 0 { return target }
            switch renamed {
            case EEXIST:
                continue
            case ENOTSUP, EINVAL, ENOSYS:
                let linked = fileSystem.link(temporary.path, target.path)
                if linked == 0 { return target }
                if linked == EEXIST { continue }
                // Last resort: a move that refuses an existing name itself.
                do {
                    try fm.moveItem(at: temporary, to: target)
                    return target
                } catch {
                    if fm.fileExists(atPath: target.path) { continue }
                    throw error
                }
            default:
                throw POSIXError(POSIXErrorCode(rawValue: renamed) ?? .EIO)
            }
        }
        throw CocoaError(.fileWriteFileExists)
    }

    /// `base` shortened, on a character boundary, so that it still fits a
    /// file name with a number and the extension added. Measured decomposed:
    /// `URL` hands paths to the file system in that form (an "ä" is three
    /// bytes there, two as typed), and so do SMB and HFS+.
    static func fitted(_ base: String, ext: String) -> String {
        func bytes(_ text: String) -> Int { text.decomposedStringWithCanonicalMapping.utf8.count }
        let room = maximumNameBytes - suffixAllowance - bytes(ext)
        guard bytes(base) > room, room > 0 else { return base }
        var result = ""
        var used = 0
        for character in base {
            let size = bytes(String(character))
            if used + size > room { break }
            result.append(character)
            used += size
        }
        return result
    }
}
