import Foundation
import MirumeCore
import MirumeDB
import MirumeImmich

/// Copies what an Immich account knows into `library.sqlite`.
///
/// The mirror is what lets everything downstream stay local: Pass B asks it
/// instead of the file, the sidebar lists albums from it, and an offline
/// server costs nothing but a stale sync time. Writes go through
/// `LibraryDatabase` only — this is still a viewer, and the server is only
/// ever read.
public actor ImmichMirror {
    public struct Report: Sendable, Hashable {
        public var assetsSeen = 0
        public var albums = 0
        public var albumsRefreshed = 0
        public var filesLinked = 0
        public var usedLegacySearch = false
        public var wasInitialSync = false
    }

    public enum Phase: Sendable, Hashable {
        case assets(seen: Int)
        case albums
        case linking
    }

    private let library: LibraryDatabase
    private let client: ImmichClient
    private let accountID: String
    private let now: @Sendable () -> Date

    /// A delta re-reads this much before the newest `updatedAt` it stored, so
    /// a write that landed in the same second as the last page is not lost to
    /// an inclusive/exclusive disagreement between the two search shapes.
    static let deltaOverlap: TimeInterval = 60

    public init(
        library: LibraryDatabase,
        client: ImmichClient,
        accountID: String,
        now: @Sendable @escaping () -> Date = { Date() }
    ) {
        self.library = library
        self.client = client
        self.accountID = accountID
        self.now = now
    }

    /// One pass: assets since the last one (or everything, the first time),
    /// then albums, then the join to scanned files.
    @discardableResult
    public func sync(progress: (@Sendable (Phase) -> Void)? = nil) async throws -> Report {
        guard var account = try await library.immichAccounts().first(where: { $0.id == accountID }) else {
            throw ImmichMirrorError.unknownAccount(accountID)
        }
        let mappings = try await library.immichPathMappings(accountID: accountID)
        let mapper = ImmichPathMapper(mappings: mappings.map { ($0.serverPrefix, $0.localPrefix) })

        var report = Report()
        report.wasInitialSync = account.lastAssetUpdatedAt == nil
        let started = now()

        // Assets. Trashed ones are fetched on purpose: a delta has to see an
        // asset *become* trashed to drop it from albums.
        var query = ImmichAssetQuery(
            updatedAtGTE: account.lastAssetUpdatedAt.map { $0.addingTimeInterval(-Self.deltaOverlap) },
            includeTrashed: true,
            withExif: true,
            size: 1000
        )
        var newestUpdate = account.lastAssetUpdatedAt
        repeat {
            try Task.checkCancellation()
            let page = try await client.searchAssets(query)
            let records = page.items.map { Self.record(from: $0, accountID: accountID, mapper: mapper) }
            try await library.upsertImmichAssets(records)
            for item in page.items where newestUpdate.map({ item.updatedAt > $0 }) ?? true {
                newestUpdate = item.updatedAt
            }
            report.assetsSeen += page.items.count
            progress?(.assets(seen: report.assetsSeen))
            query.cursor = page.nextCursor
        } while query.cursor != nil
        report.usedLegacySearch = await client.usesLegacySearch

        progress?(.albums)
        let albums = try await refreshAlbums(
            userID: account.userID, wasInitialSync: report.wasInitialSync, mapper: mapper)
        report.albums = albums.count
        report.albumsRefreshed = albums.refreshed

        progress?(.linking)
        report.filesLinked = try await library.linkImmichAssets()

        account.lastSyncAt = started
        account.lastAssetUpdatedAt = newestUpdate ?? started
        try await library.upsertImmichAccount(account)
        return report
    }

    /// The albums pass on its own. A full `sync()` runs it after the assets;
    /// album writes run it through `ImmichAlbumWriter` so a write converges
    /// the mirror — the album's `updatedAt` and count moved, which is all the
    /// changed-album check needs — without touching the asset cursor or the
    /// account's sync stamps.
    public func syncAlbums() async throws {
        guard let account = try await library.immichAccounts().first(where: { $0.id == accountID }) else {
            throw ImmichMirrorError.unknownAccount(accountID)
        }
        let mappings = try await library.immichPathMappings(accountID: accountID)
        let mapper = ImmichPathMapper(mappings: mappings.map { ($0.serverPrefix, $0.localPrefix) })
        _ = try await refreshAlbums(userID: account.userID, wasInitialSync: false, mapper: mapper)
    }

    /// Albums. Membership is re-read only for albums that look changed —
    /// the list call is already a server-side thumbnail refresh, and the
    /// membership search is one request per 1000 members on top of it.
    ///
    /// The album rows are upserted before the loop: `immich_album_asset` has
    /// a foreign key on them, and the one call is also the removal sweep for
    /// albums the server no longer lists. Upserting *is* what advances the
    /// timestamps the skip compares, so a pass that dies after the upsert but
    /// before a membership read would once have left that album "current"
    /// with stale members forever. The stored member count is the second half
    /// of the guard: an album whose membership disagrees with the server's
    /// count is re-read however unchanged it looks, so a read that came back
    /// empty cannot freeze itself in place either.
    private func refreshAlbums(
        userID: String,
        wasInitialSync: Bool,
        mapper: ImmichPathMapper
    ) async throws -> (count: Int, refreshed: Int) {
        var refreshed = 0
        let known = Dictionary(
            uniqueKeysWithValues: try await library.immichAlbums(accountID: accountID).map { ($0.id, $0) }
        )
        let memberCounts = try await library.immichAlbumMemberCounts(accountID: accountID)
        let listed = try await client.albums()
        let albums = listed.map { Self.record(from: $0, accountID: accountID, userID: userID) }
        try await library.upsertImmichAlbums(albums, accountID: accountID)
        for album in albums {
            try Task.checkCancellation()
            // A sync from scratch re-reads every album: the assets of other
            // users in shared albums are mirrored from here, not from the
            // asset search, and an album unchanged since before they were
            // mirrored would otherwise never supply them.
            if !wasInitialSync,
               let previous = known[album.id],
               previous.updatedAt == album.updatedAt,
               previous.assetCount == album.assetCount,
               previous.lastModifiedAssetAt == album.lastModifiedAssetAt,
               memberCounts[album.id] == album.assetCount {
                continue
            }
            let members = try await client.albumAssets(album.id)
            // Other users' assets in an album shared with us. The asset search
            // returns only ours and our timeline partners', so this is where
            // the rest of what the user can see in Immich comes from.
            let foreign = members
                .filter { $0.ownerId != userID }
                .map { Self.record(from: $0, accountID: accountID, mapper: mapper) }
            try await library.upsertImmichAssets(foreign)
            try await library.replaceImmichAlbumMembership(albumID: album.id, assetIDs: members.map(\.id))
            refreshed += 1
        }
        return (albums.count, refreshed)
    }

    // MARK: - DTO → record

    static func record(from dto: ImmichAssetDTO, accountID: String, mapper: ImmichPathMapper) -> ImmichAssetRecord {
        let exif = dto.exifInfo
        return ImmichAssetRecord(
            assetID: dto.id,
            accountID: accountID,
            ownerID: dto.ownerId,
            libraryID: dto.libraryId,
            originalPath: dto.originalPath,
            localPath: mapper.localPath(forServerPath: dto.originalPath).map(ImmichPaths.normalize),
            checksum: Data(base64Encoded: dto.checksum),
            type: dto.type,
            isTrashed: dto.isTrashed,
            isFavorite: dto.isFavorite,
            visibility: dto.visibility,
            rating: exif?.rating,
            description: exif?.description,
            width: exif?.exifImageWidth ?? dto.width,
            height: exif?.exifImageHeight ?? dto.height,
            make: exif?.make,
            model: exif?.model,
            lensModel: exif?.lensModel,
            timeZone: exif?.timeZone,
            dateTimeOriginal: exif?.dateTimeOriginal,
            iso: exif?.iso,
            fNumber: exif?.fNumber,
            exposureTimeSeconds: exif?.exposureTimeSeconds,
            focalLengthMM: exif?.focalLength,
            durationMS: dto.durationMS,
            fileCreatedAt: dto.fileCreatedAt,
            fileModifiedAt: dto.fileModifiedAt,
            updatedAt: dto.updatedAt
        )
    }

    static func record(from dto: ImmichAlbumDTO, accountID: String, userID: String) -> ImmichAlbumRecord {
        // `albumUsers[0]` is the owner in every server version seen so far,
        // but the explicit owner fields win when present.
        let ownerID = dto.ownerId ?? dto.owner?.id ?? dto.albumUsers.first?.user.id ?? ""
        let ownerName = dto.owner?.name ?? dto.albumUsers.first?.user.name ?? ""
        let role: String
        if ownerID == userID {
            role = "owner"
        } else {
            role = dto.albumUsers.first { $0.user.id == userID }?.role ?? "viewer"
        }
        return ImmichAlbumRecord(
            id: dto.id,
            accountID: accountID,
            name: dto.albumName,
            ownerUserID: ownerID,
            ownerName: ownerName,
            role: role,
            isShared: dto.shared || ownerID != userID,
            assetCount: dto.assetCount,
            updatedAt: dto.updatedAt,
            lastModifiedAssetAt: dto.lastModifiedAssetTimestamp
        )
    }
}

public enum ImmichMirrorError: Error, Sendable, Equatable {
    case unknownAccount(String)
}
