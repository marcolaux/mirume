import AppKit
import Observation

/// Compact top-corner window chrome that replaces the global 52 pt `NSToolbar`.
///
/// Removing the window's unified `NSToolbar` reclaims the full top toolbar band
/// across the content column so split Viewer panes extend right up to the top
/// edge (under only their 29 pt tab strip, or edge-to-edge when single-tab),
/// while grid controls live inside each Grid pane (`GridHeaderBar`).
///
/// Places three lightweight, frame-based AppKit buttons directly on
/// `LibrarySplitController.view` (no Auto Layout constraints, so the window
/// never refits):
/// - **Leading cluster (`+` Add Media and `sidebar.left` Toggle Sidebar):**
///   sits at the sidebar's top-trailing edge while the sidebar is open, and
///   slides beside the traffic lights when the sidebar collapses.
/// - **Trailing button (`sidebar.right` Toggle Inspector):**
///   holds the window's top-trailing corner in both inspector states.
///
/// Reports the exact horizontal clearances (`leadingContentInset`,
/// `trailingContentInset`) so top-edge panes keep their tab pills and controls
/// clear of these buttons whenever the sidebar or inspector is collapsed.
@MainActor
final class WindowChromeController: NSObject {
    private weak var hostView: NSView?
    private weak var splitController: NSSplitViewController?
    private weak var sidebarItem: NSSplitViewItem?
    private weak var inspectorItem: NSSplitViewItem?
    private weak var project: LibraryProjectModel?
    private var isTornDown = false

    private let sidebarToggleButton: ChromeIconButton
    private let addMediaButton: ChromeIconButton
    private let inspectorToggleButton: ChromeIconButton

    /// Fired whenever the leading or trailing top-corner inset over the content
    /// column changes (sidebar/inspector collapse, full-screen enter/exit, resize).
    var onContentInsetsChanged: ((_ leading: CGFloat, _ trailing: CGFloat) -> Void)?
    private var lastReportedInsets: (leading: CGFloat, trailing: CGFloat) = (-1, -1)

    /// True while a full-window viewer overlay (`ViewerOverlayRoot`) owns the
    /// window: hides the three library chrome buttons so they neither draw over
    /// the photograph nor capture hover/accessibility behind it.
    var isHiddenForOverlay = false {
        didSet {
            guard isHiddenForOverlay != oldValue else { return }
            applyHiddenForOverlay()
        }
    }

    private static let buttonWidth: CGFloat = 28
    private static let buttonHeight: CGFloat = 22
    private static let clusterSpacing: CGFloat = 4
    private static let edgePadding: CGFloat = 8
    private static let fallbackTrafficLightsMaxX: CGFloat = 72
    private static let fallbackTopCenterOffset: CGFloat = 14.5

    init(
        hostView: NSView,
        splitController: NSSplitViewController,
        sidebarItem: NSSplitViewItem,
        inspectorItem: NSSplitViewItem,
        project: LibraryProjectModel
    ) {
        self.hostView = hostView
        self.splitController = splitController
        self.sidebarItem = sidebarItem
        self.inspectorItem = inspectorItem
        self.project = project

        sidebarToggleButton = ChromeIconButton(
            symbolName: "sidebar.left",
            accessibilityLabel: String(localized: "Sidebar")
        )
        addMediaButton = ChromeIconButton(
            symbolName: "plus",
            accessibilityLabel: String(localized: "Add Media")
        )
        inspectorToggleButton = ChromeIconButton(
            symbolName: "sidebar.right",
            accessibilityLabel: String(localized: "Inspector")
        )
        super.init()

        sidebarToggleButton.target = self
        sidebarToggleButton.action = #selector(toggleSidebar(_:))

        addMediaButton.target = self
        addMediaButton.action = #selector(addMedia(_:))
        addMediaButton.toolTip = String(localized: "Add photos or folders")

        inspectorToggleButton.target = self
        inspectorToggleButton.action = #selector(toggleInspector(_:))

        hostView.addSubview(addMediaButton)
        hostView.addSubview(sidebarToggleButton)
        hostView.addSubview(inspectorToggleButton)

        refreshToolTips()
        trackInspector()
    }

    func teardown() {
        isTornDown = true
        onContentInsetsChanged = nil
        addMediaButton.removeFromSuperview()
        sidebarToggleButton.removeFromSuperview()
        inspectorToggleButton.removeFromSuperview()
    }

    /// Re-places the buttons in `hostView` (non-flipped coordinates) and
    /// notifies the content column of any top-edge clearance change.
    func layout() {
        guard !isTornDown, let hostView else { return }
        let bounds = hostView.bounds
        guard bounds.width > 0, bounds.height > 0 else { return }

        let window = hostView.window
        let isFullScreen = window?.styleMask.contains(.fullScreen) ?? false
        let (trafficLightsMaxX, centerY) = trafficLightMetrics(in: hostView, isFullScreen: isFullScreen)
        let buttonY = min(
            max((centerY - Self.buttonHeight / 2).rounded(), 0),
            max(bounds.height - Self.buttonHeight, 0)
        )

        let sidebarCollapsed = sidebarItem?.isCollapsed ?? false
        let inspectorCollapsed = inspectorItem?.isCollapsed ?? false

        // Keep buttons directly above the split view — never above a
        // full-window overlay (`ViewerOverlayRoot`) stacked on top of it.
        if sidebarToggleButton.superview === hostView,
           let splitView = splitController?.splitView,
           splitView.superview === hostView {
            hostView.addSubview(addMediaButton, positioned: .above, relativeTo: splitView)
            hostView.addSubview(sidebarToggleButton, positioned: .above, relativeTo: addMediaButton)
            hostView.addSubview(inspectorToggleButton, positioned: .above, relativeTo: sidebarToggleButton)
        }
        applyHiddenForOverlay()

        let leadingContentInset: CGFloat
        if !sidebarCollapsed, let sidebarView = sidebarItem?.viewController.view, sidebarView.superview != nil {
            let sidebarFrame = hostView.convert(sidebarView.bounds, from: sidebarView)
            let toggleX = (sidebarFrame.maxX - Self.edgePadding - Self.buttonWidth).rounded()
            let addX = (toggleX - Self.clusterSpacing - Self.buttonWidth).rounded()
            addMediaButton.frame = NSRect(x: addX, y: buttonY, width: Self.buttonWidth, height: Self.buttonHeight)
            sidebarToggleButton.frame = NSRect(x: toggleX, y: buttonY, width: Self.buttonWidth, height: Self.buttonHeight)
            leadingContentInset = 0
        } else {
            let startX = isFullScreen ? Self.edgePadding : (trafficLightsMaxX + 10).rounded()
            sidebarToggleButton.frame = NSRect(x: startX, y: buttonY, width: Self.buttonWidth, height: Self.buttonHeight)
            let addX = startX + Self.buttonWidth + Self.clusterSpacing
            addMediaButton.frame = NSRect(x: addX, y: buttonY, width: Self.buttonWidth, height: Self.buttonHeight)
            leadingContentInset = addMediaButton.frame.maxX + 6
        }

        let inspectorX = (bounds.width - Self.edgePadding - Self.buttonWidth).rounded()
        inspectorToggleButton.frame = NSRect(
            x: inspectorX, y: buttonY, width: Self.buttonWidth, height: Self.buttonHeight
        )
        let trailingContentInset: CGFloat = inspectorCollapsed
            ? (bounds.width - inspectorToggleButton.frame.minX) + 6
            : 0

        sidebarToggleButton.showsFloatingBackdrop = sidebarCollapsed
        addMediaButton.showsFloatingBackdrop = sidebarCollapsed
        inspectorToggleButton.showsFloatingBackdrop = inspectorCollapsed

        refreshToolTips()

        if abs(leadingContentInset - lastReportedInsets.leading) >= 0.5
            || abs(trailingContentInset - lastReportedInsets.trailing) >= 0.5 {
            lastReportedInsets = (leadingContentInset, trailingContentInset)
            onContentInsetsChanged?(leadingContentInset, trailingContentInset)
        }
    }

    private func applyHiddenForOverlay() {
        addMediaButton.isHidden = isHiddenForOverlay
        sidebarToggleButton.isHidden = isHiddenForOverlay
        inspectorToggleButton.isHidden = isHiddenForOverlay
    }

    private func trafficLightMetrics(in hostView: NSView, isFullScreen: Bool) -> (maxX: CGFloat, centerY: CGFloat) {
        let defaultCenterY = hostView.bounds.height - Self.fallbackTopCenterOffset
        guard !isFullScreen,
              let window = hostView.window,
              let zoomButton = window.standardWindowButton(.zoomButton),
              zoomButton.superview != nil,
              !zoomButton.isHidden
        else {
            return (isFullScreen ? 0 : Self.fallbackTrafficLightsMaxX, defaultCenterY)
        }
        let rect = hostView.convert(zoomButton.bounds, from: zoomButton)
        guard rect.width > 0, rect.height > 0 else {
            return (Self.fallbackTrafficLightsMaxX, defaultCenterY)
        }
        return (rect.maxX, rect.midY)
    }

    // MARK: - Actions

    @objc private func toggleSidebar(_ sender: Any?) {
        splitController?.toggleSidebar(sender)
    }

    /// The + offers both ways to add, as a menu straight under it — the way
    /// Finder's and Mail's pull-down buttons open on a plain click.
    @objc private func addMedia(_ sender: Any?) {
        let menu = NSMenu()
        for mode in AddMode.allCases {
            let item = NSMenuItem(title: mode.menuTitle, action: #selector(addMediaChosen(_:)), keyEquivalent: "")
            item.target = self
            item.tag = mode.rawValue
            item.image = NSImage(systemSymbolName: mode.systemImage, accessibilityDescription: nil)
            item.toolTip = mode.hint
            menu.addItem(item)
        }
        let button = addMediaButton
        let below = button.isFlipped ? button.bounds.maxY + 4 : -4
        menu.popUp(positioning: nil, at: NSPoint(x: 0, y: below), in: button)
    }

    @objc private func addMediaChosen(_ sender: NSMenuItem) {
        guard let mode = AddMode(rawValue: sender.tag) else { return }
        project?.chooseMedia(mode)
    }

    @objc private func toggleInspector(_ sender: Any?) {
        project?.toggleInspector()
    }

    // MARK: - Tooltips

    private func trackInspector() {
        guard !isTornDown, let project else { return }
        withObservationTracking {
            _ = project.showsInspector
        } onChange: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                self.trackInspector()
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    self.refreshToolTips()
                }
            }
        }
    }

    private func refreshToolTips() {
        let sidebarCollapsed = sidebarItem?.isCollapsed ?? false
        sidebarToggleButton.toolTip = sidebarCollapsed
            ? String(localized: "Show Sidebar")
            : String(localized: "Hide Sidebar")
        inspectorToggleButton.toolTip = project?.showsInspector == true
            ? String(localized: "Hide Inspector (I)")
            : String(localized: "Show Inspector (I)")
    }
}

/// Compact borderless icon button for the window's top corners, with hover
/// highlight and a subtle translucent backing when floating over content.
@MainActor
private final class ChromeIconButton: NSButton {
    var showsFloatingBackdrop = false {
        didSet {
            guard showsFloatingBackdrop != oldValue else { return }
            updateAppearance()
        }
    }

    private var isHovered = false
    private var tracking: NSTrackingArea?

    init(symbolName: String, accessibilityLabel: String) {
        super.init(frame: .zero)
        isBordered = false
        bezelStyle = .regularSquare
        imagePosition = .imageOnly
        focusRingType = .none
        refusesFirstResponder = true
        let config = NSImage.SymbolConfiguration(pointSize: 13, weight: .medium)
        image = NSImage(systemSymbolName: symbolName, accessibilityDescription: accessibilityLabel)?
            .withSymbolConfiguration(config)
        setAccessibilityLabel(accessibilityLabel)
        wantsLayer = true
        layer?.cornerRadius = 6
        updateAppearance()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("Made in code only") }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let tracking { removeTrackingArea(tracking) }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        tracking = area
    }

    override func mouseEntered(with event: NSEvent) {
        isHovered = true
        updateAppearance()
    }

    override func mouseExited(with event: NSEvent) {
        isHovered = false
        updateAppearance()
    }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        updateAppearance()
    }

    private func updateAppearance() {
        contentTintColor = isHovered ? .labelColor : .secondaryLabelColor
        if isHovered {
            layer?.backgroundColor = NSColor.labelColor.withAlphaComponent(0.1).cgColor
        } else if showsFloatingBackdrop {
            layer?.backgroundColor = NSColor.windowBackgroundColor.withAlphaComponent(0.45).cgColor
        } else {
            layer?.backgroundColor = nil
        }
    }
}
