import AppKit
import MirumeCore
import MirumeDevelop
import Observation
import SwiftUI

// The library window's content column: the window's split panes, each with its
// tab strip, chip row and the selected tab's grid and viewer
// (docs/TABS-AND-SPLITS-PLAN.md §4.5).
//
// The tree is pure data (`WorkspaceTree`); this file turns it into AppKit
// views and keeps every view it has made for as long as what it stands for is
// in the tree. A split, a collapse or a tab moving to another pane moves views
// between superviews — it never builds them again — so a grid keeps its
// scroll position and selection, a viewer its Metal canvas and its player.
//
// Everything here is laid out by frame. Nothing in the content column adds a
// constraint, so nothing in it can give the window a fitting size of its own:
// the window's size stays the user's (`LibrarySplitController.holdWindowFrame`).

// MARK: - Observable pane state

/// What a pane's SwiftUI bars read, kept apart from the tree so a divider drag
/// (which rewrites the tree's ratios every frame) does not re-render them.
@MainActor
@Observable
final class LeafPaneState {
    private(set) var group: TabGroup
    /// The focused pane.
    private(set) var isActive: Bool
    /// More than one tab or pane: the strip shows itself (D1).
    private(set) var showsTabStrip: Bool
    /// This pane touches the top edge of the window's content column.
    private(set) var isAtWindowTopEdge: Bool = true
    /// Leading clearance reserved for window chrome (traffic lights + collapsed
    /// sidebar toggle) when this pane is the top-leftmost pane.
    private(set) var leadingChromeInset: CGFloat = 0
    /// Trailing clearance reserved for the collapsed inspector toggle when this
    /// pane is the top-rightmost pane.
    private(set) var trailingChromeInset: CGFloat = 0

    init(group: TabGroup, isActive: Bool, showsTabStrip: Bool) {
        self.group = group
        self.isActive = isActive
        self.showsTabStrip = showsTabStrip
    }

    /// Assigns only what changed, so an unchanged pane invalidates nothing.
    func update(group: TabGroup, isActive: Bool, showsTabStrip: Bool) {
        if self.group != group { self.group = group }
        if self.isActive != isActive { self.isActive = isActive }
        if self.showsTabStrip != showsTabStrip { self.showsTabStrip = showsTabStrip }
    }

    func updateChrome(isAtWindowTopEdge: Bool, leadingInset: CGFloat, trailingInset: CGFloat) {
        if self.isAtWindowTopEdge != isAtWindowTopEdge { self.isAtWindowTopEdge = isAtWindowTopEdge }
        if abs(self.leadingChromeInset - leadingInset) >= 0.5 { self.leadingChromeInset = leadingInset }
        if abs(self.trailingChromeInset - trailingInset) >= 0.5 { self.trailingChromeInset = trailingInset }
    }
}

/// What a tab's hosted grid and viewer read from the pane they are in.
@MainActor
@Observable
final class TabPaneState {
    /// The pane's top bars (tab strip, grid header bar, chip row), lying over
    /// the top of the grid or above the pane viewer.
    var topBarsHeight: CGFloat = 0
    /// Leading window-chrome clearance (traffic lights + collapsed sidebar
    /// buttons) when the pane sits at the window's top-left corner with no
    /// tab bar.
    var leadingChromeInset: CGFloat = 0
    /// Trailing window-chrome clearance when the pane sits at the window's
    /// top-right corner with no tab bar and a collapsed inspector.
    var trailingChromeInset: CGFloat = 0
    /// This tab is the focused pane's selected tab.
    var isActivePane = false
}

// MARK: - Views

/// Top-left origin, so a pane's frames read the way the tree's do.
final class WorkspaceFlippedView: NSView {
    override var isFlipped: Bool { true }
}

/// One split of the tree. Frame-based: its two subviews are placed from the
/// tree's ratio by `WorkspaceContainerController` (the split's delegate), and
/// a divider drag writes the new ratio back to the tree.
final class WorkspaceSplitView: NSSplitView {
    let splitID: UUID
    /// first / (first + second), as the tree holds it.
    var ratio: Double

    init(splitID: UUID, axis: SplitAxis, ratio: Double) {
        self.splitID = splitID
        self.ratio = ratio
        super.init(frame: .zero)
        isVertical = axis == .horizontal
        dividerStyle = .thin
        autoresizesSubviews = true
        translatesAutoresizingMaskIntoConstraints = true
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("Made in code only") }

    var axis: SplitAxis { isVertical ? .horizontal : .vertical }

    /// The length the two panes share, the divider taken out.
    var sharedExtent: CGFloat {
        max((isVertical ? bounds.width : bounds.height) - dividerThickness, 0)
    }

    /// The first pane's share as laid out now.
    var laidOutRatio: Double? {
        guard subviews.count == 2, sharedExtent > 0 else { return nil }
        let first = isVertical ? subviews[0].frame.width : subviews[0].frame.height
        return Double(first / sharedExtent)
    }
}

/// A pane's view: the selected tab's content under its bars.
private final class LeafPaneView: NSView {
    override var isFlipped: Bool { true }
    var onLayout: (() -> Void)?

    /// A frame-only view is not laid out again by a new size on its own.
    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        needsLayout = true
    }

    override func layout() {
        super.layout()
        onLayout?()
    }
}

/// The window-level sheets' host, over the whole column: it takes no clicks
/// except on the export pill it carries.
final class WindowSheetsHostingView<Content: View>: NSHostingView<Content> {
    /// The pill's frame in this view, while one is up.
    var interactiveRect: CGRect?

    override func hitTest(_ point: NSPoint) -> NSView? {
        guard let rect = interactiveRect else { return nil }
        let local = convert(point, from: superview)
        guard rect.contains(local) else { return nil }
        return super.hitTest(point)
    }
}

extension NSView {
    /// Depth-first, this view included.
    func firstDescendant<T: NSView>(ofType type: T.Type) -> T? {
        if let match = self as? T { return match }
        for subview in subviews {
            if let match = subview.firstDescendant(ofType: type) { return match }
        }
        return nil
    }
}

// MARK: - TabContentController

/// One tab's content, made once per tab and kept until the tab closes: its
/// grid, always, and its viewer in the pane while that is open — never while
/// Focus Mode has lifted the viewer over the window (one clip, one player).
///
/// Moved between panes whole, never rebuilt: the grid behind its viewer keeps
/// its scroll position and selection, and survives splits and collapses.
@MainActor
final class TabContentController: NSViewController {
    let tab: WorkspaceTabModel
    let pane = TabPaneState()
    private weak var workspace: WorkspaceController?
    private let models: LibraryWindowModels
    private var gridHost: NSHostingController<TabGridRoot>?
    private var viewerHost: NSHostingController<TabViewerRoot>?
    private var isTornDown = false
    /// The viewer came or went: the window's keys follow.
    var onViewerMountChanged: (() -> Void)?

    init(tab: WorkspaceTabModel, workspace: WorkspaceController, models: LibraryWindowModels) {
        self.tab = tab
        self.workspace = workspace
        self.models = models
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("Made in code only") }

    override func loadView() {
        let root = WorkspaceFlippedView()
        root.autoresizesSubviews = true
        view = root
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        guard let workspace else { return }
        let grid = NSHostingController(rootView: TabGridRoot(tab: tab, workspace: workspace, models: models, pane: pane))
        grid.sizingOptions = []
        grid.view.frame = view.bounds
        grid.view.autoresizingMask = [.width, .height]
        addChild(grid)
        view.addSubview(grid.view)
        gridHost = grid
        lastViewerOpen = tab.viewer.isOpen
        trackViewer()
        applyViewerMount(animated: false)
    }

    override func viewDidLayout() {
        super.viewDidLayout()
        layoutViewerHost()
    }

    /// Updates the height of the pane's overlaid top bars and repositions any
    /// mounted pane viewer directly underneath them.
    func setTopBarsHeight(_ height: CGFloat) {
        if abs(pane.topBarsHeight - height) >= 0.5 {
            pane.topBarsHeight = height
        }
        layoutViewerHost()
    }

    private func layoutViewerHost() {
        guard isViewLoaded, let viewerView = viewerHost?.view else { return }
        let top = pane.topBarsHeight
        let frame = CGRect(
            x: 0,
            y: top,
            width: view.bounds.width,
            height: max(view.bounds.height - top, 0)
        )
        if viewerView.frame != frame {
            viewerView.frame = frame
        }
    }

    /// The hosting view the pane's viewer lives in, while it is mounted.
    var viewerHostView: NSView? { viewerHost?.view }

    /// The grid's collection view, once SwiftUI has made it. Nil over an
    /// empty state.
    var gridCollectionView: NSCollectionView? {
        gridHost?.view.firstDescendant(ofType: NSCollectionView.self)
    }

    /// The tab's viewer is up in this pane, not in full-window view.
    var wantsPaneViewer: Bool {
        guard let workspace, !isTornDown else { return false }
        return tab.viewer.isOpen && workspace.fullWindowViewerTabID != tab.id
    }

    /// The tab closed: its views go, and with them SwiftUI's hold on it.
    func teardown() {
        guard !isTornDown else { return }
        isTornDown = true
        viewerHost?.view.removeFromSuperview()
        viewerHost?.removeFromParent()
        viewerHost = nil
        gridHost?.view.removeFromSuperview()
        gridHost?.removeFromParent()
        gridHost = nil
        if isViewLoaded { view.removeFromSuperview() }
        removeFromParent()
        onViewerMountChanged = nil
    }

    private func trackViewer() {
        guard !isTornDown, let workspace else { return }
        withObservationTracking {
            _ = tab.viewer.isOpen
            _ = workspace.fullWindowViewerTabID
        } onChange: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    self.trackViewer()
                    // Opening and closing fade, as the pane's viewer always
                    // has; into or out of Focus Mode swaps hosts at once.
                    let isOpen = self.tab.viewer.isOpen
                    let animated = isOpen != self.lastViewerOpen
                    self.lastViewerOpen = isOpen
                    self.applyViewerMount(animated: animated)
                }
            }
        }
    }

    /// The viewer's open state as last applied, to tell an open or a close
    /// from a move into or out of Focus Mode.
    private var lastViewerOpen = false

    private func applyViewerMount(animated: Bool) {
        guard !isTornDown, let workspace else { return }
        let wanted = wantsPaneViewer
        if wanted, viewerHost == nil {
            let host = NSHostingController(
                rootView: TabViewerRoot(tab: tab, workspace: workspace, models: models, pane: pane)
            )
            host.sizingOptions = []
            host.view.autoresizingMask = []
            addChild(host)
            view.addSubview(host.view, positioned: .above, relativeTo: gridHost?.view)
            viewerHost = host
            layoutViewerHost()
            if animated, !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion {
                host.view.alphaValue = 0
                NSAnimationContext.runAnimationGroup { context in
                    context.duration = 0.15
                    host.view.animator().alphaValue = 1
                }
            } else {
                host.view.alphaValue = 1
            }
            onViewerMountChanged?()
        } else if !wanted, let host = viewerHost {
            viewerHost = nil
            guard animated, !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion else {
                host.view.removeFromSuperview()
                host.removeFromParent()
                onViewerMountChanged?()
                return
            }
            NSAnimationContext.runAnimationGroup({ context in
                context.duration = 0.15
                host.view.animator().alphaValue = 0
            }, completionHandler: {
                // A remount inside the fade makes a host of its own: this
                // one goes either way.
                MainActor.assumeIsolated {
                    host.view.removeFromSuperview()
                    host.removeFromParent()
                }
            })
            // The keys leave the fading viewer now, not at the end of the fade.
            onViewerMountChanged?()
        }
    }
}

// MARK: - WorkspaceLeafViewController

/// One pane (`TabGroup`): its tab strip and chip row over the selected tab's
/// content, and the card importer's controls at its foot while that tab is
/// on a card (§3.4). Made once per `LeafID` and moved, never rebuilt, when the
/// tree splits or collapses around it.
@MainActor
final class WorkspaceLeafViewController: NSViewController {
    let leafID: LeafID
    let state: LeafPaneState
    private weak var workspace: WorkspaceController?
    private let bodyView = WorkspaceFlippedView()
    private var barsHost: NSHostingView<LeafBarsRoot>?
    private var cardHost: NSHostingView<LeafCardBarRoot>?
    /// The tab content on show, if any.
    private(set) weak var content: TabContentController?
    private var barsHeight: CGFloat = 0
    private var cardBarHeight: CGFloat = 0

    init(leafID: LeafID, state: LeafPaneState, workspace: WorkspaceController) {
        self.leafID = leafID
        self.state = state
        self.workspace = workspace
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("Made in code only") }

    override func loadView() {
        let pane = LeafPaneView()
        pane.autoresizesSubviews = false
        pane.onLayout = { [weak self] in self?.layoutPane() }
        view = pane
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        guard let workspace else { return }
        bodyView.autoresizesSubviews = true
        view.addSubview(bodyView)

        let bars = NSHostingView(rootView: LeafBarsRoot(
            state: state, workspace: workspace,
            onHeight: { [weak self] in self?.setBarsHeight($0) }
        ))
        bars.sizingOptions = []
        bars.safeAreaRegions = []
        view.addSubview(bars)
        barsHost = bars

        let card = NSHostingView(rootView: LeafCardBarRoot(
            state: state, workspace: workspace,
            onHeight: { [weak self] in self?.setCardBarHeight($0) }
        ))
        card.sizingOptions = []
        view.addSubview(card)
        cardHost = card
        layoutPane()
    }

    /// Shows `content` in this pane, moving its view here from wherever it
    /// is. Nothing else in the pane is removed here: `dropStaleContent` does
    /// that once every pane has taken what it shows, so a tab moving between
    /// two panes goes straight from one to the other.
    func show(_ content: TabContentController?) {
        guard let content else { return }
        if content.parent !== self {
            content.removeFromParent()
            addChild(content)
        }
        if content.view.superview !== bodyView {
            content.view.frame = bodyView.bounds
            content.view.autoresizingMask = [.width, .height]
            bodyView.addSubview(content.view)
        } else if content.view.frame != bodyView.bounds {
            content.view.frame = bodyView.bounds
        }
        if self.content !== content {
            self.content = content
        }
        content.setTopBarsHeight(barsHeight)
        if abs(content.pane.leadingChromeInset - state.leadingChromeInset) >= 0.5 {
            content.pane.leadingChromeInset = state.leadingChromeInset
        }
        if abs(content.pane.trailingChromeInset - state.trailingChromeInset) >= 0.5 {
            content.pane.trailingChromeInset = state.trailingChromeInset
        }
    }

    /// Removes any content this pane no longer shows.
    func dropStaleContent() {
        for subview in bodyView.subviews where subview !== content?.view {
            subview.removeFromSuperview()
        }
        for child in children where child !== content {
            if let tabContent = child as? TabContentController, tabContent.view.superview !== bodyView {
                tabContent.removeFromParent()
            }
        }
    }

    /// With several panes each is a named group, so VoiceOver says which one
    /// it is in and which has the keys; its grid, viewer and strip stay
    /// reachable inside it. A lone pane is left out of the hierarchy, where it
    /// would only be one more level to step into.
    func updateAccessibility(isActive: Bool, isSplit: Bool) {
        view.setAccessibilityElement(isSplit)
        view.setAccessibilityRole(isSplit ? .group : .unknown)
        let label = isActive ? String(localized: "Active Pane") : String(localized: "Pane")
        view.setAccessibilityLabel(isSplit ? label : nil)
    }

    /// The pane left the tree.
    func teardown() {
        TabStripGeometry.shared.forget(leafID)
        content = nil
        for child in children { child.removeFromParent() }
        if isViewLoaded { view.removeFromSuperview() }
        removeFromParent()
    }

    private func setBarsHeight(_ height: CGFloat) {
        let height = max(height.rounded(.up), 0)
        guard abs(height - barsHeight) >= 0.5 else { return }
        barsHeight = height
        content?.setTopBarsHeight(height)
        view.needsLayout = true
    }

    private func setCardBarHeight(_ height: CGFloat) {
        let height = max(height.rounded(.up), 0)
        guard abs(height - cardBarHeight) >= 0.5 else { return }
        cardBarHeight = height
        view.needsLayout = true
    }

    private func layoutPane() {
        let bounds = view.bounds
        let safe = view.safeAreaInsets
        if bodyView.frame != bounds { bodyView.frame = bounds }
        // The card bar takes its height from the bottom of the safe area the
        // pane's content sees, as the window's bottom bars do, so the grid's
        // last row and the viewer's picture rest above it.
        if abs(bodyView.additionalSafeAreaInsets.bottom - cardBarHeight) >= 0.5 {
            bodyView.additionalSafeAreaInsets = NSEdgeInsets(top: 0, left: 0, bottom: cardBarHeight, right: 0)
        }
        // Bars sit flush at the pane's top edge (`y = 0`), aligned with the
        // window's compact titleless top band rather than below a 52 pt global
        // toolbar.
        let barsFrame = CGRect(x: 0, y: 0, width: bounds.width, height: barsHeight)
        if barsHost?.frame != barsFrame { barsHost?.frame = barsFrame }
        let cardFrame = CGRect(
            x: 0, y: max(bounds.height - safe.bottom - cardBarHeight, 0),
            width: bounds.width, height: cardBarHeight
        )
        if cardHost?.frame != cardFrame { cardHost?.frame = cardFrame }
    }

    // MARK: Geometry (Phase 4's drop targets)

    /// Whether the strip is on screen: the setting, or more than one tab or
    /// pane (D1).
    private var showsTabStrip: Bool {
        state.showsTabStrip || UserDefaults.standard.bool(forKey: AppSettings.Key.alwaysShowTabBar)
    }

    /// The tab strip, in this pane's coordinates. Empty while it is hidden.
    var tabBarFrame: CGRect {
        guard isViewLoaded else { return .zero }
        let height = showsTabStrip ? min(LeafTabBarView.height, barsHeight) : 0
        return CGRect(x: 0, y: 0, width: view.bounds.width, height: height)
    }

    /// The tab strip in window coordinates.
    var tabBarFrameInWindow: CGRect {
        guard isViewLoaded else { return .zero }
        return view.convert(tabBarFrame, to: nil)
    }

    /// The strip's pills of `tabIDs`, in that order, in `container`'s
    /// coordinates, as the strip last reported them. Pills it has not
    /// reported, and `excluding`, are left out.
    func pillFrames(in container: NSView, tabIDs: [TabID], excluding: TabID?) -> [CGRect] {
        guard isViewLoaded, showsTabStrip else { return [] }
        let stored = TabStripGeometry.shared.frames(in: leafID)
        let origin = tabBarFrame.origin
        return tabIDs.compactMap { id in
            guard id != excluding, let rect = stored[id] else { return nil }
            return view.convert(rect.offsetBy(dx: origin.x, dy: origin.y), to: container)
        }
    }

    /// The pane below its bars, in `container`'s coordinates: where a drop
    /// splits or merges.
    func contentFrame(in container: NSView) -> CGRect {
        guard isViewLoaded else { return .zero }
        let safe = view.safeAreaInsets
        let top = barsHeight
        let rect = CGRect(
            x: 0, y: top, width: view.bounds.width,
            height: max(view.bounds.height - top - safe.bottom - cardBarHeight, 0)
        )
        return view.convert(rect, to: container)
    }
}

// MARK: - WorkspaceContainerController

/// The content column: `WorkspaceTree` as nested `NSSplitView`s, each leaf a
/// cached `WorkspaceLeafViewController` showing a cached
/// `TabContentController`, with the window's sheets and dialogs mounted once
/// over all of them.
@MainActor
final class WorkspaceContainerController: NSViewController, NSSplitViewDelegate {
    /// The smallest a pane is allowed to get from a divider drag (§4.4).
    static let minPaneWidth: CGFloat = 280
    static let minPaneHeight: CGFloat = 220

    let workspace: WorkspaceController
    private let models: LibraryWindowModels
    /// The tree's root lives here, alone, filling the column.
    let splitRootView = WorkspaceFlippedView()
    /// Over the panes, for tab and image drags (§4.4, D8) and Finder's
    /// photos and folders.
    private let dropReceiver = WorkspaceDropReceiverView(frame: .zero)
    private var dropController: WorkspaceDropController?
    private var finderDropController: FinderDropController?

    private var leafControllers: [LeafID: WorkspaceLeafViewController] = [:]
    private var tabControllers: [TabID: TabContentController] = [:]
    private var splitViews: [UUID: WorkspaceSplitView] = [:]
    private var sheetsHost: WindowSheetsHostingView<WindowSheetsRoot>?

    /// Set while the tree is being applied, so the split views' resize
    /// notifications it causes are not read as divider drags.
    private var isReconciling = false
    private var isTornDown = false
    private var mouseMonitor: Any?
    /// Top-corner chrome clearances reported by `WindowChromeController`,
    /// applied only to the panes touching the top-leading / top-trailing corners.
    private var windowLeadingChromeInset: CGFloat = 0
    private var windowTrailingChromeInset: CGFloat = 0

    /// The view tree changed shape — new hosted scroll views for the
    /// window's scroller fix.
    var onContentChanged: (() -> Void)?
    /// The focused pane's viewer mounted or unmounted: the keys follow.
    var onActiveViewerMountChanged: (() -> Void)?

    init(workspace: WorkspaceController, models: LibraryWindowModels) {
        self.workspace = workspace
        self.models = models
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("Made in code only") }

    override func loadView() {
        let root = WorkspaceFlippedView()
        root.autoresizesSubviews = true
        splitRootView.autoresizesSubviews = true
        splitRootView.autoresizingMask = [.width, .height]
        root.addSubview(splitRootView)

        // Over the panes and under the window's sheets: drags of tabs and
        // images land here, and Finder's files get the add overlay.
        dropReceiver.autoresizingMask = [.width, .height]
        root.addSubview(dropReceiver)

        // Once for the window, over every pane: a sheet presented from here
        // is a window sheet, and the export pill sits over whichever pane is
        // bottom-right. Clicks fall through everywhere but on the pill.
        let sheets = WindowSheetsHostingView(rootView: WindowSheetsRoot(
            workspace: workspace, models: models,
            onPillFrame: { [weak self] in self?.sheetsHost?.interactiveRect = $0 }
        ))
        sheets.sizingOptions = []
        sheets.autoresizingMask = [.width, .height]
        root.addSubview(sheets)
        sheetsHost = sheets
        view = root
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        splitRootView.frame = view.bounds
        dropReceiver.frame = view.bounds
        dropController = WorkspaceDropController(container: self, receiver: dropReceiver)
        let finder = FinderDropController(
            workspace: workspace, receiver: dropReceiver, panes: splitRootView,
            state: dropReceiver.finderState, host: dropReceiver.finderOverlay)
        dropReceiver.finderController = finder
        finderDropController = finder
        sheetsHost?.frame = view.bounds
        reconcile()
        trackTree()
        installMouseMonitor()
    }

    override func viewDidLayout() {
        super.viewDidLayout()
        updateLeafChromeInsets()
    }

    /// Called by `WindowChromeController` whenever the collapsed sidebar or
    /// inspector changes the top-corner clearances over the content column.
    func setWindowChromeInsets(leading: CGFloat, trailing: CGFloat) {
        guard abs(leading - windowLeadingChromeInset) >= 0.5
            || abs(trailing - windowTrailingChromeInset) >= 0.5
        else { return }
        windowLeadingChromeInset = leading
        windowTrailingChromeInset = trailing
        updateLeafChromeInsets()
    }

    private func updateLeafChromeInsets() {
        guard !isTornDown, isViewLoaded else { return }
        let totalWidth = splitRootView.bounds.width
        for group in workspace.tree.allLeaves {
            guard let leaf = leafControllers[group.id], leaf.isViewLoaded, leaf.view.superview != nil else { continue }
            let frame = leaf.view.convert(leaf.view.bounds, to: splitRootView)
            let atTop = frame.minY < 2
            let atLeading = frame.minX < 2
            let atTrailing = totalWidth > 0 ? abs(frame.maxX - totalWidth) < 2 : true
            let leading = (atTop && atLeading) ? windowLeadingChromeInset : 0
            let trailing = (atTop && atTrailing) ? windowTrailingChromeInset : 0
            leaf.state.updateChrome(
                isAtWindowTopEdge: atTop,
                leadingInset: leading,
                trailingInset: trailing
            )
            if let content = leaf.content {
                if abs(content.pane.leadingChromeInset - leading) >= 0.5 {
                    content.pane.leadingChromeInset = leading
                }
                if abs(content.pane.trailingChromeInset - trailing) >= 0.5 {
                    content.pane.trailingChromeInset = trailing
                }
            }
        }
    }

    /// The window closes.
    func teardown() {
        guard !isTornDown else { return }
        isTornDown = true
        if let mouseMonitor { NSEvent.removeMonitor(mouseMonitor) }
        mouseMonitor = nil
        dropReceiver.unregisterDraggedTypes()
        dropReceiver.controller = nil
        dropReceiver.finderController = nil
        dropController = nil
        finderDropController = nil
        for controller in tabControllers.values { controller.teardown() }
        tabControllers.removeAll()
        for leaf in leafControllers.values { leaf.teardown() }
        leafControllers.removeAll()
        splitViews.removeAll()
        onContentChanged = nil
        onActiveViewerMountChanged = nil
    }

    // MARK: Reading

    /// The focused pane's selected tab's content.
    var activeTabContent: TabContentController? {
        tabControllers[workspace.tree.activeTabID]
    }

    /// The focused pane's viewer host, while its viewer is up in the pane.
    var activeViewerHostView: NSView? {
        guard let content = activeTabContent, content.wantsPaneViewer else { return nil }
        return content.viewerHostView
    }

    /// The focused pane's grid.
    var activeGridCollectionView: NSCollectionView? {
        activeTabContent?.gridCollectionView
    }

    func leafController(_ id: LeafID) -> WorkspaceLeafViewController? { leafControllers[id] }

    /// Whether `responder` is a view inside a pane other than the focused one.
    func isInInactivePane(_ responder: NSResponder?) -> Bool {
        guard let view = responder as? NSView else { return false }
        let active = workspace.tree.activeLeafID
        return leafControllers.contains { id, leaf in
            id != active && leaf.isViewLoaded && view.isDescendant(of: leaf.view)
        }
    }

    // MARK: Geometry (⌥⌘-arrows now, drop zones in Phase 4)

    var splitRootBounds: CGRect { splitRootView.bounds }

    /// Every pane's frame, in `splitRootView`'s (flipped) coordinates.
    func leafFramesInSplitRoot() -> [LeafID: CGRect] {
        var frames: [LeafID: CGRect] = [:]
        for group in workspace.tree.allLeaves {
            guard let leaf = leafControllers[group.id], leaf.isViewLoaded, leaf.view.superview != nil else { continue }
            frames[group.id] = leaf.view.convert(leaf.view.bounds, to: splitRootView)
        }
        return frames
    }

    /// Every pane's tab strip, in `splitRootView`'s coordinates. Empty rects
    /// for strips that are hidden.
    func tabBarFramesInSplitRoot() -> [LeafID: CGRect] {
        var frames: [LeafID: CGRect] = [:]
        for group in workspace.tree.allLeaves {
            guard let leaf = leafControllers[group.id], leaf.isViewLoaded, leaf.view.superview != nil else { continue }
            frames[group.id] = leaf.view.convert(leaf.tabBarFrame, to: splitRootView)
        }
        return frames
    }

    /// Every pane's content below its bars, in `splitRootView`'s coordinates:
    /// where a drop splits or merges.
    func contentFramesInSplitRoot() -> [LeafID: CGRect] {
        var frames: [LeafID: CGRect] = [:]
        for group in workspace.tree.allLeaves {
            guard let leaf = leafControllers[group.id], leaf.isViewLoaded, leaf.view.superview != nil else { continue }
            let frame = leaf.contentFrame(in: splitRootView)
            if frame.width > 0, frame.height > 0 { frames[group.id] = frame }
        }
        return frames
    }

    /// A pane's tab pills in strip order, in `splitRootView`'s coordinates,
    /// `excluding` left out: what a drop's insertion slot is counted among.
    func pillFramesInSplitRoot(of leafID: LeafID, excluding: TabID?) -> [CGRect] {
        guard let group = workspace.tree.leaf(id: leafID), let leaf = leafControllers[leafID] else { return [] }
        return leaf.pillFrames(in: splitRootView, tabIDs: group.tabIDs, excluding: excluding)
    }

    /// ⌥⌘-arrows: the pane visually next to the focused one takes focus and
    /// the keys. False at the window's edge.
    @discardableResult
    func focusAdjacentPane(_ direction: NavigationDirection) -> Bool {
        guard !isTornDown,
              workspace.focusAdjacentLeaf(direction, in: splitRootView.bounds, isFlipped: splitRootView.isFlipped)
        else { return false }
        reconcile()
        focusActiveLeaf(force: true)
        return true
    }

    // MARK: Keys

    /// Hands the window's keys to the focused pane: its viewer when one is up
    /// in it, its grid otherwise.
    ///
    /// Unless `force`, someone typing keeps the keys, and so does anything
    /// outside the panes the user put them in — the sidebar, the inspector,
    /// the toolbar. Keys left with nobody, with the window, or with another
    /// pane come here.
    func focusActiveLeaf(force: Bool = false) {
        guard !isTornDown, isViewLoaded, let window = view.window, !workspace.isFocusModeActive else { return }
        reconcile()
        guard let content = activeTabContent else { return }
        let responder = window.firstResponder
        if !force {
            if let text = responder as? NSText, text.isEditable { return }
            if let held = responder as? NSView, !held.isDescendant(of: splitRootView) { return }
        }
        if content.wantsPaneViewer, let host = content.viewerHostView {
            let heldInside = (responder as? NSView).map { $0 === host || $0.isDescendant(of: host) } ?? false
            if !heldInside { window.makeFirstResponder(host) }
            content.tab.viewerKeyboard.reclaimFocus?()
            return
        }
        guard let grid = content.gridCollectionView else { return }
        if let held = responder as? NSView, held === grid || held.isDescendant(of: grid) { return }
        window.makeFirstResponder(grid)
    }

    // MARK: Following the tree

    private func trackTree() {
        guard !isTornDown else { return }
        withObservationTracking {
            _ = workspace.tree
            _ = workspace.tabs
        } onChange: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, !self.isTornDown else { return }
                // Re-armed a turn later, so the new arming reads the new tree.
                Task { @MainActor [weak self] in
                    guard let self, !self.isTornDown else { return }
                    self.trackTree()
                    self.reconcile()
                }
            }
        }
    }

    /// Brings the views in line with `workspace.tree`: views for new nodes,
    /// existing ones moved to where the tree now puts them, and only what
    /// left the tree (or whose tab closed) dropped. Idempotent and cheap when
    /// nothing changed.
    func reconcile() {
        guard !isTornDown, isViewLoaded else { return }
        isReconciling = true
        defer { isReconciling = false }
        let tree = workspace.tree
        var changedShape = false

        // Top-down, so each container is in the window before anything is
        // moved into it: a pane moving into a new split never leaves the
        // window on the way (which would take its grid and viewer through
        // disappear and appear).
        let rootView = nodeView(for: tree.root, changedShape: &changedShape)
        if attach(rootView, to: splitRootView, at: 0) { changedShape = true }
        rootView.autoresizingMask = [.width, .height]
        place(tree.root, changedShape: &changedShape)
        for stray in splitRootView.subviews where stray !== rootView {
            stray.removeFromSuperview()
            changedShape = true
        }

        // Each pane's selected tab, every pane first, then what they no
        // longer show. A pane shows a tab strip only when at least one pane on
        // its horizontal row has more than one tab (unless always shown).
        let leavesWithTabStrip = tree.leavesShowingTabStrip()
        var shown: Set<TabID> = []
        for group in tree.allLeaves {
            guard let leaf = leafControllers[group.id] else { continue }
            leaf.state.update(
                group: group,
                isActive: group.id == tree.activeLeafID,
                showsTabStrip: leavesWithTabStrip.contains(group.id)
            )
            leaf.updateAccessibility(isActive: group.id == tree.activeLeafID, isSplit: tree.leafCount > 1)
            if let content = tabContent(for: group.activeTabID) {
                if content.view.superview == nil || content.parent !== leaf { changedShape = true }
                leaf.show(content)
                shown.insert(group.activeTabID)
            }
        }
        for leaf in leafControllers.values { leaf.dropStaleContent() }

        // Only what is gone from the tree, or whose tab closed.
        let leafIDs = Set(tree.allLeaves.map(\.id))
        for (id, leaf) in leafControllers where !leafIDs.contains(id) {
            leaf.teardown()
            leafControllers[id] = nil
            changedShape = true
        }
        let splitIDs = tree.root.splitIDs
        for (id, split) in splitViews where !splitIDs.contains(id) {
            split.removeFromSuperview()
            split.delegate = nil
            splitViews[id] = nil
        }
        for (id, content) in tabControllers where workspace.tab(id) == nil {
            content.teardown()
            tabControllers[id] = nil
        }
        for (id, content) in tabControllers {
            let active = id == tree.activeTabID && shown.contains(id)
            if content.pane.isActivePane != active { content.pane.isActivePane = active }
        }

        layoutSplits(tree.root, in: splitRootView.bounds, isRoot: true)
        updateLeafChromeInsets()
        if changedShape {
            // A turn later, never inside this pass (`assertOverlayScrollers`).
            Task { @MainActor [weak self] in self?.onContentChanged?() }
        }
    }

    /// The view standing for `node`, made if new. Its children are placed by
    /// `place`, after it is in its container.
    private func nodeView(for node: WorkspaceNode, changedShape: inout Bool) -> NSView {
        switch node {
        case .leaf(let group):
            if let leaf = leafControllers[group.id] { return leaf.view }
            let state = LeafPaneState(
                group: group, isActive: group.id == workspace.tree.activeLeafID,
                showsTabStrip: !workspace.tree.isSingleTab
            )
            let leaf = WorkspaceLeafViewController(leafID: group.id, state: state, workspace: workspace)
            addChild(leaf)
            leafControllers[group.id] = leaf
            changedShape = true
            leaf.view.autoresizingMask = []
            return leaf.view
        case .split(let id, let axis, let ratio, _, _):
            if let split = splitViews[id] {
                split.ratio = ratio
                return split
            }
            let split = WorkspaceSplitView(splitID: id, axis: axis, ratio: ratio)
            split.delegate = self
            splitViews[id] = split
            changedShape = true
            return split
        }
    }

    /// Puts `node`'s children into its split view, in order, and recurses.
    private func place(_ node: WorkspaceNode, changedShape: inout Bool) {
        guard case .split(let id, _, _, let first, let second) = node, let split = splitViews[id] else { return }
        let firstView = nodeView(for: first, changedShape: &changedShape)
        if attach(firstView, to: split, at: 0) { changedShape = true }
        let secondView = nodeView(for: second, changedShape: &changedShape)
        if attach(secondView, to: split, at: 1) { changedShape = true }
        place(first, changedShape: &changedShape)
        place(second, changedShape: &changedShape)
        for stray in split.subviews where stray !== firstView && stray !== secondView {
            stray.removeFromSuperview()
            changedShape = true
        }
    }

    /// Puts `view` at `index` among `container`'s subviews, moving it there
    /// from wherever it is. Returns whether anything moved.
    @discardableResult
    private func attach(_ view: NSView, to container: NSView, at index: Int) -> Bool {
        let subviews = container.subviews
        if index < subviews.count, subviews[index] === view { return false }
        if index == 0 {
            if let first = subviews.first, first !== view {
                container.addSubview(view, positioned: .below, relativeTo: first)
            } else if subviews.isEmpty {
                container.addSubview(view)
            }
        } else {
            let anchors = container.subviews.filter { $0 !== view }
            if index - 1 < anchors.count {
                container.addSubview(view, positioned: .above, relativeTo: anchors[index - 1])
            } else {
                container.addSubview(view)
            }
        }
        return true
    }

    /// A tab's content, made the first time its tab is on screen.
    private func tabContent(for id: TabID) -> TabContentController? {
        if let existing = tabControllers[id] { return existing }
        guard let tab = workspace.tab(id) else { return nil }
        let content = TabContentController(tab: tab, workspace: workspace, models: models)
        content.onViewerMountChanged = { [weak self, weak content] in
            guard let self, let content, self.activeTabContent === content else { return }
            self.onActiveViewerMountChanged?()
        }
        tabControllers[id] = content
        return content
    }

    // MARK: Split layout

    /// Frames from the tree's ratios, top down. Only frames that differ are
    /// set, so a pass after a divider drag (which wrote the ratio the panes
    /// already have) moves nothing.
    private func layoutSplits(_ node: WorkspaceNode, in frame: CGRect, isRoot: Bool) {
        let nodeView: NSView?
        switch node {
        case .leaf(let group): nodeView = leafControllers[group.id]?.view
        case .split(let id, _, _, _, _): nodeView = splitViews[id]
        }
        guard let nodeView else { return }
        if isRoot, !Self.sameFrame(nodeView.frame, frame) { nodeView.frame = frame }
        guard case .split(let id, _, _, let first, let second) = node, let split = splitViews[id] else { return }
        layoutByRatio(split)
        let children = split.subviews
        guard children.count == 2 else { return }
        layoutSplits(first, in: children[0].frame, isRoot: false)
        layoutSplits(second, in: children[1].frame, isRoot: false)
    }

    /// The smallest a pane of `split` may be: the axis minimum, or half the
    /// shared length when there is not room for two of those; never under
    /// the tree's own ratio bounds.
    private func minimumPaneExtent(of split: WorkspaceSplitView) -> CGFloat {
        let total = split.sharedExtent
        let axisMinimum = split.isVertical ? Self.minPaneWidth : Self.minPaneHeight
        let byPanes = min(axisMinimum, total / 2)
        let byRatio = total * CGFloat(WorkspaceTree.minRatio)
        return min(max(byPanes, byRatio), total / 2)
    }

    private func layoutByRatio(_ split: WorkspaceSplitView) {
        let subviews = split.subviews
        guard subviews.count == 2 else { return }
        let total = split.sharedExtent
        let bounds = split.bounds
        guard total > 0 else { return }
        let minimum = minimumPaneExtent(of: split)
        let first = min(max(total * CGFloat(split.ratio), minimum), total - minimum)
        let second = total - first
        let thickness = split.dividerThickness
        let firstFrame: CGRect
        let secondFrame: CGRect
        if split.isVertical {
            firstFrame = CGRect(x: 0, y: 0, width: first, height: bounds.height)
            secondFrame = CGRect(x: first + thickness, y: 0, width: second, height: bounds.height)
        } else {
            firstFrame = CGRect(x: 0, y: 0, width: bounds.width, height: first)
            secondFrame = CGRect(x: 0, y: first + thickness, width: bounds.width, height: second)
        }
        let wasReconciling = isReconciling
        isReconciling = true
        defer { isReconciling = wasReconciling }
        var moved = false
        if !Self.sameFrame(subviews[0].frame, firstFrame) { subviews[0].frame = firstFrame; moved = true }
        if !Self.sameFrame(subviews[1].frame, secondFrame) { subviews[1].frame = secondFrame; moved = true }
        if moved { split.needsDisplay = true }
    }

    private static func sameFrame(_ a: CGRect, _ b: CGRect) -> Bool {
        abs(a.minX - b.minX) < 0.5 && abs(a.minY - b.minY) < 0.5
            && abs(a.width - b.width) < 0.5 && abs(a.height - b.height) < 0.5
    }

    // MARK: NSSplitViewDelegate

    /// A window resize, or the split's own frame moving: the panes follow
    /// the tree's ratio, never the other way round.
    func splitView(_ splitView: NSSplitView, resizeSubviewsWithOldSize oldSize: NSSize) {
        guard let split = splitView as? WorkspaceSplitView else {
            splitView.adjustSubviews()
            return
        }
        layoutByRatio(split)
    }

    func splitView(_ splitView: NSSplitView, constrainMinCoordinate proposedMinimumPosition: CGFloat, ofSubviewAt dividerIndex: Int) -> CGFloat {
        guard let split = splitView as? WorkspaceSplitView else { return proposedMinimumPosition }
        return max(proposedMinimumPosition, minimumPaneExtent(of: split))
    }

    func splitView(_ splitView: NSSplitView, constrainMaxCoordinate proposedMaximumPosition: CGFloat, ofSubviewAt dividerIndex: Int) -> CGFloat {
        guard let split = splitView as? WorkspaceSplitView else { return proposedMaximumPosition }
        return min(proposedMaximumPosition, split.sharedExtent - minimumPaneExtent(of: split))
    }

    func splitView(_ splitView: NSSplitView, canCollapseSubview subview: NSView) -> Bool { false }

    /// A divider drag (the only resize that names a divider) writes the
    /// panes' new share back to the tree. Every other resize came from the
    /// tree, or from the window, and is the tree's ratio already.
    func splitViewDidResizeSubviews(_ notification: Notification) {
        guard !isReconciling, !isTornDown,
              let split = notification.object as? WorkspaceSplitView,
              notification.userInfo?["NSSplitViewDividerIndex"] != nil,
              let laidOut = split.laidOutRatio
        else { return }
        let ratio = min(max(laidOut, WorkspaceTree.minRatio), WorkspaceTree.maxRatio)
        guard abs(ratio - split.ratio) > 0.0005 else { return }
        split.ratio = ratio
        workspace.setRatio(ratio, forSplit: split.splitID)
        updateLeafChromeInsets()
    }

    // MARK: Click-through activation (§4.2)

    /// A mouse-down anywhere in a pane that is not the focused one focuses
    /// it first — and is then delivered as usual, so one click both focuses
    /// the pane and selects the thumbnail, the tab or the frame under it.
    private func installMouseMonitor() {
        mouseMonitor = NSEvent.addLocalMonitorForEvents(
            matching: [.leftMouseDown, .rightMouseDown, .otherMouseDown]
        ) { [weak self] event in
            MainActor.assumeIsolated { self?.activatePane(for: event) }
            return event
        }
    }

    private func activatePane(for event: NSEvent) {
        guard !isTornDown, isViewLoaded, let window = view.window, event.window === window,
              window.attachedSheet == nil, !workspace.isFocusModeActive,
              workspace.tree.leafCount > 1
        else { return }
        // Hit-test the window's theme frame so clicking window-chrome buttons
        // (traffic lights, sidebar/inspector toggles sitting above the split
        // view) never steals focus from the active pane, while clicks inside
        // an inactive pane's top tab strip or grid header bar do activate it.
        guard let root = window.contentView?.superview ?? window.contentView,
              let hit = root.hitTest(event.locationInWindow),
              hit.isDescendant(of: view)
        else { return }
        let active = workspace.tree.activeLeafID
        guard let match = leafControllers.first(where: { _, leaf in
            leaf.isViewLoaded && hit.isDescendant(of: leaf.view)
        }), match.key != active else { return }
        workspace.activateLeaf(match.key)
        // The tree's views follow before the click is delivered, so the
        // pane it lands in already knows it is the focused one.
        reconcile()
    }
}

private extension WorkspaceNode {
    /// Every split's id in this subtree.
    var splitIDs: Set<UUID> {
        switch self {
        case .leaf: return []
        case .split(let id, _, _, let first, let second):
            return Set([id]).union(first.splitIDs).union(second.splitIDs)
        }
    }
}
