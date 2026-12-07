import Darwin
import Foundation

/// Atomic placement of a render: a temporary file in the same folder, then a
/// rename. A first write never replaces anything (it fails if the name is
/// taken); only a replace of a file the ledger owns may replace.
enum PublishedFileWriter {
    enum Failure: Error, Equatable {
        /// A file is at the path that this write was not allowed to replace.
        case pathTaken
        case writeFailed(Int32)
    }

    static func write(_ data: Data, to target: URL, replacingOurOwn replace: Bool) throws {
        let fm = FileManager.default
        let folder = target.deletingLastPathComponent()
        try fm.createDirectory(at: folder, withIntermediateDirectories: true)
        let temporary = folder.appendingPathComponent(".\(UUID().uuidString).mirume-render")
        try data.write(to: temporary, options: .withoutOverwriting)
        defer { try? fm.removeItem(at: temporary) }

        if replace {
            // rename(2) replaces atomically.
            guard rename(temporary.path, target.path) == 0 else { throw Failure.writeFailed(errno) }
            return
        }
        if fm.fileExists(atPath: target.path) { throw Failure.pathTaken }
        if renamex_np(temporary.path, target.path, UInt32(RENAME_EXCL)) == 0 { return }
        switch errno {
        case EEXIST:
            throw Failure.pathTaken
        case ENOTSUP, EINVAL, ENOSYS:
            // No exclusive rename here: a hard link fails if the name exists.
            if link(temporary.path, target.path) == 0 { return }
            if errno == EEXIST { throw Failure.pathTaken }
            throw Failure.writeFailed(errno)
        default:
            throw Failure.writeFailed(errno)
        }
    }
}
