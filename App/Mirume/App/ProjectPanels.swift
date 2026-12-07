import AppKit

/// The panels behind New Project…, Open Project…, Open Project in New Window…
/// and Save As…, in one place: the File menu and the sidebar's project
/// switcher both call these, so the two can never disagree about what a panel
/// offers or what it does.
@MainActor
enum ProjectPanels {
    static func newProject(_ model: LibraryProjectModel) {
        guard let url = chooseNewProjectURL() else { return }
        Task { await model.newProject(at: url) }
    }

    static func newProjectInNewWindow(_ windowManager: WindowManager) {
        guard let url = chooseNewProjectURL() else { return }
        windowManager.openNewWindow(projectURL: url, creating: true)
    }

    static func openProject(_ model: LibraryProjectModel) {
        guard let url = chooseExistingProjectURL() else { return }
        Task { await model.openProject(url) }
    }

    static func openProjectInNewWindow(_ windowManager: WindowManager) {
        guard let url = chooseExistingProjectURL() else { return }
        windowManager.openNewWindow(projectURL: url)
    }

    static func saveAs(_ model: LibraryProjectModel) {
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.mirumeProject]
        panel.nameFieldStringValue = model.project.isUntitled
            ? String(localized: "Untitled")
            : model.project.title
        guard panel.runModal() == .OK, let url = panel.url else { return }
        Task { await model.saveProject(as: url) }
    }

    private static func chooseNewProjectURL() -> URL? {
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.mirumeProject]
        panel.nameFieldStringValue = String(localized: "Untitled")
        panel.prompt = String(localized: "Create")
        return panel.runModal() == .OK ? panel.url : nil
    }

    private static func chooseExistingProjectURL() -> URL? {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.mirumeProject]
        panel.allowsMultipleSelection = false
        return panel.runModal() == .OK ? panel.url : nil
    }
}
