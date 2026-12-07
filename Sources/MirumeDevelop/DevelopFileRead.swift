import Foundation

/// Reading a whole file for developing, on a link that may be very slow.
///
/// A RAW is read whole before it can be edited: 25–45 MB, about 30 s at the
/// 1.2 MB/s measured on 2026-11-05 over a phone connection. `Data(contentsOf:)`
/// cannot be stopped, so moving to the next photo left that read running to the
/// end with its result thrown away, sharing the link with the read of the photo
/// actually being looked at.
///
/// Read-only: the file is opened for reading and nothing else (invariant 1).
public enum DevelopFileRead {
    /// How much is read between cancellation checks. About a second at the
    /// slowest link measured, and about 90 ms at 100 Mbit.
    public static let chunkSize = 1 << 20

    /// How long a photo must stay selected before its file is opened.
    ///
    /// On a network volume, as long as the viewer's full render waits: the read
    /// is the same size and the same waste if the photo is only passed through.
    /// A local RAW opens in about 250 ms, so the viewer does not wait for it, and
    /// the grid keeps the short pause that lets arrow keys run through photos.
    public static func rest(inGrid: Bool, isLocal: Bool) -> Duration {
        guard isLocal else { return .milliseconds(700) }
        return inGrid ? .milliseconds(250) : .zero
    }

    /// The file's bytes, read in chunks with a cancellation check before each.
    ///
    /// - Parameter onChunk: called after each chunk with the bytes read so far.
    /// - Throws: `CancellationError` when the task is cancelled, within one chunk
    ///   of it. Otherwise whatever opening or reading the file throws.
    public static func read(
        _ url: URL,
        chunkSize: Int = DevelopFileRead.chunkSize,
        onChunk: (Int) -> Void = { _ in }
    ) throws -> Data {
        try Task.checkCancellation()
        let handle = try FileHandle(forReadingFrom: url)
        defer { try? handle.close() }

        // Sized up front when the volume says, so appending never reallocates
        // and copies tens of megabytes.
        var data = Data()
        var status = stat()
        if fstat(handle.fileDescriptor, &status) == 0, status.st_size > 0 {
            data.reserveCapacity(Int(status.st_size))
        }

        while let chunk = try handle.read(upToCount: chunkSize), !chunk.isEmpty {
            data.append(chunk)
            onChunk(data.count)
            try Task.checkCancellation()
        }
        return data
    }
}
