import AppKit
import MirumeDB
import UniformTypeIdentifiers

extension UTType {
    /// Declared in the Info.plist too (exported, conforming to public.json),
    /// so Finder shows the files and opens them here.
    static let mirumeStyle = UTType(exportedAs: "wtf.laux.mirume.style", conformingTo: .json)
}

/// Styles to and from `.mirumestyle` files. Writes only where the user
/// chose, through a save panel; reads only what was opened or picked.
@MainActor
enum StyleFiles {
    /// File ▸ … ▸ Import Styles…: pick one or several files.
    static func importWithPanel(into develop: DevelopModel) {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.mirumeStyle]
        panel.allowsMultipleSelection = true
        panel.canChooseDirectories = false
        panel.prompt = String(localized: "Import")
        panel.message = String(localized: "Choose style files to add to your styles.")
        guard panel.runModal() == .OK else { return }
        importFiles(panel.urls, into: develop)
    }

    /// Adds the styles in these files (a double-click in Finder lands here
    /// too). Files that aren't styles are named in one alert.
    static func importFiles(_ urls: [URL], into develop: DevelopModel) {
        var styles: [EditStyle] = []
        var refused: [String] = []
        for url in urls {
            if let data = try? Data(contentsOf: url), let style = try? StyleFile.decode(data) {
                styles.append(style)
            } else {
                refused.append(url.lastPathComponent)
            }
        }
        if !styles.isEmpty { develop.addStyles(styles) }
        guard !refused.isEmpty else { return }
        let alert = NSAlert()
        alert.messageText = refused.count == 1
            ? String(localized: "That file isn’t a style")
            : String(localized: "\(refused.count) files aren’t styles")
        alert.informativeText = refused.joined(separator: "\n")
        alert.runModal()
    }

    /// Export Style…: one style, to a place the user picks — anywhere but a
    /// card, Immich's media root, a source folder or the app's own data
    /// (`ExportDestinationCheck`).
    static func export(_ style: EditStyle, develop: DevelopModel) {
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.mirumeStyle]
        panel.nameFieldStringValue = StyleFile.fileName(for: style)
        panel.canCreateDirectories = true
        guard panel.runModal() == .OK, let url = panel.url else { return }
        let library = develop.libraryForExportCheck
        Task {
            if let refused = await ExportDestinationCheck.problem(
                forFolder: url.deletingLastPathComponent(), library: library) {
                let alert = NSAlert()
                alert.messageText = String(localized: "Couldn't Export Style")
                alert.informativeText = refused
                alert.runModal()
                return
            }
            do {
                try StyleFile.encode(style).write(to: url, options: .atomic)
            } catch {
                NSAlert(error: error).runModal()
            }
        }
    }
}
