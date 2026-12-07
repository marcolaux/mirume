import AppKit
import Foundation
import MirumeCoordinator
import MirumeCore
import MirumeDB
import MirumeIngest
import Observation

/// Process-wide camera card monitoring, reading, fingerprinting, and ejection.
///
/// One instance lives on `AppServices` so inserting an SD card with multiple
/// windows open fingerprints and reads the card exactly once, while every
/// window's sidebar observes the live `mountedCards`, `cardRoots`,
/// `readingCards`, `ejectingCards`, `newFileCounts`, and `importedByCard`.
@MainActor
@Observable
final class CardService {
    /// Camera cards mounted right now, live.
    private(set) var mountedCards: [CameraCard] = []
    /// Each card's root in the library, once a read has registered it.
    private(set) var cardRoots: [VolumeID: RootID] = [:]
    /// Cards being read or fingerprinted right now, for the sidebar row's spinner.
    private(set) var readingCards: Set<VolumeID> = []
    /// Cards currently being ejected.
    private(set) var ejectingCards: Set<VolumeID> = []
    /// Per card, the files not yet imported, for the sidebar row's badge.
    private(set) var newFileCounts: [VolumeID: Int] = [:]
    /// Per card, the files already safe elsewhere, for the grid to dim.
    private(set) var importedByCard: [VolumeID: Set<FileID>] = [:]
    /// Bumped on every `NSWorkspace` mount/unmount notification and after every
    /// card probe completes, so windows refresh their `mountedVolumes` without
    /// installing duplicate workspace observers.
    private(set) var mountVersion = 0
    /// Bumped when a card read finishes with new metadata so windows can refresh
    /// log interpretations for clips.
    private(set) var logRefreshVersion = 0
    /// Cards currently being copied from by any window's import run.
    private(set) var importingCards: [VolumeID: Int] = [:]
    /// Latest card read error message (if any), surfaced as non-fatal trace/notice.
    private(set) var lastReadFailure: String?

    @ObservationIgnored private let location: DatabaseLocation
    @ObservationIgnored private let library: LibraryDatabase
    @ObservationIgnored private let coordinator: ScanCoordinator
    @ObservationIgnored private let activity: ActivityLog
    @ObservationIgnored private var cardProbe: Task<Void, Never>?
    @ObservationIgnored private var cardReads: [VolumeID: (token: UUID, task: Task<Void, Never>)] = [:]
    @ObservationIgnored private var mountObservers: [any NSObjectProtocol] = []

    init(
        location: DatabaseLocation,
        library: LibraryDatabase,
        coordinator: ScanCoordinator,
        activity: ActivityLog
    ) {
        self.location = location
        self.library = library
        self.coordinator = coordinator
        self.activity = activity
    }

    func start() {
        guard mountObservers.isEmpty else { return }
        let center = NSWorkspace.shared.notificationCenter
        for name in [NSWorkspace.didMountNotification, NSWorkspace.didUnmountNotification] {
            mountObservers.append(
                center.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                    MainActor.assumeIsolated {
                        self?.mountVersion &+= 1
                        self?.refreshCards()
                    }
                }
            )
        }
        mountVersion &+= 1
        refreshCards()
    }

    func stop() {
        let center = NSWorkspace.shared.notificationCenter
        for observer in mountObservers { center.removeObserver(observer) }
        mountObservers.removeAll()
        cardProbe?.cancel()
        cardProbe = nil
        for (_, entry) in cardReads { entry.task.cancel() }
        cardReads.removeAll()
    }

    func isReading(_ card: VolumeID) -> Bool { readingCards.contains(card) }
    func newFileCount(_ card: VolumeID) -> Int? { newFileCounts[card] }
    func isImporting(_ card: VolumeID) -> Bool { (importingCards[card] ?? 0) > 0 }

    func beginImport(cardID: VolumeID) {
        importingCards[cardID, default: 0] += 1
    }

    func endImport(cardID: VolumeID) {
        guard let count = importingCards[cardID] else { return }
        if count <= 1 {
            importingCards.removeValue(forKey: cardID)
        } else {
            importingCards[cardID] = count - 1
        }
    }

    private var cardImporter: CardImporter {
        CardImporter(library: library, appDataFolders: [location.directory])
    }

    /// Off the main actor: asks every mounted volume what it is, so a quiet
    /// NAS never holds up any window.
    func refreshCards() {
        cardProbe?.cancel()
        cardProbe = Task { [weak self, library] in
            let cards = await Self.probeCards()
            guard !Task.isCancelled else { return }
            for card in cards {
                do {
                    try await library.noteCardMounted(card.traits)
                } catch {
                    Trace.note("card \(card.name) could not be recorded: \(error)")
                }
            }
            guard !Task.isCancelled, let self else { return }
            let previous = Set(self.mountedCards.map(\.id))
            let present = Set(cards.map(\.id))
            Trace.note("cards mounted: \(cards.map(\.name)) (was \(previous.count), now \(present.count))")
            self.mountedCards = cards
            for gone in previous.subtracting(present) {
                self.cardReads[gone]?.task.cancel()
                self.cardReads[gone] = nil
                self.readingCards.remove(gone)
            }
            for card in cards where !previous.contains(card.id) { self.readCard(card) }
            self.mountVersion &+= 1
        }
    }

    @concurrent
    private nonisolated static func probeCards() async -> [CameraCard] {
        CameraCard.mounted()
    }

    /// Reads a card into the library, without making it part of any project.
    func readCard(_ card: CameraCard) {
        guard cardReads[card.id] == nil else { return }
        let token = UUID()
        readingCards.insert(card.id)
        Trace.note("card \(card.name) read start")
        let importer = cardImporter
        let task = Task { [weak self, library, coordinator, activity] in
            do {
                try await library.registerVolume(card.traits, name: card.name)
                try await library.noteCardMounted(card.traits)
                let rootID = try await library.registerRoot(
                    volumeID: card.id,
                    path: card.url.path(percentEncoded: false),
                    displayName: card.name
                )
                self?.cardRootKnown(rootID, for: card.id)

                let run = activity.begin()
                var found = 0
                var metadataRead = 0
                for await event in await coordinator.ingest([card.url]) {
                    switch event {
                    case .rootRegistered(_, let url): activity.registered(url, in: run)
                    case .progress(let progress): activity.update(progress, in: run)
                    case .ingested(let ids): found += ids.count
                    case .issue(let issue): activity.record(issue, in: run)
                    case .failed(let failure): activity.record(failure, in: run)
                    case .finished(let progress):
                        metadataRead = progress.metadataRead
                        activity.end(run, progress: progress)
                    default: break
                    }
                }
                activity.end(run)
                Trace.note("card \(card.name) read \(found) file(s)\(Task.isCancelled ? ", cancelled" : "")")
                guard !Task.isCancelled, let self else {
                    self?.finishReading(card.id, token: token)
                    return
                }
                if metadataRead > 0 { self.logRefreshVersion &+= 1 }
                await self.refreshCard(card.id)
                await importer.fingerprint(rootID: rootID, cardURL: card.url, volumeID: card.id)
                await self.refreshCard(card.id)
                Trace.note("card \(card.name) read done, \(self.newFileCounts[card.id] ?? 0) new")
            } catch {
                Trace.note("card \(card.name) could not be read: \(error)")
                self?.lastReadFailure = error.localizedDescription
            }
            self?.finishReading(card.id, token: token)
        }
        cardReads[card.id] = (token, task)
    }

    private func finishReading(_ id: VolumeID, token: UUID) {
        guard cardReads[id]?.token == token else { return }
        cardReads[id] = nil
        readingCards.remove(id)
    }

    private func cardRootKnown(_ rootID: RootID, for card: VolumeID) {
        guard cardRoots[card] != rootID else { return }
        cardRoots[card] = rootID
    }

    /// Which of the card's files are already imported, and how many are not.
    func refreshCard(_ id: VolumeID) async {
        guard let rootID = cardRoots[id],
              let files = try? await library.cardFiles(in: rootID)
        else { return }
        let shown = files.filter(\.kind.isDisplayable)
        importedByCard[id] = Set(shown.filter(\.isImported).map(\.id))
        newFileCounts[id] = shown.count { !$0.isImported }
    }

    /// Ejects a card the way Finder's eject button does. Returns an error
    /// message if unmounting failed so the triggering window can show it.
    func ejectCard(_ id: VolumeID, onFailure: @escaping (String) -> Void) {
        guard let card = mountedCards.first(where: { $0.id == id }),
              !isImporting(id), ejectingCards.insert(id).inserted
        else { return }
        Trace.note("card \(card.name) eject requested")
        cardReads[id]?.task.cancel()
        let reading = cardReads[id]?.task
        Task { [weak self] in
            await reading?.value
            var failure = await Self.unmount(card.url)
            if failure != nil {
                try? await Task.sleep(for: .seconds(1))
                failure = await Self.unmount(card.url)
            }
            self?.ejectingCards.remove(id)
            guard let failure else {
                Trace.note("card \(card.name) ejected")
                return
            }
            Trace.note("card \(card.name) eject failed: \(failure)")
            let user = (failure.userInfo[NSFileManagerUnmountDissentingProcessIdentifierErrorKey] as? NSNumber)
                .flatMap { NSRunningApplication(processIdentifier: $0.int32Value)?.localizedName }
            let message = if let user {
                String(localized: "“\(card.name)” couldn’t be ejected because \(user) is using it.")
            } else {
                String(localized: "“\(card.name)” couldn’t be ejected. Another app may be using it.")
            }
            onFailure(message)
        }
    }

    @concurrent
    private nonisolated static func unmount(_ url: URL) async -> NSError? {
        do {
            try await FileManager.default.unmountVolume(at: url, options: [.allPartitionsAndEjectDisk])
            return nil
        } catch {
            return error as NSError
        }
    }
}
