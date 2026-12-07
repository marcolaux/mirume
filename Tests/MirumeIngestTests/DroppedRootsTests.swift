import Foundation
import Testing
import MirumeCore
@testable import MirumeIngest

@Suite("Dropped root reduction")
struct DroppedRootsTests {

    @Test("A root nested inside another dropped root is discarded")
    func nestedRootsDiscarded() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try tree.makeDirectory("Trip")
        try tree.makeDirectory("Trip/CamA")

        let result = RootDeduplicator.reduce([
            tree.root.appendingPathComponent("Trip"),
            tree.root.appendingPathComponent("Trip/CamA"),
        ])
        #expect(result.roots.count == 1)
        #expect(result.roots.first?.url.lastPathComponent == "Trip")
        #expect(result.nested.count == 1)
    }

    /// String prefixes would make `/Trip` swallow `/TripOther`. Component-wise
    /// comparison is the only correct test, and the mistake is easy to make.
    @Test("Sibling folders with a shared name prefix are both kept")
    func siblingPrefixNotNested() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try tree.makeDirectory("Trip")
        try tree.makeDirectory("TripOther")

        let result = RootDeduplicator.reduce([
            tree.root.appendingPathComponent("Trip"),
            tree.root.appendingPathComponent("TripOther"),
        ])
        #expect(result.roots.count == 2)
        #expect(result.nested.isEmpty)
    }

    @Test("Order does not matter — the parent always wins")
    func childFirstStillCollapses() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try tree.makeDirectory("Trip/CamA/Sub")

        let result = RootDeduplicator.reduce([
            tree.root.appendingPathComponent("Trip/CamA/Sub"),
            tree.root.appendingPathComponent("Trip"),
            tree.root.appendingPathComponent("Trip/CamA"),
        ])
        #expect(result.roots.count == 1)
        #expect(result.roots.first?.url.lastPathComponent == "Trip")
        #expect(result.nested.count == 2)
    }

    @Test("The same folder dropped twice is scanned once")
    func duplicatesCollapse() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try tree.makeDirectory("Trip")
        let url = tree.root.appendingPathComponent("Trip")

        let result = RootDeduplicator.reduce([url, url])
        #expect(result.roots.count == 1)
        #expect(result.duplicates.count == 1)
    }

    @Test("A symlink to an already-dropped folder is not scanned twice")
    func symlinkAliasCollapses() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try tree.makeDirectory("Trip")
        let real = tree.root.appendingPathComponent("Trip")
        let link = tree.root.appendingPathComponent("TripLink")
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: real)

        let result = RootDeduplicator.reduce([real, link])
        #expect(result.roots.count == 1)
    }

    @Test("Unreachable drops are reported, not silently dropped")
    func unreachableReported() {
        let result = RootDeduplicator.reduce([URL(fileURLWithPath: "/nope/does/not/exist")])
        #expect(result.roots.isEmpty)
        #expect(result.unreachable.count == 1)
    }

    @Test("Component containment, directly")
    func ancestorCheck() {
        #expect(RootDeduplicator.isAncestor(["Volumes", "NAS", "Trip"],
                                            of: ["Volumes", "NAS", "Trip", "CamA"]))
        #expect(!RootDeduplicator.isAncestor(["Volumes", "NAS", "Trip"],
                                             of: ["Volumes", "NAS", "TripOther"]))
        #expect(!RootDeduplicator.isAncestor(["Volumes", "NAS", "Trip"],
                                             of: ["Volumes", "NAS", "Trip"]))
    }
}
