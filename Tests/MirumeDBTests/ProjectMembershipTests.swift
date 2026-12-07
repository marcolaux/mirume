import Foundation
import Testing
import MirumeCore
@testable import MirumeDB

/// The rule that a project is what was *put in it*, not what happens to live
/// under the same folder.
@Suite("Project membership")
struct ProjectMembershipTests {

    private func makeDocument() throws -> (ProjectDocument, URL) {
        let dir = FileManager.default.temporaryDirectory
            .appending(path: "proj-\(UUID().uuidString)", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let url = dir.appending(path: "Test.mirume", directoryHint: .notDirectory)
        return (try ProjectDocument(contentsOf: url), dir)
    }

    /// The bug this pins: two projects sharing a root must not share its files.
    ///
    /// The library is global, so a folder one project scanned already holds
    /// that project's files. Deriving membership from "everything under my
    /// roots" made a new project inherit the previous one's contents the moment
    /// it touched the same folder — which is what dropping a single image into
    /// it does, because a dropped file registers its *folder* as the root.
    @Test("A project holds what it ingested, not everything under its roots")
    func membershipIsWhatWasIngested() async throws {
        let (document, dir) = try makeDocument()
        defer { try? FileManager.default.removeItem(at: dir) }

        let sharedRoot = RootID()
        try await document.addRoot(ProjectRoot(id: sharedRoot, path: "/Volumes/Card/DCIM"))

        // The one file this project actually took from that folder.
        let mine = FileID()
        try await document.addToMembership([mine])

        // Everything else the same folder holds, belonging to another project.
        #expect(try await document.membershipSet() == [mine])
        #expect(try await document.membership().count == 1)
    }

    @Test("Adding files accumulates rather than replacing")
    func membershipAccumulates() async throws {
        let (document, dir) = try makeDocument()
        defer { try? FileManager.default.removeItem(at: dir) }

        let first = FileID(), second = FileID()
        try await document.addToMembership([first])
        try await document.addToMembership([second])
        #expect(try await document.membershipSet() == [first, second])

        // Re-adding is idempotent: batches overlap when a scan re-reads a
        // folder, and a project must not grow duplicates from it.
        try await document.addToMembership([first, second])
        #expect(try await document.membership().count == 2)
    }

    @Test("Removing a source takes only the files that came with it")
    func removingRootKeepsTheRest() async throws {
        let (document, dir) = try makeDocument()
        defer { try? FileManager.default.removeItem(at: dir) }

        let kept = FileID(), leaving = FileID()
        let rootA = RootID(), rootB = RootID()
        try await document.addRoot(ProjectRoot(id: rootA, path: "/Volumes/Card/A"))
        try await document.addRoot(ProjectRoot(id: rootB, path: "/Volumes/Card/B"))
        try await document.addToMembership([kept, leaving])

        try await document.removeRoot(rootA)
        try await document.removeFromProject([leaving])

        #expect(try await document.membershipSet() == [kept])
        #expect(try await document.roots().map(\.id) == [rootB])
    }
}
