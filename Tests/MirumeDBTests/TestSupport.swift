import Foundation
import MirumeCore
@testable import MirumeDB

/// A library on a throwaway temporary directory, with two volumes and two roots
/// already registered.
///
/// The two volumes differ in the one way that changes the matcher's behaviour:
/// `local` reports durable identifiers, `network` reports none — which is the
/// SMB case, and the reason tier 3 exists at all.
struct TestLibrary {
    let database: LibraryDatabase
    let matcher: FileIdentityMatcher
    let local: VolumeID
    let network: VolumeID
    let secondLocal: VolumeID
    let rootA: RootID
    let rootB: RootID
    /// A root on `secondLocal`, for copy-to-another-drive scenarios.
    let rootC: RootID
    /// A root on `network`.
    let rootN: RootID
}

func withLibrary(
    now: @escaping @Sendable () -> Date = { Date(timeIntervalSince1970: 1_700_000_000) },
    _ body: (TestLibrary) async throws -> Void
) async throws {
    let directory = FileManager.default.temporaryDirectory
        .appending(path: "mirume-db-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
    defer { try? FileManager.default.removeItem(at: directory) }

    let database = try LibraryDatabase(location: DatabaseLocation(directory: directory), now: now)

    let local = VolumeTraits(
        id: VolumeID(rawValue: "volume-local"),
        mountPoint: URL(filePath: "/"),
        isLocal: true,
        supportsPersistentIDs: true
    )
    let secondLocal = VolumeTraits(
        id: VolumeID(rawValue: "volume-local-2"),
        mountPoint: URL(filePath: "/Volumes/Backup"),
        isLocal: true,
        supportsPersistentIDs: true
    )
    // The SMB case: mounted, usable, and structurally unable to tell us which
    // file is which across sessions.
    let network = VolumeTraits(
        id: VolumeID(mountPoint: URL(filePath: "/Volumes/NAS")),
        mountPoint: URL(filePath: "/Volumes/NAS"),
        isLocal: false,
        supportsPersistentIDs: false
    )

    try await database.registerVolume(local, name: "Macintosh HD")
    try await database.registerVolume(secondLocal, name: "Backup")
    try await database.registerVolume(network, name: "NAS")

    let rootA = try await database.registerRoot(volumeID: local.id, path: "/Users/example/Trip/CamA")
    let rootB = try await database.registerRoot(volumeID: local.id, path: "/Users/example/Trip/CamB")
    let rootC = try await database.registerRoot(volumeID: secondLocal.id, path: "/Volumes/Backup/Trip")
    let rootN = try await database.registerRoot(volumeID: network.id, path: "/Volumes/NAS/Shoots/Trip")

    try await body(
        TestLibrary(
            database: database,
            matcher: FileIdentityMatcher(database: database, now: now),
            local: local.id,
            network: network.id,
            secondLocal: secondLocal.id,
            rootA: rootA,
            rootB: rootB,
            rootC: rootC,
            rootN: rootN
        )
    )
}

/// The date cameras write at capture, and the thing the grid sorts on.
let referenceModificationDate = Date(timeIntervalSince1970: 1_699_000_000)

func observedFile(
    root: RootID,
    volume: VolumeID,
    path: String,
    size: Int64 = 24_000_000,
    modified: Date = referenceModificationDate,
    inode: UInt64? = nil,
    documentID: UInt64? = nil,
    generationID: Data? = nil
) -> ObservedFile {
    let filename = (path as NSString).lastPathComponent
    let ext = (filename as NSString).pathExtension
    return ObservedFile(
        rootID: root,
        relativePath: path,
        filename: filename,
        fileExtension: ext,
        kind: MediaClassifier.kind(forExtension: ext),
        volumeID: volume,
        size: size,
        modificationDate: modified,
        creationDate: modified,
        inode: inode,
        documentID: documentID,
        generationID: generationID
    )
}

func contentKey(_ seed: UInt8, algorithm: ContentKey.Algorithm = .sampledHeadTailV2) -> ContentKey {
    ContentKey(algorithm: algorithm, digest: Data(repeating: seed, count: 32))
}

extension FileResolution {
    /// The identity this resolution settled on, if it settled on one.
    var fileID: FileID? {
        switch self {
        case let .existing(id), let .changed(id), let .new(id):
            return id
        case let .moved(id, _, _):
            return id
        case .needsContentHash:
            return nil
        }
    }

    var isNew: Bool { if case .new = self { return true } else { return false } }
    var isExisting: Bool { if case .existing = self { return true } else { return false } }
    var isChanged: Bool { if case .changed = self { return true } else { return false } }

    var movedFrom: (rootID: RootID, relativePath: String)? {
        if case let .moved(_, rootID, relativePath) = self { return (rootID, relativePath) }
        return nil
    }

    var contentHashCandidate: FileID?? {
        if case let .needsContentHash(candidate) = self { return .some(candidate) }
        return nil
    }
}
