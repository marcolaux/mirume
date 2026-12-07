import Foundation
import MirumeCore
import Testing
@testable import MirumeDB

private func card(_ id: String = "card-a", at path: String = "/Volumes/LUMIX") -> VolumeTraits {
    VolumeTraits(
        id: VolumeID(rawValue: id),
        mountPoint: URL(filePath: path, directoryHint: .isDirectory),
        isLocal: true,
        supportsPersistentIDs: true
    )
}

private func source(_ id: RootID, in library: TestLibrary) async throws -> LibrarySource {
    try #require(try await library.database.sources().first { $0.id == id })
}

@Test func aVolumeTheLibraryHasNeverSeenIsNotRecorded() async throws {
    try await withLibrary { library in
        try await library.database.noteCardMounted(card())
        #expect(try await library.database.cardMountPoints().isEmpty)
    }
}

@Test func anOrdinaryVolumeIsNotACard() async throws {
    try await withLibrary { library in
        let root = try await source(library.rootC, in: library)
        #expect(!root.volume.isCard)
        #expect(!root.isCard)
    }
}

@Test func aWholeCardIsACardAndAFolderOnItIsNot() async throws {
    try await withLibrary { library in
        let traits = card()
        try await library.database.registerVolume(traits, name: "LUMIX")
        let whole = try await library.database.registerRoot(volumeID: traits.id, path: "/Volumes/LUMIX")
        let folder = try await library.database.registerRoot(volumeID: traits.id, path: "/Volumes/LUMIX/DCIM")
        try await library.database.noteCardMounted(traits)

        #expect(try await source(whole, in: library).isCard)
        let inner = try await source(folder, in: library)
        #expect(!inner.isCard)
        // The sidecar gate works on the volume, so the folder is covered too.
        #expect(inner.volume.isCard)
        #expect(try await library.database.cardMountPoints() == ["/Volumes/LUMIX"])
    }
}

@Test func aRescanLeavesACardMarked() async throws {
    try await withLibrary { library in
        let traits = card()
        try await library.database.registerVolume(traits, name: "LUMIX")
        try await library.database.noteCardMounted(traits)
        // What every scan does on the way in.
        try await library.database.registerVolume(traits, name: "LUMIX")
        #expect(try await library.database.cardMountPoints() == ["/Volumes/LUMIX"])
    }
}

@Test func aCardBackAtAnotherPathTakesItsRootsAndFilesAlong() async throws {
    try await withLibrary { library in
        let traits = card()
        try await library.database.registerVolume(traits, name: "LUMIX")
        let whole = try await library.database.registerRoot(volumeID: traits.id, path: "/Volumes/LUMIX")
        let folder = try await library.database.registerRoot(volumeID: traits.id, path: "/Volumes/LUMIX/DCIM")
        try await library.database.noteCardMounted(traits)

        let file = observedFile(root: whole, volume: traits.id, path: "DCIM/100/P1000001.RW2", inode: 7)
        let fileID = try #require(try await library.matcher.resolve([file])[0].fileID)

        try await library.database.noteCardMounted(card(at: "/Volumes/LUMIX 1"))

        let moved = try await source(whole, in: library)
        #expect(moved.url.path(percentEncoded: false).hasPrefix("/Volumes/LUMIX 1"))
        #expect(moved.isCard)
        #expect(try await source(folder, in: library).url.path(percentEncoded: false)
            .hasPrefix("/Volumes/LUMIX 1/DCIM"))
        // Same root and relative path, so tier 1 still finds the same file.
        #expect(try await library.matcher.resolve([file])[0].fileID == fileID)
        #expect(try await library.database.rootID(forPath: "/Volumes/LUMIX 1", volumeID: traits.id) == whole)
    }
}

@Test func aSecondCardTakingThePathMovesTheFirstOutOfIt() async throws {
    try await withLibrary { library in
        let first = card("card-a")
        try await library.database.registerVolume(first, name: "LUMIX")
        let a = try await library.database.registerRoot(volumeID: first.id, path: "/Volumes/LUMIX")
        try await library.database.noteCardMounted(first)

        // Never opened, so the library knows nothing of it, and still it must
        // not be readable through the first card's rows.
        try await library.database.noteCardMounted(card("card-b"))
        let displaced = try await source(a, in: library)
        #expect(!displaced.url.path(percentEncoded: false).hasPrefix("/Volumes/LUMIX"))
        #expect(displaced.isCard)

        try await library.database.noteCardMounted(first)
        let back = try await source(a, in: library)
        #expect(back.url.path(percentEncoded: false).hasPrefix("/Volumes/LUMIX"))
        #expect(back.isCard)
    }
}

@Test func anotherCardWithTheSameNameIsItsOwnSource() async throws {
    try await withLibrary { library in
        let first = card("card-a")
        let second = card("card-b")
        try await library.database.registerVolume(first, name: "LUMIX")
        let a = try await library.database.registerRoot(volumeID: first.id, path: "/Volumes/LUMIX")
        try await library.database.registerVolume(second, name: "LUMIX")
        let b = try await library.database.registerRoot(volumeID: second.id, path: "/Volumes/LUMIX")
        #expect(a != b)
    }
}
