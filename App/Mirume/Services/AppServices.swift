import Foundation
import MirumeCoordinator
import MirumeDB
import MirumeIngest
import MirumeMedia

/// Everything the process opens exactly once.
///
/// One `LibraryDatabase`, one `ThumbnailStore`, and — importantly — one
/// `ScanScheduler` shared between scanning and thumbnail generation. The budget
/// belongs to the volume, not to the feature: if the scanner and the grid each
/// had their own scheduler, a NAS would see twice its concurrency cap and the
/// careful bandwidth-bound limit of 3 would quietly become 6.
@MainActor
final class AppServices {
    let location: DatabaseLocation
    let library: LibraryDatabase
    let thumbnailStore: ThumbnailStore
    let scheduler: ScanScheduler
    let coordinator: ScanCoordinator
    let thumbnails: ThumbnailProvider
    let previews: PreviewFileStore
    /// The limits on the thumbnail cache: see `ThumbnailCachePolicy`.
    let cacheKeeper: ThumbnailCacheKeeper
    /// Log detection and correction. Shared, because its caches are per-clip
    /// and per-profile rather than per-view.
    let logCorrections: LogCorrectionService
    /// Full EXIF and container metadata for the inspector. Shared so that
    /// arrowing from the grid into the viewer and back re-uses one read of the
    /// file rather than two.
    let metadataReader = MetadataReader()
    /// Ref-counted registry of every `.mirume` project currently open in
    /// this process, plus the single shared project history stream.
    let projects: ProjectRegistry
    /// Legacy `UserDefaults["recentProjects"]` backing shared across windows.
    let legacyRecents: LegacyRecentsStore
    /// Per-asset single-writer edit lease coordinator across all windows.
    let editLeases = EditLeaseRegistry()
    /// The Immich account and its local mirror. Present whether or not one is
    /// configured: with none, it answers nothing and costs an indexed miss.
    let immich: ImmichService
    /// Immich album management. On whenever an account exists, because every
    /// write it makes is an explicit command from the grid or the sidebar.
    let albums: ImmichAlbumService
    /// The bin commands — the one delete this app performs on the server, and
    /// its inverse. Gated on the server's own trash setting by the caller.
    let trash: ImmichTrashService
    /// The library's own album management: DB writes with no server, on for
    /// every household — an album should not need an account.
    let localAlbums: LocalAlbumService
    /// The tag sidecar writer — a no-op until the user turns it on, and never
    /// inside Immich's own folders.
    let tagSidecars: TagSidecars
    /// The rating & color-label sidecar writer — off by default, never inside
    /// Immich's own folders or camera cards.
    let ratingSidecars: RatingSidecars
    /// The develop `.xmp` sidecar writer — one serialized writer across all
    /// windows, observing `LibraryDatabase` directly.
    let developSidecars: DevelopSidecars
    /// Camera card detection, reading, fingerprinting, and ejection — shared
    /// across all windows so an inserted card is read once.
    let cards: CardService
    /// The import session: dropped photos and folders browsed like a card,
    /// shared across all windows.
    let importSession: ImportSessionService
    /// What this session's scans skipped and why, for the Activity window.
    /// Here rather than on the library model because that window is a scene
    /// of its own and finds everything through the launch state.
    let activity = ActivityLog()
    /// Several people, one set of pictures: the team journal on the NAS
    /// (docs/TEAM-SYNC.md). Idle until the library joins a team.
    let team: TeamService
    /// Publishing edited photos to Immich: off until configured and verified.
    private(set) var publishing: ImmichPublishService!

    private var maintenance: Task<Void, Never>?

    init() throws {
        location = try Self.libraryLocation()
        try location.prepare()
        library = try LibraryDatabase(location: location)
        projects = ProjectRegistry(
            location: location,
            library: library,
            untitledName: ProjectSession.untitledName
        )
        legacyRecents = LegacyRecentsStore(ownUntitled: projects.untitledURL)
        thumbnailStore = try ThumbnailStore(location: location)
        scheduler = ScanScheduler()
        // Pass B asks the Immich mirror first. One indexed lookup per batch,
        // and nothing at all when no account exists.
        coordinator = ScanCoordinator(
            library: library,
            scheduler: scheduler,
            externalMetadata: ImmichMetadataProvider(library: library)
        )
        previews = PreviewFileStore(location: location)
        cacheKeeper = ThumbnailCacheKeeper(store: thumbnailStore, previews: previews, directory: location.directory)
        // LUTs beside the library rather than at the media module's fixed
        // default, so they follow the build flavour (and a diagnostic
        // library directory) like everything else in it.
        let logCorrections = LogCorrectionService(
            library: library,
            luts: LUTLibrary(directory: location.directory.appending(path: "LUTs", directoryHint: .isDirectory))
        )
        self.logCorrections = logCorrections
        let immichPreviews = ImmichPreviewResolver(library: library)
        immich = ImmichService(library: library, previews: immichPreviews)
        thumbnails = ThumbnailProvider(
            pipeline: ThumbnailPipeline(
                store: thumbnailStore,
                previews: previews,
                cacheKeeper: cacheKeeper,
                scheduler: scheduler,
                logCorrections: logCorrections,
                recipeSource: { [library] id in (try? await library.recipe(for: id)) ?? nil },
                lutSource: { recipe in try? await LUTCatalog.shared.pinned(for: recipe).get() },
                previewSource: { item in
                    // Read per tile rather than captured: the toggle in
                    // Settings should take effect on the next miss, not the
                    // next launch.
                    let enabled = UserDefaults.standard.object(
                        forKey: AppSettings.Key.immichPreviewThumbnails
                    ) as? Bool ?? true
                    guard enabled else { return nil }
                    return await immichPreviews.previewURL(for: item.fileID)
                }
            ),
            logCorrections: logCorrections
        )
        Trace.note("trace on")
        // Always running, so turning the setting on needs no relaunch. With it
        // off, this is a defaults lookup every two seconds.
        Task.detached { [scheduler] in
            while true {
                if Trace.isEnabled {
                    for queue in await scheduler.allQueues() {
                        let snapshot = await queue.snapshot()
                        Trace.note(snapshot.description)
                    }
                }
                try? await Task.sleep(for: .seconds(2))
            }
        }
        immich.start()
        team = TeamService(library: library, luts: LUTCatalog.store)
        team.start()
        team.watchEditing(editLeases)
        albums = ImmichAlbumService(library: library, immich: immich)
        trash = ImmichTrashService(library: library, immich: immich)
        localAlbums = LocalAlbumService(library: library)
        tagSidecars = TagSidecars(library: library)
        ratingSidecars = RatingSidecars(library: library)
        developSidecars = DevelopSidecars(database: library)
        cards = CardService(
            location: location,
            library: library,
            coordinator: coordinator,
            activity: activity
        )
        cards.start()
        importSession = ImportSessionService(library: library, coordinator: coordinator, activity: activity)
        importSession.start()
        publishing = ImmichPublishService(
            library: library, coordinator: coordinator, immich: immich,
            dataFolders: Self.dataFolders(location),
            // Reads of originals for publishing hold the volume's link like
            // the viewer's do, so they share it fairly with a scan.
            holdVolume: { [thumbnails] url in
                guard let hold = await thumbnails.beginHold(forFileAt: url) else { return nil }
                return { await thumbnails.endHold(hold) }
            })
        publishing.start()
        editLeases.onAssetFullyReleased = { [weak publishing] id in
            publishing?.noteIdle(id)
        }
        startMaintenance()
        purgeStaleThumbnails()
        // Once at launch for everything; `cacheKeeper` watches during the session.
        Task { [cacheKeeper] in await cacheKeeper.trimAtLaunch() }
    }

    /// Our own folders, which an export or an edits folder may not be in.
    private static func dataFolders(_ location: DatabaseLocation) -> [URL] {
        let fm = FileManager.default
        var folders = [location.directory]
        if let support = fm.urls(for: .applicationSupportDirectory, in: .userDomainMask).first {
            folders.append(support.appendingPathComponent("Mirume", isDirectory: true))
            folders.append(support.appendingPathComponent("Mirume Debug", isDirectory: true))
        }
        if let caches = fm.urls(for: .cachesDirectory, in: .userDomainMask).first {
            folders.append(caches.appendingPathComponent(Bundle.main.bundleIdentifier ?? "Mirume", isDirectory: true))
        }
        return folders
    }

    /// Application Support — its own folder per build flavour, see
    /// `BuildFlavor` — unless a Debug build is told otherwise.
    ///
    /// `MIRUME_LIBRARY_DIR` gives a diagnostic run its own library,
    /// thumbnail cache and projects, so it can be pointed at a synthetic tree
    /// without ever opening the user's library or anything it references.
    static func libraryLocation() throws -> DatabaseLocation {
        #if DEBUG
        if let path = ProcessInfo.processInfo.environment["MIRUME_LIBRARY_DIR"], !path.isEmpty {
            return DatabaseLocation(directory: URL(filePath: path, directoryHint: .isDirectory))
        }
        #endif
        BuildFlavor.migrateLegacySupportFolderIfNeeded()
        return try DatabaseLocation.applicationSupport(folderName: BuildFlavor.supportFolderName)
    }

    /// Drops every tile rendered by an older pipeline.
    ///
    /// `ThumbnailPipeline.schemaVersion` is written into each row, but `fetch`
    /// matches on source state alone and never looks at it — so bumping the
    /// number invalidated nothing until this compared it against the last
    /// version the store was purged to. Tiles under the old log rendering went
    /// on disagreeing with the player, which is the exact mismatch the bump
    /// was meant to end.
    private func purgeStaleThumbnails() {
        Task { [thumbnailStore, previews] in
            let current = ThumbnailPipeline.schemaVersion
            let recorded = (try? await thumbnailStore.metaValue(forKey: ThumbnailStore.schemaVersionKey))
                .flatMap { Int($0) } ?? 0
            guard recorded < current else { return }
            // The marker moves only once the purge has actually happened: a
            // failed purge with the version recorded would serve stale tiles
            // forever with nothing left to notice.
            guard let dropped = try? await thumbnailStore.purgeEntries(olderThanSchemaVersion: current) else { return }
            await previews.remove(dropped)
            try? await thumbnailStore.setMetaValue(String(current), forKey: ThumbnailStore.schemaVersionKey)
        }
    }

    /// Access times accumulate in memory inside `ThumbnailStore` — recording
    /// each one as it happens would mean a write per cell per scroll frame. The
    /// app is what turns that buffer into something the LRU can sort on.
    private func startMaintenance() {
        maintenance = Task { [thumbnailStore, cacheKeeper] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(30))
                guard !Task.isCancelled else { return }
                try? await thumbnailStore.flushAccessLog()
                await cacheKeeper.checkFreeSpace()
            }
        }
    }

    /// Clears the thumbnail cache on disk and in memory. Photos, ratings and edits
    /// are in no part of it.
    func clearThumbnailCache() async {
        await cacheKeeper.clear()
        thumbnails.forgetDecodedImages()
    }

    /// Called from `applicationWillTerminate`, which cannot await.
    ///
    /// Blocking the main thread at quit is acceptable here and the alternative
    /// is not: without the final flush, everything viewed since the last
    /// 30-second tick looks untouched to eviction.
    func shutdown() {
        maintenance?.cancel()
        maintenance = nil
        cards.stop()
        importSession.stop()
        developSidecars.stop()
        // Every open project's lock and last view state, before the access log:
        // a lock left behind costs another machine a five-minute wait.
        projects.shutdownAll()

        let store = thumbnailStore
        let finished = DispatchSemaphore(value: 0)
        Task.detached {
            try? await store.flushAccessLog()
            finished.signal()
        }
        // A quit that hangs on a busy database is worse than a lost access log.
        _ = finished.wait(timeout: .now() + 2)
    }
}
