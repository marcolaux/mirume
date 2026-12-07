import AppKit
import MirumeCore
import MirumeDB
import Observation

/// Opening the library is the one thing that can fail before there is any UI to
/// fail into, so it gets its own phase rather than being folded into the model.
@MainActor
@Observable
final class LaunchState {
    enum Phase {
        case opening
        /// A one-time rewrite of the library, off the main thread. It takes from
        /// seconds to a minute, too long to sit behind a spinner saying nothing.
        case upgrading(LibraryUpgradePhase)
        case ready(AppServices)
        /// `DatabaseLocation.prepare()` refuses a non-local directory loudly —
        /// a library on a network volume corrupts under WAL — so this is a real
        /// state a user can reach, not just a theoretical error path.
        case failed(String)
    }

    private(set) var phase: Phase = .opening
    private var terminationObserver: (any NSObjectProtocol)?
    /// The app-level source every menu command reads instead of
    /// `@FocusedValue` — dynamically tracks whichever library window is key.
    let commands = CommandSource()
    @ObservationIgnored weak var windowManager: WindowManager? {
        didSet { commands.windowManager = windowManager }
    }

    var services: AppServices? {
        if case .ready(let services) = phase { return services }
        return nil
    }

    func openLibraryIfNeeded() {
        guard case .opening = phase else { return }
        do {
            let location = try AppServices.libraryLocation()
            guard try LibraryDatabase.upgradeNeeded(at: location) else {
                finishOpening()
                return
            }
            phase = .upgrading(.backup)
            Task { [weak self] in
                do {
                    try await LibraryDatabase.upgrade(at: location) { [weak self] step in
                        Task { @MainActor [weak self] in self?.noteUpgrade(step) }
                    }
                    self?.finishOpening()
                } catch {
                    self?.phase = .failed(Self.message(for: error))
                }
            }
        } catch {
            phase = .failed(Self.message(for: error))
        }
    }

    /// Hops can land late, so one arriving after the upgrade ended changes nothing.
    private func noteUpgrade(_ step: LibraryUpgradePhase) {
        guard case .upgrading = phase else { return }
        phase = .upgrading(step)
    }

    private func finishOpening() {
        do {
            let services = try AppServices()
            commands.services = services
            phase = .ready(services)
            observeTermination(services)
            installOpenRequestRouting()
        } catch {
            phase = .failed(Self.message(for: error))
        }
    }

    private func installOpenRequestRouting() {
        OpenRequests.shared.routeSelections { [weak self] names, folder in
            Task { @MainActor [weak self] in
                guard let windowManager = self?.windowManager else { return }
                let controller = await windowManager.activeOrCreateController()
                controller.projectModel?.ingestSelection(names, in: folder)
            }
        }
        OpenRequests.shared.route { [weak self] urls in
            Task { @MainActor [weak self] in
                guard let windowManager = self?.windowManager else { return }
                let styleFiles = urls.filter { $0.pathExtension == StyleFile.fileExtension }
                let remaining = urls.filter { $0.pathExtension != StyleFile.fileExtension }
                let projects = remaining.filter { $0.pathExtension == ProjectDocument.fileExtension }
                let media = remaining.filter { $0.pathExtension != ProjectDocument.fileExtension }

                if !styleFiles.isEmpty {
                    let target = await windowManager.activeOrCreateController()
                    if let develop = target.workspace?.activeTab.develop {
                        StyleFiles.importFiles(styleFiles, into: develop)
                    }
                }

                var mediaTarget: LibraryWindowController?
                for projectURL in projects {
                    mediaTarget = await windowManager.openProjectURL(projectURL)
                }

                if !media.isEmpty {
                    let target: LibraryWindowController
                    if let mediaTarget {
                        target = mediaTarget
                    } else {
                        target = await windowManager.activeOrCreateController()
                    }
                    target.projectModel?.ingest(media)
                }
            }
        }
    }

    /// How long a quit waits for the last edit to be written. The library is
    /// local, so its save takes milliseconds; a sidecar on a slow NAS may not
    /// make it, and `DevelopSidecars` writes what it owes at the next launch.
    private static let quitBudget: Duration = .seconds(2)
    private var quitReply: (() -> Void)?

    /// `applicationShouldTerminate`, before `willTerminate`: flushes pending
    /// edits across every open window (and any recently closed window) plus
    /// develop sidecars within `quitBudget`.
    func finishBeforeTerminating(reply: @escaping () -> Void) -> Bool {
        guard case .ready(let services) = phase else { return true }
        // A second quit while the first waits keeps the first's reply.
        guard quitReply == nil else { return false }
        quitReply = reply
        let sidecars = services.developSidecars
        let windowManager = self.windowManager
        Task { [weak self] in
            let saved = await windowManager?.finishAllSaving() ?? []
            await sidecars.flush(also: saved)
            self?.answerQuit()
        }
        Task { [weak self] in
            try? await Task.sleep(for: Self.quitBudget)
            self?.answerQuit()
        }
        return false
    }

    private func answerQuit() {
        guard let reply = quitReply else { return }
        quitReply = nil
        reply()
    }

    /// The thumbnail store buffers access times in memory, so quitting without
    /// this loses the LRU ordering for the whole session.
    private func observeTermination(_ services: AppServices) {
        terminationObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.willTerminateNotification,
            object: nil,
            queue: .main
        ) { _ in
            MainActor.assumeIsolated { services.shutdown() }
        }
    }

    private static func message(for error: LibraryUpgradeError) -> String {
        switch error {
        case let .insufficientSpace(needed, available):
            let format = ByteCountFormatter()
            return String(localized: "Updating the library needs \(format.string(fromByteCount: needed)) of free disk space, and there is \(format.string(fromByteCount: available)). Nothing was changed.")
        case let .damaged(detail):
            return String(localized: "The library failed its integrity check, so it was left as it is: \(detail)")
        case let .backupFailed(detail):
            return String(localized: "The library’s backup failed its check, so nothing was changed: \(detail)")
        case .verificationFailed:
            return String(localized: "The updated library did not match the original, so nothing was changed. Your library is as it was.")
        case let .checkFailed(detail, backup, log):
            return String(localized: "The library was updated, but a check after it disagrees: \(detail)\nA complete backup of the library is at \(backup.path(percentEncoded: false)).\nThe details are in \(log.path(percentEncoded: false)).")
        }
    }

    private static func message(for error: any Error) -> String {
        if case DatabaseSetupError.libraryIsNewer = error {
            return String(localized: "This library was updated by a newer version of Mirume. Open it with that version.")
        }
        if let setup = error as? DatabaseSetupError { return setup.description }
        if let upgrade = error as? LibraryUpgradeError { return message(for: upgrade) }
        return error.localizedDescription
    }
}
