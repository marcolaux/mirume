import Foundation
import Testing
import MirumeCore
@testable import MirumeDB

// MARK: - Tier 1: the steady state

@Test func firstSightIsNewAndRescanIsFree() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootA, volume: library.local, path: "100CANON/IMG_0001.CR3", inode: 11)

        let first = try await library.matcher.resolve([file])
        #expect(first.count == 1)
        #expect(first[0].isNew)

        // The second scan of an untouched folder is the case the whole ingest
        // story rests on: same identity, no work to redo.
        let second = try await library.matcher.resolve([file])
        #expect(second[0].isExisting)
        #expect(second[0].fileID == first[0].fileID)
    }
}

@Test func editedFileKeepsItsIdentityAndReportsChanged() async throws {
    try await withLibrary { library in
        let original = observedFile(root: library.rootA, volume: library.local, path: "IMG_0002.JPG", size: 5_000, inode: 12)
        let id = try #require(try await library.matcher.resolve([original])[0].fileID)

        // Re-exported over the same filename: same place, different bytes.
        let edited = observedFile(
            root: library.rootA,
            volume: library.local,
            path: "IMG_0002.JPG",
            size: 6_500,
            modified: referenceModificationDate.addingTimeInterval(3600),
            inode: 12
        )
        let resolution = try await library.matcher.resolve([edited])[0]

        #expect(resolution.isChanged)
        // The identity must survive: projects reference it, and minting a new
        // one would drop the file out of every project containing it.
        #expect(resolution.fileID == id)
    }
}

@Test func touchingModificationDateAloneCountsAsChanged() async throws {
    try await withLibrary { library in
        let original = observedFile(root: library.rootA, volume: library.local, path: "IMG_0003.ARW", inode: 13)
        _ = try await library.matcher.resolve([original])

        let touched = observedFile(
            root: library.rootA,
            volume: library.local,
            path: "IMG_0003.ARW",
            modified: referenceModificationDate.addingTimeInterval(1),
            inode: 13
        )
        #expect(try await library.matcher.resolve([touched])[0].isChanged)
    }
}

// MARK: - Tier 2: renames and moves

@Test func renameInPlaceIsAMove() async throws {
    try await withLibrary { library in
        let original = observedFile(root: library.rootA, volume: library.local, path: "IMG_0004.CR3", inode: 14)
        let id = try #require(try await library.matcher.resolve([original])[0].fileID)

        let renamed = observedFile(root: library.rootA, volume: library.local, path: "Sunset.CR3", inode: 14)
        let resolution = try await library.matcher.resolve([renamed])[0]

        #expect(resolution.fileID == id)
        let previous = try #require(resolution.movedFrom)
        #expect(previous.rootID == library.rootA)
        #expect(previous.relativePath == "IMG_0004.CR3")
    }
}

@Test func moveToAnotherRootOnTheSameVolumeIsAMove() async throws {
    try await withLibrary { library in
        let original = observedFile(root: library.rootA, volume: library.local, path: "100CANON/IMG_0005.CR3", inode: 15)
        let id = try #require(try await library.matcher.resolve([original])[0].fileID)

        let moved = observedFile(root: library.rootB, volume: library.local, path: "Selects/IMG_0005.CR3", inode: 15)
        let resolution = try await library.matcher.resolve([moved])[0]

        #expect(resolution.fileID == id)
        let previous = try #require(resolution.movedFrom)
        #expect(previous.rootID == library.rootA)
        #expect(previous.relativePath == "100CANON/IMG_0005.CR3")
    }
}

@Test func documentIDSurvivesAMoveThatAlsoChangedTheFile() async throws {
    try await withLibrary { library in
        let original = observedFile(
            root: library.rootA, volume: library.local, path: "IMG_0006.JPG",
            size: 4_000, documentID: 900
        )
        let id = try #require(try await library.matcher.resolve([original])[0].fileID)

        // A document ID is issued to be stable and is not recycled, so it is
        // trusted even when the size changed.
        let movedAndEdited = observedFile(
            root: library.rootB, volume: library.local, path: "IMG_0006.JPG",
            size: 9_000, modified: referenceModificationDate.addingTimeInterval(60), documentID: 900
        )
        let resolution = try await library.matcher.resolve([movedAndEdited])[0]

        #expect(resolution.fileID == id)
        #expect(resolution.movedFrom?.rootID == library.rootA)
    }
}

@Test func recycledInodeDoesNotGraftOneFileOntoAnother() async throws {
    try await withLibrary { library in
        let original = observedFile(
            root: library.rootA, volume: library.local, path: "IMG_0007.CR3",
            size: 30_000_000, inode: 17
        )
        let id = try #require(try await library.matcher.resolve([original])[0].fileID)

        // The filesystem handed a deleted file's inode to an unrelated file.
        // Without the size check this would inherit the original's identity,
        // ratings and history.
        let impostor = observedFile(
            root: library.rootA, volume: library.local, path: "Notes/IMG_9999.JPG",
            size: 82_000, inode: 17
        )
        let resolution = try await library.matcher.resolve([impostor])[0]

        #expect(resolution.isNew)
        #expect(resolution.fileID != id)
    }
}

@Test func inodeIsNotTrustedOnAVolumeThatCallsItsIdentifiersNonPersistent() async throws {
    try await withLibrary { library in
        // Measured on the real NAS (PLAN.md, "MEASURED: real NAS
        // characteristics"): smbfs reports an inode but declares
        // volumeSupportsPersistentIDs == false, and VolumeID falls back to the
        // mount path — which is the same string after a remount. Trusting the
        // inode would match a recycled identifier from a previous session.
        let original = observedFile(root: library.rootN, volume: library.network, path: "DCIM/A100.MOV", inode: 500)
        let id = try #require(
            try await library.matcher.resolve([original], withContentKeys: [contentKey(0xB1)])[0].fileID
        )

        let renamed = observedFile(root: library.rootN, volume: library.network, path: "DCIM/Sunset.MOV", inode: 500)
        let resolution = try await library.matcher.resolve([renamed])[0]

        #expect(resolution.contentHashCandidate != nil, "the digest decides on a network volume, not the inode")
        #expect(resolution.fileID == nil)
        #expect(resolution.fileID != id)
    }
}

@Test func inodeIsStillTrustedOnAVolumeThatGuaranteesIt() async throws {
    try await withLibrary { library in
        // The same rename on a local volume takes the cheap path — no hashing.
        let original = observedFile(root: library.rootA, volume: library.local, path: "IMG_2000.CR3", inode: 500)
        let id = try #require(try await library.matcher.resolve([original])[0].fileID)

        let renamed = observedFile(root: library.rootA, volume: library.local, path: "Sunset.CR3", inode: 500)
        #expect(try await library.matcher.resolve([renamed])[0].fileID == id)
    }
}

// MARK: - Tier 3: content hashing, and the SMB case

@Test func networkVolumeWithNoDurableIdentifiersAsksForAContentHash() async throws {
    try await withLibrary { library in
        // No inode, no document ID, and a volume that reports no persistent IDs:
        // the ordinary state of affairs on an SMB mount.
        let file = observedFile(root: library.rootN, volume: library.network, path: "DCIM/A001.MOV")
        let resolution = try await library.matcher.resolve([file])[0]

        let candidate = try #require(resolution.contentHashCandidate)
        #expect(candidate == nil, "nothing in the library yet, so there is nothing to guess at")
        #expect(resolution.fileID == nil, "no row may be inserted before the digest decides")
    }
}

@Test func contentHashCallbackInsertsAndThenRecognisesTheFile() async throws {
    try await withLibrary { library in
        let file = observedFile(root: library.rootN, volume: library.network, path: "DCIM/A002.MOV")
        let key = contentKey(0xA2)

        let inserted = try await library.matcher.resolve([file], withContentKeys: [key])[0]
        #expect(inserted.isNew)
        let id = try #require(inserted.fileID)

        // Second scan: tier 1 now hits on path, so no hashing is needed at all.
        #expect(try await library.matcher.resolve([file])[0].isExisting)
        #expect(try await library.matcher.resolve([file])[0].fileID == id)
    }
}

@Test func movedFileOnANetworkVolumeRelinksByContentHash() async throws {
    try await withLibrary { library in
        let original = observedFile(root: library.rootN, volume: library.network, path: "DCIM/A003.MOV")
        let key = contentKey(0xA3)
        let id = try #require(try await library.matcher.resolve([original], withContentKeys: [key])[0].fileID)

        // Reconciliation found it gone while the volume was mounted.
        try await library.database.markFilesMissing([id])

        let relocated = observedFile(root: library.rootN, volume: library.network, path: "Sorted/A003.MOV")

        // First pass offers the filename+size guess so the caller can prioritise.
        let firstPass = try await library.matcher.resolve([relocated])[0]
        #expect(try #require(firstPass.contentHashCandidate) == id)

        // The digest is what actually decides.
        let resolution = try await library.matcher.resolve([relocated], withContentKeys: [key])[0]
        #expect(resolution.fileID == id)
        #expect(resolution.movedFrom?.relativePath == "DCIM/A003.MOV")
    }
}

@Test func identicalCopyInAnotherFolderStaysADistinctFile() async throws {
    try await withLibrary { library in
        // The conservatism that makes tier 3 safe. A card copied twice, or a
        // duplicated Selects folder, produces byte-identical files that hash the
        // same. Treating the second as a move would rewrite the first row's
        // location and make the first copy silently disappear along with its
        // ratings.
        let originalKey = contentKey(0xC0)
        let original = observedFile(root: library.rootN, volume: library.network, path: "DCIM/A004.MOV")
        let originalID = try #require(
            try await library.matcher.resolve([original], withContentKeys: [originalKey])[0].fileID
        )

        // The original is still present — nothing marked it missing.
        let copy = observedFile(root: library.rootN, volume: library.network, path: "Backup/A004.MOV")
        let resolution = try await library.matcher.resolve([copy], withContentKeys: [originalKey])[0]

        #expect(resolution.isNew)
        let copyID = try #require(resolution.fileID)
        #expect(copyID != originalID)

        // And crucially, the original still points where it always did.
        let missing = try await library.database.missingFileIDs()
        #expect(missing.isEmpty)
    }
}

@Test func copyToASecondVolumeIsANewFile() async throws {
    try await withLibrary { library in
        let original = observedFile(root: library.rootA, volume: library.local, path: "IMG_0008.CR3", inode: 18)
        let id = try #require(try await library.matcher.resolve([original])[0].fileID)

        // Same bytes, same name, different drive — and a different inode, since
        // inodes are only meaningful within a volume.
        let copy = observedFile(root: library.rootC, volume: library.secondLocal, path: "IMG_0008.CR3", inode: 18)
        let resolution = try await library.matcher.resolve([copy])[0]

        // The volume reports durable identifiers, so an unrecognised one really
        // does mean a new file and hashing it would be wasted I/O.
        #expect(resolution.isNew)
        #expect(resolution.fileID != id)
    }
}

@Test func digestsFromADifferentAlgorithmVersionNeverMatch() async throws {
    try await withLibrary { library in
        // The real upgrade path now that v2 exists: a row hashed under the old
        // recipe, re-encountered after the recipe changed. Identical digest
        // bytes under two algorithms must not be read as the same file — a
        // version mismatch means "recompute", never "match".
        let file = observedFile(root: library.rootN, volume: library.network, path: "DCIM/A005.MOV")
        let legacy = contentKey(0xA5, algorithm: .sampled64KiBv1)
        let id = try #require(try await library.matcher.resolve([file], withContentKeys: [legacy])[0].fileID)
        try await library.database.markFilesMissing([id])

        let current = contentKey(0xA5, algorithm: .sampledHeadTailV2)
        let relocated = observedFile(root: library.rootN, volume: library.network, path: "Elsewhere/A005.MOV")
        let resolution = try await library.matcher.resolve([relocated], withContentKeys: [current])[0]
        #expect(resolution.isNew)
        #expect(resolution.fileID != id)
    }
}

@Test func aDigestRecomputedUnderTheSameVersionStillMatches() async throws {
    try await withLibrary { library in
        // The control for the test above: the guard must reject version
        // mismatches without also breaking ordinary relinking.
        let file = observedFile(root: library.rootN, volume: library.network, path: "DCIM/A007.MOV")
        let key = contentKey(0xA7)
        let id = try #require(try await library.matcher.resolve([file], withContentKeys: [key])[0].fileID)
        try await library.database.markFilesMissing([id])

        let relocated = observedFile(root: library.rootN, volume: library.network, path: "Elsewhere/A007.MOV")
        #expect(try await library.matcher.resolve([relocated], withContentKeys: [key])[0].fileID == id)
    }
}

// MARK: - Contract enforcement

@Test func mismatchedContentKeyCountThrowsRatherThanTrapping() async throws {
    try await withLibrary { library in
        let files = [
            observedFile(root: library.rootN, volume: library.network, path: "A.MOV"),
            observedFile(root: library.rootN, volume: library.network, path: "B.MOV"),
        ]
        await #expect(throws: IdentityMatcherError.self) {
            _ = try await library.matcher.resolve(files, withContentKeys: [contentKey(1)])
        }
    }
}

@Test func unregisteredVolumeIsNamedRatherThanFailingAsAConstraint() async throws {
    try await withLibrary { library in
        let stray = observedFile(
            root: library.rootA,
            volume: VolumeID(rawValue: "never-registered"),
            path: "IMG_0009.CR3",
            inode: 19
        )
        await #expect(throws: IdentityMatcherError.self) {
            _ = try await library.matcher.resolve([stray])
        }
    }
}

@Test func aBatchResolvesInOrderAndIndependently() async throws {
    try await withLibrary { library in
        let known = observedFile(root: library.rootA, volume: library.local, path: "IMG_0010.CR3", inode: 20)
        _ = try await library.matcher.resolve([known])

        let batch = [
            known,
            observedFile(root: library.rootA, volume: library.local, path: "IMG_0011.CR3", inode: 21),
            observedFile(root: library.rootN, volume: library.network, path: "DCIM/A006.MOV"),
        ]
        let resolutions = try await library.matcher.resolve(batch)

        #expect(resolutions.count == 3)
        #expect(resolutions[0].isExisting)
        #expect(resolutions[1].isNew)
        #expect(resolutions[2].contentHashCandidate != nil)
    }
}

// MARK: - Tier 3: claiming a row rather than duplicating it

@Test func aPresentRowIsNeverClaimedWithoutPermission() async throws {
    try await withLibrary { library in
        // The offline guarantee, stated where it is enforced. A row nobody has
        // established is gone stays where it is, whatever hashes the same —
        // an unplugged NAS answers "not there" to every question, and the
        // caller is the only party that can tell that apart from a file having
        // moved. Absent that judgement, tier 3 adds rather than claims.
        let key = contentKey(0xD1)
        let original = observedFile(root: library.rootN, volume: library.network, path: "DCIM/C0007.MP4")
        let originalID = try #require(
            try await library.matcher.resolve([original], withContentKeys: [key])[0].fileID
        )

        let elsewhere = observedFile(root: library.rootN, volume: library.network, path: "Local/C0007.MP4")
        let resolution = try await library.matcher.resolve(
            [elsewhere], withContentKeys: [key], relinkable: []
        )[0]

        #expect(resolution.isNew)
        #expect(resolution.fileID != originalID)
    }
}

@Test func aRowTheCallerKnowsHasMovedIsClaimedRatherThanDuplicated() async throws {
    try await withLibrary { library in
        // The same shape, with the one thing that changes the answer: the
        // caller has been to the old location and found it empty. On a volume
        // reporting no persistent identifiers this is the only route a moved
        // shoot has back to its own ratings and capture dates.
        let key = contentKey(0xD2)
        let original = observedFile(root: library.rootN, volume: library.network, path: "Card/C0008.MP4")
        let originalID = try #require(
            try await library.matcher.resolve([original], withContentKeys: [key])[0].fileID
        )

        let moved = observedFile(root: library.rootN, volume: library.network, path: "Trip/C0008.MP4")
        let resolution = try await library.matcher.resolve(
            [moved], withContentKeys: [key], relinkable: [originalID]
        )[0]

        guard case let .moved(id, previousRootID, previousRelativePath) = resolution else {
            Issue.record("expected a move, got \(resolution)")
            return
        }
        #expect(id == originalID)
        #expect(previousRootID == library.rootN)
        #expect(previousRelativePath == "Card/C0008.MP4")
    }
}

@Test func permissionForOneRowDoesNotLetAnotherBeClaimed() async throws {
    try await withLibrary { library in
        // Permission is per row, and the row it names is not the only one that
        // hashes this way. A stale permission must not become a licence to
        // merge whichever copy happens to sort first.
        let key = contentKey(0xD3)
        let present = observedFile(root: library.rootN, volume: library.network, path: "Keep/C0009.MP4")
        let presentID = try #require(
            try await library.matcher.resolve([present], withContentKeys: [key])[0].fileID
        )

        let unrelated = FileID()
        let arrival = observedFile(root: library.rootN, volume: library.network, path: "New/C0009.MP4")
        let resolution = try await library.matcher.resolve(
            [arrival], withContentKeys: [key], relinkable: [unrelated]
        )[0]

        #expect(resolution.isNew)
        #expect(resolution.fileID != presentID)
    }
}
