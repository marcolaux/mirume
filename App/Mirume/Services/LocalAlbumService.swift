import Foundation
import MirumeCore
import MirumeDB
import Observation

/// Local album management: the commands the grid and the sidebar issue
/// against the library's own albums, and the one-line banner that answers
/// each one.
///
/// The Immich service's shape, but none of its machinery: no server, no
/// permission model, no per-photo exceptions — a library album write is a
/// database write, and the only failure mode is the database refusing. Which
/// is also why this exists at all: an album should not need a server, and a
/// household with no Immich still gets to organize.
@MainActor
@Observable
final class LocalAlbumService {
    struct Banner: Equatable {
        var title: String
        var detail: String?
        var isError = false
    }

    private(set) var isWorking = false
    private(set) var banner: Banner?

    private let library: LibraryDatabase
    private var dismissTask: Task<Void, Never>?

    init(library: LibraryDatabase) {
        self.library = library
    }

    // MARK: - Commands

    /// File-level, like an Immich album: a selection's copies ride along into
    /// the scope, but membership is the file's — copies are versions, not
    /// things that can belong.
    func add(_ selection: [AssetID], toAlbum album: LibraryAlbum) async {
        let files = Set(selection.map(\.fileID))
        guard let added = await run({ try await library.addFiles(Array(files), toAlbum: album.id) }) else { return }
        banner = Banner(title: added > 0
            ? String(localized: "Added \(added) to “\(album.name)”")
            : String(localized: "Nothing added to “\(album.name)”"))
        scheduleDismiss()
    }

    func remove(_ selection: [AssetID], fromAlbum album: LibraryAlbum) async {
        let files = Set(selection.map(\.fileID))
        guard let removed = await run({ try await library.removeFiles(Array(files), fromAlbum: album.id) }) else { return }
        banner = Banner(title: removed > 0
            ? String(localized: "Removed \(removed) from “\(album.name)”")
            : String(localized: "Nothing removed from “\(album.name)”"))
        scheduleDismiss()
    }

    func createAlbum(name: String, parentID: AlbumGroupID? = nil, containing selection: [AssetID]) async {
        guard let album = await run({ try await library.createAlbum(name: name, parentID: parentID) }) else { return }
        let files = Set(selection.map(\.fileID))
        if !files.isEmpty {
            do { try await library.addFiles(Array(files), toAlbum: album.id) } catch {
                // The album exists — the command's substance succeeded; the
                // members were the convenience. Say so rather than failing the
                // whole thing.
                banner = Banner(
                    title: String(localized: "Album “\(album.name)” created"),
                    detail: String(localized: "The photos could not be added."),
                    isError: true)
                scheduleDismiss()
                return
            }
        }
        banner = Banner(title: String(localized: "Album “\(album.name)” created"))
        scheduleDismiss()
    }

    func renameAlbum(_ album: LibraryAlbum, to name: String) async {
        guard await run({ try await library.renameAlbum(album.id, to: name) }) != nil else { return }
        banner = Banner(title: String(localized: "Renamed “\(album.name)” to “\(name)”"))
        scheduleDismiss()
    }

    /// The container only: members and their files are untouched, and the
    /// sidebar's confirmation is where that is said before the button.
    func deleteAlbum(_ album: LibraryAlbum) async {
        guard await run({ try await library.deleteAlbum(album.id) }) != nil else { return }
        banner = Banner(title: String(localized: "Album “\(album.name)” deleted"))
        scheduleDismiss()
    }

    // MARK: - Smart Views & Album Groups

    func createSmartAlbum(name: String, predicate: SmartAlbumPredicate, parentID: AlbumGroupID? = nil) async {
        guard let smart = await run({ try await library.createSmartAlbum(name: name, predicate: predicate, parentID: parentID) }) else { return }
        banner = Banner(title: String(localized: "Smart View “\(smart.name)” created"))
        scheduleDismiss()
    }

    func updateSmartAlbum(_ id: SmartAlbumID, name: String, predicate: SmartAlbumPredicate, parentID: AlbumGroupID? = nil) async {
        guard await run({ try await library.updateSmartAlbum(id, name: name, predicate: predicate, parentID: parentID) }) != nil else { return }
        banner = Banner(title: String(localized: "Smart View “\(name)” updated"))
        scheduleDismiss()
    }

    func deleteSmartAlbum(_ album: SmartAlbum) async {
        guard await run({ try await library.deleteSmartAlbum(album.id) }) != nil else { return }
        banner = Banner(title: String(localized: "Smart View “\(album.name)” deleted"))
        scheduleDismiss()
    }

    func createAlbumGroup(name: String, parentID: AlbumGroupID? = nil) async {
        guard let group = await run({ try await library.createAlbumGroup(name: name, parentID: parentID) }) else { return }
        banner = Banner(title: String(localized: "Group “\(group.name)” created"))
        scheduleDismiss()
    }

    func renameAlbumGroup(_ group: AlbumGroup, to name: String) async {
        guard await run({ try await library.renameAlbumGroup(group.id, to: name) }) != nil else { return }
        banner = Banner(title: String(localized: "Renamed “\(group.name)” to “\(name)”"))
        scheduleDismiss()
    }

    func deleteAlbumGroup(_ group: AlbumGroup) async {
        guard await run({ try await library.deleteAlbumGroup(group.id) }) != nil else { return }
        banner = Banner(title: String(localized: "Group “\(group.name)” deleted"))
        scheduleDismiss()
    }

    func dismissBanner() {
        dismissTask?.cancel()
        banner = nil
    }

    // MARK: - Running one

    /// One command at a time, like the Immich service: they are explicit and
    /// rare, and a racing second would only reorder banners.
    private func run<T>(_ command: () async throws -> T) async -> T? {
        guard !isWorking else { return nil }
        isWorking = true
        defer { isWorking = false }
        do {
            return try await command()
        } catch {
            banner = Banner(title: error.localizedDescription, isError: true)
            return nil
        }
    }

    /// A success goes away on its own; an error stays until dismissed.
    private func scheduleDismiss() {
        dismissTask?.cancel()
        guard banner?.isError == false else { return }
        dismissTask = Task { [weak self] in
            try? await Task.sleep(for: .seconds(6))
            guard !Task.isCancelled else { return }
            self?.banner = nil
        }
    }
}