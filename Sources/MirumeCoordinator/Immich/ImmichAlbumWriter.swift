import Foundation
import MirumeCore
import MirumeDB
import MirumeImmich

/// Runs the album commands — create, rename, delete, and adding or removing
/// the selected photos — against the server, then converges the mirror.
///
/// One-shot by design (unlike `ImmichEditPublisher`, which ticks): these are
/// explicit user commands, so nothing retries behind the user's back — a
/// failure lands in `outcome.error` and they can simply run the command again.
/// A 4xx is recorded, never retried, exactly like the publisher's.
///
/// Per-asset answers are data, not errors: a photo already in the album
/// counts as `already`, one the key may not put there as `noPermission`, and
/// a selected file Immich has never seen as `skipped`. None of them fails the
/// command — the result banner says all of it.
public actor ImmichAlbumWriter {

    /// The count-and-skip accounting of one command, for the result banner.
    public struct Outcome: Sendable, Equatable {
        /// The album's name after the command — created or renamed.
        public var albumName: String?
        /// Added, removed, or the album itself created/renamed/deleted.
        public var succeeded = 0
        /// Already a member (on add) or not one (on remove): nothing to do.
        public var already = 0
        /// The server said the key may not share that asset.
        public var noPermission = 0
        /// Selected files with no mirrored asset — reported, never fatal.
        public var skipped = 0
        /// Per-asset failures the server worded some other way.
        public var failed = 0
        public var error: Failure?

        public init(albumName: String? = nil) {
            self.albumName = albumName
        }
    }

    /// The failure a command ran into, for the app to word for the user.
    public enum Failure: Sendable, Equatable {
        case unauthorized
        case forbidden
        case notFound
        case server(String)
        case other(String)
    }

    /// Add and remove requests carry at most this many asset ids.
    static let chunkLimit = 500

    private let library: LibraryDatabase
    private let client: ImmichClient
    private let accountID: String
    /// Converges the mirror after a successful write — the mirror's own
    /// albums pass, so the sidebar's counts and the album scope's membership
    /// follow the server, never a local guess. Failures are its own.
    private let syncAlbums: @Sendable () async -> Void

    public init(
        library: LibraryDatabase,
        client: ImmichClient,
        accountID: String,
        syncAlbums: @escaping @Sendable () async -> Void
    ) {
        self.library = library
        self.client = client
        self.accountID = accountID
        self.syncAlbums = syncAlbums
    }

    public func createAlbum(name: String, adding selection: [AssetID] = []) async -> Outcome {
        var outcome = Outcome(albumName: name)
        do {
            let album = try await client.createAlbum(name: name)
            outcome.albumName = album.albumName
            outcome.succeeded = 1
            // Adds are folded into the same accounting; the album exists
            // whatever happens to them, so its convergence is not skipped.
            do {
                _ = try await perform(selection, albumID: album.id, into: &outcome) { assetIDs, albumID in
                    try await self.client.addAssets(assetIDs, toAlbum: albumID)
                }
            } catch {
                outcome.error = Self.failure(from: error)
            }
            await syncAlbums()
        } catch {
            outcome.error = Self.failure(from: error)
        }
        return outcome
    }

    public func renameAlbum(id: String, to name: String) async -> Outcome {
        var outcome = Outcome()
        do {
            outcome.albumName = try await client.renameAlbum(id: id, to: name).albumName
            outcome.succeeded = 1
            await syncAlbums()
        } catch {
            outcome.error = Self.failure(from: error)
        }
        return outcome
    }

    public func deleteAlbum(id: String) async -> Outcome {
        var outcome = Outcome()
        do {
            try await client.deleteAlbum(id: id)
            outcome.succeeded = 1
            await syncAlbums()
        } catch {
            outcome.error = Self.failure(from: error)
        }
        return outcome
    }

    public func add(_ selection: [AssetID], toAlbum id: String) async -> Outcome {
        var outcome = Outcome()
        do {
            let sent = try await perform(selection, albumID: id, into: &outcome, writing: { assetIDs, albumID in
                try await self.client.addAssets(assetIDs, toAlbum: albumID)
            })
            if sent { await syncAlbums() }
        } catch {
            outcome.error = Self.failure(from: error)
        }
        return outcome
    }

    public func remove(_ selection: [AssetID], fromAlbum id: String) async -> Outcome {
        var outcome = Outcome()
        do {
            let sent = try await perform(selection, albumID: id, into: &outcome, writing: { assetIDs, albumID in
                try await self.client.removeAssets(assetIDs, fromAlbum: albumID)
            })
            if sent { await syncAlbums() }
        } catch {
            outcome.error = Self.failure(from: error)
        }
        return outcome
    }

    // MARK: - Moving assets

    /// Resolves the selection and sends it, chunk by chunk. Returns whether
    /// anything was sent — the caller converges the mirror only then.
    @discardableResult
    private func perform(
        _ selection: [AssetID],
        albumID: String,
        into outcome: inout Outcome,
        writing: ([String], String) async throws -> [ImmichBulkAssetResultDTO]
    ) async throws -> Bool {
        let assetIDs = try await resolve(selection, into: &outcome)
        guard !assetIDs.isEmpty else { return false }
        for start in stride(from: 0, to: assetIDs.count, by: Self.chunkLimit) {
            let chunk = Array(assetIDs[start..<min(start + Self.chunkLimit, assetIDs.count)])
            let rows = try await writing(chunk, albumID)
            Self.fold(rows, into: &outcome)
        }
        return true
    }

    /// The server asset of each selected file. Virtual copies collapse into
    /// their file — membership is the file's, not a version's — and files
    /// Immich has never seen count as skipped.
    private func resolve(_ selection: [AssetID], into outcome: inout Outcome) async throws -> [String] {
        let fileIDs = Array(Set(selection.map(\.fileID)))
        let byFile = try await library.immichAssetIDs(for: fileIDs, accountID: accountID)
        outcome.skipped = fileIDs.count - byFile.count
        return Array(Set(byFile.values))
    }

    private static func fold(_ rows: [ImmichBulkAssetResultDTO], into outcome: inout Outcome) {
        for row in rows {
            if row.success {
                outcome.succeeded += 1
            } else {
                switch row.error {
                case "duplicate", "not_found": outcome.already += 1
                case "no_permission": outcome.noPermission += 1
                default: outcome.failed += 1
                }
            }
        }
    }

    private static func failure(from error: Error) -> Failure {
        switch error {
        case ImmichError.unauthorized: return .unauthorized
        case ImmichError.forbidden: return .forbidden
        case ImmichError.notFound: return .notFound
        case ImmichError.server(_, let body): return .server(String(body.prefix(160)))
        default: return .other("\(error)")
        }
    }
}