import Foundation
import Testing
import MirumeCore
@testable import MirumeIngest

@Suite("Per-volume scheduling")
struct VolumeWorkQueueTests {

    static func networkTraits(latency: Int = 4, bandwidth: Int = 2) -> VolumeTraits {
        VolumeTraits(
            id: VolumeID(rawValue: "test-nas"),
            mountPoint: URL(fileURLWithPath: "/Volumes/NAS"),
            isLocal: false
        )
    }

    /// Records the highest number of operations running at once.
    actor ConcurrencyWitness {
        private var current = 0
        private(set) var peak = 0
        private(set) var completionOrder: [String] = []

        func enter() { current += 1; peak = max(peak, current) }
        func leave(_ label: String) { current -= 1; completionOrder.append(label) }
    }

    /// A one-shot gate. The blocker in these tests holds the queue's only slot
    /// until the test says the interesting state has been reached, rather than
    /// for a fixed duration — a duration makes the assertion a bet on how busy
    /// the machine is, and it loses that bet as soon as the rest of the suite
    /// gets heavier.
    actor Latch {
        private var isOpen = false
        private var waiters: [CheckedContinuation<Void, Never>] = []

        func open() {
            isOpen = true
            for waiter in waiters { waiter.resume() }
            waiters.removeAll()
        }

        func wait() async {
            if isOpen { return }
            await withCheckedContinuation { waiters.append($0) }
        }
    }

    struct WaitTimedOut: Error, CustomStringConvertible {
        let description: String
    }

    /// Spin until the queue reaches a state, with a bound generous enough that
    /// only a genuine hang trips it. The bound is not a timing assumption: a
    /// loaded machine takes longer to get there and still passes.
    static func waitUntil(
        _ description: String,
        _ condition: @Sendable () async -> Bool
    ) async throws {
        let deadline = ContinuousClock().now + .seconds(10)
        while ContinuousClock().now < deadline {
            if await condition() { return }
            try await Task.sleep(for: .milliseconds(1))
        }
        throw WaitTimedOut(description: "timed out waiting until \(description)")
    }

    /// Occupy every slot of a class so that everything submitted afterwards has
    /// to queue. Returns once the blocker genuinely holds the slots.
    static func blockAllSlots(
        _ workClass: WorkClass,
        of queue: VolumeWorkQueue,
        count: Int = 1,
        until latch: Latch
    ) async throws -> Task<Void, any Error> {
        let blocker = Task {
            try await withThrowingTaskGroup(of: Void.self) { group in
                for _ in 0..<count {
                    group.addTask {
                        try await queue.run(workClass, priority: .enumeration) {
                            await latch.wait()
                        }
                    }
                }
                try await group.waitForAll()
            }
        }
        try await waitUntil("the \(workClass) queue is saturated") {
            await queue.inFlight(workClass) == count
        }
        return blocker
    }

    @Test("Concurrency never exceeds the class budget")
    func respectsBudget() async throws {
        let traits = Self.networkTraits()
        let queue = VolumeWorkQueue(traits: traits)
        await queue.setLimit(.latencyBound, 4)
        let witness = ConcurrencyWitness()

        await withTaskGroup(of: Void.self) { group in
            for index in 0..<60 {
                group.addTask {
                    try? await queue.run(.latencyBound, priority: .enumeration) {
                        await witness.enter()
                        try? await Task.sleep(for: .milliseconds(5))
                        await witness.leave("\(index)")
                    }
                }
            }
        }
        #expect(await witness.peak <= 4)
        #expect(await witness.peak > 1, "nothing ran concurrently — the budget is not being used")
        #expect(await witness.completionOrder.count == 60)
    }

    /// The two budgets are independent: a saturated bandwidth queue must not
    /// stop directory enumeration, or a single large thumbnail read would stall
    /// the scan that decides what to read next.
    @Test("The two budgets do not block each other")
    func budgetsAreIndependent() async throws {
        let queue = VolumeWorkQueue(traits: Self.networkTraits())
        await queue.setLimit(.bandwidthBound, 1)
        await queue.setLimit(.latencyBound, 8)

        let latch = Latch()
        let blocker = try await Self.blockAllSlots(.bandwidthBound, of: queue, until: latch)

        // Runs to completion while the bandwidth hog is still holding its slot.
        // Asserting that rather than a deadline is what makes this a test of
        // independence instead of a stopwatch: the hog cannot finish early,
        // because only this test can release it.
        try await queue.run(.latencyBound, priority: .enumeration) {}
        #expect(await queue.inFlight(.bandwidthBound) == 1)

        await latch.open()
        _ = try? await blocker.value
    }

    /// A NAS scan queues tens of thousands of hashes behind three bandwidth
    /// slots. Each waiter once pinned its own copy of the whole queue, so memory
    /// grew with the square of the backlog — 4.7 GB at 11,107 waiters, and on the
    /// real NAS enough to exhaust the machine. 5,000 waiters cost about 1 GB
    /// under that bug and a few MB without it, so the bound catches a regression
    /// without the test itself becoming the hazard.
    @Test("A deep backlog costs memory linear in its length")
    func backlogMemoryIsLinear() async throws {
        let queue = VolumeWorkQueue(traits: Self.networkTraits())
        await queue.setLimit(.bandwidthBound, 1)
        let latch = Latch()
        let blocker = try await Self.blockAllSlots(.bandwidthBound, of: queue, until: latch)

        let waiters = 5_000
        let before = Self.footprintBytes()
        let group = Task {
            await withTaskGroup(of: Void.self) { group in
                for _ in 0..<waiters {
                    group.addTask { try? await queue.run(.bandwidthBound, priority: .opportunistic) {} }
                }
            }
        }
        try await Self.waitUntil("\(waiters) operations are queued") {
            await queue.queueDepth(.bandwidthBound) == waiters
        }
        let grown = Self.footprintBytes() - before

        await latch.open()
        _ = try? await blocker.value
        await group.value
        #expect(await queue.queueDepth(.bandwidthBound) == 0)
        #expect(grown < 200 * 1_048_576, "\(grown / 1_048_576) MB for \(waiters) waiters")
    }

    static func footprintBytes() -> Int {
        var info = task_vm_info_data_t()
        var count = mach_msg_type_number_t(
            MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<natural_t>.size
        )
        let result = withUnsafeMutablePointer(to: &info) {
            $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
                task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
            }
        }
        return result == KERN_SUCCESS ? Int(info.phys_footprint) : 0
    }

    @Test("Higher priority work is admitted first")
    func priorityOrdering() async throws {
        let queue = VolumeWorkQueue(traits: Self.networkTraits())
        await queue.setLimit(.latencyBound, 1)
        let witness = ConcurrencyWitness()

        // Occupy the single slot so everything else has to queue behind it.
        let latch = Latch()
        let blocker = try await Self.blockAllSlots(.latencyBound, of: queue, until: latch)

        await withTaskGroup(of: Void.self) { group in
            // Submitted worst-first, so submission order cannot be mistaken for
            // priority order in the result.
            for (label, priority) in [
                ("background", WorkPriority.backgroundMetadata),
                ("prefetch", .prefetchThumbnail),
                ("thumbnail", .visibleThumbnail),
                ("visible", .visibleMetadata),
            ] {
                group.addTask {
                    try? await queue.run(.latencyBound, priority: priority) {
                        await witness.enter()
                        await witness.leave(label)
                    }
                }
            }

            // All four have to be waiting before the slot frees up, or the queue
            // has nothing to order and the first to arrive simply wins.
            do {
                try await Self.waitUntil("all four are queued") {
                    await queue.queueDepth(.latencyBound) == 4
                }
            } catch {
                Issue.record("\(error)")
            }
            await latch.open()
            _ = try? await blocker.value
        }

        // Exactly the plan's ordering: visible dates, then thumbnails, then
        // look-ahead, then offscreen dates.
        #expect(await witness.completionOrder == ["visible", "thumbnail", "prefetch", "background"])
    }

    @Test("Waiting work can be reprioritised after submission")
    func reprioritizeMovesWorkForward() async throws {
        let queue = VolumeWorkQueue(traits: Self.networkTraits())
        await queue.setLimit(.latencyBound, 1)
        let witness = ConcurrencyWitness()

        let latch = Latch()
        let blocker = try await Self.blockAllSlots(.latencyBound, of: queue, until: latch)

        // This one is submitted first but at the lowest priority — it is the row
        // that just scrolled into view.
        let promoted = await queue.makeTicket()
        async let promotedRun: Void = {
            try? await queue.run(.latencyBound, priority: .backgroundMetadata, ticket: promoted) {
                await witness.enter()
                await witness.leave("promoted")
            }
        }()
        try await Self.waitUntil("the low-priority work is queued") {
            await queue.queueDepth(.latencyBound) == 1
        }

        async let otherRun: Void = {
            try? await queue.run(.latencyBound, priority: .visibleThumbnail) {
                await witness.enter()
                await witness.leave("other")
            }
        }()
        try await Self.waitUntil("both are queued") {
            await queue.queueDepth(.latencyBound) == 2
        }

        await queue.reprioritize(promoted, to: .visibleMetadata)

        await latch.open()
        _ = try? await blocker.value
        _ = await promotedRun
        _ = await otherRun

        let order = await witness.completionOrder
        #expect(order.first == "promoted", "reprioritised work did not overtake: \(order)")
    }

    /// Over Wi-Fi both gates share one link, so a visible tile waiting on the
    /// bandwidth gate has to stop offscreen header reads on the latency gate
    /// too — even though the latency gate has slots free.
    @Test("Background work waits while on-screen work is outstanding, in either gate")
    func backgroundYieldsToTheScreen() async throws {
        let queue = VolumeWorkQueue(traits: Self.networkTraits())
        await queue.setLimit(.bandwidthBound, 1)
        await queue.setLimit(.latencyBound, 8)

        let latch = Latch()
        let blocker = try await Self.blockAllSlots(.bandwidthBound, of: queue, until: latch)

        // A visible tile queues behind the blocker.
        let tile = Task { try await queue.run(.bandwidthBound, priority: .visibleThumbnail) {} }
        try await Self.waitUntil("the tile is queued") { await queue.queueDepth(.bandwidthBound) == 1 }

        // Offscreen Pass B, on the *other* gate, with every slot free: held.
        let header = Task { try await queue.run(.latencyBound, priority: .backgroundMetadata) {} }
        try await Self.waitUntil("the header read is queued") { await queue.queueDepth(.latencyBound) == 1 }
        #expect(await queue.inFlight(.latencyBound) == 0)

        // The walk is not on screen and is never held.
        try await queue.run(.latencyBound, priority: .enumeration) {}

        // The tile gets its bytes; then the header read goes.
        await latch.open()
        _ = try? await blocker.value
        try await tile.value
        try await header.value
        #expect(await queue.queueDepth(.latencyBound) == 0)
    }

    @Test("The viewer gets a slot even when every slot is taken")
    func viewerHasItsOwnSlot() async throws {
        let queue = VolumeWorkQueue(traits: Self.networkTraits())
        await queue.setLimit(.bandwidthBound, 2)

        let latch = Latch()
        let blocker = try await Self.blockAllSlots(.bandwidthBound, of: queue, count: 2, until: latch)

        // Runs while both slots are still held — only this test can free them.
        try await queue.run(.bandwidthBound, priority: .viewer) {}
        #expect(await queue.inFlight(.bandwidthBound) == 2)

        // A visible tile does not get the extra slot.
        let tile = Task { try await queue.run(.bandwidthBound, priority: .visibleThumbnail) {} }
        try await Self.waitUntil("the tile is queued") { await queue.queueDepth(.bandwidthBound) == 1 }

        await latch.open()
        _ = try? await blocker.value
        try await tile.value
    }

    @Test("A hold keeps background work off the volume until it ends")
    func holdPausesBackground() async throws {
        let queue = VolumeWorkQueue(traits: Self.networkTraits())
        let hold = await queue.beginHold()

        let hash = Task { try await queue.run(.bandwidthBound, priority: .opportunistic) {} }
        try await Self.waitUntil("the hash is queued") { await queue.queueDepth(.bandwidthBound) == 1 }
        #expect(await queue.inFlight(.bandwidthBound) == 0)

        // On-screen work is not held.
        try await queue.run(.bandwidthBound, priority: .visibleThumbnail) {}

        await queue.endHold(hold)
        try await hash.value
        #expect(await queue.queueDepth(.bandwidthBound) == 0)
    }

    @Test("Cancelling queued work releases it without stranding the queue")
    func cancellationDoesNotStrandTheQueue() async throws {
        let queue = VolumeWorkQueue(traits: Self.networkTraits())
        await queue.setLimit(.latencyBound, 1)

        let latch = Latch()
        let blocker = try await Self.blockAllSlots(.latencyBound, of: queue, until: latch)

        let doomed = Task {
            try await queue.run(.latencyBound, priority: .visibleMetadata) {
                Issue.record("cancelled work must never run")
            }
        }
        // The slot is held until this test opens the latch, so the doomed work
        // is provably still waiting when it is cancelled.
        try await Self.waitUntil("the doomed work is queued") {
            await queue.queueDepth(.latencyBound) == 1
        }
        doomed.cancel()

        await #expect(throws: CancellationError.self) { try await doomed.value }
        await latch.open()
        _ = try? await blocker.value

        // The queue still works afterwards — a stranded slot would hang here.
        try await queue.run(.latencyBound, priority: .enumeration) {}
        #expect(await queue.queueDepth(.latencyBound) == 0)
        #expect(await queue.inFlight(.latencyBound) == 0)
    }

    @Test("Slots are returned when an operation throws")
    func throwingOperationReleasesItsSlot() async throws {
        struct Boom: Error {}
        let queue = VolumeWorkQueue(traits: Self.networkTraits())
        await queue.setLimit(.latencyBound, 1)

        for _ in 0..<5 {
            await #expect(throws: Boom.self) {
                try await queue.run(.latencyBound, priority: .enumeration) { throw Boom() }
            }
        }
        #expect(await queue.inFlight(.latencyBound) == 0)
    }

    @Test("A network volume gets a low bandwidth budget and a high latency one")
    func budgetsMatchVolumeType() {
        let network = Self.networkTraits()
        #expect(network.bandwidthBoundConcurrency <= 4)
        #expect(network.latencyBoundConcurrency >= 8)

        let local = VolumeTraits(
            id: VolumeID(rawValue: "local"),
            mountPoint: URL(fileURLWithPath: "/"), isLocal: true
        )
        #expect(local.bandwidthBoundConcurrency > network.bandwidthBoundConcurrency)
    }

    @Test("One queue per volume, shared across every root on it")
    func schedulerSharesQueuesPerVolume() async {
        let scheduler = ScanScheduler()
        let nas = Self.networkTraits()
        let local = VolumeTraits(
            id: VolumeID(rawValue: "local"),
            mountPoint: URL(fileURLWithPath: "/"), isLocal: true
        )

        // Five folders dropped from the same NAS must not become five queues.
        let first = await scheduler.queue(for: nas)
        for _ in 0..<4 { _ = await scheduler.queue(for: nas) }
        let again = await scheduler.queue(for: nas)
        #expect(first === again)
        #expect(await scheduler.queue(for: local) !== first)
        #expect(await scheduler.volumeIDs.count == 2)
    }
}
