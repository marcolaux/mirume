import Foundation
import GRDB
import MirumeCore
import MirumeDB
import MirumeDevelop
import MirumeMedia

/// Writes develop settings as Lightroom `crs:` into the `.xmp` sidecar of
/// each edited original, when the user has turned that on (Settings ▸
/// General). Off by default: the sidecar is the one file this app may place
/// in the user's folders (PLAN.md, write inventory).
///
/// App-scoped on `AppServices`: observes `LibraryDatabase.observeEditedAssets()`
/// directly and looks up file details via `LibraryDatabase.fileInfo(for:)`, so
/// edits in any open window (or after switching scopes/projects) write `.xmp`
/// sidecars through one serialized writer without racing across windows.
///
/// A quit inside the rest (or a crash) would leave the sidecar stale, so
/// every original scheduled here is *owed* until a write settles it, and the
/// owed set is kept in the defaults per library: quit writes what it can in
/// its budget (`flush`), and the next launch writes the rest.
@MainActor
final class DevelopSidecars {
    private let database: LibraryDatabase
    /// The hash last written per original: `.some(nil)` for "no develop
    /// settings", absent for unknown, so an unchanged edit costs nothing and
    /// an unknown one is always written.
    private var written: [AssetID: String?] = [:]
    private var pending: [AssetID: Task<Void, Never>] = [:]
    /// The library's edits as last seen; nil until the launch baseline is read.
    private var known: [AssetID: String]?
    /// Originals whose sidecar may not match their edit yet. Persisted.
    private var owed: Set<AssetID>
    private var observation: Task<Void, Never>?

    /// Long enough that a drag, and the save after it, are over.
    private static let rest: Duration = .seconds(2)

    static var isEnabled: Bool { UserDefaults.standard.bool(forKey: AppSettings.Key.writeDevelopSidecars) }

    init(database: LibraryDatabase) {
        self.database = database
        owed = Self.loadOwed(library: database.location.directory)
        // Edits that exist when the app starts are not written: turning the
        // setting on means "from now on", not "touch every edited folder".
        observation = Task { [weak self, database] in
            do {
                for try await edited in database.observeEditedAssets() {
                    guard !Task.isCancelled, let self else { return }
                    self.receive(edited)
                }
            } catch {
                Trace.note("develop sidecar observation stopped: \(error)")
            }
        }
    }

    func stop() {
        observation?.cancel()
        observation = nil
        for (_, task) in pending { task.cancel() }
        pending.removeAll()
    }

    private func receive(_ edited: [AssetID: String]) {
        guard let known else {
            start(baseline: edited)
            return
        }
        let ids = Set(edited.keys).union(known.keys).filter { $0.copyID == nil && edited[$0] != known[$0] }
        self.known = edited
        guard Self.isEnabled else {
            // While off, what is written stays as it was; nothing to catch up.
            return
        }
        for id in ids { schedule(id) }
    }

    private func start(baseline: [AssetID: String]) {
        known = baseline
        for (id, hash) in baseline where id.copyID == nil {
            written.updateValue(hash, forKey: id)
        }
        // What the last session scheduled and never settled: its sidecar
        // may hold an older edit.
        guard Self.isEnabled, !owed.isEmpty else { return }
        Trace.note("develop sidecar \(owed.count) owed from the last session")
        for id in owed {
            written.removeValue(forKey: id)
            schedule(id)
        }
    }

    private func schedule(_ id: AssetID) {
        pending[id]?.cancel()
        owe(id)
        pending[id] = Task { [weak self] in
            try? await Task.sleep(for: Self.rest)
            guard !Task.isCancelled, let self else { return }
            _ = await self.write(id)
            guard !Task.isCancelled else { return }
            self.pending[id] = nil
        }
    }

    /// Quit: writes what is resting now, plus `extras` — edits the open
    /// windows' develop models saved this instant, which the library's
    /// observation may not have reported yet. Its caller bounds the wait;
    /// whatever is unfinished at exit stays owed for the next launch.
    func flush(also extras: Set<AssetID>) async {
        guard Self.isEnabled, known != nil else { return }
        var ids = Set(pending.keys)
        for id in extras where id.copyID == nil { ids.insert(id) }
        guard !ids.isEmpty else { return }
        for id in ids {
            pending[id]?.cancel()
            pending[id] = nil
            owe(id)
        }
        await withTaskGroup(of: Void.self) { group in
            for id in ids {
                group.addTask { _ = await self.write(id, force: true) }
            }
        }
    }

    enum WriteResult { case settled, failed }

    /// `force`: write even when the hash says it is done — at quit the
    /// observation map may not have caught up with a save just made.
    private func write(_ id: AssetID, force: Bool = false) async -> WriteResult {
        let observedHash = known?[id]
        guard force || written[id] != .some(observedHash) else {
            settle(id)
            return .settled
        }
        let info: LibraryDatabase.FileInfo?
        do {
            info = try await database.fileInfo(for: id.fileID)
        } catch {
            Trace.note("develop sidecar \(id) file info unreadable: \(error)")
            return .failed
        }
        guard let info else {
            // File removed from library; nothing left to write beside.
            settle(id)
            return .settled
        }
        guard !info.isMissing else { return .failed }
        // In a team, one Mac writes each picture's sidecar: the one whose
        // change to its edit is the newest. The others got that edit from
        // the journal and leave the file alone, so two Macs never write the
        // same `.xmp` on the NAS (docs/TEAM-SYNC.md, "Sidecars").
        if (try? await database.teamEditWrittenElsewhere(id.fileID)) == true {
            Trace.note("develop sidecar \(info.filename) left to the colleague who edited it last")
            written.updateValue(observedHash, forKey: id)
            settle(id)
            return .settled
        }
        // Immich's own folders are Immich's: the mirror owns what lies beside
        // those originals, and this writer's `crs:` would race it. An external
        // library — the user's own layout — is not gated; that is where the
        // settings are meant to interoperate.
        let roots = await SidecarGate.blockedFolders(of: database)
        guard !SidecarGate.isBlocked(info.url, roots: roots) else {
            Trace.note("develop sidecar \(info.filename) skipped — Immich folder or card")
            settle(id)
            return .settled
        }
        // Always the stored recipe — no edit reads as none — and never a
        // guess: an unreadable library would clear a good sidecar.
        let recipe: EditRecipe
        do {
            recipe = try await database.recipe(for: id) ?? EditRecipe()
        } catch {
            Trace.note("develop sidecar \(info.filename) recipe unreadable: \(error)")
            return .failed
        }
        let values = CRSMapping.values(for: recipe, isRAW: info.kind == .raw, orientation: info.orientation)
        let outcome = await Self.write(values, beside: info.url)
        Trace.note("develop sidecar \(info.filename) \(outcome.map { "\($0)" } ?? "failed")")
        guard outcome != nil else { return .failed }
        let writtenHash: String? = recipe.isIdentity ? nil : recipe.contentHash
        written.updateValue(writtenHash, forKey: id)
        settle(id)
        return .settled
    }

    // MARK: - Owed

    private static let owedKey = "developSidecarsOwed"

    private func owe(_ id: AssetID) {
        guard owed.insert(id).inserted else { return }
        saveOwed()
    }

    private func settle(_ id: AssetID) {
        guard owed.remove(id) != nil else { return }
        saveOwed()
    }

    /// Keyed by the library's folder: an id means nothing in another library.
    private func saveOwed() {
        let key = database.location.directory.path(percentEncoded: false)
        var all = UserDefaults.standard.dictionary(forKey: Self.owedKey) ?? [:]
        if owed.isEmpty {
            all[key] = nil
        } else if let data = try? JSONEncoder().encode(owed.sorted { $0.description < $1.description }) {
            all[key] = data
        }
        UserDefaults.standard.set(all, forKey: Self.owedKey)
    }

    private static func loadOwed(library directory: URL) -> Set<AssetID> {
        let key = directory.path(percentEncoded: false)
        guard let data = UserDefaults.standard.dictionary(forKey: owedKey)?[key] as? Data,
              let ids = try? JSONDecoder().decode([AssetID].self, from: data) else { return [] }
        return Set(ids)
    }

    @concurrent
    private static func write(_ values: CRSMapping.Values, beside media: URL) async -> XMPSidecar.Outcome? {
        try? XMPSidecar.writeDevelopSettings(values, for: media)
    }
}
