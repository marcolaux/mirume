import AppKit
import MirumeDB
import SwiftUI

/// ⌘, — the whole of what this app lets you set, in two panes: General, and
/// Immich, which is most of it and the only part that can grow.
///
/// A `Settings` scene rather than a window of our own: ⌘, and the
/// "Mirume ▸ Settings…" item are already wired to it, it is
/// single-instance, and it remembers where it was put. A hand-rolled window
/// gets none of that and has to be taught each one.
///
/// The values live in `UserDefaults` through `AppSettings.Key`, and this view
/// is only the writing end of them — the viewer reads the same keys. Nothing
/// here is per-project: a preference that changed when you opened a different
/// project would be a surprise, and both of these are about the person, not
/// the work.
struct SettingsView: View {
    /// The panes, in toolbar order. Stored by raw value so the Activity
    /// window can send someone straight to Immich.
    enum Pane: String {
        case general
        case immich
        case team
    }

    /// The Settings scene has no window of its own to hand it a model, so it
    /// reads the launch state and finds the services there once a library is
    /// open — which is always, by the time anyone presses ⌘,.
    let launch: LaunchState
    let updater: UpdateController

    @AppStorage(AppSettings.Key.settingsTab) private var tab = Pane.general.rawValue

    var body: some View {
        TabView(selection: $tab) {
            Tab("General", systemImage: "gearshape", value: Pane.general.rawValue) {
                GeneralSettingsPane(services: services, updater: updater)
            }
            if let immich {
                Tab("Immich", systemImage: "photo.stack", value: Pane.immich.rawValue) {
                    ImmichSettingsPane(service: immich.service, publishing: immich.publishing, project: immich.project)
                }
            }
            if let services {
                Tab("Team", systemImage: "person.2", value: Pane.team.rawValue) {
                    TeamSettingsPane(team: services.team, library: services.library)
                }
            }
        }
    }

    private var services: AppServices? {
        if case .ready(let services) = launch.phase { return services }
        return nil
    }

    private var immich: (service: ImmichService, publishing: ImmichPublishService, project: ProjectSession?)? {
        if case .ready(let services) = launch.phase {
            return (services.immich, services.publishing, launch.commands.activeProject)
        }
        return nil
    }
}

/// Sound and the viewer's surround: the two things that are about the person
/// rather than a server.
private struct GeneralSettingsPane: View {
    let services: AppServices?
    @Bindable var updater: UpdateController
    @AppStorage(AppSettings.Key.soundEffects) private var soundEffectsEnabled = true
    @AppStorage(AppSettings.Key.writeDevelopSidecars) private var writeDevelopSidecars = false
    @AppStorage(AppSettings.Key.writeTagSidecars) private var writeTagSidecars = false
    @AppStorage(AppSettings.Key.writeRatingSidecars) private var writeRatingSidecars = false
    @AppStorage(AppSettings.Key.debugLogs) private var writeDebugLogs = false
    @AppStorage(AppSettings.Key.viewerBackground)
    private var backgroundRawValue = ViewerBackground.default.rawValue

    var body: some View {
        Form {
            Toggle(isOn: $soundEffectsEnabled) {
                Text("Sound Effects")
                Text("The chime and stars when you rate. A clip’s own audio is separate.")
            }

            Toggle(isOn: $writeDevelopSidecars) {
                Text("Write Edits to XMP Sidecars")
                Text("Lightroom-compatible develop settings in an .xmp beside each edited original, from now on. Approximate; never overwrites another app’s develop settings, and never changes the photo itself.")
            }

            Toggle(isOn: $writeTagSidecars) {
                Text("Write Tags to Sidecars")
                Text("Your tags as XMP keywords in the .xmp beside each tagged original, from now on — readable by Lightroom, Bridge and Immich. Never written into Immich’s own folders.")
            }

            Toggle(isOn: $writeRatingSidecars) {
                Text("Write Ratings & Color Labels to Sidecars")
                Text("Your star ratings, rejects and color labels as XMP metadata in the .xmp beside each original — compatible with Lightroom and Capture One. Never written into Immich’s own folders.")
            }

            LabeledContent {
                BackgroundSwatches(selection: background)
            } label: {
                Text("Viewer Background")
                Text("Fixed greys, so the surround stays put in light and dark mode.")
            }

            if let services {
                ThumbnailCacheRow(services: services)
            }

            Toggle(isOn: $writeDebugLogs) {
                Text("Write Debug Logs")
                Text("Notes on what the app is doing, for tracking down problems, in a text file on this Mac. They can include file names, and nothing is sent anywhere.")
            }
            .onChange(of: writeDebugLogs) { _, isOn in
                if isOn { Trace.note("debug logs turned on") }
            }

            if writeDebugLogs {
                LabeledContent {
                    Button("Show in Finder") {
                        NSWorkspace.shared.activateFileViewerSelecting([Trace.url])
                    }
                } label: {
                    Text("Debug Log")
                    Text(verbatim: Trace.url.lastPathComponent)
                }
            }

            Section("Updates") {
                Toggle(isOn: $updater.automaticallyChecksForUpdates) {
                    Text("Automatically Check for Updates")
                    Text("Check for new versions of Mirume in the background.")
                }

                Toggle(isOn: $updater.automaticallyDownloadsUpdates) {
                    Text("Automatically Download Updates")
                    Text("Download updates in the background and install them when you quit.")
                }
                .disabled(!updater.allowsAutomaticUpdates)

                LabeledContent {
                    Button("Check for Updates…") {
                        updater.checkForUpdates()
                    }
                    .disabled(!updater.canCheckForUpdates)
                } label: {
                    Text("Software Update")
                    Text(updater.appVersionDescription)
                }
            }

            // The built-in film simulations' attribution: spektrafilm's
            // license asks for it wherever the derived LUTs ship, and this
            // is the one place in the app that is about the app itself
            // (docs/FILM-SIM-BAKE.md, "Citation text").
            Section {
                LabeledContent {
                    VStack(alignment: .trailing, spacing: 4) {
                        Link("spektrafilm on GitHub", destination: Self.spektrafilmURL)
                        Link("License (CC BY-SA 4.0)", destination: Self.spektrafilmLicenseURL)
                    }
                } label: {
                    Text("Film Simulations")
                    Text("The built-in film looks are LUTs derived from spektrafilm by Andrea Volpato, a spectral simulation of analog photography. Profiles and LUTs are licensed CC BY-SA 4.0 under spektrafilm’s terms: commercial use allowed, free to share, not for resale.")
                }
            }
        }
        .formStyle(.grouped)
        // Bounded to the same size as `ImmichSettingsPane` so switching tabs
        // does not jump the window, and toggling Debug Logs on a 13" screen
        // scrolls cleanly inside the grouped form rather than clipping.
        .frame(width: 560, height: 520)
    }

    /// Upstream of the bundled film simulations; the manifest in
    /// `FilmLuts/` carries the same URL beside each table's provenance.
    private static let spektrafilmURL = URL(string: "https://github.com/andreavolpato/spektrafilm")
        ?? URL(fileURLWithPath: "/")
    private static let spektrafilmLicenseURL = URL(
        string: "https://github.com/andreavolpato/spektrafilm/blob/main/SPEKTRAFILM_LICENSE.txt")
        ?? URL(fileURLWithPath: "/")

    /// The stored `rawValue` seen as the enum, falling back rather than
    /// failing: the preference is a string in a plist that anything can write.
    private var background: Binding<ViewerBackground> {
        Binding(
            get: { ViewerBackground.resolved(from: backgroundRawValue) },
            set: { backgroundRawValue = $0.rawValue }
        )
    }
}

/// What the thumbnail cache takes, and the way to give it back.
private struct ThumbnailCacheRow: View {
    let services: AppServices

    @State private var usage: ThumbnailCacheUsage?
    @State private var isConfirming = false
    @State private var isClearing = false

    var body: some View {
        LabeledContent {
            HStack(spacing: 10) {
                if let usage {
                    Text(usage.totalBytes.formatted(.byteCount(style: .file)))
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                }
                Button("Clear Cache…") { isConfirming = true }
                    .disabled(isClearing || usage?.totalBytes == 0)
            }
        } label: {
            Text("Thumbnail Cache")
            Text("Thumbnails and previews, kept so photos open quickly. Your photos, ratings and edits are not part of it.")
        }
        .task { await refresh() }
        .confirmationDialog("Clear the thumbnail cache?", isPresented: $isConfirming) {
            Button("Clear Cache", role: .destructive) {
                Task {
                    isClearing = true
                    await services.clearThumbnailCache()
                    await refresh()
                    isClearing = false
                }
            }
        } message: {
            Text("Thumbnails and previews are made again as you view photos, which on a slow connection takes a while. Your photos, ratings and edits are not touched.")
        }
    }

    private func refresh() async {
        usage = await services.cacheKeeper.usage()
    }
}

/// The five greys, as the greys.
///
/// A menu of names would be smaller, but the thing being chosen here is a
/// colour and the names are only labels for it — "Dark Gray" and "Medium Gray"
/// are not distinguishable in the abstract, and the swatches are. The name is
/// still written out beside the row, so the choice is speakable and does not
/// live in a tooltip.
private struct BackgroundSwatches: View {
    @Binding var selection: ViewerBackground

    var body: some View {
        VStack(alignment: .trailing, spacing: 4) {
            HStack(spacing: 4) {
                ForEach(ViewerBackground.allCases) { option in
                    Button {
                        selection = option
                    } label: {
                        swatch(for: option)
                    }
                    .buttonStyle(.plain)
                    .help(option.displayName)
                    .accessibilityLabel(option.displayName)
                    .accessibilityAddTraits(option == selection ? .isSelected : [])
                }
            }
            Text(selection.displayName)
                .font(.caption)
                .foregroundStyle(.secondary)
                .accessibilityHidden(true)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Text("Background"))
    }

    private func swatch(for option: ViewerBackground) -> some View {
        RoundedRectangle(cornerRadius: 4, style: .continuous)
            .fill(option.color)
            // Black on a dark window and white on a light one are both
            // invisible without it.
            .overlay {
                RoundedRectangle(cornerRadius: 4, style: .continuous)
                    .strokeBorder(.separator, lineWidth: 1)
            }
            .frame(width: 34, height: 22)
            .padding(3)
            .overlay {
                RoundedRectangle(cornerRadius: 7, style: .continuous)
                    .strokeBorder(Color.accentColor, lineWidth: option == selection ? 2 : 0)
            }
    }
}
