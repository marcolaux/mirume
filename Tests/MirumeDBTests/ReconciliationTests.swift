import Foundation
import Testing
import MirumeCore
@testable import MirumeDB

/// Scans a set of paths into a root and returns their identities, in order.
private func ingest(
    _ paths: [String],
    root: RootID,
    volume: VolumeID,
    startingInode: UInt64,
    in library: TestLibrary
) async throws -> [FileID] {
    var ids: [FileID] = []
    for (index, path) in paths.enumerated() {
        let observed = observedFile(
            root: root, volume: volume, path: path,
            size: Int64(1_000 + index), inode: startingInode + UInt64(index)
        )
        var resolution = try await library.matcher.resolve([observed])[0]
        if case .needsContentHash = resolution {
            // A network volume reports no durable identifiers, so the digest is
            // the identity — the ordinary path there, not an exception.
            let seed = UInt8(truncatingIfNeeded: startingInode &+ UInt64(index))
            resolution = try await library.matcher.resolve([observed], withContentKeys: [contentKey(seed)])[0]
        }
        ids.append(try #require(resolution.fileID))
    }
    return ids
}

// MARK: - The offline invariant

@Test func anUnmountedVolumeNeverMarksAnythingMissing() async throws {
    try await withLibrary { library in
        let ids = try await ingest(
            ["A.CR3", "B.CR3", "C.CR3"],
            root: library.rootN, volume: library.network, startingInode: 100, in: library
        )

        // The NAS is asleep. A scan of it sees nothing — and that is precisely
        // when a naive diff produces thousands of false alarms and a
        // destructive-feeling relink prompt for a user who did nothing wrong.
        let outcome = RootScanOutcome(
            rootID: library.rootN, volumeID: library.network, observed: [], isComplete: true
        )
        let report = try await library.database.reconcile(outcome, volumeState: .unmounted)

        #expect(report.skipped == .volumeUnmounted)
        #expect(report.markedMissing.isEmpty)
        #expect(try await library.database.missingFileIDs().isEmpty)

        // And the grid stays fully browsable while the volume is away.
        let items = try await library.database.items(GridQuery())
        #expect(items.count == 3)
        #expect(items.allSatisfy { !$0.isMissing })
        _ = ids
    }
}

@Test func anIncompleteScanIsNotEvidenceOfAbsenceEither() async throws {
    try await withLibrary { library in
        _ = try await ingest(
            ["A.CR3", "B.CR3", "C.CR3"],
            root: library.rootA, volume: library.local, startingInode: 200, in: library
        )

        // The user cancelled two seconds in. The volume is mounted, so the
        // offline guard does not apply — but the scan has not looked
        // everywhere, and everything it had not reached yet is not gone.
        let outcome = RootScanOutcome(
            rootID: library.rootA, volumeID: library.local, observed: [], isComplete: false
        )
        let report = try await library.database.reconcile(outcome, volumeState: .mounted)

        #expect(report.skipped == .scanIncomplete)
        #expect(try await library.database.missingFileIDs().isEmpty)
    }
}

@Test func aCompletedScanOnAMountedVolumeMarksWhatItDidNotFind() async throws {
    try await withLibrary { library in
        let ids = try await ingest(
            ["A.CR3", "B.CR3", "C.CR3"],
            root: library.rootA, volume: library.local, startingInode: 300, in: library
        )

        let outcome = RootScanOutcome(
            rootID: library.rootA, volumeID: library.local,
            observed: [ids[0], ids[2]], isComplete: true
        )
        let report = try await library.database.reconcile(outcome, volumeState: .mounted)

        #expect(report.skipped == nil)
        #expect(report.markedMissing == [ids[1]])
        // Marked, not deleted: the row and its ratings survive.
        try await library.database.setRating(Rating(stars: 4), for: ids[1])
        #expect(try await library.database.ratings(for: [ids[1]])[ids[1]]?.stars == 4)
        #expect(try await library.database.items(GridQuery()).count == 3)
    }
}

@Test func reconcilingOnlyTouchesTheRootItScanned() async throws {
    try await withLibrary { library in
        let a = try await ingest(["A.CR3"], root: library.rootA, volume: library.local, startingInode: 400, in: library)
        let b = try await ingest(["B.CR3"], root: library.rootB, volume: library.local, startingInode: 410, in: library)

        let outcome = RootScanOutcome(
            rootID: library.rootA, volumeID: library.local, observed: [], isComplete: true
        )
        _ = try await library.database.reconcile(outcome, volumeState: .mounted)

        #expect(try await library.database.missingFileIDs() == a)
        #expect(try await library.database.ratings(for: b).isEmpty)
    }
}

@Test func aDeleteEventForAnAbsentVolumeIsIgnored() async throws {
    try await withLibrary { library in
        let ids = try await ingest(
            ["A.CR3"], root: library.rootN, volume: library.network, startingInode: 500, in: library
        )

        // A stale event about a volume that has since gone away cannot be
        // trusted, for the same reason a whole scan of one cannot.
        let result = try await library.database.markFilesDeleted(ids, volumesConfirmedMounted: [library.local])
        #expect(result.marked.isEmpty)
        #expect(result.skipped == ids)
        #expect(try await library.database.missingFileIDs().isEmpty)

        let confirmed = try await library.database.markFilesDeleted(
            ids, volumesConfirmedMounted: [library.network]
        )
        #expect(confirmed.marked == ids)
    }
}

@Test func sourceRowsReportOfflineSeparatelyFromMissing() async throws {
    try await withLibrary { library in
        _ = try await ingest(["A.CR3", "B.CR3"], root: library.rootA, volume: library.local, startingInode: 600, in: library)
        _ = try await ingest(["N.MOV"], root: library.rootN, volume: library.network, startingInode: 610, in: library)

        let sources = try await library.database.sources()
        let local = try #require(sources.first { $0.id == library.rootA })
        let nas = try #require(sources.first { $0.id == library.rootN })

        // Mount state is the caller's answer, never a stored column, so the
        // offline badge is a join against what the caller just established.
        let mounted: Set<VolumeID> = [library.local]
        #expect(!local.isOffline(mountedVolumes: mounted))
        #expect(local.fileCount == 2)
        #expect(nas.isOffline(mountedVolumes: mounted), "badged offline, and its missing count is not shown at all")
        #expect(nas.missingCount == 0)
        #expect(nas.volume.isLocal == false)
        #expect(nas.volume.mountPoint == URL(filePath: "/Volumes/NAS", directoryHint: .isDirectory))
    }
}

@Test func sourcesSurviveWithNoScanAndCarryTheirFolderName() async throws {
    try await withLibrary { library in
        let sources = try await library.database.sources()

        // Every registered root, including ones no scan has written a file for:
        // a dropped folder is a source before its first batch lands.
        #expect(sources.count == 4)
        #expect(sources.allSatisfy { $0.fileCount == 0 })
        #expect(sources.allSatisfy { $0.lastScannedAt == nil })

        let rootA = try #require(sources.first { $0.id == library.rootA })
        #expect(rootA.displayName == "CamA", "falls back to the folder name when none was stored")
        #expect(rootA.url == URL(filePath: "/Users/example/Trip/CamA", directoryHint: .isDirectory))
    }
}

@Test func theSourcesObservationPicksUpAFolderDroppedMidSession() async throws {
    try await withLibrary { library in
        var iterator = library.database.observeSources().makeAsyncIterator()

        let initial = try #require(try await iterator.next())
        #expect(initial.count == 4)

        _ = try await library.database.registerRoot(
            volumeID: library.local, path: "/Users/example/Trip/CamD", displayName: "CamD"
        )

        let updated = try #require(try await iterator.next())
        #expect(updated.map(\.displayName).contains("CamD"), "the sidebar section follows the drop by itself")
    }
}

@Test func onlyACompleteScanOfAMountedVolumeStampsLastScanned() async throws {
    let now = Date(timeIntervalSince1970: 1_700_000_000)
    try await withLibrary(now: { now }) { library in
        _ = try await ingest(["A.CR3"], root: library.rootA, volume: library.local, startingInode: 620, in: library)

        func lastScanned() async throws -> Date? {
            try await library.database.sources().first { $0.id == library.rootA }?.lastScannedAt
        }

        let partial = RootScanOutcome(
            rootID: library.rootA, volumeID: library.local, observed: [], isComplete: false
        )
        _ = try await library.database.reconcile(partial, volumeState: .mounted)
        #expect(try await lastScanned() == nil, "a cancelled scan has not seen the whole root")

        let offline = RootScanOutcome(
            rootID: library.rootA, volumeID: library.local, observed: [], isComplete: true
        )
        _ = try await library.database.reconcile(offline, volumeState: .unmounted)
        #expect(try await lastScanned() == nil, "nor has one of a volume that is not there")

        // Complete, mounted, and finding nothing missing: still a scan.
        let ids = try await library.database.missingFileIDs()
        #expect(ids.isEmpty)
        let complete = RootScanOutcome(
            rootID: library.rootA,
            volumeID: library.local,
            observed: Set(try await library.database.items(GridQuery()).map(\.fileID)),
            isComplete: true
        )
        let report = try await library.database.reconcile(complete, volumeState: .mounted)
        #expect(report.markedMissing.isEmpty)
        #expect(try await lastScanned() == now)
    }
}

// MARK: - Relink

@Test func aMovedFolderRelinksWholesaleFromOneRootRewrite() async throws {
    try await withLibrary { library in
        let paths = ["100CANON/A.CR3", "100CANON/B.CR3", "101CANON/C.CR3"]
        let ids = try await ingest(paths, root: library.rootA, volume: library.local, startingInode: 700, in: library)

        // The user moved the folder while the volume was mounted, so the files
        // legitimately went missing.
        let gone = RootScanOutcome(rootID: library.rootA, volumeID: library.local, observed: [], isComplete: true)
        _ = try await library.database.reconcile(gone, volumeState: .mounted)
        #expect(try await library.database.missingFileIDs().count == 3)

        // They point us at the new location. Same relative paths underneath.
        let candidates = paths.enumerated().map { index, path in
            observedFile(
                root: RootID(), volume: library.local, path: path,
                size: Int64(1_000 + index), inode: 700 + UInt64(index)
            )
        }
        let assessment = try await library.database.assessRelink(
            root: library.rootA,
            candidatePath: "/Users/example/Archive/CamA",
            candidateVolumeID: library.local,
            candidates: candidates
        )
        #expect(assessment.coverage == 1.0)
        #expect(assessment.matches.allSatisfy { $0.evidence == .relativePathAndSize })

        let report = try await library.database.applyRelink(assessment)
        #expect(Set(report.relinked) == Set(ids))
        #expect(report.stillMissing.isEmpty)
        #expect(try await library.database.missingFileIDs().isEmpty)

        // The root moved, so every file's URL follows without touching them.
        let items = try await library.database.items(GridQuery())
        #expect(items.allSatisfy { $0.url.path(percentEncoded: false).hasPrefix("/Users/example/Archive/CamA/") })
        #expect(items.allSatisfy { !$0.isMissing })
    }
}

@Test func filesReorganisedInsideTheFolderStillRelinkByNameAndSize() async throws {
    try await withLibrary { library in
        let ids = try await ingest(
            ["100CANON/A.CR3"], root: library.rootA, volume: library.local, startingInode: 800, in: library
        )
        let gone = RootScanOutcome(rootID: library.rootA, volumeID: library.local, observed: [], isComplete: true)
        _ = try await library.database.reconcile(gone, volumeState: .mounted)

        // Same file, reorganised into a different subfolder.
        let candidate = observedFile(
            root: RootID(), volume: library.local, path: "Sorted/Keepers/A.CR3",
            size: 1_000, inode: 800
        )
        let assessment = try await library.database.assessRelink(
            root: library.rootA, candidatePath: "/Users/example/Trip/CamA",
            candidateVolumeID: library.local, candidates: [candidate]
        )
        #expect(assessment.matches.first?.evidence == .filenameAndSize)

        _ = try await library.database.applyRelink(assessment)
        let item = try #require(try await library.database.items(GridQuery()).first)
        #expect(item.url.path(percentEncoded: false).hasSuffix("Sorted/Keepers/A.CR3"))
        #expect(!item.isMissing)
    }
}

@Test func nameAloneIsNotEnoughForABulkRelink() async throws {
    try await withLibrary { library in
        _ = try await ingest(
            ["A/IMG_0001.CR3"], root: library.rootA, volume: library.local, startingInode: 900, in: library
        )
        let gone = RootScanOutcome(rootID: library.rootA, volumeID: library.local, observed: [], isComplete: true)
        _ = try await library.database.reconcile(gone, volumeState: .mounted)

        // Same name, different bytes. IMG_0001.CR3 is the least distinctive
        // filename in photography and two bodies will each produce one.
        let impostor = observedFile(
            root: RootID(), volume: library.local, path: "B/IMG_0001.CR3", size: 999_999, inode: 901
        )
        let assessment = try await library.database.assessRelink(
            root: library.rootA, candidatePath: "/Users/example/Elsewhere",
            candidateVolumeID: library.local, candidates: [impostor]
        )
        #expect(assessment.matches.first?.evidence == .filenameOnly)

        let report = try await library.database.applyRelink(assessment)
        #expect(report.relinked.isEmpty, "the default floor is name AND size")
        #expect(report.stillMissing.count == 1)

        // The user can still confirm it by hand.
        let forced = try await library.database.applyRelink(assessment, minimumEvidence: .filenameOnly)
        #expect(forced.relinked.count == 1)
    }
}

@Test func twoMissingFilesNeverClaimTheSameCandidate() async throws {
    try await withLibrary { library in
        // Identical name and size in two folders — a card copied twice.
        for (index, path) in ["A/DUP.CR3", "B/DUP.CR3"].enumerated() {
            let observed = observedFile(
                root: library.rootA, volume: library.local, path: path,
                size: 5_000, inode: 950 + UInt64(index)
            )
            _ = try await library.matcher.resolve([observed])
        }
        let gone = RootScanOutcome(rootID: library.rootA, volumeID: library.local, observed: [], isComplete: true)
        _ = try await library.database.reconcile(gone, volumeState: .mounted)

        let candidate = observedFile(
            root: RootID(), volume: library.local, path: "A/DUP.CR3", size: 5_000, inode: 950
        )
        let assessment = try await library.database.assessRelink(
            root: library.rootA, candidatePath: "/Users/example/Trip/CamA",
            candidateVolumeID: library.local, candidates: [candidate]
        )

        // One candidate, so exactly one match — relinking both would point two
        // identities at one file on disk.
        #expect(assessment.matches.count == 1)
        #expect(assessment.unmatched.count == 1)
        #expect(assessment.matches.first?.evidence == .relativePathAndSize)
    }
}

@Test func aPartialRelinkLeavesTheRestMissingRatherThanGuessing() async throws {
    try await withLibrary { library in
        let ids = try await ingest(
            ["A.CR3", "B.CR3", "C.CR3"], root: library.rootA, volume: library.local, startingInode: 970, in: library
        )
        let gone = RootScanOutcome(rootID: library.rootA, volumeID: library.local, observed: [], isComplete: true)
        _ = try await library.database.reconcile(gone, volumeState: .mounted)

        // The user picked a folder holding only some of them.
        let candidates = [
            observedFile(root: RootID(), volume: library.local, path: "A.CR3", size: 1_000, inode: 970),
        ]
        let assessment = try await library.database.assessRelink(
            root: library.rootA, candidatePath: "/Users/example/Partial",
            candidateVolumeID: library.local, candidates: candidates
        )
        #expect(abs(assessment.coverage - 1.0 / 3.0) < 0.001, "coverage is what tells the UI they may have picked wrong")

        let report = try await library.database.applyRelink(assessment)
        #expect(report.relinked == [ids[0]])
        #expect(Set(report.stillMissing) == Set([ids[1], ids[2]]))
        #expect(Set(try await library.database.missingFileIDs()) == Set([ids[1], ids[2]]))
    }
}

@Test func relinkingNeverStealsALocationFromAPresentFile() async throws {
    try await withLibrary { library in
        // A present file at A/X.CR3, and a missing file of the same name and
        // size that used to live at B/X.CR3.
        let present = try await ingest(
            ["A/X.CR3"], root: library.rootA, volume: library.local, startingInode: 980, in: library
        )
        let missing = try await ingest(
            ["B/X.CR3"], root: library.rootA, volume: library.local, startingInode: 985, in: library
        )
        let outcome = RootScanOutcome(
            rootID: library.rootA, volumeID: library.local, observed: Set(present), isComplete: true
        )
        _ = try await library.database.reconcile(outcome, volumeState: .mounted)
        #expect(try await library.database.missingFileIDs() == missing)

        // The chosen folder offers A/X.CR3, which matches the missing file by
        // name and size — but that location already belongs to a file that is
        // still there.
        let candidate = observedFile(
            root: RootID(), volume: library.local, path: "A/X.CR3", size: 1_000, inode: 999
        )
        let assessment = try await library.database.assessRelink(
            root: library.rootA, candidatePath: "/Users/example/Trip/CamA",
            candidateVolumeID: library.local, candidates: [candidate]
        )
        #expect(assessment.matches.first?.evidence == .filenameAndSize)

        let report = try await library.database.applyRelink(assessment)
        #expect(report.blockedByCollision == missing, "relinking here would claim another file's location")
        #expect(report.relinked.isEmpty)
        #expect(try await library.database.missingFileIDs() == missing)
    }
}
