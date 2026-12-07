import Foundation
import MirumeCore

/// Which budget a piece of work draws on.
///
/// The two are separate because they have opposite optima. Latency-bound work
/// is tiny and spends its life waiting on a round trip, so running more of it at
/// once converts dead time into throughput. Bandwidth-bound work saturates the
/// link at any concurrency, so running more of it at once only splits the pipe
/// and delays every individual result — the thumbnail that would have arrived in
/// 200 ms takes 800 ms because three others are sharing the wire.
public enum WorkClass: String, Sendable, Hashable, CaseIterable {
    /// Directory reads, attribute fetches, header prefix reads.
    case latencyBound
    /// Thumbnail source reads, content hashing — anything that moves megabytes.
    case bandwidthBound
}

/// Scheduling priority within a queue.
///
/// The named values encode the ordering the plan asks for: the date badge on a
/// row the user is looking at matters more than a thumbnail, and a thumbnail
/// matters far more than the exact capture date of a row they cannot see.
public struct WorkPriority: RawRepresentable, Sendable, Hashable, Comparable {
    public var rawValue: Int
    public init(rawValue: Int) { self.rawValue = rawValue }
    public static func < (a: Self, b: Self) -> Bool { a.rawValue < b.rawValue }

    /// The frame open in the viewer. Above everything, and with a slot of its
    /// own: see `VolumeWorkQueue`'s admission rules.
    public static let viewer = WorkPriority(rawValue: 200)
    /// Pass A. Finishes first by design — nothing else can be scheduled
    /// intelligently until we know what is there.
    public static let enumeration = WorkPriority(rawValue: 100)
    /// Pass B for rows on screen. The date under a visible thumbnail has to be
    /// right.
    public static let visibleMetadata = WorkPriority(rawValue: 80)
    /// Pass C for the viewport.
    public static let visibleThumbnail = WorkPriority(rawValue: 60)
    /// Look-ahead thumbnails, just outside the viewport.
    public static let prefetchThumbnail = WorkPriority(rawValue: 40)
    /// Pass B for everything else. Below thumbnails deliberately: pictures
    /// matter more to the user than exact dates on rows they cannot see.
    public static let backgroundMetadata = WorkPriority(rawValue: 20)
    /// Content hashing and other never-urgent bookkeeping.
    public static let opportunistic = WorkPriority(rawValue: 0)

    /// Something the user is looking at right now is waiting on this.
    ///
    /// Not "high": the walk is high priority and nobody is looking at it, and
    /// it must not stop the scan's own hashing for as long as it runs.
    public var isOnScreen: Bool {
        self == .visibleThumbnail || self == .visibleMetadata || self >= .viewer
    }

    /// Work that waits while anything on screen is outstanding.
    public var yieldsToScreen: Bool { self < .visibleThumbnail }
}

/// Identifies one scheduled operation so its priority can be changed after it
/// has been submitted.
public struct WorkTicket: Sendable, Hashable {
    public let id: UInt64
    public init(id: UInt64) { self.id = id }
}

/// Anything that can admit work under a budget.
///
/// Exists so the directory walker can be handed the volume's queue without
/// depending on the scheduler's concrete type — and so tests can run a walk with
/// no admission control at all.
public protocol WorkAdmitting: Sendable {
    func run<T: Sendable>(
        _ workClass: WorkClass,
        priority: WorkPriority,
        ticket: WorkTicket?,
        operation: @Sendable () async throws -> T
    ) async throws -> T

    /// A synchronous, blocking operation — see `VolumeWorkQueue.runBlocking`.
    func runBlocking<T: Sendable>(
        _ workClass: WorkClass,
        priority: WorkPriority,
        ticket: WorkTicket?,
        operation: @escaping @Sendable () throws -> T
    ) async throws -> T
}

extension WorkAdmitting {
    /// An admitter with no thread of its own runs the operation in place.
    public func runBlocking<T: Sendable>(
        _ workClass: WorkClass,
        priority: WorkPriority,
        ticket: WorkTicket?,
        operation: @escaping @Sendable () throws -> T
    ) async throws -> T {
        try await run(workClass, priority: priority, ticket: ticket) { try operation() }
    }
}

/// One work queue for one volume.
///
/// Concurrency is a property of the volume, not of the folder the user dropped.
/// Five folders dropped from the same NAS share this queue; spawning a scanner
/// per folder would multiply the concurrency cap by five and thrash the SMB
/// session — which is slower than doing less at once.
///
/// Admission is strictly one-in-one-out. An unbounded task group over 10,000
/// files opens 10,000 handles and collapses, and it does so only on the user's
/// real library, never on a test fixture.
public actor VolumeWorkQueue: WorkAdmitting {
    public private(set) var traits: VolumeTraits

    private struct Gate {
        var limit: Int
        var inFlight = 0
        /// Queued ticket ids by priority. Kept as buckets rather than one sorted
        /// list so that admitting the next operation is O(1) with 10,000 waiting
        /// rather than a scan of all of them.
        var buckets: [Int: [UInt64]] = [:]
        var cursors: [Int: Int] = [:]
        var waiting: [UInt64: CheckedContinuation<Void, any Error>] = [:]
        /// The authoritative priority of a waiting ticket. Reprioritising files
        /// a ticket into a new bucket and leaves the old entry behind as a
        /// tombstone, which is skipped on the way out — so changing priority
        /// costs nothing and never has to find anything.
        var priorityOf: [UInt64: Int] = [:]

        mutating func enqueue(_ id: UInt64, priority: Int) {
            buckets[priority, default: []].append(id)
            priorityOf[id] = priority
        }

        /// Highest-priority live ticket, discarding tombstones and cancellations,
        /// if `allowed` admits its priority.
        mutating func admitNext(
            allowed: (Int) -> Bool
        ) -> (id: UInt64, priority: Int, continuation: CheckedContinuation<Void, any Error>)? {
            while true {
                let ready = buckets.keys.filter { (cursors[$0] ?? 0) < (buckets[$0]?.count ?? 0) }
                guard let priority = ready.max(), allowed(priority) else { return nil }
                let index = cursors[priority] ?? 0
                let id = buckets[priority]![index]
                cursors[priority] = index + 1
                if cursors[priority] == buckets[priority]!.count {
                    buckets[priority] = nil
                    cursors[priority] = nil
                }
                // A tombstone left by `reprioritize`, or an entry whose task was
                // cancelled while it waited.
                guard priorityOf[id] == priority, let continuation = waiting.removeValue(forKey: id) else {
                    continue
                }
                priorityOf[id] = nil
                return (id, priority, continuation)
            }
        }
    }

    private var gates: [WorkClass: Gate]
    private var nextTicketID: UInt64 = 1

    /// Tickets for on-screen work, waiting or running, in either gate.
    ///
    /// While any exist, look-ahead, offscreen Pass B and hashing are not
    /// admitted — in *either* gate. Over Wi-Fi the two gates share one link:
    /// sixteen header reads on the latency gate were enough to make a visible
    /// tile on the bandwidth gate wait seconds for its bytes, with its slot
    /// free the whole time. Work already running is not interrupted; it
    /// finishes, and nothing behind it starts until the screen is served.
    private var onScreen: Set<UInt64> = []
    /// Explicit claims on the link — a clip playing in the viewer, which
    /// streams through AVFoundation rather than through this queue.
    private var holds: Set<UInt64> = []
    private var nextHoldID: UInt64 = 1

    private var screenIsWaiting: Bool { !onScreen.isEmpty || !holds.isEmpty }

    public init(traits: VolumeTraits) {
        self.traits = traits
        self.gates = [
            .latencyBound: Gate(limit: traits.latencyBoundConcurrency),
            .bandwidthBound: Gate(limit: traits.bandwidthBoundConcurrency),
        ]
    }

    public func makeTicket() -> WorkTicket {
        defer { nextTicketID += 1 }
        return WorkTicket(id: nextTicketID)
    }

    /// Apply new volume information — a share remounted as local, or budgets
    /// tuned from a `scanbench` measurement. Raising a limit admits waiting work
    /// immediately; lowering one lets the excess drain rather than cancelling it.
    public func update(traits: VolumeTraits) {
        self.traits = traits
        setLimit(.latencyBound, traits.latencyBoundConcurrency)
        setLimit(.bandwidthBound, traits.bandwidthBoundConcurrency)
    }

    public func setLimit(_ workClass: WorkClass, _ limit: Int) {
        guard withGate(workClass, { $0.limit = max(1, limit) }) != nil else { return }
        admitAsManyAsPossible(workClass)
    }

    /// Change the priority of work that has been submitted but has not started.
    /// Once an operation is running there is nothing to reorder, so this is a
    /// no-op for it — deliberately, since cancelling and resubmitting in-flight
    /// network reads wastes the bandwidth already spent on them.
    public func reprioritize(_ ticket: WorkTicket, to priority: WorkPriority) {
        for workClass in WorkClass.allCases {
            withGate(workClass) { gate in
                guard gate.priorityOf[ticket.id] != nil else { return }
                gate.enqueue(ticket.id, priority: priority.rawValue)
                if priority.isOnScreen {
                    onScreen.insert(ticket.id)
                } else {
                    onScreen.remove(ticket.id)
                }
            }
        }
        // A demotion can be what lets background work go again; a promotion
        // can be what lets this ticket into the viewer's extra slot.
        admitEverywhere()
    }

    // MARK: - Holding the link

    /// Keeps background work off the volume until `endHold` — for reads that
    /// do not go through this queue but are what the user is waiting on.
    public func beginHold() -> UInt64 {
        defer { nextHoldID += 1 }
        holds.insert(nextHoldID)
        return nextHoldID
    }

    public func endHold(_ id: UInt64) {
        guard holds.remove(id) != nil else { return }
        admitEverywhere()
    }

    /// Run `operation` once the volume has capacity for it.
    public func run<T: Sendable>(
        _ workClass: WorkClass,
        priority: WorkPriority,
        ticket: WorkTicket? = nil,
        operation: @Sendable () async throws -> T
    ) async throws -> T {
        let ticket = ticket ?? makeTicket()
        try await acquire(workClass, priority: priority, ticket: ticket)
        defer { release(workClass, ticket: ticket) }
        return try await operation()
    }

    /// Run a *blocking* operation once the volume has capacity for it.
    ///
    /// For the synchronous syscalls behind a scan — `contentsOfDirectory`,
    /// `FileHandle.read`, `CGImageSourceCreateWithURL`. Through `run` those
    /// executed on the cooperative pool, and a NAS scan admits sixteen header
    /// reads plus three hashes at once: nineteen pool threads parked in
    /// `read(2)`, on a pool the width of the core count, while every other
    /// `await` in the process — database continuations, thumbnail decodes,
    /// the hops that feed the UI — waited for a thread. This hands the call to
    /// a dispatch queue instead, and the pool stays free for coordination.
    ///
    /// Cancellation is honoured up to the moment the operation starts; the
    /// operation itself runs to completion, which for reads of a megabyte or
    /// so is the right trade against a thread-hop per cancellation check.
    public func runBlocking<T: Sendable>(
        _ workClass: WorkClass,
        priority: WorkPriority,
        ticket: WorkTicket? = nil,
        operation: @escaping @Sendable () throws -> T
    ) async throws -> T {
        let ticket = ticket ?? makeTicket()
        try await acquire(workClass, priority: priority, ticket: ticket)
        defer { release(workClass, ticket: ticket) }
        try Task.checkCancellation()
        return try await withCheckedThrowingContinuation { continuation in
            Self.blockingIO.async {
                continuation.resume(with: Result { try operation() })
            }
        }
    }

    /// Shared by every volume: the per-volume gates bound how many of these
    /// run at once, so the queue's own width is never the limit.
    private static let blockingIO = DispatchQueue(
        label: "mirume.volume-io", qos: .utility, attributes: .concurrent
    )

    public func inFlight(_ workClass: WorkClass) -> Int { gates[workClass]?.inFlight ?? 0 }

    /// What the queue is doing right now, for a diagnostic trace.
    public func snapshot() -> QueueSnapshot {
        var states: [WorkClass: QueueSnapshot.GateState] = [:]
        for (workClass, gate) in gates {
            var waiting: [Int: Int] = [:]
            for (id, priority) in gate.priorityOf where gate.waiting[id] != nil {
                waiting[priority, default: 0] += 1
            }
            states[workClass] = .init(inFlight: gate.inFlight, limit: gate.limit, waitingByPriority: waiting)
        }
        return QueueSnapshot(
            mountPoint: traits.mountPoint.path(percentEncoded: false),
            gates: states, onScreen: onScreen.count, holds: holds.count
        )
    }
    public func queueDepth(_ workClass: WorkClass) -> Int { gates[workClass]?.waiting.count ?? 0 }

    // MARK: - Admission

    /// Mutates a gate where it lives. Nil when the class has no gate.
    ///
    /// Never `var gate = gates[c]; …; gates[c] = gate`. That copy shares the
    /// gate's dictionaries with the stored one, so the first write into it
    /// duplicates every waiter — O(waiters) per enqueue — and in `acquire` the
    /// copy stayed alive in the suspended frame for as long as its task waited.
    /// Ten thousand hashes queued behind a NAS's three bandwidth slots each
    /// pinned a snapshot of the whole queue: quadratic memory, measured at
    /// 4.7 GB for 11,107 waiters, and on the real NAS the reason a scan took
    /// down the machine.
    @discardableResult
    private func withGate<R>(_ workClass: WorkClass, _ body: (inout Gate) -> R) -> R? {
        guard gates[workClass] != nil else { return nil }
        return body(&gates[workClass]!)
    }

    /// Whether a ticket of this priority may start in a gate with `inFlight`
    /// running out of `limit`.
    ///
    /// The viewer gets one slot beyond the limit. Admission never interrupts
    /// running work, so without it the frame the user just opened waited for
    /// a whole tile, hash or header read to finish first — on a NAS over
    /// Wi-Fi, seconds.
    private func admits(_ priority: Int, inFlight: Int, limit: Int) -> Bool {
        let level = WorkPriority(rawValue: priority)
        if level.yieldsToScreen, screenIsWaiting { return false }
        return inFlight < limit + (level >= .viewer ? 1 : 0)
    }

    private func acquire(_ workClass: WorkClass, priority: WorkPriority, ticket: WorkTicket) async throws {
        try Task.checkCancellation()
        if priority.isOnScreen, gates[workClass] != nil { onScreen.insert(ticket.id) }
        let admitted = withGate(workClass) { gate -> Bool in
            guard admits(priority.rawValue, inFlight: gate.inFlight, limit: gate.limit) else { return false }
            gate.inFlight += 1
            return true
        }
        // No gate for this class means no limit on it.
        guard admitted == false else { return }

        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                enqueue(workClass, ticket: ticket, priority: priority, continuation: continuation)
            }
        } onCancel: {
            Task { await self.cancelWaiter(workClass, ticket: ticket) }
        }
    }

    private func enqueue(
        _ workClass: WorkClass,
        ticket: WorkTicket,
        priority: WorkPriority,
        continuation: CheckedContinuation<Void, any Error>
    ) {
        // Cancellation can land between the check in `acquire` and this call.
        // Resuming immediately is what keeps that race from stranding a task.
        if Task.isCancelled {
            forget(ticket.id)
            continuation.resume(throwing: CancellationError())
            return
        }
        let queued: Void? = withGate(workClass) { gate in
            gate.waiting[ticket.id] = continuation
            gate.enqueue(ticket.id, priority: priority.rawValue)
        }
        if queued == nil { continuation.resume() }
    }

    private func cancelWaiter(_ workClass: WorkClass, ticket: WorkTicket) {
        let removed = withGate(workClass) { gate -> CheckedContinuation<Void, any Error>? in
            guard let continuation = gate.waiting.removeValue(forKey: ticket.id) else { return nil }
            gate.priorityOf[ticket.id] = nil
            return continuation
        }
        guard let continuation = removed ?? nil else { return }
        forget(ticket.id)
        continuation.resume(throwing: CancellationError())
    }

    private func release(_ workClass: WorkClass, ticket: WorkTicket) {
        guard withGate(workClass, { $0.inFlight -= 1 }) != nil else { return }
        forget(ticket.id)
        admitEverywhere()
    }

    /// Stops counting a ticket as on screen; if it was the last, background
    /// work in both gates can go again.
    private func forget(_ id: UInt64) {
        guard onScreen.remove(id) != nil, !screenIsWaiting else { return }
        admitEverywhere()
    }

    private func admitEverywhere() {
        for workClass in WorkClass.allCases { admitAsManyAsPossible(workClass) }
    }

    private func admitAsManyAsPossible(_ workClass: WorkClass) {
        while let continuation = withGate(workClass, { gate -> CheckedContinuation<Void, any Error>? in
            let (inFlight, limit) = (gate.inFlight, gate.limit)
            guard let next = gate.admitNext(allowed: { admits($0, inFlight: inFlight, limit: limit) }) else {
                return nil
            }
            gate.inFlight += 1
            return next.continuation
        }) ?? nil {
            continuation.resume()
        }
    }
}

/// One queue's state at an instant. Diagnostic only.
public struct QueueSnapshot: Sendable, CustomStringConvertible {
    public struct GateState: Sendable {
        public var inFlight: Int
        public var limit: Int
        public var waitingByPriority: [Int: Int]
    }

    public var mountPoint: String
    public var gates: [WorkClass: GateState]
    /// On-screen tickets, waiting or running.
    public var onScreen: Int
    public var holds: Int

    public var description: String {
        let parts = WorkClass.allCases.compactMap { workClass -> String? in
            guard let gate = gates[workClass] else { return nil }
            let waiting = gate.waitingByPriority.sorted { $0.key > $1.key }
                .map { "p\($0.key)×\($0.value)" }.joined(separator: " ")
            return "\(workClass.rawValue) \(gate.inFlight)/\(gate.limit) waiting[\(waiting)]"
        }
        return "queue \(mountPoint) onScreen=\(onScreen) holds=\(holds) | " + parts.joined(separator: " | ")
    }
}

/// Holds one `VolumeWorkQueue` per volume.
///
/// The whole point: five folders dropped from one NAS feed a single queue, and a
/// local folder dropped at the same time gets its own with a much higher budget,
/// so a slow share cannot starve fast local work.
public actor ScanScheduler {
    private var queues: [VolumeID: VolumeWorkQueue] = [:]

    public init() {}

    public func queue(for traits: VolumeTraits) -> VolumeWorkQueue {
        if let existing = queues[traits.id] { return existing }
        let queue = VolumeWorkQueue(traits: traits)
        queues[traits.id] = queue
        return queue
    }

    public func existingQueue(for id: VolumeID) -> VolumeWorkQueue? { queues[id] }

    /// Every queue made so far, for a diagnostic trace.
    public func allQueues() -> [VolumeWorkQueue] { Array(queues.values) }
    public var volumeIDs: [VolumeID] { Array(queues.keys) }
}
