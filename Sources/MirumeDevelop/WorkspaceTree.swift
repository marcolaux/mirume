import CoreGraphics
import Foundation

// The layout of one window's tabs and split panes, as a pure value
// (docs/TABS-AND-SPLITS-PLAN.md §2.1). It holds identifiers and geometry only:
// what a tab *shows* lives in the app, keyed by `TabID`. It is here rather than
// in the app target because the app has no test target.

/// One tab: a view onto the window's project.
public struct TabID: RawRepresentable, Hashable, Codable, CodingKeyRepresentable, Sendable {
    public let rawValue: UUID

    public init(rawValue: UUID = UUID()) { self.rawValue = rawValue }
    public init(_ rawValue: UUID) { self.rawValue = rawValue }

    public var codingKey: any CodingKey { UUIDCodingKey(stringValue: rawValue.uuidString) }
    public init?<T: CodingKey>(codingKey: T) {
        guard let uuid = UUID(uuidString: codingKey.stringValue) else { return nil }
        self.rawValue = uuid
    }
}

/// One split pane, holding a group of tabs.
public struct LeafID: RawRepresentable, Hashable, Codable, CodingKeyRepresentable, Sendable {
    public let rawValue: UUID

    public init(rawValue: UUID = UUID()) { self.rawValue = rawValue }
    public init(_ rawValue: UUID) { self.rawValue = rawValue }

    public var codingKey: any CodingKey { UUIDCodingKey(stringValue: rawValue.uuidString) }
    public init?<T: CodingKey>(codingKey: T) {
        guard let uuid = UUID(uuidString: codingKey.stringValue) else { return nil }
        self.rawValue = uuid
    }
}

private struct UUIDCodingKey: CodingKey {
    var stringValue: String
    var intValue: Int? { nil }
    init(stringValue: String) { self.stringValue = stringValue }
    init?(intValue: Int) { nil }
}

/// How a split arranges its two children.
public enum SplitAxis: String, Codable, Sendable, Equatable {
    /// `first` is left, `second` is right.
    case horizontal
    /// `first` is top, `second` is bottom.
    case vertical
}

/// The side of an existing pane a new split pane appears on.
public enum SplitDirection: String, Codable, Sendable, Equatable {
    case left, right, top, bottom

    public var axis: SplitAxis {
        switch self {
        case .left, .right: return .horizontal
        case .top, .bottom: return .vertical
        }
    }

    /// Whether the new pane becomes the split's `first` child.
    public var insertsFirst: Bool {
        switch self {
        case .left, .top: return true
        case .right, .bottom: return false
        }
    }
}

/// A visual direction for moving focus between panes.
public enum NavigationDirection: String, Codable, Sendable, Equatable {
    case left, right, up, down
}

/// The tabs of one pane.
///
/// While in a tree, `tabIDs` is non-empty and `activeTabID` is one of them.
public struct TabGroup: Codable, Sendable, Equatable, Identifiable {
    public var id: LeafID
    public var tabIDs: [TabID]
    public var activeTabID: TabID

    public init(id: LeafID, tabIDs: [TabID], activeTabID: TabID) {
        self.id = id
        self.tabIDs = tabIDs
        self.activeTabID = activeTabID
    }
}

public indirect enum WorkspaceNode: Codable, Sendable, Equatable {
    case leaf(TabGroup)
    /// `ratio` is `first`'s share of the split's extent.
    case split(id: UUID, axis: SplitAxis, ratio: Double, first: WorkspaceNode, second: WorkspaceNode)
}

/// What closing a tab did.
public enum CloseTabResult: Equatable, Sendable {
    /// The tab is gone. `collapsedLeafID` names the pane that went with it,
    /// when it was that pane's last tab.
    case updated(removedTabID: TabID, collapsedLeafID: LeafID?)
    /// It was the window's last tab. The tree is left unchanged — a tree never
    /// holds zero tabs — and the caller closes the window.
    case closeWindow
    case notFound
}

/// A binary split tree of tab groups, with one focused pane.
///
/// Every mutation that cannot be carried out (unknown identifier, duplicate
/// tab, self-drop) leaves the tree exactly as it was.
public struct WorkspaceTree: Codable, Sendable, Equatable {
    public var root: WorkspaceNode
    public var activeLeafID: LeafID

    public static let minRatio = 0.15
    public static let maxRatio = 0.85

    /// Takes the parts as given. A tree from an untrusted place (a saved
    /// document) goes through `normalized(validTabIDs:)` before use.
    public init(root: WorkspaceNode, activeLeafID: LeafID) {
        self.root = root
        self.activeLeafID = activeLeafID
    }

    /// One pane holding one tab.
    public init(initialTabID: TabID = TabID(), leafID: LeafID = LeafID()) {
        self.root = .leaf(TabGroup(id: leafID, tabIDs: [initialTabID], activeTabID: initialTabID))
        self.activeLeafID = leafID
    }

    // MARK: - Queries

    /// Every pane, left-to-right and top-to-bottom as the tree is read.
    public var allLeaves: [TabGroup] { root.leaves }

    /// The focused pane. Falls back to the first pane if `activeLeafID` names
    /// none, which only an unnormalized tree can do.
    public var activeLeaf: TabGroup { leaf(id: activeLeafID) ?? root.firstLeaf }

    /// The selected tab of the focused pane.
    public var activeTabID: TabID { activeLeaf.activeTabID }

    /// The selected tab of every pane.
    public var visibleTabIDs: Set<TabID> { Set(allLeaves.map(\.activeTabID)) }

    /// Tabs on screen in panes that do not have focus.
    public var inactiveVisibleTabIDs: Set<TabID> { visibleTabIDs.subtracting([activeTabID]) }

    /// Tabs behind another tab in their pane.
    public var hiddenTabIDs: Set<TabID> { Set(allTabIDs).subtracting(visibleTabIDs) }

    /// Every tab, in pane order and then strip order.
    public var allTabIDs: [TabID] { allLeaves.flatMap(\.tabIDs) }

    public var leafCount: Int { allLeaves.count }
    public var tabCount: Int { allTabIDs.count }

    /// One tab, and therefore one pane: the case where the tab bar may hide.
    public var isSingleTab: Bool { leafCount == 1 && tabCount == 1 }

    /// Leaves that should show a tab strip under auto-hide rules: when every
    /// pane holds only one tab, no tab strip is shown; otherwise a pane shows
    /// its tab strip only when at least one pane aligned on the same horizontal
    /// row (`minY`) has more than one tab.
    public func leavesShowingTabStrip() -> Set<LeafID> {
        let leaves = allLeaves
        let multiTabLeaves = leaves.filter { $0.tabIDs.count > 1 }
        guard !multiTabLeaves.isEmpty else { return [] }
        let rects = leafRects(in: CGRect(x: 0, y: 0, width: 1, height: 1), isFlipped: true)
        let activeRowYs = multiTabLeaves.compactMap { rects[$0.id]?.minY }
        var shown: Set<LeafID> = []
        for leaf in leaves {
            guard let minY = rects[leaf.id]?.minY else { continue }
            if activeRowYs.contains(where: { abs($0 - minY) < 0.005 }) {
                shown.insert(leaf.id)
            }
        }
        return shown
    }

    public func leaf(id: LeafID) -> TabGroup? {
        allLeaves.first { $0.id == id }
    }

    public func leaf(containing tabID: TabID) -> TabGroup? {
        allLeaves.first { $0.tabIDs.contains(tabID) }
    }

    public func contains(tabID: TabID) -> Bool { leaf(containing: tabID) != nil }

    public func contains(leafID: LeafID) -> Bool { leaf(id: leafID) != nil }

    public func splitRatio(for splitID: UUID) -> Double? {
        root.ratio(ofSplit: splitID)
    }

    /// Where each pane sits inside `bounds`, with no allowance for dividers.
    ///
    /// `isFlipped` says whether y grows downwards (SwiftUI, a flipped view) or
    /// upwards (a plain `NSView`); a vertical split's `first` is the visual
    /// top either way.
    public func leafRects(in bounds: CGRect, isFlipped: Bool = true) -> [LeafID: CGRect] {
        var rects: [LeafID: CGRect] = [:]
        root.layOut(in: bounds, isFlipped: isFlipped, into: &rects)
        return rects
    }

    /// Whether the tree is well formed: every pane non-empty with its selected
    /// tab among its tabs, no identifier used twice, every ratio in bounds, and
    /// the focused pane present.
    public var invariantsHold: Bool {
        let leaves = allLeaves
        let tabs = leaves.flatMap(\.tabIDs)
        let splits = root.splits
        return leaves.allSatisfy { !$0.tabIDs.isEmpty && $0.tabIDs.contains($0.activeTabID) }
            && Set(tabs).count == tabs.count
            && Set(leaves.map(\.id)).count == leaves.count
            && Set(splits.map(\.id)).count == splits.count
            && splits.allSatisfy { (Self.minRatio...Self.maxRatio).contains($0.ratio) }
            && leaves.contains { $0.id == activeLeafID }
    }

    // MARK: - Opening

    /// Adds a tab to `leafID` (the focused pane when nil), right after
    /// `anchorTabID`, or at the end when there is no anchor in that pane.
    ///
    /// Activating selects the tab and focuses its pane. Returns false for a tab
    /// already in the tree or a pane that is not.
    @discardableResult
    public mutating func openTab(
        _ tabID: TabID, in leafID: LeafID? = nil, after anchorTabID: TabID? = nil, activate: Bool = true
    ) -> Bool {
        guard let group = leaf(id: leafID ?? activeLeafID) else { return false }
        let index = anchorTabID.flatMap { group.tabIDs.firstIndex(of: $0) }.map { $0 + 1 }
        return openTab(tabID, in: group.id, atIndex: index, activate: activate)
    }

    /// As `openTab(_:in:after:activate:)`, at a position in the strip. The
    /// index is clamped to the strip; nil appends.
    @discardableResult
    public mutating func openTab(
        _ tabID: TabID, in leafID: LeafID? = nil, atIndex index: Int?, activate: Bool = true
    ) -> Bool {
        let targetID = leafID ?? activeLeafID
        guard contains(leafID: targetID), !contains(tabID: tabID) else { return false }
        root.updateLeaf(targetID) { group in
            group.insert(tabID, at: index)
            if activate { group.activeTabID = tabID }
        }
        if activate { activeLeafID = targetID }
        return true
    }

    // MARK: - Closing

    /// Removes a tab. When it was its pane's selection, the tab to its right
    /// takes over, or the one to its left at the end of the strip. A pane left
    /// empty collapses, its sibling taking the whole split.
    public mutating func closeTab(_ tabID: TabID) -> CloseTabResult {
        guard let group = leaf(containing: tabID) else { return .notFound }
        if group.tabIDs.count > 1 {
            root.updateLeaf(group.id) { $0.remove(tabID) }
            return .updated(removedTabID: tabID, collapsedLeafID: nil)
        }
        guard leafCount > 1 else { return .closeWindow }
        collapse(group.id)
        return .updated(removedTabID: tabID, collapsedLeafID: group.id)
    }

    /// Closes every tab of a pane but one, which becomes its selection.
    /// Returns what was closed, in strip order.
    @discardableResult
    public mutating func closeOtherTabs(in leafID: LeafID, keeping tabID: TabID) -> [TabID] {
        guard let group = leaf(id: leafID), group.tabIDs.contains(tabID) else { return [] }
        let removed = group.tabIDs.filter { $0 != tabID }
        root.updateLeaf(leafID) {
            $0.tabIDs = [tabID]
            $0.activeTabID = tabID
        }
        return removed
    }

    /// Closes the tabs after `tabID` in its pane's strip. If the selection was
    /// among them, `tabID` takes it. Returns what was closed, in strip order.
    @discardableResult
    public mutating func closeTabsToRight(of tabID: TabID, in leafID: LeafID) -> [TabID] {
        guard let group = leaf(id: leafID), let index = group.tabIDs.firstIndex(of: tabID) else { return [] }
        let removed = Array(group.tabIDs.dropFirst(index + 1))
        guard !removed.isEmpty else { return [] }
        root.updateLeaf(leafID) {
            $0.tabIDs = Array($0.tabIDs.prefix(index + 1))
            if removed.contains($0.activeTabID) { $0.activeTabID = tabID }
        }
        return removed
    }

    // MARK: - Selection and focus

    /// Selects a tab in its pane and focuses that pane.
    @discardableResult
    public mutating func activateTab(_ tabID: TabID) -> Bool {
        guard let group = leaf(containing: tabID) else { return false }
        root.updateLeaf(group.id) { $0.activeTabID = tabID }
        activeLeafID = group.id
        return true
    }

    /// Focuses a pane without changing its selected tab.
    @discardableResult
    public mutating func activateLeaf(_ leafID: LeafID) -> Bool {
        guard contains(leafID: leafID) else { return false }
        activeLeafID = leafID
        return true
    }

    /// Selects the next tab of a pane (the focused one when nil), wrapping.
    /// Focus does not move.
    @discardableResult
    public mutating func selectNextTab(in leafID: LeafID? = nil) -> TabID? {
        step(by: 1, in: leafID)
    }

    /// Selects the previous tab of a pane (the focused one when nil), wrapping.
    /// Focus does not move.
    @discardableResult
    public mutating func selectPreviousTab(in leafID: LeafID? = nil) -> TabID? {
        step(by: -1, in: leafID)
    }

    /// ⌘1–⌘9: 1…8 select that position if the strip reaches it, 9 selects the
    /// last tab. Anything else selects nothing. Focus does not move.
    @discardableResult
    public mutating func selectTab(atShortcutNumber number: Int, in leafID: LeafID? = nil) -> TabID? {
        guard let group = leaf(id: leafID ?? activeLeafID) else { return nil }
        let selected: TabID
        switch number {
        case 1...8:
            guard number <= group.tabIDs.count else { return nil }
            selected = group.tabIDs[number - 1]
        case 9:
            guard let last = group.tabIDs.last else { return nil }
            selected = last
        default:
            return nil
        }
        root.updateLeaf(group.id) { $0.activeTabID = selected }
        return selected
    }

    private mutating func step(by offset: Int, in leafID: LeafID?) -> TabID? {
        guard let group = leaf(id: leafID ?? activeLeafID),
              let index = group.tabIDs.firstIndex(of: group.activeTabID)
        else { return nil }
        let count = group.tabIDs.count
        let selected = group.tabIDs[(index + offset + count) % count]
        root.updateLeaf(group.id) { $0.activeTabID = selected }
        return selected
    }

    // MARK: - Moving and splitting

    /// Moves a tab within its own strip. `toIndex` is the position it ends up
    /// at, clamped to the strip. Selection and focus do not change.
    @discardableResult
    public mutating func reorderTab(_ tabID: TabID, within leafID: LeafID, toIndex: Int) -> Bool {
        guard let group = leaf(id: leafID), group.tabIDs.contains(tabID) else { return false }
        root.updateLeaf(leafID) {
            $0.tabIDs.removeAll { $0 == tabID }
            $0.insert(tabID, at: toIndex)
        }
        return true
    }

    /// Moves a tab into a pane, at `atIndex` (clamped; nil appends), collapsing
    /// the pane it left if that is now empty. Activating selects it there and
    /// focuses that pane.
    ///
    /// Within one pane this is a reorder, `atIndex` being the final position.
    /// A pane's only tab dropped onto that same pane returns false.
    @discardableResult
    public mutating func moveTab(
        _ tabID: TabID, to targetLeafID: LeafID, atIndex: Int? = nil, activate: Bool = true
    ) -> Bool {
        guard let source = leaf(containing: tabID), contains(leafID: targetLeafID) else { return false }

        if source.id == targetLeafID {
            guard source.tabIDs.count > 1 else { return false }
            reorderTab(tabID, within: targetLeafID, toIndex: atIndex ?? source.tabIDs.count)
            if activate { activateTab(tabID) }
            return true
        }

        detach(tabID, from: source)
        root.updateLeaf(targetLeafID) {
            $0.insert(tabID, at: atIndex)
            if activate { $0.activeTabID = tabID }
        }
        if activate { activeLeafID = targetLeafID }
        return true
    }

    /// Splits a pane, putting `tabID` alone in a new pane on the `direction`
    /// side, and focuses it. `ratio` is the share of the split's `first` child
    /// (the left or top one, whichever pane that is), clamped to the bounds.
    ///
    /// With `movingFromSource` the tab leaves its present pane, which collapses
    /// if emptied; without it the tab must be new to the tree.
    ///
    /// Returns the new pane's identifier, or nil if nothing changed: unknown
    /// target or tab, a duplicate tab, an identifier already in use, or a
    /// pane's only tab split against its own pane.
    @discardableResult
    public mutating func split(
        targetLeafID: LeafID,
        direction: SplitDirection,
        with tabID: TabID,
        movingFromSource: Bool,
        ratio: Double = 0.5,
        newLeafID: LeafID = LeafID(),
        splitID: UUID = UUID()
    ) -> LeafID? {
        guard contains(leafID: targetLeafID),
              !contains(leafID: newLeafID),
              !root.splits.contains(where: { $0.id == splitID })
        else { return nil }

        if movingFromSource {
            guard let source = leaf(containing: tabID),
                  source.id != targetLeafID || source.tabIDs.count > 1
            else { return nil }
            detach(tabID, from: source)
        } else {
            guard !contains(tabID: tabID) else { return nil }
        }

        guard let target = leaf(id: targetLeafID) else { return nil }
        let existing = WorkspaceNode.leaf(target)
        let added = WorkspaceNode.leaf(TabGroup(id: newLeafID, tabIDs: [tabID], activeTabID: tabID))
        root = root.replacingLeaf(
            targetLeafID,
            with: .split(
                id: splitID,
                axis: direction.axis,
                ratio: Self.clampedRatio(ratio),
                first: direction.insertsFirst ? added : existing,
                second: direction.insertsFirst ? existing : added
            )
        )
        activeLeafID = newLeafID
        return newLeafID
    }

    /// Moves a divider. The ratio is clamped; NaN or an unknown split returns
    /// false.
    @discardableResult
    public mutating func setRatio(_ ratio: Double, forSplit splitID: UUID) -> Bool {
        guard !ratio.isNaN, splitRatio(for: splitID) != nil else { return false }
        root = root.settingRatio(Self.clampedRatio(ratio), forSplit: splitID)
        return true
    }

    // MARK: - Focus navigation

    /// The pane visually next to `leafID` in `direction`: of those touching
    /// that edge, the one sharing the most of it, the left or top one on a tie.
    /// Nil at the edge of the window.
    public func adjacentLeaf(
        from leafID: LeafID, direction: NavigationDirection, in bounds: CGRect, isFlipped: Bool = true
    ) -> LeafID? {
        let rects = leafRects(in: bounds, isFlipped: isFlipped)
        guard let origin = rects[leafID] else { return nil }
        // Slack for the rounding that repeated fractional splits leave behind.
        let tolerance = max(abs(bounds.width), abs(bounds.height)) * 1e-9

        var best: (id: LeafID, gap: CGFloat, overlap: CGFloat)?
        for group in allLeaves where group.id != leafID {
            guard let rect = rects[group.id] else { continue }
            let gap: CGFloat
            let overlap: CGFloat
            switch direction {
            case .left, .right:
                gap = direction == .left ? origin.minX - rect.maxX : rect.minX - origin.maxX
                overlap = min(origin.maxY, rect.maxY) - max(origin.minY, rect.minY)
            case .up, .down:
                // "Up" is towards smaller y only when y grows downwards.
                let towardsSmallerY = (direction == .up) == isFlipped
                gap = towardsSmallerY ? origin.minY - rect.maxY : rect.minY - origin.maxY
                overlap = min(origin.maxX, rect.maxX) - max(origin.minX, rect.minX)
            }
            guard gap >= -tolerance, overlap > tolerance else { continue }
            // Strictly better only, so a tie keeps the earlier pane in tree
            // order — the left or top one, in either coordinate system.
            if let current = best {
                let nearer = gap < current.gap - tolerance
                let asNearAndWider = gap <= current.gap + tolerance && overlap > current.overlap + tolerance
                guard nearer || asNearAndWider else { continue }
            }
            best = (group.id, gap, overlap)
        }
        return best?.id
    }

    // MARK: - Repair

    /// A well-formed copy: tabs outside `validTabIDs` (when given) and repeated
    /// tabs are dropped, empty panes collapse, ratios are clamped, a repeated
    /// pane or split identifier is replaced, and the selections and focus are
    /// made to point at something present. Nil only when no tab survives.
    public func normalized(validTabIDs: Set<TabID>? = nil) -> WorkspaceTree? {
        var seen = NormalizationState()
        guard let repaired = root.normalized(validTabIDs: validTabIDs, seen: &seen) else { return nil }
        let focus = repaired.leaves.contains { $0.id == activeLeafID } ? activeLeafID : repaired.firstLeaf.id
        return WorkspaceTree(root: repaired, activeLeafID: focus)
    }

    // MARK: - Helpers

    private static func clampedRatio(_ ratio: Double) -> Double {
        ratio.isNaN ? 0.5 : min(max(ratio, minRatio), maxRatio)
    }

    /// Takes a tab out of its pane on the way to another one. The caller has
    /// made sure the destination is not a pane this empties.
    private mutating func detach(_ tabID: TabID, from source: TabGroup) {
        if source.tabIDs.count > 1 {
            root.updateLeaf(source.id) { $0.remove(tabID) }
        } else {
            collapse(source.id)
        }
    }

    /// Removes a pane that has a sibling, moving focus next door if it had it.
    private mutating func collapse(_ leafID: LeafID) {
        guard let removal = root.removingLeaf(leafID) else { return }
        root = removal.node
        if activeLeafID == leafID { activeLeafID = removal.neighbor }
    }
}

// MARK: - Tab group editing

private extension TabGroup {
    mutating func insert(_ tabID: TabID, at index: Int?) {
        let position = min(max(index ?? tabIDs.count, 0), tabIDs.count)
        tabIDs.insert(tabID, at: position)
    }

    /// Removes a tab, handing the selection right, else left.
    mutating func remove(_ tabID: TabID) {
        guard let index = tabIDs.firstIndex(of: tabID) else { return }
        tabIDs.remove(at: index)
        guard activeTabID == tabID, !tabIDs.isEmpty else { return }
        activeTabID = tabIDs[min(index, tabIDs.count - 1)]
    }
}

// MARK: - Node recursion

private struct NormalizationState {
    var tabs: Set<TabID> = []
    var leaves: Set<LeafID> = []
    var splits: Set<UUID> = []
}

private extension WorkspaceNode {
    var leaves: [TabGroup] {
        switch self {
        case .leaf(let group):
            return [group]
        case .split(_, _, _, let first, let second):
            return first.leaves + second.leaves
        }
    }

    var firstLeaf: TabGroup {
        switch self {
        case .leaf(let group): return group
        case .split(_, _, _, let first, _): return first.firstLeaf
        }
    }

    var splits: [(id: UUID, ratio: Double)] {
        switch self {
        case .leaf:
            return []
        case .split(let id, _, let ratio, let first, let second):
            return [(id, ratio)] + first.splits + second.splits
        }
    }

    func ratio(ofSplit splitID: UUID) -> Double? {
        splits.first { $0.id == splitID }?.ratio
    }

    mutating func updateLeaf(_ leafID: LeafID, _ change: (inout TabGroup) -> Void) {
        switch self {
        case .leaf(var group):
            guard group.id == leafID else { return }
            change(&group)
            self = .leaf(group)
        case .split(let id, let axis, let ratio, var first, var second):
            first.updateLeaf(leafID, change)
            second.updateLeaf(leafID, change)
            self = .split(id: id, axis: axis, ratio: ratio, first: first, second: second)
        }
    }

    func replacingLeaf(_ leafID: LeafID, with replacement: WorkspaceNode) -> WorkspaceNode {
        switch self {
        case .leaf(let group):
            return group.id == leafID ? replacement : self
        case .split(let id, let axis, let ratio, let first, let second):
            return .split(
                id: id, axis: axis, ratio: ratio,
                first: first.replacingLeaf(leafID, with: replacement),
                second: second.replacingLeaf(leafID, with: replacement)
            )
        }
    }

    func settingRatio(_ newRatio: Double, forSplit splitID: UUID) -> WorkspaceNode {
        switch self {
        case .leaf:
            return self
        case .split(let id, let axis, let ratio, let first, let second):
            return .split(
                id: id, axis: axis, ratio: id == splitID ? newRatio : ratio,
                first: first.settingRatio(newRatio, forSplit: splitID),
                second: second.settingRatio(newRatio, forSplit: splitID)
            )
        }
    }

    /// This subtree without a pane below it, its parent split replaced by the
    /// sibling, and the pane of that sibling nearest to where it was. Nil if
    /// the pane is not below this node (a lone leaf cannot remove itself).
    func removingLeaf(_ leafID: LeafID) -> (node: WorkspaceNode, neighbor: LeafID)? {
        guard case .split(let id, let axis, let ratio, let first, let second) = self else { return nil }
        if case .leaf(let group) = first, group.id == leafID {
            return (second, second.leafFacing(axis: axis, fromStart: true))
        }
        if case .leaf(let group) = second, group.id == leafID {
            return (first, first.leafFacing(axis: axis, fromStart: false))
        }
        if let removal = first.removingLeaf(leafID) {
            return (.split(id: id, axis: axis, ratio: ratio, first: removal.node, second: second), removal.neighbor)
        }
        if let removal = second.removingLeaf(leafID) {
            return (.split(id: id, axis: axis, ratio: ratio, first: first, second: removal.node), removal.neighbor)
        }
        return nil
    }

    /// The pane along the edge a removed neighbour on `axis` shared with this
    /// subtree; across the other axis, the first (left or top) one.
    func leafFacing(axis removedAxis: SplitAxis, fromStart: Bool) -> LeafID {
        switch self {
        case .leaf(let group):
            return group.id
        case .split(_, let axis, _, let first, let second):
            let next = axis == removedAxis && !fromStart ? second : first
            return next.leafFacing(axis: removedAxis, fromStart: fromStart)
        }
    }

    func layOut(in rect: CGRect, isFlipped: Bool, into rects: inout [LeafID: CGRect]) {
        switch self {
        case .leaf(let group):
            rects[group.id] = rect
        case .split(_, let axis, let ratio, let first, let second):
            let firstRect: CGRect
            let secondRect: CGRect
            switch axis {
            case .horizontal:
                let width = rect.width * ratio
                firstRect = CGRect(x: rect.minX, y: rect.minY, width: width, height: rect.height)
                secondRect = CGRect(x: rect.minX + width, y: rect.minY,
                                    width: rect.width - width, height: rect.height)
            case .vertical:
                let height = rect.height * ratio
                let rest = rect.height - height
                firstRect = CGRect(x: rect.minX, y: isFlipped ? rect.minY : rect.minY + rest,
                                   width: rect.width, height: height)
                secondRect = CGRect(x: rect.minX, y: isFlipped ? rect.minY + height : rect.minY,
                                    width: rect.width, height: rest)
            }
            first.layOut(in: firstRect, isFlipped: isFlipped, into: &rects)
            second.layOut(in: secondRect, isFlipped: isFlipped, into: &rects)
        }
    }

    func normalized(validTabIDs: Set<TabID>?, seen: inout NormalizationState) -> WorkspaceNode? {
        switch self {
        case .leaf(let group):
            var kept: [TabID] = []
            for tabID in group.tabIDs where validTabIDs?.contains(tabID) ?? true {
                if seen.tabs.insert(tabID).inserted { kept.append(tabID) }
            }
            guard let firstKept = kept.first else { return nil }
            var selection = group.activeTabID
            if !kept.contains(selection) {
                // Right of where the selection was, else left of it.
                let survivors = Set(kept)
                if let index = group.tabIDs.firstIndex(of: selection) {
                    selection = group.tabIDs[index...].first { survivors.contains($0) }
                        ?? group.tabIDs[..<index].last { survivors.contains($0) }
                        ?? firstKept
                } else {
                    selection = firstKept
                }
            }
            // Claimed only by a pane that survives.
            let id = seen.leaves.insert(group.id).inserted ? group.id : LeafID()
            return .leaf(TabGroup(id: id, tabIDs: kept, activeTabID: selection))

        case .split(let splitID, let axis, let ratio, let first, let second):
            let newFirst = first.normalized(validTabIDs: validTabIDs, seen: &seen)
            let newSecond = second.normalized(validTabIDs: validTabIDs, seen: &seen)
            guard let newFirst else { return newSecond }
            guard let newSecond else { return newFirst }
            let id = seen.splits.insert(splitID).inserted ? splitID : UUID()
            let clamped = ratio.isNaN
                ? 0.5
                : min(max(ratio, WorkspaceTree.minRatio), WorkspaceTree.maxRatio)
            return .split(id: id, axis: axis, ratio: clamped, first: newFirst, second: newSecond)
        }
    }
}
