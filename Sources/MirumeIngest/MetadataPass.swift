import Foundation
import MirumeCore

/// One file to read metadata for.
public struct MetadataRequest: Sendable, Hashable {
    /// The identity the persistence layer assigned. Carried through so results
    /// can be stored without re-matching.
    public let fileID: FileID
    public let url: URL
    public let kind: MediaKind
    /// Pass A's date, used when the file itself carries none — which is routine
    /// for video and common for exported stills.
    public let filesystemDate: Date?
    public var priority: WorkPriority

    public init(
        fileID: FileID,
        url: URL,
        kind: MediaKind,
        filesystemDate: Date? = nil,
        priority: WorkPriority = .backgroundMetadata
    ) {
        self.fileID = fileID
        self.url = url
        self.kind = kind
        self.filesystemDate = filesystemDate
        self.priority = priority
    }
}

public struct MetadataOutcome: Sendable {
    public let fileID: FileID
    public let url: URL
    public let metadata: FileMetadata
    /// Tier 0 log evidence, for video. The media layer turns this into a
    /// `LogDetection`; ingest does not classify.
    public let colorEvidence: ClipColorEvidence?
    public let bytesRead: Int
    public let usedFullURLFallback: Bool
    public let failure: String?
}

/// Pass B: capture dates and camera metadata, in the background, cancellable.
///
/// **What to read is not decided here.** The caller asks the persistence layer's
/// `filesNeedingMetadata(among:)` and passes the answer in. A metadata row is
/// valid only while the size and mtime it was extracted from still match, so a
/// stale row reads as absent — which catches the case a resolution verdict
/// cannot express: a file that was moved *and* changed comes back as `.moved`,
/// its staleness invisible, and scheduling from the verdict would leave it with
/// the previous image's capture date and thumbnail indefinitely.
public actor MetadataPass {
    private let imageReader: ImageHeaderReader
    private let videoReader: VideoMetadataReader
    /// Live tickets, so work already queued can be promoted when its row scrolls
    /// into view. Unwired for now — the viewport that would drive it does not
    /// exist yet — but the queue is built to accept it rather than needing to be
    /// rewritten around it later.
    private var tickets: [FileID: (ticket: WorkTicket, queue: VolumeWorkQueue)] = [:]

    public init(
        imageReader: ImageHeaderReader = ImageHeaderReader(),
        videoReader: VideoMetadataReader = VideoMetadataReader()
    ) {
        self.imageReader = imageReader
        self.videoReader = videoReader
    }

    /// Promote or demote work that has been submitted but has not started.
    /// This is the hook the grid calls when a row scrolls into view: the date
    /// badge under a visible thumbnail has to be right, and the same file's read
    /// may be sitting behind several thousand offscreen ones.
    public func reprioritize(_ fileID: FileID, to priority: WorkPriority, on queue: VolumeWorkQueue) async {
        guard let entry = tickets[fileID] else { return }
        await queue.reprioritize(entry.ticket, to: priority)
    }

    /// The same, on whichever queue the request was submitted to — which the
    /// pass remembers, so a caller that only knows the file can ask.
    public func reprioritize(_ fileID: FileID, to priority: WorkPriority) async {
        guard let entry = tickets[fileID] else { return }
        await entry.queue.reprioritize(entry.ticket, to: priority)
    }

    public func run(
        _ requests: [MetadataRequest],
        on queue: VolumeWorkQueue
    ) -> AsyncStream<MetadataOutcome> {
        AsyncStream(bufferingPolicy: .unbounded) { continuation in
            let task = Task {
                await withTaskGroup(of: Void.self) { group in
                    for request in requests {
                        // Header reads are latency-bound: small, and mostly
                        // spent waiting on a round trip. They share the budget
                        // with enumeration rather than competing with thumbnail
                        // reads for bandwidth.
                        let ticket = await queue.makeTicket()
                        self.remember(ticket, on: queue, for: request.fileID)
                        group.addTask {
                            let outcome = await self.read(request, on: queue, ticket: ticket)
                            await self.forget(request.fileID)
                            if let outcome { continuation.yield(outcome) }
                        }
                    }
                }
                continuation.finish()
            }
            continuation.onTermination = { _ in task.cancel() }
        }
    }

    private func remember(_ ticket: WorkTicket, on queue: VolumeWorkQueue, for fileID: FileID) {
        tickets[fileID] = (ticket, queue)
    }
    private func forget(_ fileID: FileID) { tickets[fileID] = nil }

    private func read(
        _ request: MetadataRequest,
        on queue: VolumeWorkQueue,
        ticket: WorkTicket
    ) async -> MetadataOutcome? {
        do {
            switch request.kind {
            case .photo, .raw:
                // Synchronous Image I/O, so it goes through the blocking path
                // rather than parking a cooperative-pool thread in `read(2)`.
                let imageReader = self.imageReader
                return try await queue.runBlocking(.latencyBound, priority: request.priority, ticket: ticket) {
                    let outcome = try imageReader.read(url: request.url, filesystemDate: request.filesystemDate)
                    return MetadataOutcome(
                        fileID: request.fileID, url: request.url, metadata: outcome.metadata,
                        colorEvidence: nil, bytesRead: outcome.bytesRead,
                        usedFullURLFallback: outcome.usedFullURLFallback, failure: nil
                    )
                }
            case .video:
                return try await queue.run(.latencyBound, priority: request.priority, ticket: ticket) {
                    try Task.checkCancellation()
                    let outcome = try await videoReader.read(url: request.url, filesystemDate: request.filesystemDate)
                    return MetadataOutcome(
                        fileID: request.fileID, url: request.url, metadata: outcome.metadata,
                        colorEvidence: outcome.colorEvidence, bytesRead: 0,
                        usedFullURLFallback: false, failure: nil
                    )
                }
            case .companion, .unsupported:
                return nil
            }
        } catch is CancellationError {
            // Cancellation is a bandwidth feature here, not an error: on a
            // 12 MB/s link every read we abandon is budget returned to work the
            // user is actually waiting for.
            return nil
        } catch {
            // A single unreadable file must not stop the pass. Record it and
            // keep the filesystem date, which is already a good sort key.
            var metadata = FileMetadata()
            if let date = request.filesystemDate {
                metadata.captureDate = CaptureDate(date: date, source: .filesystemModification)
            }
            return MetadataOutcome(
                fileID: request.fileID, url: request.url, metadata: metadata,
                colorEvidence: nil, bytesRead: 0, usedFullURLFallback: false,
                failure: error.localizedDescription
            )
        }
    }
}
