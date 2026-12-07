import AppKit
import MirumeCore
import MirumeDB
import MirumeDevelop
import SwiftUI

// The content pane's bottom bands, as the SwiftUI roots of the AppKit
// accessories `LibraryWindowController` installs on the content split item
// (docs/APPKIT-SHELL-PLAN.md, step 3). They stopped being the overlay
// `VStack` inside `LibraryDetailView`: as accessories their heights are the
// pane's real safe area, which the grid's scroll view reads directly, and the
// controller animates their arrival and departure through the accessory's own
// animatable `isHidden`.
//
// Reading the model inside `body` is what keeps these live inside their
// `NSHostingView` — the hosting view renders and re-renders the root view's
// dependencies, but nothing outside SwiftUI ever re-sets a `Binding`, so a
// root whose content came in as a stored property would freeze.

/// The album/trash result banner's line, in the scan bar's slot — the same
/// three-way pick the old overlay made, in the same order: Immich's answer
/// to whatever the user just commanded, then a local album's, then the bin's.
/// One slot, because it is one place in the user's head, and whichever kind
/// of album produced the answer does not change its shape.
///
/// Not private: it names `LibraryProjectModel`'s banner payloads, and the controller
/// declares the accessory's hosting view against this type directly.
struct AlbumBannerAccessory: View {
    let model: LibraryProjectModel

    var body: some View {
        if let banner = model.albumBanner {
            AlbumResultBanner(banner: banner, onDismiss: model.dismissAlbumBanner)
        } else if let banner = model.localAlbumBanner {
            AlbumResultBanner(banner: banner, onDismiss: model.dismissLocalAlbumBanner)
        } else if let banner = model.trashBanner {
            AlbumResultBanner(banner: banner, onDismiss: model.dismissTrashBanner)
        } else if !model.orphanedImmichMediaSources.isEmpty {
            OrphanedMediaFolderBanner(
                onRemove: model.removeOrphanedImmichMediaSource,
                onKeep: model.keepOrphanedImmichMediaSources
            )
        } else if let message = model.failureMessage {
            // Last, so the answer to a command the user just gave is never
            // hidden behind an older failure; the failure comes back when
            // that answer goes.
            FailureBanner(
                message: message,
                onLocate: model.failureLocateEntry.map { entry in { model.locateProject(for: entry) } },
                onDismiss: model.clearFailure
            )
        }
    }
}

/// After the Immich account was removed in Settings: its media folder is
/// still a source here, and its files are named by Immich. The offer is made
/// in this window because only its model can remove a source undoably
/// (docs/PROJECTS-AND-ACCOUNT-PLAN.md, D4). Never on a timer.
struct OrphanedMediaFolderBanner: View {
    let onRemove: () -> Void
    let onKeep: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: "info.circle.fill")
                .foregroundStyle(.secondary)
                .accessibilityHidden(true)
            Text("Immich’s media folder is still in the library. Its files are named by Immich and are not useful without it.")
                .fixedSize(horizontal: false, vertical: true)

            Spacer()

            Button("Keep", action: onKeep)
                .controlSize(.small)
            Button("Remove from Library…", action: onRemove)
                .controlSize(.small)
        }
        .font(.callout)
        .padding(.horizontal, 14)
        .padding(.vertical, 9)
        .background(.bar)
        .overlay(alignment: .top) { Divider() }
    }
}

/// What went wrong — a project that would not open, a folder that could not
/// be added — in red, until the user closes it. Never on a timer: it may
/// have arrived from a background task while they were looking elsewhere.
/// A row, not an `.alert`, for the reason the scan failure is one: it
/// arrives mid-drag as easily as at rest (APP-BRIEF §5).
///
/// Locate… when the failure is a remembered project that can be looked for:
/// one missing at launch, or a row whose path now holds another project.
struct FailureBanner: View {
    let message: String
    var onLocate: (() -> Void)?
    let onDismiss: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: "xmark.octagon.fill")
                .accessibilityLabel(Text("Error"))
            Text(message)
                .fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)

            Spacer()

            if let onLocate {
                Button("Locate…", action: onLocate)
                    .controlSize(.small)
                    .foregroundStyle(.primary)
            }

            Button("Close", systemImage: "xmark", action: onDismiss)
                .labelStyle(.iconOnly)
                .buttonStyle(.borderless)
                .controlSize(.small)
                .foregroundStyle(.secondary)
                .help("Hide this bar")
        }
        .foregroundStyle(.red)
        .font(.callout)
        .padding(.horizontal, 14)
        .padding(.vertical, 9)
        .background(.bar)
        .overlay(alignment: .top) { Divider() }
    }
}

/// The scan's own line: progress, cancel, and the dismissal when it ends.
struct ScanBarAccessory: View {
    let model: LibraryProjectModel

    var body: some View {
        if let scan = model.scan {
            ScanStatusBar(
                activity: scan,
                onCancel: model.cancelScan,
                onDismiss: model.dismissScanBanner
            )
        }
    }
}

/// The answer to one album command, in the scan bar's slot: what happened,
/// and the per-photo exceptions to it. A success leaves on its own; an error
/// stays until dismissed, because it is what tells the user whether
/// to run the command again. One view for both kinds of album — the answer's
/// shape does not care which storage it came from.
///
/// Moved here from `LibraryDetailView`, whose overlay it filled: the
/// accessories draw themselves edge to edge (the item's content insets are
/// off), so the `.bar` and its divider are theirs, as they always were.
struct AlbumResultBanner: View {
    let isError: Bool
    let title: String
    let detail: String?
    let onDismiss: () -> Void

    init(banner: ImmichAlbumService.Banner, onDismiss: @escaping () -> Void) {
        self.isError = banner.isError
        self.title = banner.title
        self.detail = banner.detail
        self.onDismiss = onDismiss
    }

    init(banner: LocalAlbumService.Banner, onDismiss: @escaping () -> Void) {
        self.isError = banner.isError
        self.title = banner.title
        self.detail = banner.detail
        self.onDismiss = onDismiss
    }

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: isError
                ? "exclamationmark.triangle.fill"
                : "checkmark.circle.fill")
                .foregroundStyle(isError ? Color.orange : Color.green)
                .accessibilityLabel(isError ? Text("Warning") : Text("Done"))

            VStack(alignment: .leading, spacing: 1) {
                Text(title)
                if let detail {
                    Text(detail)
                        .foregroundStyle(.secondary)
                        .monospacedDigit()
                }
            }

            Spacer()

            Button("Close", systemImage: "xmark", action: onDismiss)
                .labelStyle(.iconOnly)
                .buttonStyle(.borderless)
                .controlSize(.small)
                .foregroundStyle(.secondary)
                .help("Hide this bar")
        }
        .font(.callout)
        .padding(.horizontal, 14)
        .padding(.vertical, 9)
        .background(.bar)
        .overlay(alignment: .top) { Divider() }
    }
}

/// The AppKit half of the sidebar's filter field (the `NSSearchField` in the
/// top accessory `LibraryWindowController` installs on the sidebar item): the
/// field writes `LibraryProjectModel.sidebarSearch` on every keystroke — the
/// property's `didSet` still narrows the folder tree — and tracks the model
/// back so a search that changes without the field typing is reflected in it.
/// The comparison before every assignment is the no-op guard, the same shape
/// `trackAccessoryBars` and `applyContentInsets` use.
@MainActor
final class SidebarSearchCoordinator: NSObject, NSSearchFieldDelegate {
    let field: NSSearchField
    private let model: LibraryProjectModel
    private var isTornDown = false

    init(model: LibraryProjectModel) {
        let field = NSSearchField()
        field.placeholderString = String(localized: "Filter folders")
        self.field = field
        self.model = model
        super.init()
        field.delegate = self
        trackModel()
    }

    func teardown() {
        isTornDown = true
    }

    func controlTextDidChange(_ obj: Notification) {
        guard field.stringValue != model.sidebarSearch else { return }
        model.sidebarSearch = field.stringValue
    }

    private func trackModel() {
        guard !isTornDown else { return }
        withObservationTracking {
            _ = model.sidebarSearch
        } onChange: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                self.trackModel()
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    guard self.field.stringValue != self.model.sidebarSearch else { return }
                    self.field.stringValue = self.model.sidebarSearch
                }
            }
        }
    }
}
/// The sidebar's project switcher (docs/PROJECTS-AND-ACCOUNT-PLAN.md, Part 4):
/// a pull-down above the filter field, titled with the open project, listing
/// the remembered ones. A project is a document, not a scope, so it is never
/// a row of the sidebar's list; and the toolbar is filter, so not there.
///
/// The menu is rebuilt as it opens (`menuNeedsUpdate`), from the history as
/// stored — no `stat` per entry: a path on a sleeping NAS would block the
/// main thread. A project that has gone away says so when it is chosen,
/// through `LibraryProjectModel.openProject(_ entry:)`.
@MainActor
final class ProjectSwitcherCoordinator: NSObject, NSMenuDelegate {
    let button: NSPopUpButton
    private let model: LibraryProjectModel
    private weak var windowManager: WindowManager?
    private var isTornDown = false

    init(model: LibraryProjectModel, windowManager: WindowManager?) {
        let button = NSPopUpButton(frame: .zero, pullsDown: true)
        (button.cell as? NSPopUpButtonCell)?.lineBreakMode = .byTruncatingMiddle
        button.setContentCompressionResistancePriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        button.setContentHuggingPriority(NSLayoutConstraint.Priority(1), for: .horizontal)
        button.setAccessibilityLabel(String(localized: "Projects"))
        self.button = button
        self.model = model
        self.windowManager = windowManager
        super.init()
        let menu = NSMenu()
        menu.delegate = self
        menu.addItem(NSMenuItem())
        button.menu = menu
        trackModel()
    }

    func teardown() {
        isTornDown = true
    }

    // MARK: - Title

    /// A pull-down shows its first item as the button's title.
    private func updateTitle() {
        guard let titleItem = button.menu?.items.first else { return }
        let project = model.project
        titleItem.title = project.title
        titleItem.image = project.isReadOnly
            ? NSImage(systemSymbolName: "lock.fill", accessibilityDescription: String(localized: "Read only — open elsewhere"))
            : nil
        button.toolTip = project.isReadOnly
            ? String(localized: "Read only — open elsewhere")
            : (project.isUntitled ? nil : project.url?.path(percentEncoded: false))
        button.synchronizeTitleAndSelectedItem()
    }

    private func trackModel() {
        guard !isTornDown else { return }
        withObservationTracking {
            _ = model.project.title
            _ = model.project.isReadOnly
            _ = model.project.url
        } onChange: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                self.trackModel()
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    self.updateTitle()
                }
            }
        }
        updateTitle()
    }

    // MARK: - Menu

    func menuNeedsUpdate(_ menu: NSMenu) {
        let project = model.project
        let history = project.history
        menu.removeAllItems()
        // The pull-down's title item; never shown in the open menu.
        menu.addItem(NSMenuItem())
        updateTitle()

        let rows = ProjectSwitcherMenu.rows(
            history: history.map { (id: $0.id, name: $0.displayName, path: $0.path) },
            openID: project.document?.projectID,
            openPath: project.url?.path(percentEncoded: false),
            openIsUntitled: project.isUntitled
        )
        for row in rows {
            let item: NSMenuItem
            let altItem: NSMenuItem
            switch row.kind {
            case .untitled:
                let title = String(localized: "Untitled Project")
                item = NSMenuItem(title: title, action: #selector(openUntitled(_:)), keyEquivalent: "")
                altItem = NSMenuItem(
                    title: String(localized: "Open “\(title)” in New Window"),
                    action: #selector(openUntitledInNewWindow(_:)),
                    keyEquivalent: ""
                )
            case let .project(index, title):
                let entry = history[index]
                item = NSMenuItem(title: title, action: #selector(openEntry(_:)), keyEquivalent: "")
                item.representedObject = entry.id
                item.toolTip = entry.path
                altItem = NSMenuItem(
                    title: String(localized: "Open “\(title)” in New Window"),
                    action: #selector(openEntryInNewWindow(_:)),
                    keyEquivalent: ""
                )
                altItem.representedObject = entry.id
                altItem.toolTip = entry.path
            }
            item.target = self
            item.state = row.isChecked ? .on : .off
            menu.addItem(item)

            altItem.target = self
            altItem.isAlternate = true
            altItem.keyEquivalentModifierMask = [.option]
            menu.addItem(altItem)
        }

        if menu.items.count > 1 { menu.addItem(.separator()) }
        let newWindowItem = NSMenuItem(title: String(localized: "New Window"), action: #selector(newWindow(_:)), keyEquivalent: "")
        newWindowItem.target = self
        menu.addItem(newWindowItem)

        let newProj = NSMenuItem(title: String(localized: "New Project…"), action: #selector(newProject(_:)), keyEquivalent: "")
        newProj.target = self
        menu.addItem(newProj)

        let openProj = NSMenuItem(title: String(localized: "Open Project…"), action: #selector(openProject(_:)), keyEquivalent: "")
        openProj.target = self
        menu.addItem(openProj)

        let openProjNewWin = NSMenuItem(
            title: String(localized: "Open Project in New Window…"),
            action: #selector(openProjectInNewWindow(_:)),
            keyEquivalent: ""
        )
        openProjNewWin.target = self
        openProjNewWin.isAlternate = true
        openProjNewWin.keyEquivalentModifierMask = [.option]
        menu.addItem(openProjNewWin)

        let saveAsItem = NSMenuItem(title: String(localized: "Save As…"), action: #selector(saveAs(_:)), keyEquivalent: "")
        saveAsItem.target = self
        menu.addItem(saveAsItem)
    }

    @objc private func openEntry(_ sender: NSMenuItem) {
        guard let id = sender.representedObject as? UUID,
              let entry = model.project.history.first(where: { $0.id == id }) else { return }
        Task { await model.openProject(entry) }
    }

    @objc private func openEntryInNewWindow(_ sender: NSMenuItem) {
        guard let id = sender.representedObject as? UUID,
              let entry = model.project.history.first(where: { $0.id == id }) else { return }
        windowManager?.openNewWindow(for: entry)
    }

    @objc private func openUntitled(_ sender: NSMenuItem) {
        let url = model.project.untitledURL
        Task { await model.openProject(url) }
    }

    @objc private func openUntitledInNewWindow(_ sender: NSMenuItem) {
        let url = model.project.untitledURL
        windowManager?.openNewWindow(projectURL: url)
    }

    @objc private func newWindow(_ sender: NSMenuItem) {
        windowManager?.openNewWindow(projectURL: model.project.url)
    }

    @objc private func newProject(_ sender: NSMenuItem) { ProjectPanels.newProject(model) }
    @objc private func openProject(_ sender: NSMenuItem) { ProjectPanels.openProject(model) }
    @objc private func openProjectInNewWindow(_ sender: NSMenuItem) {
        guard let windowManager else { return }
        ProjectPanels.openProjectInNewWindow(windowManager)
    }
    @objc private func saveAs(_ sender: NSMenuItem) { ProjectPanels.saveAs(model) }
}
