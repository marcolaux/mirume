import Testing
@testable import MirumeImmich

@Suite struct ScannedRootCoverageTests {
    /// The false-positive this exists for: the folder path is built *from* a
    /// base, so building it from a scanned root made the plain has-prefix
    /// check answer that every folder everywhere was covered.
    @Test func aFolderUnderTheMediaRootIsNotCoveredUnlessARootReachesIt() {
        let roots = ["/Volumes/NAS/Photo", "/Volumes/NAS/Immich/upload"]
        let admin = "/Volumes/NAS/Immich/library/admin"
        #expect(ScannedRootCoverage.state(of: admin, in: roots) == .notCovered)
        #expect(ScannedRootCoverage.state(of: admin, in: roots + ["/Volumes/NAS/Immich"]) == .covered)
    }

    @Test func theFolderItselfBeingARootCountsAsCovered() {
        #expect(ScannedRootCoverage.state(of: "/Volumes/NAS/Immich/library/admin",
                                         in: ["/Volumes/NAS/Immich/library/admin"]) == .covered)
    }

    @Test func aRootInsideTheFolderIsPartial() {
        #expect(ScannedRootCoverage.state(
            of: "/Volumes/NAS/Immich/library",
            in: ["/Volumes/NAS/Immich/library/admin"]
        ) == .partially)
    }

    /// The ordering trap: an inside-root listed first must not outrank the
    /// ancestor listed after it. The old early return answered `.partially`
    /// on the first root it found inside, so a folder an ancestor root
    /// already covers read "never scanned" with its Add button whenever
    /// sources() listed the inside one first.
    @Test func anInsideRootNeverOutranksALaterAncestor() {
        #expect(ScannedRootCoverage.state(
            of: "/Volumes/NAS/Immich/library/admin",
            in: ["/Volumes/NAS/Immich/library/admin/2026", "/Volumes/NAS/Immich"]
        ) == .covered)
    }

    @Test func prefixesHoldByWholeComponents() {
        // "library/admin" must not be covered by a sibling "library/admin2".
        #expect(ScannedRootCoverage.state(
            of: "/Volumes/NAS/Immich/library/admin",
            in: ["/Volumes/NAS/Immich/library/admin2"]
        ) == .notCovered)
        #expect(ScannedRootCoverage.state(
            of: "/Volumes/NAS/Immich/library/admin",
            in: ["/Volumes/NAS/Immich/librar"]
        ) == .notCovered)
    }

    @Test func noRootsCoverNothing() {
        #expect(ScannedRootCoverage.state(of: "/Volumes/NAS/Immich", in: []) == .notCovered)
    }
}