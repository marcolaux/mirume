import Foundation
import Observation
import Sparkle

/// Wraps Sparkle's `SPUStandardUpdaterController` in an `@Observable` main-actor
/// model so the `Mirume ▸ Check for Updates…` menu item and `SettingsView` stay
/// reactively in sync with Sparkle's own `UserDefaults`-backed state.
///
/// Release builds start Sparkle immediately on launch so scheduled checks run
/// in the background. Debug builds defer `startUpdater()` until the user clicks
/// `Check for Updates…` manually so development runs never nag about Release
/// updates.
@MainActor
@Observable
final class UpdateController {
    @ObservationIgnored private let controller: SPUStandardUpdaterController
    @ObservationIgnored private var observations: [NSKeyValueObservation] = []

    private var isStarted: Bool
    private var updaterCanCheckForUpdates = false
    private var automaticallyChecksValue = true
    private var automaticallyDownloadsValue = false
    private var allowsAutomaticUpdatesValue = true

    init() {
        #if DEBUG
        let startImmediately = false
        #else
        let startImmediately = true
        #endif

        self.isStarted = startImmediately
        self.controller = SPUStandardUpdaterController(
            startingUpdater: startImmediately,
            updaterDelegate: nil,
            userDriverDelegate: nil
        )
        syncFromUpdater()
        observeUpdater()
    }

    var canCheckForUpdates: Bool {
        isStarted ? updaterCanCheckForUpdates : true
    }

    var automaticallyChecksForUpdates: Bool {
        get { automaticallyChecksValue }
        set {
            controller.updater.automaticallyChecksForUpdates = newValue
            syncFromUpdater()
        }
    }

    var automaticallyDownloadsUpdates: Bool {
        get { automaticallyDownloadsValue }
        set {
            controller.updater.automaticallyDownloadsUpdates = newValue
            syncFromUpdater()
        }
    }

    var allowsAutomaticUpdates: Bool {
        allowsAutomaticUpdatesValue
    }

    /// Display string for the running bundle, e.g. "Version 0.1.0 (1)".
    var appVersionDescription: String {
        let info = Bundle.main.infoDictionary
        let short = info?["CFBundleShortVersionString"] as? String ?? "0.0.0"
        let build = info?["CFBundleVersion"] as? String ?? "0"
        return String(localized: "Version \(short) (\(build))")
    }

    func checkForUpdates() {
        Trace.note("updater: checking for updates")
        if !isStarted {
            controller.startUpdater()
            isStarted = true
            syncFromUpdater()
        }
        controller.checkForUpdates(nil)
    }

    private func syncFromUpdater() {
        let updater = controller.updater
        updaterCanCheckForUpdates = updater.canCheckForUpdates
        automaticallyChecksValue = updater.automaticallyChecksForUpdates
        automaticallyDownloadsValue = updater.automaticallyDownloadsUpdates
        allowsAutomaticUpdatesValue = updater.allowsAutomaticUpdates
    }

    private func observeUpdater() {
        let updater = controller.updater
        let notify: @Sendable (SPUUpdater, Any) -> Void = { [weak self] _, _ in
            if Thread.isMainThread {
                MainActor.assumeIsolated { self?.syncFromUpdater() }
            } else {
                Task { @MainActor [weak self] in self?.syncFromUpdater() }
            }
        }
        observations = [
            updater.observe(\.canCheckForUpdates, options: [.new]) { u, c in notify(u, c) },
            updater.observe(\.automaticallyChecksForUpdates, options: [.new]) { u, c in notify(u, c) },
            updater.observe(\.automaticallyDownloadsUpdates, options: [.new]) { u, c in notify(u, c) },
            updater.observe(\.allowsAutomaticUpdates, options: [.new]) { u, c in notify(u, c) },
        ]
    }
}
