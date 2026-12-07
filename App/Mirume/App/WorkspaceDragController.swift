import AppKit
import MirumeCore
import MirumeCoordinator
import MirumeDevelop
import SwiftUI

// Obsidian-style drag-to-split (docs/TABS-AND-SPLITS-PLAN.md §4.4, D8).
//
// Two kinds of drag land on a window's panes: a tab pill
// (`wtf.laux.mirume.tab-drag`) and one or more images from a grid or a
// filmstrip (`wtf.laux.mirume.asset-drag`). Both are this process's own:
// the pasteboard carries a small payload, and `WorkspaceDragCoordinator`
// holds what the pasteboard cannot — the source window, its project's exact
// key and, for images, the source tab's scope, filter and sort — for as long
// as the drag lasts. A payload with no live drag behind it (another copy of
// the app, a stale pasteboard) is refused.
//
// Each window's content column carries one `WorkspaceDropReceiverView` over
// its panes, registered for those two types and for file URLs. A drag that
// carries one of ours is ours, whatever else it carries. A Finder drop
// carries file URLs and never one of ours: the receiver hands it to
// `FinderDropController`, whose overlay offers the two ways to add —
// Import Session and Add in Place (`FinderDropOverlay`).
//
// The receiver takes no clicks (its hit test is empty), so it costs the panes
// beneath it nothing outside a drag.

// MARK: - Pasteboard

extension NSPasteboard.PasteboardType {
    /// A tab pill, dragged.
    static let mirumeTabDrag = NSPasteboard.PasteboardType("wtf.laux.mirume.tab-drag")
    /// Images from a grid or a filmstrip, dragged.
    static let mirumeAssetDrag = NSPasteboard.PasteboardType("wtf.laux.mirume.asset-drag")
    /// Everything a pane's split zones accept. File URLs are not here: they
    /// are Finder's, and get the add overlay instead (`FinderDropController`).
    static let workspaceDragTypes: [NSPasteboard.PasteboardType] = [.mirumeTabDrag, .mirumeAssetDrag]
}

/// What a dragged tab pill puts on the pasteboard.
struct TabDragPayload: Codable, Sendable, Equatable {
    var sourceWindowID: UUID
    var sourceLeafID: LeafID
    var tabID: TabID
    /// For reading in a log only: the exact key is the live drag's.
    var projectFileKeyDescription: String?
}

/// What dragged images put on the pasteboard.
struct AssetDragPayload: Codable, Sendable, Equatable {
    var sourceWindowID: UUID
    var sourceLeafID: LeafID?
    var sourceTabID: TabID
    /// In the source's order; the primary is among them.
    var assetIDs: [AssetID]
    var primaryID: AssetID
}

// MARK: - The live drag

/// The drag in progress, if it is one of ours. One at a time: AppKit runs one
/// drag session per pointer.
@MainActor
final class WorkspaceDragCoordinator {
    static let shared = WorkspaceDragCoordinator()

    struct LiveTabDrag {
        let payload: TabDragPayload
        weak var source: LibraryWindowController?
        let fileKey: ProjectRegistry.FileKey?
        /// The pointer is in the source strip's band (with its hysteresis):
        /// the tab reorders live there instead of offering drop zones.
        var isInSourceStrip = true
    }

    struct LiveAssetDrag {
        let payload: AssetDragPayload
        weak var source: LibraryWindowController?
        let fileKey: ProjectRegistry.FileKey?
        /// Where a pane, tab or window opened from the drop starts: the
        /// source tab's scope, filter and sort, its viewer on the primary,
        /// confined to the dragged images when there are several.
        let config: InitialViewConfig
    }

    private(set) var tabDrag: LiveTabDrag?
    private(set) var assetDrag: LiveAssetDrag?

    private init() {}

    // MARK: Starting

    /// A tab pill starts moving: its pasteboard item, or nil when the tab
    /// cannot be dragged (no library window, Focus Mode up).
    func beginTabDrag(tabID: TabID, from view: NSView) -> NSPasteboardItem? {
        guard let controller = view.window?.windowController as? LibraryWindowController,
              let workspace = controller.workspace, !workspace.isFocusModeActive,
              let leaf = workspace.tree.leaf(containing: tabID)
        else { return nil }
        let key = controller.projectSession?.fileKey
        let payload = TabDragPayload(
            sourceWindowID: controller.windowID.rawValue,
            sourceLeafID: leaf.id,
            tabID: tabID,
            projectFileKeyDescription: key.map { String(describing: $0) }
        )
        guard let data = try? JSONEncoder().encode(payload) else { return nil }
        let item = NSPasteboardItem()
        item.setData(data, forType: .mirumeTabDrag)
        assetDrag = nil
        tabDrag = LiveTabDrag(payload: payload, source: controller, fileKey: key)
        return item
    }

    /// Images start moving from `sourceTabID`'s grid or filmstrip.
    func beginAssetDrag(
        from view: NSView, sourceTabID: TabID, assetIDs: [AssetID], primaryID: AssetID
    ) -> NSPasteboardItem? {
        guard let controller = view.window?.windowController as? LibraryWindowController,
              let workspace = controller.workspace,
              let tab = workspace.tab(sourceTabID)
        else { return nil }
        var ids = assetIDs
        if !ids.contains(primaryID) { ids.insert(primaryID, at: 0) }
        let key = controller.projectSession?.fileKey
        let payload = AssetDragPayload(
            sourceWindowID: controller.windowID.rawValue,
            sourceLeafID: workspace.tree.leaf(containing: sourceTabID)?.id,
            sourceTabID: sourceTabID,
            assetIDs: ids,
            primaryID: primaryID
        )
        guard let data = try? JSONEncoder().encode(payload) else { return nil }
        let item = NSPasteboardItem()
        item.setData(data, forType: .mirumeAssetDrag)
        tabDrag = nil
        assetDrag = LiveAssetDrag(
            payload: payload,
            source: controller,
            fileKey: key,
            config: tab.viewerConfig(item: primaryID, within: ids.count > 1 ? Set(ids) : [])
        )
        return item
    }

    func setInSourceStrip(_ inStrip: Bool) {
        guard tabDrag?.isInSourceStrip != inStrip else { return }
        tabDrag?.isInSourceStrip = inStrip
    }

    // MARK: Ending

    /// A tab drag ended. Accepted nowhere, not cancelled, and let go outside
    /// every library window: the tab tears off into a window of its own on
    /// the same project — while its window has another tab to keep.
    func tabDragEnded(operation: NSDragOperation) {
        let live = tabDrag
        tabDrag = nil
        let point = NSEvent.mouseLocation
        guard let live, operation.isEmpty, !Self.endedByKeyboard,
              !Self.isOverLibraryWindow(point),
              let source = live.source, let workspace = source.workspace,
              workspace.tree.tabCount > 1,
              let tab = workspace.tab(live.payload.tabID)
        else { return }
        guard source.openWindowOnThisProject(initialView: tab.snapshotConfig(), near: point) != nil else { return }
        workspace.closeTab(live.payload.tabID, remember: false)
    }

    /// An image drag ended. Let go outside every library window (D8): a new
    /// window on the same project, its viewer on the dragged image.
    func assetDragEnded(operation: NSDragOperation) {
        let live = assetDrag
        assetDrag = nil
        let point = NSEvent.mouseLocation
        guard let live, operation.isEmpty, !Self.endedByKeyboard,
              !Self.isOverLibraryWindow(point),
              let source = live.source
        else { return }
        source.openWindowOnThisProject(initialView: live.config, near: point)
    }

    /// `Esc` cancels a drag; a cancelled drag never tears anything off.
    private static var endedByKeyboard: Bool {
        guard let type = NSApp.currentEvent?.type else { return false }
        return type == .keyDown || type == .keyUp
    }

    /// Whether `point` (screen coordinates) is over a library window on
    /// screen. A drop refused there is a drop that went nowhere, not a tear-off.
    static func isOverLibraryWindow(_ point: NSPoint) -> Bool {
        NSApp.windows.contains { window in
            window.isVisible && !window.isMiniaturized && window.frame.contains(point)
                && window.windowController is LibraryWindowController
        }
    }
}

// MARK: - Drop overlay

/// The drop preview: one rounded, accent-tinted rectangle over the half (or
/// the whole) of the pane a drop would fill, or a 2 pt accent line between
/// two tabs of a strip. Draws only; takes no clicks.
final class WorkspaceDropOverlayView: NSView {
    private let zone = NSView()
    private let line = NSView()

    override var isFlipped: Bool { true }

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        wantsLayer = true
        zone.wantsLayer = true
        zone.layer?.cornerRadius = 8
        zone.layer?.borderWidth = 2
        zone.isHidden = true
        line.wantsLayer = true
        line.layer?.cornerRadius = 1
        line.isHidden = true
        addSubview(zone)
        addSubview(line)
        applyColours()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("Made in code only") }

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        applyColours()
    }

    private static var animates: Bool { !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion }

    /// The pane, or its half, a drop would fill.
    func showZone(_ rect: CGRect) {
        line.isHidden = true
        if zone.isHidden {
            applyColours()
            zone.frame = rect
            zone.isHidden = false
            guard Self.animates else {
                zone.alphaValue = 1
                return
            }
            zone.alphaValue = 0
            NSAnimationContext.runAnimationGroup { context in
                context.duration = 0.14
                context.timingFunction = CAMediaTimingFunction(name: .easeOut)
                zone.animator().alphaValue = 1
            }
            return
        }
        guard zone.frame != rect else { return }
        guard Self.animates else {
            zone.frame = rect
            return
        }
        NSAnimationContext.runAnimationGroup { context in
            context.duration = 0.14
            context.timingFunction = CAMediaTimingFunction(name: .easeOut)
            context.allowsImplicitAnimation = true
            zone.animator().frame = rect
        }
    }

    /// The slot in a tab strip a drop would insert into.
    func showInsertionLine(_ rect: CGRect) {
        zone.isHidden = true
        if line.isHidden { applyColours() }
        if line.frame != rect { line.frame = rect }
        line.isHidden = false
    }

    func hideAll() {
        zone.isHidden = true
        line.isHidden = true
    }

    private func applyColours() {
        effectiveAppearance.performAsCurrentDrawingAppearance {
            zone.layer?.backgroundColor = NSColor.controlAccentColor.withAlphaComponent(0.18).cgColor
            zone.layer?.borderColor = NSColor.controlAccentColor.withAlphaComponent(0.75).cgColor
            line.layer?.backgroundColor = NSColor.controlAccentColor.cgColor
        }
    }
}

// MARK: - Drop receiver

/// Lies over a window's panes and receives the two workspace drag types,
/// handing them to its `WorkspaceDropController`, and Finder's file URLs,
/// handing those to its `FinderDropController`. Clicks pass through it.
final class WorkspaceDropReceiverView: NSView {
    weak var controller: WorkspaceDropController?
    weak var finderController: FinderDropController?
    let overlay = WorkspaceDropOverlayView(frame: .zero)
    /// The add overlay's state and its view, over the split preview.
    let finderState = FinderDropState()
    let finderOverlay: FinderDropOverlayHost

    override var isFlipped: Bool { true }

    override init(frame frameRect: NSRect) {
        finderOverlay = FinderDropOverlayHost(rootView: FinderDropOverlay(state: finderState))
        super.init(frame: frameRect)
        autoresizesSubviews = true
        overlay.frame = bounds
        overlay.autoresizingMask = [.width, .height]
        addSubview(overlay)
        finderOverlay.sizingOptions = []
        finderOverlay.frame = bounds
        finderOverlay.autoresizingMask = [.width, .height]
        addSubview(finderOverlay)
        // Only this view takes the drag; the overlay draws.
        finderOverlay.unregisterDraggedTypes()
        registerForDraggedTypes(NSPasteboard.PasteboardType.workspaceDragTypes + [.fileURL])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("Made in code only") }

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func wantsPeriodicDraggingUpdates() -> Bool { false }

    /// Decided again on every call: the pasteboard is the drag's for its
    /// whole life, so the answer never changes mid-drag.
    private func isFinder(_ sender: (any NSDraggingInfo)?) -> Bool {
        guard let sender else { return finderState.isVisible }
        return FinderDropController.isFinderDrag(sender)
    }

    override func draggingEntered(_ sender: any NSDraggingInfo) -> NSDragOperation {
        isFinder(sender) ? finderController?.update(sender) ?? [] : controller?.update(sender) ?? []
    }

    override func draggingUpdated(_ sender: any NSDraggingInfo) -> NSDragOperation {
        isFinder(sender) ? finderController?.update(sender) ?? [] : controller?.update(sender) ?? []
    }

    override func draggingExited(_ sender: (any NSDraggingInfo)?) {
        controller?.clear()
        finderController?.clear(sender)
    }

    override func prepareForDragOperation(_ sender: any NSDraggingInfo) -> Bool {
        isFinder(sender) ? finderController != nil : controller != nil
    }

    override func performDragOperation(_ sender: any NSDraggingInfo) -> Bool {
        isFinder(sender) ? finderController?.perform(sender) ?? false : controller?.perform(sender) ?? false
    }

    override func concludeDragOperation(_ sender: (any NSDraggingInfo)?) {
        controller?.clear()
        finderController?.clear(sender)
    }

    override func draggingEnded(_ sender: any NSDraggingInfo) {
        controller?.clear()
        finderController?.clear(sender)
    }
}

/// One window's drop handling: what a drag over its panes would do, the
/// preview of it, and doing it.
@MainActor
final class WorkspaceDropController {
    /// How far above or below its own strip a dragged tab may stray and
    /// still reorder rather than offer drop zones (§4.4).
    static let stripHysteresis: CGFloat = 16

    private enum Incoming {
        case tab(WorkspaceDragCoordinator.LiveTabDrag)
        case asset(WorkspaceDragCoordinator.LiveAssetDrag)
    }

    private enum Proposal: Equatable {
        case none
        /// Reordering live within the dragged tab's own strip.
        case reorder(leafID: LeafID)
        /// Into a strip at `index`, the insertion line at `line`.
        case strip(leafID: LeafID, index: Int, line: CGRect)
        case zone(DropTarget)
    }

    private weak var container: WorkspaceContainerController?
    private weak var receiver: WorkspaceDropReceiverView?
    private var proposal: Proposal = .none
    /// The drag the last update was for, and what it resolved to: a payload
    /// of many images is decoded once per drag, not once per mouse move.
    private var resolvedSequence: Int?
    private var resolvedIncoming: Incoming?

    init(container: WorkspaceContainerController, receiver: WorkspaceDropReceiverView) {
        self.container = container
        self.receiver = receiver
        receiver.controller = self
    }

    // MARK: Following the drag

    func update(_ info: any NSDraggingInfo) -> NSDragOperation {
        guard let context = context(for: info) else {
            clear()
            return []
        }
        let point = context.container.splitRootView.convert(info.draggingLocation, from: nil)
        proposal = resolve(context, at: point)
        render(in: context.container)
        guard proposal != .none else { return [] }
        switch context.incoming {
        case .tab: return .move
        case .asset: return .copy
        }
    }

    func clear() {
        proposal = .none
        receiver?.overlay.hideAll()
    }

    func perform(_ info: any NSDraggingInfo) -> Bool {
        defer {
            clear()
            resolvedSequence = nil
            resolvedIncoming = nil
        }
        guard let context = context(for: info) else { return false }
        let point = context.container.splitRootView.convert(info.draggingLocation, from: nil)
        let proposal = resolve(context, at: point)
        guard proposal != .none else { return false }
        let done: Bool
        switch context.incoming {
        case .tab(let live): done = performTab(live, proposal, in: context)
        case .asset(let live): done = performAsset(live, proposal, in: context)
        }
        guard done else { return false }
        let sameWindow = context.isSourceWindow
        Task { @MainActor [weak container = context.container, weak target = context.target] in
            if !sameWindow, let window = target?.window {
                window.makeKeyAndOrderFront(nil)
                NSApp.activate()
            }
            container?.focusActiveLeaf(force: true)
        }
        return true
    }

    // MARK: Resolving

    private struct Context {
        let incoming: Incoming
        let container: WorkspaceContainerController
        let target: LibraryWindowController
        let workspace: WorkspaceController
        /// The drag started in this window.
        let isSourceWindow: Bool
    }

    /// The drag and this window, when the drag may land here: one of ours,
    /// still live, from a window on this window's project, with no viewer
    /// lifted over this window in Focus Mode.
    private func context(for info: any NSDraggingInfo) -> Context? {
        guard let container, let target = container.view.window?.windowController as? LibraryWindowController,
              let workspace = target.workspace, workspace === container.workspace,
              !workspace.isFocusModeActive,
              let incoming = incoming(info)
        else { return nil }
        let source: LibraryWindowController?
        let fileKey: ProjectRegistry.FileKey?
        switch incoming {
        case .tab(let live): (source, fileKey) = (live.source, live.fileKey)
        case .asset(let live): (source, fileKey) = (live.source, live.fileKey)
        }
        // One window, one project: another project's window never takes it.
        guard let source, let fileKey, target.projectSession?.fileKey == fileKey else { return nil }
        return Context(
            incoming: incoming, container: container, target: target,
            workspace: workspace, isSourceWindow: source === target
        )
    }

    /// The live drag the pasteboard names, if there is one.
    private func incoming(_ info: any NSDraggingInfo) -> Incoming? {
        let coordinator = WorkspaceDragCoordinator.shared
        let sequence = info.draggingSequenceNumber
        if resolvedSequence != sequence {
            resolvedSequence = sequence
            resolvedIncoming = decode(info.draggingPasteboard)
        }
        // The hysteresis flag changes during the drag: always the current one.
        switch resolvedIncoming {
        case .tab(let resolved):
            guard let live = coordinator.tabDrag, live.payload == resolved.payload else { return nil }
            return .tab(live)
        case .asset(let resolved):
            guard let live = coordinator.assetDrag, live.payload == resolved.payload else { return nil }
            return .asset(live)
        case nil:
            return nil
        }
    }

    private func decode(_ pasteboard: NSPasteboard) -> Incoming? {
        let coordinator = WorkspaceDragCoordinator.shared
        let decoder = JSONDecoder()
        if let data = pasteboard.data(forType: .mirumeTabDrag),
           let payload = try? decoder.decode(TabDragPayload.self, from: data),
           let live = coordinator.tabDrag, live.payload == payload {
            return .tab(live)
        }
        if let data = pasteboard.data(forType: .mirumeAssetDrag),
           let payload = try? decoder.decode(AssetDragPayload.self, from: data),
           let live = coordinator.assetDrag, live.payload == payload {
            return .asset(live)
        }
        return nil
    }

    private func resolve(_ context: Context, at point: CGPoint) -> Proposal {
        let container = context.container
        let tree = context.workspace.tree
        let strips = container.tabBarFramesInSplitRoot()

        switch context.incoming {
        case .tab(let live):
            let tabID = live.payload.tabID
            let sourceLeaf = context.isSourceWindow ? tree.leaf(containing: tabID) : nil
            // Within its own strip (and a little above and below it) a tab
            // reorders live, with no drop zones flashing up.
            if let sourceLeaf, let strip = strips[sourceLeaf.id], strip.height > 0 {
                let band = live.isInSourceStrip ? strip.insetBy(dx: 0, dy: -Self.stripHysteresis) : strip
                if band.contains(point) {
                    WorkspaceDragCoordinator.shared.setInSourceStrip(true)
                    let others = container.pillFramesInSplitRoot(of: sourceLeaf.id, excluding: tabID)
                    let index = SplitDropGeometry.tabInsertionIndex(forX: point.x, pillFrames: others)
                    if sourceLeaf.tabIDs.firstIndex(of: tabID) != index {
                        withAnimation(.snappy(duration: 0.15)) {
                            context.workspace.reorderTab(tabID, within: sourceLeaf.id, toIndex: index)
                        }
                    }
                    return .reorder(leafID: sourceLeaf.id)
                }
                WorkspaceDragCoordinator.shared.setInSourceStrip(false)
            }
            if let strip = stripProposal(at: point, strips: strips, excluding: tabID, skipping: sourceLeaf?.id, in: container) {
                return strip
            }
            let kind = DragKind.tab(
                sourceLeafID: sourceLeaf?.id ?? live.payload.sourceLeafID,
                sourceLeafTabCount: sourceLeaf?.tabIDs.count ?? 2
            )
            return zoneProposal(at: point, drag: kind, in: container)

        case .asset(let live):
            if let strip = stripProposal(at: point, strips: strips, excluding: nil, skipping: nil, in: container) {
                return strip
            }
            let rects = container.contentFramesInSplitRoot()
            guard let hovered = rects.first(where: { $0.value.contains(point) })?.key else { return .none }
            let sourceLeafID = context.isSourceWindow
                ? tree.leaf(containing: live.payload.sourceTabID)?.id ?? live.payload.sourceLeafID
                : nil
            let kind = DragKind.asset(
                sourceLeafID: sourceLeafID,
                targetShowsViewer: paneViewer(of: hovered, in: context.workspace) != nil
            )
            return zoneProposal(at: point, drag: kind, in: container, rects: rects)
        }
    }

    /// A drop on a pane's tab strip: its slot, and where the line goes.
    private func stripProposal(
        at point: CGPoint, strips: [LeafID: CGRect], excluding tabID: TabID?, skipping leafID: LeafID?,
        in container: WorkspaceContainerController
    ) -> Proposal? {
        guard let (target, strip) = strips.first(where: { id, frame in
            id != leafID && frame.height > 0 && frame.contains(point)
        }) else { return nil }
        let pills = container.pillFramesInSplitRoot(of: target, excluding: tabID)
        let index = SplitDropGeometry.tabInsertionIndex(forX: point.x, pillFrames: pills)
        let x: CGFloat
        if index < pills.count {
            x = pills[index].minX - 1
        } else if let last = pills.last {
            x = last.maxX + 1
        } else {
            x = strip.minX + 8
        }
        let clamped = min(max(x, strip.minX + 2), strip.maxX - 2)
        let line = CGRect(x: clamped - 1, y: strip.minY + 4, width: 2, height: max(strip.height - 8, 2))
        return .strip(leafID: target, index: index, line: line)
    }

    private func zoneProposal(
        at point: CGPoint, drag: DragKind, in container: WorkspaceContainerController,
        rects: [LeafID: CGRect]? = nil
    ) -> Proposal {
        let limits = DropSizeLimits(
            minPaneWidth: WorkspaceContainerController.minPaneWidth,
            minPaneHeight: WorkspaceContainerController.minPaneHeight
        )
        guard let target = SplitDropGeometry.resolveTarget(
            at: point,
            leafRects: rects ?? container.contentFramesInSplitRoot(),
            drag: drag,
            limits: limits,
            isFlipped: container.splitRootView.isFlipped,
            previewInset: 6
        ) else { return .none }
        return .zone(target)
    }

    /// The selected tab of `leafID`, when its viewer is up in the pane.
    private func paneViewer(of leafID: LeafID, in workspace: WorkspaceController) -> WorkspaceTabModel? {
        guard let group = workspace.tree.leaf(id: leafID),
              let tab = workspace.tab(group.activeTabID),
              tab.viewer.isOpen, workspace.fullWindowViewerTabID != tab.id
        else { return nil }
        return tab
    }

    private func render(in container: WorkspaceContainerController) {
        guard let overlay = receiver?.overlay else { return }
        switch proposal {
        case .none, .reorder:
            overlay.hideAll()
        case .strip(_, _, let line):
            overlay.showInsertionLine(overlay.convert(line, from: container.splitRootView))
        case .zone(let target):
            overlay.showZone(overlay.convert(target.previewRect, from: container.splitRootView))
        }
    }

    // MARK: Dropping

    private func performTab(
        _ live: WorkspaceDragCoordinator.LiveTabDrag, _ proposal: Proposal, in context: Context
    ) -> Bool {
        let tabID = live.payload.tabID
        let workspace = context.workspace

        if context.isSourceWindow {
            guard workspace.tab(tabID) != nil else { return false }
            switch proposal {
            case .none:
                return false
            case .reorder:
                // Already where the pointer put it.
                workspace.activateTab(tabID)
            case .strip(let leafID, let index, _):
                workspace.moveTab(tabID, to: leafID, atIndex: index, activate: true)
            case .zone(let target):
                if let direction = target.zone.splitDirection {
                    workspace.split(targetLeafID: target.leafID, direction: direction, with: tabID, movingFromSource: true)
                } else {
                    workspace.moveTab(tabID, to: target.leafID, activate: true)
                }
            }
            return true
        }

        // Another window on the same project: the tab opens here as it was
        // and closes there. Its window closes with it if it was the last.
        guard let sourceWorkspace = live.source?.workspace, let tab = sourceWorkspace.tab(tabID) else { return false }
        let config = tab.snapshotConfig()
        let opened: WorkspaceTabModel?
        switch proposal {
        case .none, .reorder:
            return false
        case .strip(let leafID, let index, _):
            opened = workspace.openTab(config: config, in: leafID, atIndex: index, activate: true)
        case .zone(let target):
            if let direction = target.zone.splitDirection {
                opened = workspace.openInSplit(config: config, targetLeafID: target.leafID, direction: direction)
            } else {
                opened = workspace.openTab(config: config, in: target.leafID, atIndex: nil, activate: true)
            }
        }
        guard opened != nil else { return false }
        // After the drag session has finished with the source's views.
        Task { @MainActor [weak sourceWorkspace] in
            sourceWorkspace?.closeTab(tabID, remember: false)
        }
        return true
    }

    private func performAsset(
        _ live: WorkspaceDragCoordinator.LiveAssetDrag, _ proposal: Proposal, in context: Context
    ) -> Bool {
        let workspace = context.workspace
        let config = live.config
        switch proposal {
        case .none, .reorder:
            return false
        case .strip(let leafID, let index, _):
            return workspace.openTab(config: config, in: leafID, atIndex: index, activate: true) != nil
        case .zone(let target):
            if let direction = target.zone.splitDirection {
                return workspace.openInSplit(config: config, targetLeafID: target.leafID, direction: direction) != nil
            }
            if switchViewer(of: target.leafID, to: live, in: workspace) { return true }
            return workspace.openTab(config: config, in: target.leafID, atIndex: nil, activate: true) != nil
        }
    }

    /// A drop on the middle of a pane showing its viewer: that viewer moves
    /// to the dropped image — confined to the dropped set when there are
    /// several — rather than another tab opening. Only when the image is in
    /// what that tab shows; otherwise a tab of its own opens instead.
    private func switchViewer(
        of leafID: LeafID, to live: WorkspaceDragCoordinator.LiveAssetDrag, in workspace: WorkspaceController
    ) -> Bool {
        let primary = live.payload.primaryID
        guard let tab = paneViewer(of: leafID, in: workspace), tab.contents.index(of: primary) != nil else { return false }
        let restriction = Set(live.payload.assetIDs.filter { tab.contents.index(of: $0) != nil })
        let confined = restriction.count > 1 ? restriction : []
        tab.selection = confined.isEmpty ? [primary] : confined
        tab.viewer.open(primary, within: confined)
        workspace.activateLeaf(leafID)
        return true
    }
}

// MARK: - Starting a drag from SwiftUI

/// The geometry of every pane's tab pills, as the strips report it: in the
/// strip's own coordinates (top-left origin), by pane. Read by the drop
/// controller for insertion slots; kept off the observable pane state so a
/// strip scrolling or animating re-renders nothing.
@MainActor
final class TabStripGeometry {
    static let shared = TabStripGeometry()
    nonisolated static let coordinateSpace = "LeafTabStrip"

    private var frames: [LeafID: [TabID: CGRect]] = [:]

    private init() {}

    func setFrame(_ rect: CGRect, of tabID: TabID, in leafID: LeafID) {
        frames[leafID, default: [:]][tabID] = rect
    }

    func frames(in leafID: LeafID) -> [TabID: CGRect] { frames[leafID] ?? [:] }

    func forget(_ leafID: LeafID) { frames[leafID] = nil }
}

/// A transparent view over something draggable that starts an AppKit drag
/// once the pointer has gone down on it and moved 6 pt — and is otherwise
/// not there: it takes no clicks, no hover and no menus (its hit test is
/// empty), so a tap, a middle click or a right click reach what is beneath.
/// It watches the window's left-button events instead.
class WorkspaceDragInitiatorView: NSView, NSDraggingSource {
    static let threshold: CGFloat = 6
    /// Width of macOS's outer window resize zone: presses this close to any
    /// window edge belong to window resizing, never to starting a tab or image
    /// drag.
    static let windowEdgeMargin: CGFloat = 10

    var isDragEnabled = true
    private var monitor: Any?
    /// Where the press that may become a drag went down, in window coordinates.
    private var pressLocation: NSPoint?

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func viewWillMove(toWindow newWindow: NSWindow?) {
        super.viewWillMove(toWindow: newWindow)
        if newWindow == nil { removeMonitor() }
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window != nil { installMonitor() }
    }

    /// The pasteboard item and the drag image, as the drag starts; nil to
    /// let the press be.
    func makeDrag() -> (item: NSPasteboardItem, image: NSImage, frame: CGRect)? { nil }

    /// The drag finished, however it went.
    func dragEnded(operation: NSDragOperation) {}

    private func installMonitor() {
        guard monitor == nil else { return }
        monitor = NSEvent.addLocalMonitorForEvents(
            matching: [.leftMouseDown, .leftMouseDragged, .leftMouseUp]
        ) { [weak self] event in
            let consumed = MainActor.assumeIsolated { self?.handle(event) ?? false }
            return consumed ? nil : event
        }
    }

    private func removeMonitor() {
        if let monitor { NSEvent.removeMonitor(monitor) }
        monitor = nil
        pressLocation = nil
    }

    /// True when the event started a drag and is spent.
    private func handle(_ event: NSEvent) -> Bool {
        switch event.type {
        case .leftMouseDown:
            pressLocation = nil
            guard isDragEnabled,
                  let window, event.window === window,
                  !window.inLiveResize,
                  !Self.isInWindowResizeZone(event.locationInWindow, in: window),
                  !event.modifierFlags.contains(.control),
                  visibleRect.contains(convert(event.locationInWindow, from: nil)),
                  isUncovered(at: event.locationInWindow, in: window)
            else { return false }
            pressLocation = event.locationInWindow
            return false
        case .leftMouseDragged:
            guard isDragEnabled,
                  let start = pressLocation,
                  let window, event.window === window
            else { return false }
            if window.inLiveResize {
                pressLocation = nil
                return false
            }
            let point = event.locationInWindow
            guard hypot(point.x - start.x, point.y - start.y) >= Self.threshold else { return false }
            pressLocation = nil
            return beginDrag(with: event)
        default:
            pressLocation = nil
            return false
        }
    }

    /// Presses along the outer border of a resizable window belong to macOS
    /// window resizing (especially over a flush left/bottom filmstrip).
    private static func isInWindowResizeZone(_ location: NSPoint, in window: NSWindow) -> Bool {
        guard !window.styleMask.contains(.fullScreen) else { return false }
        let size = window.frame.size
        let margin = windowEdgeMargin
        return location.x < margin
            || location.x > size.width - margin
            || location.y < margin
            || location.y > size.height - margin
    }

    /// Nothing outside this view's own hosting view lies over the press —
    /// a pill or a panel of the window's sheets, say.
    private func isUncovered(at location: NSPoint, in window: NSWindow) -> Bool {
        guard let root = window.contentView?.superview ?? window.contentView,
              let hit = root.hitTest(location)
        else { return false }
        if isDescendant(of: hit) { return true }
        guard let host = outermostHost else { return false }
        return hit === host || hit.isDescendant(of: host)
    }

    /// The SwiftUI hosting view this view was placed in.
    private var outermostHost: NSView? {
        var found: NSView?
        var view = superview
        let content = window?.contentView
        while let current = view, current !== content {
            if NSStringFromClass(type(of: current)).contains("HostingView") { found = current }
            view = current.superview
        }
        return found
    }

    private func beginDrag(with event: NSEvent) -> Bool {
        guard let drag = makeDrag() else { return false }
        let item = NSDraggingItem(pasteboardWriter: drag.item)
        item.setDraggingFrame(drag.frame, contents: drag.image)
        let session = beginDraggingSession(with: [item], event: event, source: self)
        session.animatesToStartingPositionsOnCancelOrFail = false
        session.draggingFormation = .none
        return true
    }

    // MARK: NSDraggingSource

    /// Inside the app only: nothing outside it can take a tab or an image,
    /// so a drop there ends refused — the tear-off.
    func draggingSession(
        _ session: NSDraggingSession, sourceOperationMaskFor context: NSDraggingContext
    ) -> NSDragOperation {
        context == .withinApplication ? [.move, .copy, .generic] : []
    }

    func draggingSession(_ session: NSDraggingSession, endedAt screenPoint: NSPoint, operation: NSDragOperation) {
        dragEnded(operation: operation)
    }
}

/// Over a tab pill: drags the tab.
final class TabDragInitiatorView: WorkspaceDragInitiatorView {
    var tabID: TabID?
    var title = ""
    var systemImage = "square"

    override func makeDrag() -> (item: NSPasteboardItem, image: NSImage, frame: CGRect)? {
        guard let tabID, let item = WorkspaceDragCoordinator.shared.beginTabDrag(tabID: tabID, from: self) else { return nil }
        let image = WorkspaceDragImages.tab(
            title: title, systemImage: systemImage, size: bounds.size,
            appearance: effectiveAppearance, scale: window?.backingScaleFactor ?? 2
        )
        return (item, image, bounds)
    }

    override func dragEnded(operation: NSDragOperation) {
        WorkspaceDragCoordinator.shared.tabDragEnded(operation: operation)
    }
}

/// Over a filmstrip tile: drags its image (or the set the viewer walks).
final class AssetDragInitiatorView: WorkspaceDragInitiatorView {
    var sourceTabID: TabID?
    var primaryID: AssetID?
    /// Read as the drag starts: what goes with the primary.
    var assetIDs: () -> [AssetID] = { [] }
    var thumbnail: () -> CGImage? = { nil }

    override func makeDrag() -> (item: NSPasteboardItem, image: NSImage, frame: CGRect)? {
        guard let sourceTabID, let primaryID else { return nil }
        let ids = assetIDs()
        guard let item = WorkspaceDragCoordinator.shared.beginAssetDrag(
            from: self, sourceTabID: sourceTabID, assetIDs: ids.isEmpty ? [primaryID] : ids, primaryID: primaryID
        ) else { return nil }
        let image = WorkspaceDragImages.asset(
            thumbnail(), size: bounds.size, count: max(ids.count, 1),
            appearance: effectiveAppearance, scale: window?.backingScaleFactor ?? 2
        )
        let frame = bounds.insetBy(dx: -WorkspaceDragImages.badgeMargin, dy: -WorkspaceDragImages.badgeMargin)
        return (item, image, frame)
    }

    override func dragEnded(operation: NSDragOperation) {
        WorkspaceDragCoordinator.shared.assetDragEnded(operation: operation)
    }
}

/// A tab pill's drag handle, laid over the pill.
struct TabDragInitiator: NSViewRepresentable {
    let tabID: TabID
    let title: String
    let systemImage: String

    func makeNSView(context: Context) -> TabDragInitiatorView {
        let view = TabDragInitiatorView()
        updateNSView(view, context: context)
        return view
    }

    func updateNSView(_ view: TabDragInitiatorView, context: Context) {
        view.tabID = tabID
        view.title = title
        view.systemImage = systemImage
    }
}

/// A filmstrip tile's drag handle, laid over the tile.
struct AssetDragInitiator: NSViewRepresentable {
    let sourceTabID: TabID?
    let primaryID: AssetID
    let assetIDs: () -> [AssetID]
    let thumbnail: () -> CGImage?
    var isEnabled = true

    func makeNSView(context: Context) -> AssetDragInitiatorView {
        let view = AssetDragInitiatorView()
        updateNSView(view, context: context)
        return view
    }

    func updateNSView(_ view: AssetDragInitiatorView, context: Context) {
        view.sourceTabID = sourceTabID
        view.primaryID = primaryID
        view.assetIDs = assetIDs
        view.thumbnail = thumbnail
        view.isDragEnabled = isEnabled
    }
}

// MARK: - Drag images

/// The pictures under the pointer while a tab or an image is dragged.
@MainActor
enum WorkspaceDragImages {
    /// Room around an image's picture for its count badge.
    static let badgeMargin: CGFloat = 8

    /// A translucent copy of a tab pill.
    static func tab(
        title: String, systemImage: String, size: CGSize, appearance: NSAppearance, scale: CGFloat
    ) -> NSImage {
        let size = CGSize(width: max(size.width, 60), height: max(size.height, 22))
        return render(TabDragImage(title: title, systemImage: systemImage, size: size), appearance: appearance, scale: scale)
            ?? NSImage(size: size)
    }

    /// An image's thumbnail, with the number dragged when that is more than one.
    static func asset(
        _ image: CGImage?, size: CGSize, count: Int, appearance: NSAppearance, scale: CGFloat
    ) -> NSImage {
        let size = CGSize(width: max(size.width, 32), height: max(size.height, 32))
        let padded = CGSize(width: size.width + 2 * badgeMargin, height: size.height + 2 * badgeMargin)
        return render(AssetDragImage(image: image, size: size, count: count), appearance: appearance, scale: scale)
            ?? NSImage(size: padded)
    }

    /// A thumbnail's size inside `bounds`, at its own aspect, no side
    /// over `maxSide`.
    static func fittedSize(of image: CGImage?, within bounds: CGSize, maxSide: CGFloat = 160) -> CGSize {
        let limit = min(max(bounds.width, bounds.height, 48), maxSide)
        guard let image, image.width > 0, image.height > 0 else { return CGSize(width: limit, height: limit) }
        let aspect = CGFloat(image.width) / CGFloat(image.height)
        return aspect >= 1
            ? CGSize(width: limit, height: (limit / aspect).rounded())
            : CGSize(width: (limit * aspect).rounded(), height: limit)
    }

    private static func render(_ view: some View, appearance: NSAppearance, scale: CGFloat) -> NSImage? {
        let isDark = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
        var image: NSImage?
        appearance.performAsCurrentDrawingAppearance {
            let renderer = ImageRenderer(content: view.environment(\.colorScheme, isDark ? .dark : .light))
            renderer.scale = scale
            image = renderer.nsImage
        }
        return image
    }
}

private struct TabDragImage: View {
    let title: String
    let systemImage: String
    let size: CGSize

    var body: some View {
        HStack(spacing: 5) {
            Image(systemName: systemImage)
                .font(.system(size: 12))
            Text(verbatim: title)
                .font(.system(size: 11, weight: .medium))
                .lineLimit(1)
                .truncationMode(.middle)
        }
        .foregroundStyle(Color.primary)
        .padding(.horizontal, 12)
        .frame(width: size.width, height: size.height)
        .background(
            RoundedRectangle(cornerRadius: 6)
                .fill(Color(nsColor: .controlBackgroundColor).opacity(0.88))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 6)
                .strokeBorder(Color.accentColor.opacity(0.6), lineWidth: 1)
        )
    }
}

private struct AssetDragImage: View {
    let image: CGImage?
    let size: CGSize
    let count: Int

    var body: some View {
        ZStack(alignment: .topTrailing) {
            Group {
                if let image {
                    Image(decorative: image, scale: 1, orientation: .up)
                        .resizable()
                        .aspectRatio(contentMode: .fill)
                } else {
                    Rectangle().fill(Color.gray.opacity(0.45))
                }
            }
            .frame(width: size.width, height: size.height)
            .clipShape(RoundedRectangle(cornerRadius: 4))
            .overlay(
                RoundedRectangle(cornerRadius: 4)
                    .strokeBorder(Color.white.opacity(0.55), lineWidth: 1)
            )
            .opacity(0.85)
            if count > 1 {
                Text(count, format: .number)
                    .font(.system(size: 11, weight: .semibold))
                    .monospacedDigit()
                    .foregroundStyle(.white)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(Capsule().fill(Color.accentColor))
                    .offset(x: WorkspaceDragImages.badgeMargin - 2, y: 2 - WorkspaceDragImages.badgeMargin)
            }
        }
        .padding(WorkspaceDragImages.badgeMargin)
    }
}
