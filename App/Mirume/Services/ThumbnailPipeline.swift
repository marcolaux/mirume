import AVFoundation
import CoreGraphics
import Foundation
import ImageIO
import MirumeCore
import MirumeDB
import MirumeDevelop
import MirumeIngest
import MirumeMedia

/// A decoded grid tile.
///
/// `CGImage` is immutable and safe to read from any thread but is not marked
/// `Sendable`, so it travels in a wrapper that says so once, here, instead of
/// an `@unchecked` scattered across call sites.
struct DecodedThumbnail: @unchecked Sendable {
    let image: CGImage

    var byteCount: Int { image.width * image.height * 4 }
}

/// Cache first, generate second, and always on the volume's bandwidth budget.
///
/// Generation and decoding both run off this actor (`@concurrent`): Image I/O
/// work is synchronous and long, and running it on the actor would serialise
/// every thumbnail in the app behind whichever RAW is currently demosaicing.
actor ThumbnailPipeline {
    /// Bumped when a change to how tiles are rendered makes every cached one
    /// wrong. `ThumbnailStore` keeps it per row so old tiers can be purged.
    ///
    /// 2: the log display rendering changed — a softer highlight shoulder and
    /// highlight desaturation (`LogToRec709.DisplayRendering`). The cache key
    /// carries the colour *interpretation*, which is unchanged, so nothing else
    /// would have noticed; every log tile cached under the old rendering would
    /// have gone on disagreeing with the player, which is exactly the grid-vs-
    /// player mismatch PLAN.md warns about.
    static let schemaVersion = 2

    /// The store tiers that match `MirumeMedia.ThumbnailTier`. Two
    /// vocabularies, one number each — asserted in one place.
    static let gridTier = MirumeDB.ThumbnailTier.grid512
    static let loupeTier = MirumeDB.ThumbnailTier.loupe3200
    /// The Core Image render. Its own cache row, so it can never be confused
    /// with the embedded preview it supersedes.
    static let fullTier = MirumeDB.ThumbnailTier(rawValue: 4096)

    private let store: ThumbnailStore
    private let previews: PreviewFileStore
    private let cacheKeeper: ThumbnailCacheKeeper
    private let scheduler: ScanScheduler
    private let logCorrections: LogCorrectionService
    private let volumes = VolumeRegistry()
    private let stills = ImageThumbnailer()
    private let videos = VideoThumbnailer()
    /// The full-view renderer. See `render(_:tier:composition:)` for why the
    /// grid deliberately does not use it.
    private let coreImage = CoreImageStillRenderer()

    /// Somewhere a rendered preview of this file already exists.
    ///
    /// Immich keeps a 1440 px JPEG beside every original it holds. For a grid
    /// tile that is a better source than the original: ~150 KB off the mount
    /// instead of a 2 MB embedded preview pulled out of a RAW, or a `moov`
    /// parse and a decode for a clip. `nil` means "no such thing, read the
    /// file" — which is also the answer when nothing is configured.
    typealias PreviewSource = @Sendable (Asset) async -> URL?

    private let previewSource: PreviewSource?

    /// The stored recipe of a version, for rendering its edited tile.
    typealias RecipeSource = @Sendable (AssetID) async -> EditRecipe?
    private let recipeSource: RecipeSource?
    /// The looks a recipe draws, loaded and held for one render. Nil when one
    /// of them will not load. A tile's engine reads nothing it was not handed:
    /// the catalog's cache holds only what the canvas has shown this session.
    typealias LUTSource = @Sendable (EditRecipe) async -> PinnedLUTs?
    private let lutSource: LUTSource?

    /// One read of one version at one tier: what `promote(_:to:)` names.
    ///
    /// Per version rather than per file: a virtual copy can carry its own
    /// colour interpretation, and coalescing its read with the original's
    /// would hand one of them the other's rendering.
    struct ReadKey: Hashable, Sendable {
        enum Tier: Hashable, Sendable { case grid, loupe, full }
        var id: AssetID
        var tier: Tier

        /// For the trace: tier and the start of the id, never a filename.
        var trace: String {
            let copy = id.copyID.map { "/" + $0.rawValue.uuidString.prefix(4) } ?? ""
            return "\(tier) \(id.fileID.rawValue.uuidString.prefix(8))\(copy)"
        }
    }

    /// Reads queued on a volume and not yet finished, so one that the user
    /// is now looking at can be moved ahead of the look-ahead it was queued
    /// as.
    private var queuedReads: [ReadKey: (queue: VolumeWorkQueue, ticket: WorkTicket)] = [:]
    /// Reads promoted before they reached a queue — still in the cache
    /// lookup or the preview resolver — so they queue at the raised priority
    /// when they get there.
    private var promotions: [ReadKey: WorkPriority] = [:]

    init(
        store: ThumbnailStore,
        previews: PreviewFileStore,
        cacheKeeper: ThumbnailCacheKeeper,
        scheduler: ScanScheduler,
        logCorrections: LogCorrectionService,
        recipeSource: RecipeSource? = nil,
        lutSource: LUTSource? = nil,
        previewSource: PreviewSource? = nil
    ) {
        self.store = store
        self.previews = previews
        self.cacheKeeper = cacheKeeper
        self.scheduler = scheduler
        self.logCorrections = logCorrections
        self.previewSource = previewSource
        self.recipeSource = recipeSource
        self.lutSource = lutSource
    }

    /// A cached tile is looked up under the interpretation the *library* already
    /// knows about — never one that would have to be detected first.
    ///
    /// Detection costs a format description and sometimes a sidecar read, and
    /// putting that in front of a cache hit would trade the sub-500 ms reopen
    /// for a network round trip per video cell. A clip nobody has examined draws
    /// uncorrected until something that is already reading it settles the
    /// question — which, for a tile that misses, is this method one line later.
    private func storedKey(for item: Asset, tier: MirumeDB.ThumbnailTier) async -> ThumbnailKey {
        ThumbnailKey(
            fileID: item.fileID,
            tier: tier,
            colorInterpretationID: await logCorrections.storedInterpretation(for: item)
        )
    }

    /// - Parameter priority: `.visibleThumbnail` for a cell on screen,
    ///   `.prefetchThumbnail` for look-ahead. The difference is what lets a fast
    ///   scroll overtake its own prefetch queue instead of waiting behind it.
    func gridThumbnail(for item: Asset, priority: WorkPriority) async -> DecodedThumbnail? {
        defer { promotions[ReadKey(id: item.id, tier: .grid)] = nil }
        let traceKey = ReadKey(id: item.id, tier: .grid).trace
        let began = ContinuousClock.now
        Trace.note("\(traceKey) start \(item.kind) p\(priority.rawValue)")
        let key = await storedKey(for: item, tier: Self.gridTier)
        let request = ThumbnailRequest(key: key, source: item.thumbnailSource)

        // A hit never returns bytes rendered from superseded content: the store
        // compares the source state it recorded against the one we pass in.
        if let entry = try? await store.fetch([request])[key],
           case .inline(let data) = entry.payload,
           let decoded = await Self.decode(data) {
            Trace.note("\(traceKey) cache hit \(Trace.ms(since: began))")
            return decoded
        }
        Trace.note("\(traceKey) cache miss \(Trace.ms(since: began))")

        guard !Task.isCancelled else { return nil }

        // A tile somebody else already rendered, when the library knows of no
        // log interpretation to apply. A corrected clip keeps our own path:
        // the server's preview is uncorrected, and a tile that disagrees with
        // the player is the mismatch PLAN.md forbids.
        if key.colorInterpretationID == .none,
           let rendered = await renderFromPreview(of: item, priority: priority) {
            try? await store.store(
                .inline(rendered.data),
                for: key,
                source: item.thumbnailSource,
                pixelWidth: rendered.pixelWidth,
                pixelHeight: rendered.pixelHeight,
                format: rendered.format.rawValue,
                schemaVersion: Self.schemaVersion
            )
            return await Self.decode(rendered.data)
        }

        guard !Task.isCancelled else { return nil }

        // Offline is not missing. There is nothing to read and nothing to
        // report — the grid keeps whatever the cache already gave it.
        let traits = await volumes.traits(for: item.url)
        guard traits.isMounted else {
            Trace.note("\(traceKey) volume not mounted")
            return nil
        }

        let queue = await scheduler.queue(for: traits)
        do {
            // Detection, the composition and the poster frame all inside the
            // volume's budget, on one asset. Resolving the treatment first,
            // outside the queue, opened the clip up to three times per tile
            // with no cap on how many tiles did so at once — a fast scroll
            // over a folder of clips was hundreds of concurrent `moov` reads
            // on the link the queue exists to protect.
            let outcome = try await gated(ReadKey(id: item.id, tier: .grid), on: queue, priority: priority) {
                // Another request for this tile may have finished while this
                // one waited — a cell re-shown by a reload during a scan, say.
                // One indexed read here saves a second trip over the NAS.
                if let data = await self.storedTileData(request) { return GridRead.stored(data) }
                return GridRead.rendered(try await self.renderWithTreatment(item, tier: .grid))
            }
            let rendered: ThumbnailImage
            let interpretation: ColorInterpretationID
            switch outcome {
            case .stored(let data):
                return await Self.decode(data)
            case .rendered(let result):
                (rendered, interpretation) = (result.image, result.interpretation)
            }
            let correctedKey = ThumbnailKey(
                fileID: item.fileID,
                tier: Self.gridTier,
                colorInterpretationID: interpretation
            )
            try? await store.store(
                .inline(rendered.data),
                for: correctedKey,
                source: item.thumbnailSource,
                pixelWidth: rendered.pixelWidth,
                pixelHeight: rendered.pixelHeight,
                format: rendered.format.rawValue,
                schemaVersion: Self.schemaVersion
            )
            return await Self.decode(rendered.data)
        } catch {
            return nil
        }
    }

    // MARK: - Edited tiles

    /// The cache key of an edited tile: the file it is rendered from and the
    /// recipe's hash in the key's variant slot, so an edit, an undo and a
    /// copy with the same recipe each find their own tile — or share one, when
    /// they would look the same.
    static func editedKey(_ edit: GridEdit) -> ThumbnailKey {
        ThumbnailKey(
            fileID: edit.source.fileID,
            tier: gridTier,
            // The engine's look version too: an engine change that alters
            // pixels must not leave old tiles looking the old way.
            colorInterpretationID: ColorInterpretationID(
                rawValue: "edit:v\(DevelopEngine.lookVersion):\(edit.hash.prefix(32))")
        )
    }

    /// A grid tile showing a version's edit.
    ///
    /// A cache hit is the common case: the viewer hands over a tile rendered
    /// from the picture it already decoded (`storeEditedGrid`). A miss — an
    /// edit pasted onto files nobody has opened since — reads the whole file
    /// on the volume's budget, like any other tile, and develops it small.
    func editedGridThumbnail(for item: Asset, edit: GridEdit, priority: WorkPriority) async -> DecodedThumbnail? {
        let key = Self.editedKey(edit)
        let request = ThumbnailRequest(key: key, source: edit.source.thumbnailSource)
        if let data = await storedTileData(request) { return await Self.decode(data) }
        guard !Task.isCancelled, let recipeSource else { return nil }

        let traits = await volumes.traits(for: edit.source.url)
        guard traits.isMounted else { return nil }
        let queue = await scheduler.queue(for: traits)
        do {
            let data = try await gated(ReadKey(id: item.id, tier: .grid), on: queue, priority: priority) { () -> Data? in
                if let data = await self.storedTileData(request) { return data }
                guard let recipe = await recipeSource(edit.recipeID) else { return nil }
                let drawn = edit.source.kind == .video ? recipe.videoSubset : recipe
                let luts = await self.lutSource?(drawn)
                guard let rendered = await self.renderEdited(edit.source, recipe: recipe, luts: luts ?? PinnedLUTs())
                else { return nil }
                // A look that would not load draws the tile without it, and
                // that tile is not kept: under this recipe's key it would
                // stand for the look long after the look is back.
                guard luts != nil || self.lutSource == nil else { return rendered.data }
                try? await self.store.store(
                    .inline(rendered.data), for: key, source: edit.source.thumbnailSource,
                    pixelWidth: rendered.pixelWidth, pixelHeight: rendered.pixelHeight,
                    format: "jpeg", schemaVersion: Self.schemaVersion
                )
                return rendered.data
            }
            guard let data else { return nil }
            return await Self.decode(data)
        } catch {
            return nil
        }
    }

    /// Stores an edited tile somebody already rendered, and decodes it.
    func storeEditedGrid(_ rendered: EncodedRender, for edit: GridEdit) async -> DecodedThumbnail? {
        try? await store.store(
            .inline(rendered.data), for: Self.editedKey(edit), source: edit.source.thumbnailSource,
            pixelWidth: rendered.pixelWidth, pixelHeight: rendered.pixelHeight,
            format: "jpeg", schemaVersion: Self.schemaVersion
        )
        return await Self.decode(rendered.data)
    }

    @concurrent
    private nonisolated func renderEdited(_ item: Asset, recipe: EditRecipe, luts: PinnedLUTs) async -> EncodedRender? {
        // A clip's tile is its poster frame through the viewer's own
        // composition: log correction as the recipe says, then the look.
        if item.kind == .video { return await renderEditedClip(item, recipe: recipe, luts: luts) }
        let source: DevelopSource?
        if item.kind == .raw {
            source = (try? Data(contentsOf: item.url)).flatMap {
                try? DevelopSource(rawData: $0, identifierHint: item.url.pathExtension)
            }
        } else {
            source = try? DevelopSource(stillURL: item.url)
        }
        guard let source else { return nil }
        return DevelopEngine(luts: luts).renderJPEG(source, recipe: recipe, longEdge: Self.gridTier.rawValue)
    }

    @concurrent
    private nonisolated func renderEditedClip(_ item: Asset, recipe: EditRecipe, luts: PinnedLUTs) async -> EncodedRender? {
        let asset = AVURLAsset(url: item.url, options: [AVURLAssetPreferPreciseDurationAndTimingKey: false])
        let treatment = await logCorrections.treatment(for: item, asset: asset)
        guard let tile = try? await VideoDevelop.editedPoster(
            for: asset, url: item.url, recipe: recipe, log: treatment.correction, tier: .grid, luts: luts)
        else { return nil }
        return EncodedRender(encoded: tile.data, pixelWidth: tile.pixelWidth, pixelHeight: tile.pixelHeight)
    }

    /// A grid tile from a pre-rendered preview, or `nil` to read the original.
    ///
    /// The preview is a plain JPEG whatever the original was — a video's is its
    /// poster frame — so it goes through the still thumbnailer as a photo. It
    /// still draws on its own volume's bandwidth budget: on a NAS the preview
    /// and the original share one pipe, and a scroll's worth of previews is
    /// exactly the burst the budget exists to meter. Any failure falls back to
    /// the original rather than to an empty cell.
    private func renderFromPreview(of item: Asset, priority: WorkPriority) async -> ThumbnailImage? {
        let traceKey = ReadKey(id: item.id, tier: .grid).trace
        let began = ContinuousClock.now
        guard let source = previewSource, let previewURL = await source(item) else {
            Trace.note("\(traceKey) no immich preview \(Trace.ms(since: began))")
            return nil
        }
        let traits = await volumes.traits(for: previewURL)
        guard traits.isMounted else { return nil }
        let queue = await scheduler.queue(for: traits)
        Trace.note("\(traceKey) immich preview found \(Trace.ms(since: began))")
        let rendered = try? await gated(ReadKey(id: item.id, tier: .grid), on: queue, priority: priority) {
            try await self.renderPreview(at: previewURL)
        }
        if rendered == nil { Trace.note("\(traceKey) immich preview failed, reading original") }
        return rendered
    }

    // MARK: - Visible first

    private enum GridRead: Sendable {
        case stored(Data)
        case rendered((image: ThumbnailImage, interpretation: ColorInterpretationID))
    }

    /// The user is now looking at this: move its read ahead of the look-ahead.
    ///
    /// Nearly every tile a scroll reaches was prefetched first, and nearly
    /// every frame an arrow key reaches was preloaded as a neighbour — both
    /// queued at the prefetch priority. Left there, the tile on screen waited
    /// behind every older prefetch, three at a time over the NAS, and the
    /// frame just opened in the viewer behind both.
    ///
    /// Only ever raises. A read that has already started is left alone; there
    /// is nothing to overtake.
    func promote(_ key: ReadKey, to priority: WorkPriority) async {
        guard priority > (promotions[key] ?? .opportunistic) else { return }
        promotions[key] = priority
        Trace.note("\(key.trace) promote to p\(priority.rawValue)\(queuedReads[key] == nil ? " (not queued yet)" : "")")
        guard let queued = queuedReads[key] else { return }
        await queued.queue.reprioritize(queued.ticket, to: priority)
    }

    /// A claim on a volume's link for reads that bypass its queue.
    struct VolumeHold: Sendable {
        let queue: VolumeWorkQueue
        let id: UInt64
    }

    func isOnLocalVolume(_ item: Asset) async -> Bool {
        await volumes.traits(for: item.url).isLocal
    }

    /// Holds background work off this item's volume; see
    /// `VolumeWorkQueue.beginHold`.
    func beginHold(for item: Asset) async -> VolumeHold? {
        await beginHold(forFileAt: item.url)
    }

    /// The same for a file known only by its location: a publish read.
    func beginHold(forFileAt url: URL) async -> VolumeHold? {
        let traits = await volumes.traits(for: url)
        guard traits.isMounted else { return nil }
        let queue = await scheduler.queue(for: traits)
        return VolumeHold(queue: queue, id: await queue.beginHold())
    }

    /// A bandwidth-bound read that `promote(_:to:)` can find and move.
    private func gated<T: Sendable>(
        _ key: ReadKey,
        on queue: VolumeWorkQueue,
        priority: WorkPriority,
        operation: @escaping @Sendable () async throws -> T
    ) async throws -> T {
        let ticket = await queue.makeTicket()
        queuedReads[key] = (queue, ticket)
        // Only our own entry: a cancelled read and its replacement can overlap.
        defer { if queuedReads[key]?.ticket == ticket { queuedReads[key] = nil } }
        let effective = max(priority, promotions[key] ?? priority)
        let queuedAt = ContinuousClock.now
        let trace = key.trace
        Trace.note("\(trace) queued p\(effective.rawValue)")
        do {
            return try await queue.run(.bandwidthBound, priority: effective, ticket: ticket) {
                let admittedAt = ContinuousClock.now
                Trace.note("\(trace) admitted after \(Trace.ms(since: queuedAt))")
                defer { Trace.note("\(trace) read+render \(Trace.ms(since: admittedAt))") }
                return try await operation()
            }
        } catch {
            // Domain and code only: error descriptions carry file paths, and
            // the trace never names the user's files.
            let ns = error as NSError
            Trace.note("\(trace) ended without a result after \(Trace.ms(since: queuedAt)): \(ns.domain) \(ns.code)")
            throw error
        }
    }

    private nonisolated func storedTileData(_ request: ThumbnailRequest) async -> Data? {
        guard let entry = try? await store.fetch([request])[request.key],
              case .inline(let data) = entry.payload
        else { return nil }
        return data
    }

    @concurrent
    private nonisolated func renderPreview(at url: URL) async throws -> ThumbnailImage {
        try stills.thumbnail(for: url, kind: .photo, tier: .grid)
    }

    /// The viewer's tier: 3200 px, cached as a file rather than a blob.
    ///
    /// Generated only on view, never during a scan — a shoot's worth of these is
    /// gigabytes, and almost all of them are for frames nobody opens.
    func loupeThumbnail(for item: Asset, priority: WorkPriority) async -> DecodedThumbnail? {
        defer { promotions[ReadKey(id: item.id, tier: .loupe)] = nil }
        Trace.note("\(ReadKey(id: item.id, tier: .loupe).trace) start \(item.kind) p\(priority.rawValue)")
        let key = await storedKey(for: item, tier: Self.loupeTier)
        let request = ThumbnailRequest(key: key, source: item.thumbnailSource)

        if let entry = try? await store.fetch([request])[key],
           case .file(let relativePath, _) = entry.payload,
           let data = await previews.read(relativePath),
           let decoded = await Self.decode(data) {
            return decoded
        }

        guard !Task.isCancelled else { return nil }
        let traits = await volumes.traits(for: item.url)
        guard traits.isMounted else { return nil }

        let queue = await scheduler.queue(for: traits)
        do {
            let (rendered, interpretation) = try await gated(
                ReadKey(id: item.id, tier: .loupe), on: queue, priority: priority
            ) {
                try await self.renderWithTreatment(item, tier: .loupe)
            }
            let correctedKey = ThumbnailKey(
                fileID: item.fileID,
                tier: Self.loupeTier,
                colorInterpretationID: interpretation
            )
            await savePreview(rendered, for: correctedKey, of: item)
            return await Self.decode(rendered.data)
        } catch {
            return nil
        }
    }

    /// The true render: Core Image, cached, and only ever for a frame someone
    /// has actually opened.
    ///
    /// Deliberately has no prefetch path. A demosaic is seconds of work and
    /// tens of megabytes; speculating one for a frame the user is arrowing past
    /// would spend the volume's whole budget on frames nobody looked at.
    func fullThumbnail(for item: Asset, priority: WorkPriority) async -> DecodedThumbnail? {
        guard item.kind.isStill else { return nil }
        defer { promotions[ReadKey(id: item.id, tier: .full)] = nil }
        Trace.note("\(ReadKey(id: item.id, tier: .full).trace) start \(item.kind) p\(priority.rawValue)")
        let key = await storedKey(for: item, tier: Self.fullTier)
        let request = ThumbnailRequest(key: key, source: item.thumbnailSource)

        if let entry = try? await store.fetch([request])[key],
           case .file(let relativePath, _) = entry.payload,
           let data = await previews.read(relativePath),
           let decoded = await Self.decode(data) {
            return decoded
        }

        guard !Task.isCancelled else { return nil }
        let traits = await volumes.traits(for: item.url)
        guard traits.isMounted else { return nil }

        let queue = await scheduler.queue(for: traits)
        do {
            let rendered = try await gated(ReadKey(id: item.id, tier: .full), on: queue, priority: priority) {
                try await self.render(item, tier: .full)
            }
            await savePreview(rendered, for: key, of: item)
            return await Self.decode(rendered.data)
        } catch {
            return nil
        }
    }

    /// Keeps a rendered preview for next time, while the disk has room. Short of
    /// space it is simply not kept: the picture still shows, and the next look at
    /// it reads the original again.
    private func savePreview(_ rendered: ThumbnailImage, for key: ThumbnailKey, of item: Asset) async {
        guard await cacheKeeper.allowsNewPreview() else {
            Trace.note("preview not cached: disk short of space")
            return
        }
        let relativePath = previews.relativePath(for: key, format: rendered.format)
        // The row is written only if the bytes landed: a row pointing at a
        // file that does not exist reads as a hit forever and shows nothing.
        guard (try? await previews.write(rendered.data, to: relativePath)) != nil else { return }
        let bytes = Int64(rendered.data.count)
        try? await store.store(
            .file(relativePath: relativePath, byteCount: bytes),
            for: key,
            source: item.thumbnailSource,
            pixelWidth: rendered.pixelWidth,
            pixelHeight: rendered.pixelHeight,
            format: rendered.format.rawValue,
            schemaVersion: Self.schemaVersion
        )
        await cacheKeeper.noteWritten(bytes: bytes)
    }

    /// Which renderer a still gets depends on the tier, and the split is the
    /// whole performance story:
    ///
    /// - **Grid and loupe** go through `ImageThumbnailer` — Image I/O, and for
    ///   RAW the JPEG the camera embedded. Demosaicing ten thousand frames
    ///   nobody has opened is the single most expensive mistake available here,
    ///   and `ImageThumbnailer` owns that branch.
    /// - **The full tier** goes through Core Image, for RAW *and* for
    ///   JPEG/HEIC/TIFF alike. Generated once per frame, on view, and cached —
    ///   which is the condition PLAN.md attaches to a real render.
    @concurrent
    private nonisolated func render(
        _ item: Asset,
        tier: MirumeMedia.ThumbnailTier = .grid
    ) async throws -> ThumbnailImage {
        switch item.kind {
        case .photo, .raw:
            if tier == .full {
                return try coreImage.render(url: item.url, kind: item.kind, tier: tier)
            }
            return try stills.thumbnail(for: item.url, kind: item.kind, tier: tier)
        case .video:
            return try await renderWithTreatment(item, tier: tier).image
        case .companion, .unsupported:
            throw ThumbnailError.unsupportedKind(item.url)
        }
    }

    /// A tile through the interpretation the file itself settles.
    ///
    /// We are about to read the file anyway, so this is where detection is
    /// free: the tile is generated through whatever it concludes and stored
    /// under that interpretation rather than under the one we guessed with.
    /// One `AVURLAsset` carries detection, the composition and the poster
    /// frame — three `moov` parses became one.
    @concurrent
    private nonisolated func renderWithTreatment(
        _ item: Asset,
        tier: MirumeMedia.ThumbnailTier
    ) async throws -> (image: ThumbnailImage, interpretation: ColorInterpretationID) {
        switch item.kind {
        case .photo, .raw:
            return (try await render(item, tier: tier), .none)
        case .video:
            let asset = AVURLAsset(
                url: item.url,
                options: [AVURLAssetPreferPreciseDurationAndTimingKey: false]
            )
            let treatment = await logCorrections.treatment(for: item, asset: asset)
            // Rendered at the tile's size, not the player's UHD cap: the cube
            // is the same, so tile and player still agree.
            let composition = await logCorrections.composition(
                for: item, treatment: treatment, asset: asset,
                maxRenderDimension: CGFloat(tier.maxPixelSize)
            )
            let image = try await videos.thumbnail(
                for: asset, url: item.url, tier: tier, videoComposition: composition
            )
            return (image, treatment.interpretation)
        case .companion, .unsupported:
            throw ThumbnailError.unsupportedKind(item.url)
        }
    }

    /// Decoded here rather than at draw time: `CGImage` decodes lazily by
    /// default, which would move every tile's decode onto the main thread at
    /// the exact moment it is trying to scroll.
    @concurrent
    private nonisolated static func decode(_ data: Data) async -> DecodedThumbnail? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        let options: [CFString: Any] = [
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceShouldCache: true,
        ]
        guard let image = CGImageSourceCreateImageAtIndex(source, 0, options as CFDictionary) else {
            return nil
        }
        return DecodedThumbnail(image: image)
    }
}

/// What an edited grid tile shows: a recipe, and the file it renders from.
///
/// The tile's own identity can differ from both. A RAW+JPEG pair's tile is
/// the JPEG, but the edit is the RAW's and is rendered from it.
nonisolated struct GridEdit: Sendable {
    let hash: String
    /// Whose recipe it is.
    let recipeID: AssetID
    /// The file it renders.
    let source: Asset
}
