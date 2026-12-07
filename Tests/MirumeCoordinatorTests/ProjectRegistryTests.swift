import Foundation
import GRDB
import Testing
import MirumeCore
import MirumeDB
@testable import MirumeCoordinator

private func withRegistry(
    _ body: @MainActor (ProjectRegistry, LibraryDatabase, URL) async throws -> Void
) async throws {
    let dir = FileManager.default.temporaryDirectory
        .appending(path: "mirume-registry-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: dir) }
    let location = DatabaseLocation(directory: dir)
    try location.prepare()
    let library = try LibraryDatabase(location: location)
    let registry = await MainActor.run { ProjectRegistry(location: location, library: library) }
    try await body(registry, library, dir)
    await MainActor.run { registry.shutdownAll() }
}

@Test @MainActor func acquiringSameURLTwiceSharesWritableProject() async throws {
    try await withRegistry { registry, _, dir in
        let url = dir.appending(path: "Trip 2026.mirume", directoryHint: .notDirectory)
        let first = try await registry.acquire(url: url)
        let second = try await registry.acquire(url: url)

        #expect(first === second)
        #expect(first.refCount == 2)
        #expect(!first.isReadOnly)
        #expect(first.lockHolder == nil)

        let file = FileID()
        await first.addFiles([file])
        #expect(second.membership.contains(file))
        #expect(second.membershipScope == first.membershipScope)
        #expect(second.membershipScope != .empty)

        // Releasing 1 of 2 keeps the lock held and membership scope bound.
        let remaining = await registry.release(first)
        #expect(remaining == 1)
        #expect(await registry.isOpen(at: url))
        let probeWhileHeld = try ProjectDocument(contentsOf: url)
        #expect(probeWhileHeld.isReadOnly)

        // Releasing 2 of 2 releases the lock and membership scope.
        let afterAll = await registry.release(second)
        #expect(afterAll == 0)
        #expect(!(await registry.isOpen(at: url)))
        let probeAfterRelease = try ProjectDocument(contentsOf: url)
        #expect(!probeAfterRelease.isReadOnly)
        try await probeAfterRelease.releaseLock()
    }
}

@Test @MainActor func concurrentAcquiresDeduplicateToSingleOpen() async throws {
    try await withRegistry { registry, _, dir in
        let url = dir.appending(path: "Concurrent.mirume", directoryHint: .notDirectory)
        async let first = registry.acquire(url: url)
        async let second = registry.acquire(url: url)
        async let third = registry.acquire(url: url)

        let a = try await first
        let b = try await second
        let c = try await third

        #expect(a === b)
        #expect(b === c)
        #expect(a.refCount == 3)
        #expect(!a.isReadOnly)

        _ = await registry.release(a)
        _ = await registry.release(b)
        let final = await registry.release(c)
        #expect(final == 0)
    }
}

@Test @MainActor func symlinkResolvesToSameSharedProject() async throws {
    try await withRegistry { registry, _, dir in
        let real = dir.appending(path: "Real.mirume", directoryHint: .notDirectory)
        let link = dir.appending(path: "Alias.mirume", directoryHint: .notDirectory)

        let first = try await registry.acquire(url: real)
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: real)

        let second = try await registry.acquire(url: link)
        #expect(first === second)
        #expect(first.refCount == 2)
        #expect(await registry.isOpen(at: link))

        _ = await registry.release(first)
        _ = await registry.release(second)
    }
}

@Test @MainActor func externalProcessLockStaysReadOnlyAcrossSharedHolders() async throws {
    try await withRegistry { registry, _, dir in
        let url = dir.appending(path: "SharedNAS.mirume", directoryHint: .notDirectory)
        // Create and lock as another Mac.
        do {
            let doc = try ProjectDocument(contentsOf: url)
            try await doc.releaseLock()
        }
        let queue = try DatabaseQueue(path: url.path(percentEncoded: false))
        try await queue.write { db in
            try db.execute(
                sql: """
                    INSERT INTO access_lock (id, host, process_id, owner_token, taken_at, heartbeat_at)
                    VALUES (1, 'other-mac.local', 99999, 'remote-token', ?, ?)
                    """,
                arguments: [Date().timeIntervalSince1970, Date().timeIntervalSince1970]
            )
        }

        let first = try await registry.acquire(url: url)
        let second = try await registry.acquire(url: url)
        #expect(first === second)
        #expect(first.isReadOnly)
        #expect(first.lockHolder?.host == "other-mac.local")
        #expect(second.isReadOnly)

        _ = await registry.release(first)
        _ = await registry.release(second)
    }
}

@Test @MainActor func exportCopyWhileSharedOpensWritablyAndDetectsOpenDestination() async throws {
    try await withRegistry { registry, _, dir in
        let sourceURL = dir.appending(path: "Untitled.mirume", directoryHint: .notDirectory)
        let copyURL = dir.appending(path: "Named.mirume", directoryHint: .notDirectory)
        let otherURL = dir.appending(path: "Other.mirume", directoryHint: .notDirectory)

        let win1 = try await registry.acquire(url: sourceURL)
        let win2 = try await registry.acquire(url: sourceURL)
        let other = try await registry.acquire(url: otherURL)

        let id = FileID()
        await win1.addFiles([id])

        // Cannot overwrite a destination currently open in another window.
        #expect(await registry.isOpen(at: otherURL, excluding: win1))
        #expect(!(await registry.isOpen(at: copyURL, excluding: win1)))

        // Export copy while win2 still holds sourceURL open.
        try await win1.exportCopy(to: copyURL)
        let remaining = await registry.release(win1)
        #expect(remaining == 1, "win2 still holds Untitled, so caller must not delete Untitled.mirume")

        let openedCopy = try await registry.acquire(url: copyURL, renewingID: true)
        #expect(!openedCopy.isReadOnly)
        #expect(openedCopy.membership == [id])
        #expect(win2.membership == [id])
        #expect(!win2.isReadOnly)

        _ = await registry.release(openedCopy)
        _ = await registry.release(win2)
        _ = await registry.release(other)
    }
}
