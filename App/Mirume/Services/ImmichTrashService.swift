import Foundation
import MirumeCore
import MirumeDB
import MirumeImmich
import Observation

/// The bin commands: move the selection to the Immich bin, and restore it —
/// the only delete this app performs on the server, and its explicit inverse.
///
/// Both are server commands, not local ones: the photos are Immich's, and the
/// mirror only writes through what the server already answered (PLAN.md, the
/// bin). The originals on disk are untouched either way — a trash is a
/// soft-delete in the server's database, and that is the whole reason the
/// command exists at all. Nothing here ever sends the permanent delete: the
/// client has no `force` to send, and no code path calls one.
@MainActor
@Observable
final class ImmichTrashService {
    /// The same shape as the album commands' answer, shown in the same slot.
    typealias Banner = ImmichAlbumService.Banner

    private(set) var isWorking = false
    private(set) var banner: Banner?

    private let library: LibraryDatabase
    private let immich: ImmichService
    private var dismissTask: Task<Void, Never>?

    init(library: LibraryDatabase, immich: ImmichService) {
        self.library = library
        self.immich = immich
    }

    // MARK: - Commands

    func moveToBin(_ selection: [AssetID]) async {
        guard let account = immich.account else {
            noAccount()
            return
        }
        guard let (assetIDs, skipped) = await resolveOwn(selection, account: account) else { return }
        guard !assetIDs.isEmpty else {
            show(Banner(
                title: String(localized: "Nothing moved to the bin"),
                detail: skipped > 0
                    ? String(localized: "\(skipped) not on the server or not yours") : nil
            ))
            return
        }
        do {
            let client = try immich.clientForPublishing()
            isWorking = true
            try await client.trashAssets(assetIDs)
            // Write-through: the rows this command is about converge now, so
            // the bin's count and scope answer immediately instead of at the
            // next sync. The periodic delta is the safety net — whatever it
            // disagrees with, it wins.
            _ = try await library.setImmichAssetsTrashed(
                assetIDs, accountID: account.id, trashed: true)
            await immich.refreshTrashFacts()
            show(Banner(
                title: String(localized: "Moved \(assetIDs.count) to the Immich bin"),
                detail: skipped > 0
                    ? String(localized: "\(skipped) not on the server or not yours") : nil
            ))
        } catch {
            show(Banner(title: Self.describe(error), isError: true))
        }
        isWorking = false
    }

    /// The inverse, offered in the bin's own scope. No confirmation: taking
    /// something out of the bin hides nothing and deletes nothing.
    func restore(_ selection: [AssetID]) async {
        guard let account = immich.account else {
            noAccount()
            return
        }
        guard let (assetIDs, skipped) = await resolveOwn(selection, account: account) else { return }
        guard !assetIDs.isEmpty else {
            show(Banner(
                title: String(localized: "Nothing restored from the bin"),
                detail: skipped > 0
                    ? String(localized: "\(skipped) not on the server or not yours") : nil
            ))
            return
        }
        do {
            let client = try immich.clientForPublishing()
            isWorking = true
            _ = try await client.restoreAssets(assetIDs)
            _ = try await library.setImmichAssetsTrashed(
                assetIDs, accountID: account.id, trashed: false)
            await immich.refreshTrashFacts()
            show(Banner(
                title: String(localized: "Restored \(assetIDs.count) from the Immich bin"),
                detail: skipped > 0
                    ? String(localized: "\(skipped) not on the server or not yours") : nil
            ))
        } catch {
            show(Banner(title: Self.describe(error), isError: true))
        }
        isWorking = false
    }

    func dismissBanner() {
        dismissTask?.cancel()
        banner = nil
    }

    // MARK: - Running one

    private func noAccount() {
        show(Banner(title: ImmichServiceError.noAccount.localizedDescription, isError: true))
    }

    /// Which of the selection the account owns on the server, as the asset ids
    /// the two commands need. Trash and restore are per-owner in Immich — a
    /// shared album's photos are someone else's to delete — and the server's
    /// 204-or-400 answer names nobody, so the client side has to resolve who
    /// is even eligible before anything is sent.
    private func resolveOwn(
        _ selection: [AssetID], account: ImmichAccountRecord
    ) async -> (assetIDs: [String], skipped: Int)? {
        do {
            // Copies share the original's asset: one file on the server, so
            // the selection's set of files is what maps.
            let fileIDs = Array(Set(selection.map(\.fileID)))
            let byFile = try await library.immichOwnAssetIDs(
                for: fileIDs, accountID: account.id, userID: account.userID)
            return (Array(Set(byFile.values)), fileIDs.count - byFile.count)
        } catch {
            show(Banner(title: Self.describe(error), isError: true))
            return nil
        }
    }

    /// A success goes away on its own; an error stays until dismissed.
    private func show(_ result: Banner) {
        banner = result
        dismissTask?.cancel()
        guard !result.isError else { return }
        dismissTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(6))
            guard !Task.isCancelled else { return }
            self?.banner = nil
        }
    }

    private static func describe(_ error: Error) -> String {
        switch error {
        case ImmichError.unauthorized: return String(localized: "The API key was rejected.")
        case ImmichError.forbidden:
            return String(localized: "The API key lacks a permission this needs.")
        case ImmichError.notFound:
            return String(localized: "The server does not know this asset any more.")
        case ImmichError.server(_, let body): return String(localized: "The server answered: \(body)")
        case let error: return error.localizedDescription
        }
    }
}