import CryptoKit
import Foundation
import MirumeCore

/// One entry in the user's Develop LUT library.
public struct StoredLUT: Sendable, Hashable, Codable {
    /// SHA-256 hex of the cube's bytes — the same identity `CubeLUT.digestHex`
    /// computes, and the filename of the table under `{digest}.cube`. The
    /// entry is keyed by content, so a file swapped under one name re-renders
    /// every recipe that references it, and a user tidying the folder does not.
    public let digest: String
    public var name: String
    /// Removed from the library's picker, table kept: a recipe stored while
    /// the LUT was listed still resolves its digest and renders its look.
    /// Re-importing the same bytes, or an explicit `restore`, lists it again.
    public var isRetired: Bool
    /// What the table expects on its input, decided once at import
    /// (`LUTDomainDetector`) or set by the user; a slot that picks this LUT
    /// starts there. Nil with `.logUnknown` evidence: a log table whose
    /// curve the user must choose. Nil evidence: not yet detected (an index
    /// written before the field existed) — `list()` fills it in.
    public var inputDomain: EditRecipe.LUTDomain?
    public var domainEvidence: LUTDomainEvidence?

    public init(digest: String, name: String, isRetired: Bool = false,
                inputDomain: EditRecipe.LUTDomain? = nil, domainEvidence: LUTDomainEvidence? = nil) {
        self.digest = digest
        self.name = name
        self.isRetired = isRetired
        self.inputDomain = inputDomain
        self.domainEvidence = domainEvidence
    }

    /// The panel should show the domain picker unasked: the table is a log
    /// conversion and nobody has said for which camera.
    public var domainNeedsChoice: Bool { domainEvidence == .logUnknown }
}

public enum LUTStoreError: Error, Sendable, Equatable {
    /// The digest is not in the library — the entry a rename or remove named
    /// does not exist, most likely because something deleted the file in
    /// Finder between the catalog listing and this call.
    case notFound(digest: String)
}

/// The user's managed Develop-LUT library: content-addressed cube files plus
/// an index of display names. This is the store under the app's LUT catalog
/// (COMPARE-LUT-PLAN C3) — the counterpart to the `Log/`-folder `LUTLibrary`,
/// which scans vendor names by filename instead.
///
/// Statelessness is the concurrency story: a struct with no shared storage,
/// every operation reading the index fresh and rewriting it atomically — no
/// actor, and two stores on one folder race only on a `.atomic`-replaced file,
/// which is last-writer-wins on an inherently user-paced mutation.
public struct LUTStore: Sendable {
    public let directory: URL

    public init(directory: URL = LUTStore.defaultDirectory) {
        self.directory = directory
    }

    /// `~/Library/Application Support/Mirume/Develop LUTs`.
    ///
    /// Non-sandboxed, so this is the real path — the same reasoning as
    /// `LUTLibrary.defaultDirectory`: a user can open it in Finder and drop a
    /// cube in, which `list()` reconciles rather than rejects.
    ///
    /// The package cannot know an app's flavor split, so a caller with one
    /// (an app whose Debug build must not touch Release's library) passes its
    /// own directory: `supportFolder.appending(path: LUTStore.folderName)`.
    public static let folderName = "Develop LUTs"

    public static var defaultDirectory: URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? URL(fileURLWithPath: NSHomeDirectory()).appending(path: "Library/Application Support")
        return base.appending(path: "Mirume/\(folderName)")
    }

    private var indexURL: URL { directory.appending(path: "index.json") }

    /// Every listed LUT in the library, display name attached, sorted by name
    /// for a stable catalog order; retired entries only on request. This is
    /// also the reconciliation hook: a cube that Finder dropped straight into
    /// the folder is folded into the index before anything is returned, so
    /// the store survives the interaction its sibling treats as the whole
    /// point.
    public func list(includingRetired: Bool = false) throws -> [StoredLUT] {
        try reconcile()
        return readIndex()
            .filter { includingRetired || !$0.isRetired }
            .sorted {
                $0.name != $1.name
                    ? $0.name.localizedStandardCompare($1.name) == .orderedAscending
                    : $0.digest < $1.digest
            }
    }

    /// Imports a cube file the user pointed at. The load is the gate — a
    /// corrupt file throws `CubeLUTError` before anything in the library is
    /// touched, which is also why the error carries the parser's specifics
    /// and the import UI can explain it verbatim. Dedupes on content:
    /// importing the same bytes under a different filename returns the entry
    /// already held and writes nothing.
    public func importLUT(at url: URL) throws -> StoredLUT {
        let lut = try CubeLUT.load(contentsOf: url)
        let digest = lut.digestHex

        var index = readIndex()
        if let position = index.firstIndex(where: { $0.digest == digest }) {
            // The same bytes again: a retired entry comes back to the picker
            // — importing is the user's way of saying "I want this one".
            if index[position].isRetired {
                index[position].isRetired = false
                try writeIndex(index)
            }
            return index[position]
        }

        // Copy, never move or delete: the original is the user's own file,
        // and the app's read-only invariant does not stop at the library
        // boundary — only bytes this store owns (`{digest}.cube`, the index)
        // are ever written here.
        let destination = directory.appending(path: "\(digest).cube")
        if !FileManager.default.fileExists(atPath: destination.path) {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            do {
                try FileManager.default.copyItem(at: url, to: destination)
            } catch {
                // A second concurrent import can win the copy; either way the
                // digest-named table then exists, and that is the goal.
                if !FileManager.default.fileExists(atPath: destination.path) {
                    throw error
                }
            }
        }

        let detected = LUTDomainDetector.detect(lut, filename: url.deletingPathExtension().lastPathComponent)
        let entry = StoredLUT(digest: digest, name: lut.name,
                              inputDomain: detected.domain, domainEvidence: detected.evidence)
        index.append(entry)
        try writeIndex(index)
        return entry
    }

    /// The user's own answer to "what does this LUT expect": kept over any
    /// detection, and what a slot picking this LUT starts from.
    public func setInputDomain(_ digest: String, to domain: EditRecipe.LUTDomain) throws {
        var index = readIndex()
        guard let position = index.firstIndex(where: { $0.digest == digest }) else {
            throw LUTStoreError.notFound(digest: digest)
        }
        index[position].inputDomain = domain
        index[position].domainEvidence = .user
        try writeIndex(index)
    }

    /// Renames the entry's display name in the index. The cube keeps its
    /// digest-named filename — the name is presentation, the content is
    /// identity, and renaming never re-renders anything.
    public func rename(_ digest: String, to name: String) throws {
        var index = readIndex()
        guard let position = index.firstIndex(where: { $0.digest == digest }) else {
            throw LUTStoreError.notFound(digest: digest)
        }
        index[position].name = name
        try writeIndex(index)
    }

    /// Takes the entry out of the picker and keeps its table — the panel's
    /// delete (2026-11-08). Photos whose recipe names the digest keep their
    /// look: `cube(for:)` does not look at this flag, so the catalog bakes a
    /// retired LUT exactly as a listed one. `restore` or a re-import lists
    /// it again; `remove` is the only call that spends the bytes.
    public func retire(_ digest: String) throws {
        try setRetired(digest, true)
    }

    /// Lists a retired entry again, under the name it had.
    public func restore(_ digest: String) throws {
        try setRetired(digest, false)
    }

    private func setRetired(_ digest: String, _ retired: Bool) throws {
        var index = readIndex()
        guard let position = index.firstIndex(where: { $0.digest == digest }) else {
            throw LUTStoreError.notFound(digest: digest)
        }
        guard index[position].isRetired != retired else { return }
        index[position].isRetired = retired
        try writeIndex(index)
    }

    /// Removes the entry and its table for good. The file is deleted after
    /// the index is committed: a crash in between leaves an unreferenced
    /// cube, never a named entry pointing at nothing. The app's read-only
    /// invariant covers user files — a digest-named file inside the managed
    /// folder is the store's own bytes and this is how they are spent. Not
    /// what the panel's delete does (`retire`); kept for a future purge of
    /// retired LUTs no recipe references.
    public func remove(_ digest: String) throws {
        var index = readIndex()
        guard let position = index.firstIndex(where: { $0.digest == digest }) else {
            throw LUTStoreError.notFound(digest: digest)
        }
        index.remove(at: position)
        try writeIndex(index)

        let file = directory.appending(path: "\(digest).cube")
        if FileManager.default.fileExists(atPath: file.path) {
            try FileManager.default.removeItem(at: file)
        }
    }

    /// The loaded table for a digest, or nil if the library does not hold it
    /// — the shape `LUTResolving`-style callers want. A file that exists but
    /// will not parse throws: a corrupt table must be surfaced, not read as
    /// an absence.
    public func cube(for digest: String) throws -> CubeLUT? {
        let file = directory.appending(path: "\(digest).cube")
        guard FileManager.default.fileExists(atPath: file.path) else { return nil }
        return try CubeLUT.load(contentsOf: file)
    }

    // MARK: Index and reconciliation

    /// `index.json`, decoded tolerantly: an absent file, an unparsable one,
    /// or a single badly-shaped entry never costs the library more than that
    /// entry — `index.json` is one rename away from being edited by anything
    /// on this machine, and it is the ordinary empty-library state.
    private func readIndex() -> [StoredLUT] {
        guard let data = try? Data(contentsOf: indexURL),
              let decoded = try? JSONSerialization.jsonObject(with: data),
              let entries = decoded as? [[String: Any]]
        else { return [] }
        return entries.compactMap { entry in
            guard let digest = entry["digest"] as? String, !digest.isEmpty,
                  let name = entry["name"] as? String
            else { return nil }
            return StoredLUT(
                digest: digest, name: name, isRetired: entry["retired"] as? Bool ?? false,
                inputDomain: (entry["domain"] as? String).flatMap(EditRecipe.LUTDomain.init(rawValue:)),
                domainEvidence: (entry["domainEvidence"] as? String).flatMap(LUTDomainEvidence.init(rawValue:)))
        }
    }

    private func writeIndex(_ entries: [StoredLUT]) throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        // `retired` only when set: an index written before the flag existed
        // and one with nothing retired stay byte-for-byte the same shape.
        let payload: [[String: Any]] = entries.map { entry in
            var fields: [String: Any] = ["digest": entry.digest, "name": entry.name]
            if entry.isRetired { fields["retired"] = true }
            if let domain = entry.inputDomain { fields["domain"] = domain.rawValue }
            if let evidence = entry.domainEvidence { fields["domainEvidence"] = evidence.rawValue }
            return fields
        }
        let data = try JSONSerialization.data(withJSONObject: payload, options: [.prettyPrinted, .sortedKeys])
        // `.atomic` is the temp-file-then-replace dance in the same folder: a
        // crash mid-write leaves the previous index intact.
        try data.write(to: indexURL, options: [.atomic])
    }

    private func cubeFiles() -> [URL] {
        let contents = try? FileManager.default.contentsOfDirectory(
            at: directory,
            includingPropertiesForKeys: nil,
            options: [.skipsHiddenFiles, .skipsSubdirectoryDescendants]
        )
        return (contents ?? [])
            .filter { $0.pathExtension.lowercased() == "cube" }
            .sorted { $0.lastPathComponent < $1.lastPathComponent }
    }

    /// Folds stray cubes into the index. A file whose filename *is* its digest
    /// is already content-addressed and needs no hashing; everything else is
    /// hashed, because "the filename is the digest" is true only of this
    /// store's own convention — a Finder file's identity is its content (the
    /// same rule `CubeLUT.digestHex` encodes and the round-trip test proved).
    private func reconcile() throws {
        var index = readIndex()
        var changed = false

        // Entries from before the domain field existed: detect once from the
        // stored table (its filename is the digest, so only header and shape
        // can speak) and remember the answer.
        for position in index.indices where index[position].domainEvidence == nil {
            let file = directory.appending(path: "\(index[position].digest).cube")
            guard let lut = try? CubeLUT.load(contentsOf: file) else { continue }
            let detected = LUTDomainDetector.detect(lut)
            index[position].inputDomain = detected.domain
            index[position].domainEvidence = detected.evidence
            changed = true
        }

        for file in cubeFiles() {
            let stem = file.deletingPathExtension().lastPathComponent
            if index.contains(where: { $0.digest == stem }) { continue }

            // Load before anything moves: a cube that will not parse is left
            // exactly where the user put it and stays out of the catalog —
            // importing a corrupt file cannot succeed, so a dropped-in one
            // silently failing import is the honest equivalent.
            guard let lut = try? CubeLUT.load(contentsOf: file) else { continue }
            let digest = lut.digestHex

            if digest == stem {
                // Content-addressed but nameless in the index — someone tidied
                // index.json, or carried the folder over.
                let detected = LUTDomainDetector.detect(lut)
                index.append(StoredLUT(digest: digest, name: lut.name,
                                       inputDomain: detected.domain, domainEvidence: detected.evidence))
                changed = true
                continue
            }
            let detected = LUTDomainDetector.detect(lut, filename: stem)

            let destination = directory.appending(path: "\(digest).cube")
            do {
                try FileManager.default.moveItem(at: file, to: destination)
            } catch {
                // The destination already exists: this stray is a duplicate of
                // bytes the library holds. It stays put with its own name —
                // deleting a user's file is not reconciliation's call.
                continue
            }

            if !index.contains(where: { $0.digest == digest }) {
                index.append(StoredLUT(digest: digest, name: lut.name,
                                       inputDomain: detected.domain, domainEvidence: detected.evidence))
                changed = true
            }
        }

        if changed {
            try writeIndex(index)
        }
    }
}