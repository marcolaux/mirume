import Foundation
import MirumeCore
import MirumeDevelop
import MirumeMedia
import Synchronization

/// What the catalog holds for a digest, as the panel can show it.
nonisolated public enum LUTCatalogStatus: Sendable, Equatable {
    /// Baked and ready; renders use it.
    case ready
    /// The digest is not in the library — the file was deleted since the
    /// recipe was saved. The engine skips silently; the panel says "Missing".
    case notInLibrary
    /// The table exists but cannot become a working-space cube: it does not
    /// parse, or its input domain has no published curve (DJI's D-Log M).
    /// The attached text names the cause, for the panel to explain.
    case failed(String)
}

/// The app's LUT catalog, the app-side half of the plan's C3 seam: it turns
/// the store's raw `.cube` files into engine-ready working-space cubes and
/// answers the engine's renders synchronously.
///
/// The shape follows from who asks for what. A *render* (off-main, per tile
/// and per frame) asks `LUTResolving.lutCube(for:)` — synchronously, because
/// a digest that is not there yet must make the stage skip silently, never
/// stall a tile (Core's own comment on the protocol says as much). The
/// *panel* and recipe retarget, by contrast, know which digest and domain the
/// user is looking at and can afford to wait: they call `warm`, and the bake —
/// CPU work, a lattice walk with a trilinear sample per point — happens once,
/// here, on the actor.
///
/// That split is why the cache is a `Mutex` rather than plain actor state:
/// the synchronous witness reads it without hopping to the actor, while the
/// bakes stay actor-serialized so the same digest is never baked twice at
/// once. A bake failure is *not* swallowed into "unknown" — it caches a
/// tombstone, so the panel can explain the LUT that will not apply (an
/// unpublished domain curve, say), and an explicit later `warm` retries it,
/// because a user fixing their file should not have to restart the app.
///
/// Bakes are kept per digest *and* input domain (2026-11-09 review, item 9):
/// one bake per digest, replaced on a domain change, never reached the
/// long-lived engines, whose upload cache had already taken the first bake,
/// so the canvas showed the old cube under the new domain's colour match
/// while a fresh export engine showed the new one.
actor LUTCatalog: LUTDomainResolving {
    private let store: LUTStore
    private let cache = Mutex<Cache>(Cache())

    /// 32 baked cubes: a 33-point cube is ~0.5 MB, so ~16 MB worst case.
    private static let capacity = 32

    /// The app's one store, rooted at the flavor's Application Support
    /// folder — a Debug build's imports and deletions never touch Release's
    /// library (BuildFlavor). The panel constructs this, never a bare
    /// `LUTStore()`, whose package default cannot know the flavor split.
    nonisolated static let store = LUTStore(
        directory: BuildFlavor.supportFolder.appending(path: LUTStore.folderName))

    /// The app's one catalog: every engine the plan names — the canvas, the
    /// tile workers, `renderTile`, the video composition and the export
    /// renderer — resolves through this instance, so a cube warmed once is
    /// live in all of them alike (and the cube upload cache in each engine
    /// stays bound to one resolver). Analysis renders (white-balance
    /// sampling, horizon detection, masks) deliberately stay bare: their
    /// answers must not depend on which LUTs happen to be warm.
    static let shared = LUTCatalog(store: store)

    public init(store: LUTStore = LUTStore()) {
        self.store = store
    }

    // MARK: - LUTResolving

    /// The plain synchronous ask, for the domain the digest was last warmed
    /// in; the engine asks by domain (`LUTDomainResolving`). Answers from the
    /// cache only — a miss returns nil and the stage skips; warmth is the
    /// panel's job, not a tile's.
    nonisolated public func lutCube(for digest: String) -> LUTCube? {
        cache.withLock { cache in
            guard let domain = cache.requested[digest] else { return nil }
            return cache.cube(Key(digest: digest, domain: domain))
        }
    }

    /// The engine's ask: the bake for this entry's own domain, never another
    /// domain's, so the cube and the colour match after it agree.
    nonisolated public func lutCube(for digest: String, domain: EditRecipe.LUTDomain) -> LUTCube? {
        cache.withLock { $0.cube(Key(digest: digest, domain: domain)) }
    }

    /// The synchronous twin for the panel: what the catalog holds right now,
    /// for the domain the digest was last warmed in. Never blocks, for the
    /// same reason `lutCube` does not. Nil means the catalog has not been
    /// asked about this digest yet.
    nonisolated public func status(for digest: String) -> LUTCatalogStatus? {
        cache.withLock { cache in
            cache.requested[digest].flatMap { cache.status(Key(digest: digest, domain: $0)) }
        }
    }

    /// `status(for:)` for one domain's bake.
    nonisolated public func status(for digest: String, domain: EditRecipe.LUTDomain) -> LUTCatalogStatus? {
        cache.withLock { $0.status(Key(digest: digest, domain: domain)) }
    }

    // MARK: - Warming

    /// Ensures the cube for `digest` is baked for `domain` — the recipe's
    /// snapshot of its input domain is the authority, and a picker change
    /// bakes the new domain beside the old one, which stays for any other
    /// recipe reading the table that way. Returns the resulting status, so
    /// the caller can surface a failure immediately.
    public func warm(digest: String, domain: EditRecipe.LUTDomain) -> LUTCatalogStatus {
        let key = Key(digest: digest, domain: domain)
        let ready = cache.withLock { cache in
            cache.requested[digest] = domain
            return cache.entries[key]?.isReady ?? false
        }
        if ready { return .ready }
        return bake(key)
    }

    /// The stored library, retired entries included (the panel needs their
    /// names and the restore affordance), plus a pre-warm of every *listed*
    /// table not yet baked — the panel's first call, so the catalog is mostly
    /// warm by the time a recipe names a digest. A retired LUT bakes only
    /// when a recipe asks for it, through the recipe's own warm. Entries
    /// wanted in a domain before (a retarget that beat the panel to it) bake
    /// for that remembered domain; everything else for the library's detected
    /// or user-set domain, which is what a pick starts from, and
    /// `displaySRGB`, the stills default, when the library has none.
    public func list() throws -> [StoredLUT] {
        let stored = try store.list(includingRetired: true)
        let toWarm: [(digest: String, domain: EditRecipe.LUTDomain)] = cache.withLock { cache in
            var pending: [(String, EditRecipe.LUTDomain)] = []
            for entry in stored where !entry.isRetired {
                let domain = cache.requested[entry.digest] ?? entry.inputDomain ?? .displaySRGB
                if !(cache.entries[Key(digest: entry.digest, domain: domain)]?.isReady ?? false) {
                    pending.append((entry.digest, domain))
                }
            }
            return pending
        }
        if !toWarm.isEmpty {
            Task {
                for item in toWarm {
                    _ = warm(digest: item.digest, domain: item.domain)
                }
            }
        }
        return stored
    }

    /// Evicts a digest's bake outright — the library's delete calls this, so
    /// the next render asks the store again instead of being served a cube
    /// for a LUT that no longer exists. Without it the cache would keep the
    /// look live in the canvas while the panel already says "Missing", and
    /// the two halves of the C3 seam would disagree about what is applied.
    /// A later `warm` (a re-import, or the recipe's own retarget) bakes it
    /// afresh.
    public func forget(digest: String) {
        cache.withLock { cache in
            cache.entries = cache.entries.filter { $0.key.digest != digest }
            cache.requested[digest] = nil
            cache.order.removeAll { $0.digest == digest }
        }
    }

    // MARK: - Removing for good

    /// LUTs the panel removed for good, retired until they can go: the undo
    /// history and the adjustments clipboard may still name them, and live
    /// only in this process. In the defaults, which are per flavor like the
    /// store (BuildFlavor).
    nonisolated private static let purgeKey = "lutPendingPurge"

    /// Marks a retired LUT for `purgeRemoved`.
    public func markForPurge(_ digest: String) {
        var marked = Self.markedForPurge
        marked.insert(digest)
        Self.markedForPurge = marked
    }

    /// Restored to the library: no longer the purge's to spend.
    public func unmarkPurge(_ digest: String) {
        var marked = Self.markedForPurge
        guard marked.remove(digest) != nil else { return }
        Self.markedForPurge = marked
    }

    /// Deletes each marked LUT that is still retired and that `isUnused`
    /// confirms no stored version or style names. Run at launch, before any
    /// undo step or copy exists — the library is then the whole truth. A LUT
    /// listed again since (restored, re-imported) is dropped from the marks;
    /// one still in use stays marked for a later launch.
    public func purgeRemoved(isUnused: @Sendable (String) async -> Bool) async {
        let marked = Self.markedForPurge
        guard !marked.isEmpty else { return }
        let retired: Set<String>
        do {
            retired = Set(try store.list(includingRetired: true).filter(\.isRetired).map(\.digest))
        } catch {
            Trace.note("develop lut purge: library unreadable: \(error)")
            return
        }
        for digest in marked {
            guard retired.contains(digest) else {
                unmarkPurge(digest)
                continue
            }
            guard await isUnused(digest) else { continue }
            do {
                try store.remove(digest)
                forget(digest: digest)
                unmarkPurge(digest)
                Trace.note("develop lut purge \(digest.prefix(8)): deleted")
            } catch {
                Trace.note("develop lut purge \(digest.prefix(8)) failed: \(error)")
            }
        }
    }

    nonisolated private static var markedForPurge: Set<String> {
        get { Set(UserDefaults.standard.stringArray(forKey: purgeKey) ?? []) }
        set { UserDefaults.standard.set(newValue.sorted(), forKey: purgeKey) }
    }

    // MARK: - Baking

    /// Load, adapt, cache. Every failure becomes a tombstone carrying its
    /// cause — the one thing the panel needs to explain a LUT that will not
    /// apply.
    private func bake(_ key: Key) -> LUTCatalogStatus {
        do {
            // The library first; the bundle's `FilmLuts/` folder is the
            // fallback, so a bundled film simulation resolves through the
            // same digest identity as an imported cube without ever being
            // imported. A bundled table that will not parse throws into the
            // tombstone below — a build bug, surfaced like any other.
            guard let lut = try store.cube(for: key.digest) ?? Self.bundledCube(for: key.digest) else {
                return cache.withLock { $0.insert(.missing, for: key) }
            }
            let cube = try LUTAdapter.bake(lut: lut, domain: key.domain)
            return cache.withLock { $0.insert(.ready(cube), for: key) }
        } catch {
            let cause = String(describing: error)
            return cache.withLock { $0.insert(.failed(cause), for: key) }
        }
    }

    /// A bundled film simulation's table, by digest — the same lookup the
    /// manifest loader uses, subdirectory then flattened root, because how
    /// `FilmLuts/` survives into the bundle is a build-setting detail.
    nonisolated private static func bundledCube(for digest: String) throws -> CubeLUT? {
        let url = Bundle.main.url(forResource: digest, withExtension: "cube", subdirectory: "FilmLuts")
            ?? Bundle.main.url(forResource: digest, withExtension: "cube")
        guard let url else { return nil }
        return try CubeLUT.load(contentsOf: url)
    }
}

private extension LUTCatalog {
    /// What a bake is cached by: the table and the domain it was baked for.
    struct Key: Hashable, Sendable {
        let digest: String
        let domain: EditRecipe.LUTDomain
    }

    /// One cached bake. A failed bake stays as its tombstone; whether to
    /// retry is an explicit `warm`'s decision, not the cache's.
    enum Entry: Sendable {
        case ready(LUTCube)
        case missing
        case failed(String)

        var isReady: Bool {
            if case .ready = self { return true }
            return false
        }

        var status: LUTCatalogStatus {
            switch self {
            case .ready: .ready
            case .missing: .notInLibrary
            case let .failed(reason): .failed(reason)
            }
        }
    }

    /// The whole mutable cache, under one lock. `requested` remembers the
    /// last domain each digest was wanted in, so a post-`list()` pre-warm
    /// serves the encoding the recipe means rather than guessing.
    struct Cache: Sendable {
        var entries: [Key: Entry] = [:]
        var requested: [String: EditRecipe.LUTDomain] = [:]
        /// Bakes oldest-first; `touch` keeps the live ones warm and
        /// `insert` spends the coldest when the capacity is reached.
        var order: [Key] = []

        mutating func touch(_ key: Key) {
            if order.last == key { return }
            order.removeAll { $0 == key }
            order.append(key)
        }

        mutating func cube(_ key: Key) -> LUTCube? {
            guard case let .ready(cube) = entries[key] else { return nil }
            touch(key)
            return cube
        }

        func status(_ key: Key) -> LUTCatalogStatus? {
            entries[key]?.status
        }

        /// Returns the public status the panel should show for the entry.
        mutating func insert(_ entry: Entry, for key: Key) -> LUTCatalogStatus {
            entries[key] = entry
            touch(key)
            while order.count > LUTCatalog.capacity, let coldest = order.first {
                order.removeFirst()
                entries[coldest] = nil
            }
            return entry.status
        }
    }
}