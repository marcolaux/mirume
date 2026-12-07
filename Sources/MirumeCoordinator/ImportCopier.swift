import CryptoKit
import Darwin
import Foundation

/// Copies one file off a card: read-only on the source, and a destination file
/// that either is byte-identical and carries the original's modification date,
/// or does not exist (PLAN.md, "Card importer and Move").
///
/// The copy goes to a hidden temporary file beside its target, is read back and
/// compared in full, and only then takes its name, with a move that fails rather
/// than replace. An interrupted copy therefore never leaves a partial file under
/// a real name.
enum ImportCopier {
    enum Failure: Error, Equatable {
        /// Something already has the name. Nothing was replaced.
        case nameTaken
        /// What was read back differs from what was read off the card.
        case verificationFailed
        case system(Int32)
    }

    static let temporarySuffix = ".mirume-import"
    private static let chunkSize = 4 * 1024 * 1024

    /// - Parameter progress: bytes of the first pass so far, as a running total.
    static func copy(from source: URL, to target: URL, progress: (Int64) -> Void = { _ in }) throws {
        let fm = FileManager.default
        let folder = target.deletingLastPathComponent()
        let temporary = folder.appendingPathComponent(".\(UUID().uuidString)\(temporarySuffix)")
        defer { try? fm.removeItem(at: temporary) }

        let input = try open(source, flags: O_RDONLY)
        defer { close(input) }
        var status = stat()
        guard fstat(input, &status) == 0 else { throw Failure.system(errno) }

        let written = try writeCopy(from: input, to: temporary, progress: progress)
        try setModificationDate(status.st_mtimespec, of: temporary)
        // Read back from the destination rather than trusting the write. On a
        // NAS this doubles the time, and it is the point of the importer.
        let readBack = try digest(of: temporary)
        guard readBack == written else { throw Failure.verificationFailed }

        try place(temporary, at: target)
    }

    private static func writeCopy(
        from input: Int32, to temporary: URL, progress: (Int64) -> Void
    ) throws -> SHA256.Digest {
        // O_EXCL: this name is ours alone, and a temporary file is never opened
        // over anything.
        let output = try open(temporary, flags: O_WRONLY | O_CREAT | O_EXCL, mode: 0o644)
        defer { close(output) }
        var hasher = SHA256()
        var total: Int64 = 0
        let buffer = UnsafeMutableRawBufferPointer.allocate(byteCount: chunkSize, alignment: 16)
        defer { buffer.deallocate() }

        while true {
            try Task.checkCancellation()
            let count = read(input, buffer.baseAddress, chunkSize)
            if count < 0 {
                if errno == EINTR { continue }
                throw Failure.system(errno)
            }
            if count == 0 { break }
            let chunk = UnsafeRawBufferPointer(rebasing: buffer[0..<count])
            hasher.update(bufferPointer: chunk)
            var offset = 0
            while offset < count {
                let done = write(output, chunk.baseAddress?.advanced(by: offset), count - offset)
                if done < 0 {
                    if errno == EINTR { continue }
                    throw Failure.system(errno)
                }
                offset += done
            }
            total += Int64(count)
            progress(total)
        }
        // Out of the drive's own cache where the volume can do that, so the
        // read-back below is evidence about the disk.
        if fcntl(output, F_FULLFSYNC) != 0, fsync(output) != 0 { throw Failure.system(errno) }
        return hasher.finalize()
    }

    private static func digest(of url: URL) throws -> SHA256.Digest {
        let input = try open(url, flags: O_RDONLY)
        defer { close(input) }
        var hasher = SHA256()
        let buffer = UnsafeMutableRawBufferPointer.allocate(byteCount: chunkSize, alignment: 16)
        defer { buffer.deallocate() }
        while true {
            try Task.checkCancellation()
            let count = read(input, buffer.baseAddress, chunkSize)
            if count < 0 {
                if errno == EINTR { continue }
                throw Failure.system(errno)
            }
            if count == 0 { return hasher.finalize() }
            hasher.update(bufferPointer: UnsafeRawBufferPointer(rebasing: buffer[0..<count]))
        }
    }

    /// Sorting depends on this: the grid orders on modification date until EXIF
    /// lands, and a copy stamped with today would sort as shot today.
    private static func setModificationDate(_ date: timespec, of url: URL) throws {
        let times = [timespec(tv_sec: 0, tv_nsec: Int(UTIME_OMIT)), date]
        guard utimensat(AT_FDCWD, url.path(percentEncoded: false), times, 0) == 0 else {
            throw Failure.system(errno)
        }
    }

    /// Exclusive and atomic where the file system has that, and never replacing
    /// on any of the three routes. exFAT, a common choice for a travel SSD, has
    /// neither exclusive rename nor hard links.
    private static func place(_ temporary: URL, at target: URL) throws {
        let fm = FileManager.default
        if fm.fileExists(atPath: target.path(percentEncoded: false)) { throw Failure.nameTaken }
        let from = temporary.path(percentEncoded: false)
        let to = target.path(percentEncoded: false)
        if renamex_np(from, to, UInt32(RENAME_EXCL)) == 0 { return }
        switch errno {
        case EEXIST:
            throw Failure.nameTaken
        case ENOTSUP, EINVAL, ENOSYS:
            // The caller's deferred cleanup removes the temporary name.
            if link(from, to) == 0 { return }
            if errno == EEXIST { throw Failure.nameTaken }
            do {
                try fm.moveItem(at: temporary, to: target)
            } catch {
                if fm.fileExists(atPath: to) { throw Failure.nameTaken }
                throw error
            }
        default:
            throw Failure.system(errno)
        }
    }

    /// `F_NOCACHE` so that a card larger than memory does not fill the cache,
    /// and so that the read-back asks the disk, not the copy just written.
    private static func open(_ url: URL, flags: Int32, mode: mode_t = 0) throws -> Int32 {
        let descriptor = Darwin.open(url.path(percentEncoded: false), flags, mode)
        guard descriptor >= 0 else { throw Failure.system(errno) }
        _ = fcntl(descriptor, F_NOCACHE, 1)
        return descriptor
    }
}
