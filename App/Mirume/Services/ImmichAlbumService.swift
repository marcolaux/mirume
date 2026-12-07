import Foundation
import MirumeCoordinator
import MirumeCore
import MirumeDB
import Observation

/// The state the grid's album context menu is built from, handed down as a
/// value so the AppKit menu never reads observable services while it is open.
///
/// Two kinds of album in one snapshot: the library's own, which need no
/// account and own the unqualified menu titles, and the server's, whose
/// items carry the Immich qualifier — the overlay is the one that has to
/// say it is an overlay.
struct GridAlbumCommands: Equatable {
    struct Album: Equatable {
        var id: String
        var name: String
    }

    struct LocalAlbum: Equatable {
        var id: AlbumID
        var name: String
    }

    /// An account exists — enough for the Immich group, which needs nothing
    /// else.
    var hasAccount = false
    /// Albums the account can change: its own, and ones shared with it as an
    /// editor. The server enforces the real rules; this only keeps items that
    /// cannot work out of the menu.
    var writable: [Album] = []
    /// The one Immich album whose scope is on screen, when exactly one is
    /// selected — worth a direct "Remove from …" instead of a submenu.
    var scoped: Album?
    /// The library's own albums — every one; there is no permission model to
    /// filter them by, only the database's refusal of a bad name.
    var localAlbums: [LocalAlbum] = []
    /// The one local album whose scope is on screen, when exactly one is
    /// selected.
    var scopedLocal: LocalAlbum?
    /// `Move to Bin` is offered: the server has trash enabled and the
    /// selection owns at least one asset there. Absent when false — a command
    /// that cannot work is not shown greyed, the same rule as a viewer's
    /// album row.
    var canMoveToBin = false
    /// The bin's own scope is on screen, and the offer turns around: Restore
    /// instead of Move to Bin — the inverse is the useful command inside the
    /// bin, and moving what is already there is no offer at all.
    var inBinScope = false
}

/// Immich album management: the commands the grid and the sidebar issue, and
/// the one-line result banner that answers each one.
///
/// On whenever an account is configured — no settings switch, because unlike
/// publishing nothing happens here the user did not ask for. Every write is an
/// explicit command, and a key without the permission for it gets the server's
/// refusal in the banner, worded, rather than a feature that never appears.
@MainActor
@Observable
final class ImmichAlbumService {
    /// The answer to one command: what happened, plus the per-photo
    /// exceptions when there were any.
    struct Banner: Equatable {
        var title: String
        var detail: String?
        var isError = false
    }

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

    func add(_ selection: [AssetID], toAlbum album: ImmichAlbumRecord) async {
        guard let outcome = await run({ await $0.add(selection, toAlbum: album.id) }) else { return }
        finish(outcome, title: outcome.succeeded > 0
            ? String(localized: "Added \(outcome.succeeded) to “\(album.name)”")
            : String(localized: "Nothing added to “\(album.name)”"),
            accounting: Self.accounting(outcome, added: true))
    }

    func remove(_ selection: [AssetID], fromAlbum album: ImmichAlbumRecord) async {
        guard let outcome = await run({ await $0.remove(selection, fromAlbum: album.id) }) else { return }
        finish(outcome, title: outcome.succeeded > 0
            ? String(localized: "Removed \(outcome.succeeded) from “\(album.name)”")
            : String(localized: "Nothing removed from “\(album.name)”"),
            accounting: Self.accounting(outcome, added: false))
    }

    func createAlbum(name: String, containing selection: [AssetID]) async {
        guard let outcome = await run({ await $0.createAlbum(name: name, adding: selection) }) else { return }
        // `succeeded` counts the album itself; the accounting is about photos.
        var photos = outcome
        photos.succeeded = max(0, outcome.succeeded - 1)
        finish(outcome, title: String(localized: "Album “\(outcome.albumName ?? name)” created"),
            accounting: Self.accounting(photos, added: true, addedCount: photos.succeeded))
    }

    func renameAlbum(_ album: ImmichAlbumRecord, to name: String) async {
        guard let outcome = await run({ await $0.renameAlbum(id: album.id, to: name) }) else { return }
        finish(outcome, title: String(localized: "Renamed “\(album.name)” to “\(name)”"))
    }

    func deleteAlbum(_ album: ImmichAlbumRecord) async {
        guard let outcome = await run({ await $0.deleteAlbum(id: album.id) }) else { return }
        finish(outcome, title: String(localized: "Album “\(album.name)” deleted"))
    }

    func dismissBanner() {
        dismissTask?.cancel()
        banner = nil
    }

    // MARK: - Running one

    /// One command at a time: they are explicit and rare, and a second racing
    /// the first's mirror convergence would re-read the albums for nothing.
    private func run(
        _ command: (ImmichAlbumWriter) async -> ImmichAlbumWriter.Outcome
    ) async -> ImmichAlbumWriter.Outcome? {
        guard !isWorking else { return nil }
        let writer: ImmichAlbumWriter
        do {
            guard let account = immich.account else { throw ImmichServiceError.noAccount }
            writer = ImmichAlbumWriter(
                library: library,
                client: try immich.clientForPublishing(),
                accountID: account.id,
                // An albums-only delta: the write bumped exactly what the
                // changed-album check compares, so this converges without
                // moving the asset cursor. Failures are the next periodic
                // sync's; the banner does not wait on them.
                syncAlbums: { [immich] in await immich.syncAlbumsNow() })
        } catch {
            banner = Banner(title: error.localizedDescription, isError: true)
            return nil
        }
        isWorking = true
        let outcome = await command(writer)
        isWorking = false
        return outcome
    }

    private func finish(
        _ outcome: ImmichAlbumWriter.Outcome, title: String, accounting: String? = nil
    ) {
        if let failure = outcome.error {
            show(Banner(title: Self.describe(failure), isError: true))
        } else {
            show(Banner(title: title, detail: accounting))
        }
    }

    /// A success goes away on its own; an error stays until dismissed — it is
    /// what the user has to read to know whether to run the command again.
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

    // MARK: - Wording

    /// The per-photo exceptions to a command, the nonzero ones only, joined
    /// by middots. `added` turns "already" the way round this command needs:
    /// the server says duplicate or not-there, and the user did the opposite.
    private static func accounting(
        _ outcome: ImmichAlbumWriter.Outcome, added: Bool, addedCount: Int = 0
    ) -> String? {
        var parts: [String] = []
        if addedCount > 0 { parts.append(String(localized: "\(addedCount) added")) }
        if outcome.already > 0 {
            parts.append(added
                ? String(localized: "\(outcome.already) already in it")
                : String(localized: "\(outcome.already) were not in it"))
        }
        if outcome.noPermission > 0 {
            parts.append(added
                ? String(localized: "\(outcome.noPermission) the key may not add")
                : String(localized: "\(outcome.noPermission) the key may not remove"))
        }
        if outcome.skipped > 0 {
            parts.append(String(localized: "\(outcome.skipped) not on the server"))
        }
        if outcome.failed > 0 {
            parts.append(String(localized: "\(outcome.failed) failed"))
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    private static func describe(_ failure: ImmichAlbumWriter.Failure) -> String {
        switch failure {
        case .unauthorized: return String(localized: "The API key was rejected.")
        case .forbidden: return String(localized: "The API key lacks a permission this needs.")
        case .notFound: return String(localized: "The server does not know this album any more.")
        case .server(let body): return String(localized: "The server answered: \(body)")
        case .other(let text): return text
        }
    }
}