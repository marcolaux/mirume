import CoreGraphics
import Foundation
import Testing
import MirumeDevelop

private func tab(_ n: Int) -> TabID {
    TabID(UUID(uuid: (1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, UInt8(n))))
}

private func pane(_ n: Int) -> LeafID {
    LeafID(UUID(uuid: (2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, UInt8(n))))
}

private func splitID(_ n: Int) -> UUID {
    UUID(uuid: (3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, UInt8(n)))
}

private func leaf(_ id: Int, _ tabs: [Int], active: Int? = nil) -> WorkspaceNode {
    .leaf(TabGroup(id: pane(id), tabIDs: tabs.map(tab), activeTabID: tab(active ?? tabs.first ?? 0)))
}

private func node(
    _ id: Int, _ axis: SplitAxis, _ first: WorkspaceNode, _ second: WorkspaceNode, ratio: Double = 0.5
) -> WorkspaceNode {
    .split(id: splitID(id), axis: axis, ratio: ratio, first: first, second: second)
}

/// One pane (1) with tabs 1…count, the given one selected.
private func single(_ count: Int, active: Int = 1) -> WorkspaceTree {
    WorkspaceTree(root: leaf(1, Array(1...count), active: active), activeLeafID: pane(1))
}

/// Panes 1 | 2, tabs [1, 2] and [3], pane 1 focused.
private func sideBySide(focus: Int = 1) -> WorkspaceTree {
    WorkspaceTree(root: node(1, .horizontal, leaf(1, [1, 2]), leaf(2, [3])), activeLeafID: pane(focus))
}

/// Pane 1 on the left; on the right, pane 2 above panes 3 | 4.
private func nested(focus: Int = 1) -> WorkspaceTree {
    WorkspaceTree(
        root: node(1, .horizontal, leaf(1, [1]),
                   node(2, .vertical, leaf(2, [2]),
                        node(3, .horizontal, leaf(3, [3]), leaf(4, [4])))),
        activeLeafID: pane(focus))
}

@Suite("Workspace tree queries")
struct WorkspaceTreeQueryTests {
    @Test("A fresh tree is one pane with one tab")
    func fresh() {
        let tree = WorkspaceTree(initialTabID: tab(1), leafID: pane(1))
        #expect(tree.isSingleTab)
        #expect(tree.leafCount == 1)
        #expect(tree.tabCount == 1)
        #expect(tree.activeTabID == tab(1))
        #expect(tree.activeLeaf.id == pane(1))
        #expect(tree.visibleTabIDs == [tab(1)])
        #expect(tree.inactiveVisibleTabIDs.isEmpty)
        #expect(tree.hiddenTabIDs.isEmpty)
        #expect(tree.invariantsHold)
        #expect(WorkspaceTree().invariantsHold)
        #expect(WorkspaceTree().activeTabID != WorkspaceTree().activeTabID)
    }

    @Test("Visible, hidden and lookup queries across panes")
    func acrossPanes() {
        let tree = sideBySide(focus: 2)
        #expect(tree.allTabIDs == [tab(1), tab(2), tab(3)])
        #expect(tree.allLeaves.map(\.id) == [pane(1), pane(2)])
        #expect(tree.activeTabID == tab(3))
        #expect(tree.visibleTabIDs == [tab(1), tab(3)])
        #expect(tree.inactiveVisibleTabIDs == [tab(1)])
        #expect(tree.hiddenTabIDs == [tab(2)])
        #expect(!tree.isSingleTab)
        #expect(tree.leaf(id: pane(2))?.tabIDs == [tab(3)])
        #expect(tree.leaf(id: pane(9)) == nil)
        #expect(tree.leaf(containing: tab(2))?.id == pane(1))
        #expect(tree.leaf(containing: tab(9)) == nil)
        #expect(tree.contains(tabID: tab(3)))
        #expect(!tree.contains(tabID: tab(9)))
        #expect(tree.contains(leafID: pane(1)))
        #expect(!tree.contains(leafID: pane(9)))
        #expect(tree.splitRatio(for: splitID(1)) == 0.5)
        #expect(tree.splitRatio(for: splitID(9)) == nil)
    }

    @Test("Split directions map to an axis and a side")
    func directions() {
        #expect(SplitDirection.left.axis == .horizontal)
        #expect(SplitDirection.right.axis == .horizontal)
        #expect(SplitDirection.top.axis == .vertical)
        #expect(SplitDirection.bottom.axis == .vertical)
        #expect(SplitDirection.left.insertsFirst)
        #expect(SplitDirection.top.insertsFirst)
        #expect(!SplitDirection.right.insertsFirst)
        #expect(!SplitDirection.bottom.insertsFirst)
    }

    @Test("Tab strips stay hidden when every pane holds only one tab")
    func tabStripHiddenWhenAllSingleTab() {
        #expect(single(1).leavesShowingTabStrip().isEmpty)

        let horizontal = WorkspaceTree(
            root: node(1, .horizontal, leaf(1, [1]), leaf(2, [2])),
            activeLeafID: pane(1)
        )
        #expect(horizontal.leavesShowingTabStrip().isEmpty)

        #expect(nested().leavesShowingTabStrip().isEmpty)
    }

    @Test("Tab strips show for every pane in a horizontal row where at least one pane has multiple tabs")
    func tabStripShownPerRow() {
        // Horizontal split: pane 1 has 2 tabs, pane 2 has 1 tab → same top row, both show.
        #expect(sideBySide().leavesShowingTabStrip() == [pane(1), pane(2)])

        // Vertical split: top pane has 2 tabs, bottom pane has 1 tab → only top row shows.
        let vertical = WorkspaceTree(
            root: node(1, .vertical, leaf(1, [1, 2]), leaf(2, [3])),
            activeLeafID: pane(1)
        )
        #expect(vertical.leavesShowingTabStrip() == [pane(1)])

        // Nested: pane 1 | (pane 2 / (pane 3 | pane 4))
        // Pane 2 has 2 tabs → shares top row (minY == 0) with pane 1; panes 3 & 4 stay hidden.
        let topRightMulti = WorkspaceTree(
            root: node(1, .horizontal, leaf(1, [1]),
                       node(2, .vertical, leaf(2, [2, 5]),
                            node(3, .horizontal, leaf(3, [3]), leaf(4, [4])))),
            activeLeafID: pane(2)
        )
        #expect(topRightMulti.leavesShowingTabStrip() == [pane(1), pane(2)])

        // Pane 3 has 2 tabs → shares bottom row (minY == 0.5) with pane 4; top row stays hidden.
        let bottomMulti = WorkspaceTree(
            root: node(1, .horizontal, leaf(1, [1]),
                       node(2, .vertical, leaf(2, [2]),
                            node(3, .horizontal, leaf(3, [3, 6]), leaf(4, [4])))),
            activeLeafID: pane(3)
        )
        #expect(bottomMulti.leavesShowingTabStrip() == [pane(3), pane(4)])
    }

    @Test("Broken trees do not pass the invariant check")
    func brokenInvariants() {
        let missingFocus = WorkspaceTree(root: leaf(1, [1]), activeLeafID: pane(9))
        #expect(!missingFocus.invariantsHold)
        // The queries still answer rather than trap.
        #expect(missingFocus.activeTabID == tab(1))

        let empty = WorkspaceTree(root: leaf(1, []), activeLeafID: pane(1))
        let strayActive = WorkspaceTree(root: leaf(1, [1], active: 2), activeLeafID: pane(1))
        let twiceTab = WorkspaceTree(root: node(1, .horizontal, leaf(1, [1]), leaf(2, [1])), activeLeafID: pane(1))
        let twiceLeaf = WorkspaceTree(root: node(1, .horizontal, leaf(1, [1]), leaf(1, [2])), activeLeafID: pane(1))
        let twiceSplit = WorkspaceTree(
            root: node(1, .horizontal, leaf(1, [1]), node(1, .vertical, leaf(2, [2]), leaf(3, [3]))),
            activeLeafID: pane(1))
        let wideRatio = WorkspaceTree(
            root: node(1, .horizontal, leaf(1, [1]), leaf(2, [2]), ratio: 0.9), activeLeafID: pane(1))
        for tree in [empty, strayActive, twiceTab, twiceLeaf, twiceSplit, wideRatio] {
            #expect(!tree.invariantsHold)
        }
    }
}

@Suite("Workspace tree tabs")
struct WorkspaceTreeTabTests {
    @Test("Opening appends, or goes after the anchor, and activates")
    func open() {
        var tree = single(3)
        let r1 = tree.openTab(tab(4))
        #expect(r1)
        #expect(tree.allTabIDs == [1, 2, 3, 4].map(tab))
        #expect(tree.activeTabID == tab(4))

        let r2 = tree.openTab(tab(5), after: tab(1))
        #expect(r2)
        #expect(tree.allTabIDs == [1, 5, 2, 3, 4].map(tab))

        // An anchor that is not in the pane appends.
        let r3 = tree.openTab(tab(6), after: tab(99))
        #expect(r3)
        #expect(tree.allTabIDs.last == tab(6))
        #expect(tree.invariantsHold)
    }

    @Test("Opening at an index clamps it")
    func openAtIndex() {
        var tree = single(2)
        tree.openTab(tab(3), atIndex: 0)
        tree.openTab(tab(4), atIndex: -5)
        tree.openTab(tab(5), atIndex: 99)
        tree.openTab(tab(6), atIndex: nil)
        #expect(tree.allTabIDs == [4, 3, 1, 2, 5, 6].map(tab))
    }

    @Test("Opening without activating leaves selection and focus alone")
    func openInBackground() {
        var tree = sideBySide()
        tree.openTab(tab(4), in: pane(2), activate: false)
        #expect(tree.activeLeafID == pane(1))
        #expect(tree.leaf(id: pane(2))?.activeTabID == tab(3))
        #expect(tree.leaf(id: pane(2))?.tabIDs == [tab(3), tab(4)])

        tree.openTab(tab(5), in: pane(2))
        #expect(tree.activeLeafID == pane(2))
        #expect(tree.activeTabID == tab(5))
    }

    @Test("A duplicate tab or unknown pane changes nothing")
    func openRefused() {
        let before = sideBySide()
        var tree = before
        let r4 = tree.openTab(tab(3))
        #expect(!r4)
        let r5 = tree.openTab(tab(1), in: pane(2), atIndex: 0)
        #expect(!r5)
        let r6 = tree.openTab(tab(9), in: pane(9))
        #expect(!r6)
        let r7 = tree.openTab(tab(9), in: pane(9), atIndex: 0)
        #expect(!r7)
        #expect(tree == before)
    }

    @Test("Closing the selection hands it right, else left")
    func closeSelection() {
        var tree = single(3, active: 2)
        let r8 = tree.closeTab(tab(2))
        #expect(r8 == .updated(removedTabID: tab(2), collapsedLeafID: nil))
        #expect(tree.activeTabID == tab(3))
        let r9 = tree.closeTab(tab(3))
        #expect(r9 == .updated(removedTabID: tab(3), collapsedLeafID: nil))
        #expect(tree.activeTabID == tab(1))
        #expect(tree.invariantsHold)
    }

    @Test("Closing another tab keeps the selection")
    func closeOther() {
        var tree = single(3, active: 3)
        _ = tree.closeTab(tab(1))
        #expect(tree.activeTabID == tab(3))
    }

    @Test("The window's last tab asks for the window to close")
    func closeLast() {
        var tree = single(1)
        let before = tree
        let r10 = tree.closeTab(tab(1))
        #expect(r10 == .closeWindow)
        #expect(tree == before)
        let r11 = tree.closeTab(tab(9))
        #expect(r11 == .notFound)
        #expect(tree == before)
    }

    @Test("Closing a pane's last tab collapses the split and moves focus")
    func closeCollapses() {
        var tree = sideBySide(focus: 2)
        let r12 = tree.closeTab(tab(3))
        #expect(r12 == .updated(removedTabID: tab(3), collapsedLeafID: pane(2)))
        #expect(tree.root == leaf(1, [1, 2]))
        #expect(tree.activeLeafID == pane(1))
        #expect(tree.invariantsHold)
    }

    @Test("Collapsing an unfocused pane leaves focus where it was")
    func collapseElsewhere() {
        var tree = nested(focus: 4)
        _ = tree.closeTab(tab(1))
        #expect(tree.activeLeafID == pane(4))
        #expect(tree.root == node(2, .vertical, leaf(2, [2]), node(3, .horizontal, leaf(3, [3]), leaf(4, [4]))))
    }

    @Test("A deep collapse replaces only the parent split")
    func deepCollapse() {
        var tree = nested(focus: 3)
        let r13 = tree.closeTab(tab(3))
        #expect(r13 == .updated(removedTabID: tab(3), collapsedLeafID: pane(3)))
        #expect(tree.root == node(1, .horizontal, leaf(1, [1]), node(2, .vertical, leaf(2, [2]), leaf(4, [4]))))
        #expect(tree.activeLeafID == pane(4))

        _ = tree.closeTab(tab(4))
        #expect(tree.activeLeafID == pane(2))
        _ = tree.closeTab(tab(2))
        #expect(tree.root == leaf(1, [1]))
        #expect(tree.activeLeafID == pane(1))
        #expect(tree.invariantsHold)
    }

    @Test("Focus goes to the leaf of the surviving subtree nearest the closed one")
    func nearestLeaf() {
        // (2 | 3) | 4 with 4 closed: 3 is next door, not 2.
        var fromRight = WorkspaceTree(
            root: node(1, .horizontal, node(2, .horizontal, leaf(2, [2]), leaf(3, [3])), leaf(4, [4])),
            activeLeafID: pane(4))
        _ = fromRight.closeTab(tab(4))
        #expect(fromRight.activeLeafID == pane(3))

        var fromLeft = WorkspaceTree(
            root: node(1, .horizontal, leaf(1, [1]), node(2, .horizontal, leaf(2, [2]), leaf(3, [3]))),
            activeLeafID: pane(1))
        _ = fromLeft.closeTab(tab(1))
        #expect(fromLeft.activeLeafID == pane(2))

        // Across the other axis both touch the closed pane: the top one wins.
        var crossAxis = WorkspaceTree(
            root: node(1, .horizontal, node(2, .vertical, leaf(2, [2]), leaf(3, [3])), leaf(4, [4])),
            activeLeafID: pane(4))
        _ = crossAxis.closeTab(tab(4))
        #expect(crossAxis.activeLeafID == pane(2))
    }

    @Test("Close Other Tabs")
    func closeOthers() {
        var tree = single(4, active: 1)
        let r14 = tree.closeOtherTabs(in: pane(1), keeping: tab(3))
        #expect(r14 == [1, 2, 4].map(tab))
        #expect(tree.allTabIDs == [tab(3)])
        #expect(tree.activeTabID == tab(3))

        var split = sideBySide(focus: 2)
        let r15 = split.closeOtherTabs(in: pane(1), keeping: tab(2))
        #expect(r15 == [tab(1)])
        #expect(split.activeLeafID == pane(2))
        let before = split
        let r16 = split.closeOtherTabs(in: pane(1), keeping: tab(3))
        #expect(r16 == [])
        let r17 = split.closeOtherTabs(in: pane(9), keeping: tab(2))
        #expect(r17 == [])
        #expect(split == before)
    }

    @Test("Close Tabs to the Right")
    func closeRight() {
        var tree = single(4, active: 4)
        let r18 = tree.closeTabsToRight(of: tab(2), in: pane(1))
        #expect(r18 == [tab(3), tab(4)])
        #expect(tree.allTabIDs == [tab(1), tab(2)])
        #expect(tree.activeTabID == tab(2))

        var kept = single(3, active: 1)
        let r19 = kept.closeTabsToRight(of: tab(2), in: pane(1))
        #expect(r19 == [tab(3)])
        #expect(kept.activeTabID == tab(1))

        let before = kept
        let r20 = kept.closeTabsToRight(of: tab(2), in: pane(1))
        #expect(r20 == [])
        let r21 = kept.closeTabsToRight(of: tab(9), in: pane(1))
        #expect(r21 == [])
        let r22 = kept.closeTabsToRight(of: tab(1), in: pane(9))
        #expect(r22 == [])
        #expect(kept == before)
    }

    @Test("Activating a tab focuses its pane; activating a pane keeps its tab")
    func activation() {
        var tree = sideBySide()
        let r23 = tree.activateTab(tab(3))
        #expect(r23)
        #expect(tree.activeLeafID == pane(2))
        let r24 = tree.activateLeaf(pane(1))
        #expect(r24)
        #expect(tree.activeTabID == tab(1))
        let r25 = tree.activateTab(tab(2))
        #expect(r25)
        #expect(tree.activeTabID == tab(2))
        let before = tree
        let r26 = tree.activateTab(tab(9))
        #expect(!r26)
        let r27 = tree.activateLeaf(pane(9))
        #expect(!r27)
        #expect(tree == before)
    }

    @Test("Next and previous wrap around")
    func cycling() {
        var tree = single(3, active: 3)
        let r28 = tree.selectNextTab()
        #expect(r28 == tab(1))
        let r29 = tree.selectPreviousTab()
        #expect(r29 == tab(3))
        let r30 = tree.selectPreviousTab()
        #expect(r30 == tab(2))
        #expect(tree.activeTabID == tab(2))
        var lone = single(1)
        let r31 = lone.selectNextTab()
        #expect(r31 == tab(1))
        let r32 = lone.selectPreviousTab()
        #expect(r32 == tab(1))
        let r33 = lone.selectNextTab(in: pane(9))
        #expect(r33 == nil)
        let r34 = lone.selectPreviousTab(in: pane(9))
        #expect(r34 == nil)
    }

    @Test("Selecting in another pane does not move focus")
    func cyclingElsewhere() {
        var tree = sideBySide(focus: 2)
        let r35 = tree.selectNextTab(in: pane(1))
        #expect(r35 == tab(2))
        let r36 = tree.selectTab(atShortcutNumber: 1, in: pane(1))
        #expect(r36 == tab(1))
        #expect(tree.activeLeafID == pane(2))
        #expect(tree.activeTabID == tab(3))
    }

    @Test("Shortcut numbers 1 to 8 are positions", arguments: 1...8)
    func shortcutPositions(number: Int) {
        var tree = single(10, active: 10)
        let r37 = tree.selectTab(atShortcutNumber: number)
        #expect(r37 == tab(number))
        #expect(tree.activeTabID == tab(number))
    }

    @Test("Shortcut 9 is the last tab; others out of range select nothing")
    func shortcutEdges() {
        var tree = single(12, active: 2)
        let r38 = tree.selectTab(atShortcutNumber: 9)
        #expect(r38 == tab(12))

        var short = single(3, active: 2)
        let r39 = short.selectTab(atShortcutNumber: 9)
        #expect(r39 == tab(3))
        short.selectTab(atShortcutNumber: 2)
        let before = short
        for number in [-1, 0, 4, 8, 10] {
            let r40 = short.selectTab(atShortcutNumber: number)
            #expect(r40 == nil)
        }
        let r41 = short.selectTab(atShortcutNumber: 1, in: pane(9))
        #expect(r41 == nil)
        #expect(short == before)
    }

    @Test("Reordering places the tab at the final index")
    func reorder() {
        var tree = single(4, active: 2)
        let r42 = tree.reorderTab(tab(1), within: pane(1), toIndex: 2)
        #expect(r42)
        #expect(tree.allTabIDs == [2, 3, 1, 4].map(tab))
        let r43 = tree.reorderTab(tab(1), within: pane(1), toIndex: -1)
        #expect(r43)
        #expect(tree.allTabIDs == [1, 2, 3, 4].map(tab))
        let r44 = tree.reorderTab(tab(1), within: pane(1), toIndex: 99)
        #expect(r44)
        #expect(tree.allTabIDs == [2, 3, 4, 1].map(tab))
        #expect(tree.activeTabID == tab(2))
        let before = tree
        let r45 = tree.reorderTab(tab(9), within: pane(1), toIndex: 0)
        #expect(!r45)
        let r46 = tree.reorderTab(tab(1), within: pane(9), toIndex: 0)
        #expect(!r46)
        #expect(tree == before)
    }
}

@Suite("Workspace tree moves and splits")
struct WorkspaceTreeSplitTests {
    @Test("Moving between panes selects and focuses at the index")
    func move() {
        var tree = sideBySide()
        let r47 = tree.moveTab(tab(1), to: pane(2), atIndex: 0)
        #expect(r47)
        #expect(tree.leaf(id: pane(1))?.tabIDs == [tab(2)])
        #expect(tree.leaf(id: pane(1))?.activeTabID == tab(2))
        #expect(tree.leaf(id: pane(2))?.tabIDs == [tab(1), tab(3)])
        #expect(tree.activeLeafID == pane(2))
        #expect(tree.activeTabID == tab(1))
        #expect(tree.invariantsHold)
    }

    @Test("Moving without activating leaves selection and focus")
    func moveInBackground() {
        var tree = sideBySide()
        let r48 = tree.moveTab(tab(2), to: pane(2), activate: false)
        #expect(r48)
        #expect(tree.leaf(id: pane(2))?.tabIDs == [tab(3), tab(2)])
        #expect(tree.leaf(id: pane(2))?.activeTabID == tab(3))
        #expect(tree.activeLeafID == pane(1))
    }

    @Test("Moving a pane's only tab away collapses it")
    func moveCollapses() {
        var tree = sideBySide(focus: 2)
        let r49 = tree.moveTab(tab(3), to: pane(1))
        #expect(r49)
        #expect(tree.root == leaf(1, [1, 2, 3], active: 3))
        #expect(tree.activeLeafID == pane(1))

        var background = sideBySide(focus: 2)
        let r50 = background.moveTab(tab(3), to: pane(1), activate: false)
        #expect(r50)
        #expect(background.activeLeafID == pane(1))
        #expect(background.activeTabID == tab(1))
        #expect(background.invariantsHold)
    }

    @Test("Dropping onto its own pane reorders, unless it is the only tab")
    func moveOntoSelf() {
        var tree = single(3)
        let r51 = tree.moveTab(tab(1), to: pane(1))
        #expect(r51)
        #expect(tree.allTabIDs == [2, 3, 1].map(tab))
        let r52 = tree.moveTab(tab(3), to: pane(1), atIndex: 0, activate: false)
        #expect(r52)
        #expect(tree.allTabIDs == [3, 2, 1].map(tab))
        #expect(tree.activeTabID == tab(1))

        var split = sideBySide()
        let before = split
        let r53 = split.moveTab(tab(3), to: pane(2))
        #expect(!r53)
        let r54 = split.moveTab(tab(9), to: pane(2))
        #expect(!r54)
        let r55 = split.moveTab(tab(1), to: pane(9))
        #expect(!r55)
        #expect(split == before)
    }

    @Test("Splitting with a new tab on each side", arguments: [
        SplitDirection.left, .right, .top, .bottom,
    ])
    func splitNewTab(direction: SplitDirection) {
        var tree = single(1)
        let result = tree.split(
            targetLeafID: pane(1), direction: direction, with: tab(2), movingFromSource: false,
            ratio: 0.3, newLeafID: pane(2), splitID: splitID(1))
        #expect(result == pane(2))
        let old = leaf(1, [1])
        let new = leaf(2, [2])
        #expect(tree.root == node(1, direction.axis,
                                  direction.insertsFirst ? new : old,
                                  direction.insertsFirst ? old : new,
                                  ratio: 0.3))
        #expect(tree.activeLeafID == pane(2))
        #expect(tree.invariantsHold)
    }

    @Test("Splitting a pane with one of its own tabs moves it")
    func splitOwnTab() {
        var tree = single(2)
        let result = tree.split(
            targetLeafID: pane(1), direction: .right, with: tab(1), movingFromSource: true,
            newLeafID: pane(2), splitID: splitID(1))
        #expect(result == pane(2))
        #expect(tree.root == node(1, .horizontal, leaf(1, [2]), leaf(2, [1])))
        #expect(tree.invariantsHold)
    }

    @Test("A pane's only tab cannot split its own pane")
    func selfSplit() {
        var tree = sideBySide()
        let before = tree
        let r56 = tree.split(targetLeafID: pane(2), direction: .left, with: tab(3), movingFromSource: true)
        #expect(r56 == nil)
        #expect(tree == before)

        var lone = single(1)
        let r57 = lone.split(targetLeafID: pane(1), direction: .top, with: tab(1), movingFromSource: true)
        #expect(r57 == nil)
        #expect(lone == single(1))
    }

    @Test("Splitting with another pane's only tab collapses the source")
    func splitCollapsesSource() {
        var tree = sideBySide()
        let result = tree.split(
            targetLeafID: pane(1), direction: .bottom, with: tab(3), movingFromSource: true,
            newLeafID: pane(3), splitID: splitID(2))
        #expect(result == pane(3))
        #expect(tree.root == node(2, .vertical, leaf(1, [1, 2]), leaf(3, [3])))
        #expect(tree.activeLeafID == pane(3))
        #expect(tree.invariantsHold)
    }

    @Test("Refused splits change nothing")
    func splitRefused() {
        let before = sideBySide()
        var tree = before
        // Unknown target.
        let r58 = tree.split(targetLeafID: pane(9), direction: .left, with: tab(9), movingFromSource: false)
        #expect(r58 == nil)
        // Duplicate tab.
        let r59 = tree.split(targetLeafID: pane(1), direction: .left, with: tab(3), movingFromSource: false)
        #expect(r59 == nil)
        // Nothing to move.
        let r60 = tree.split(targetLeafID: pane(1), direction: .left, with: tab(9), movingFromSource: true)
        #expect(r60 == nil)
        // Identifiers already in use.
        let r61 = tree.split(targetLeafID: pane(1), direction: .left, with: tab(9), movingFromSource: false,
                           newLeafID: pane(2))
        #expect(r61 == nil)
        let r62 = tree.split(targetLeafID: pane(1), direction: .left, with: tab(9), movingFromSource: false,
                           splitID: splitID(1))
        #expect(r62 == nil)
        #expect(tree == before)
    }

    @Test("Ratios are clamped on split and on resize")
    func ratios() {
        for (asked, stored) in [(0.0, 0.15), (1.0, 0.85), (0.4, 0.4), (Double.nan, 0.5)] {
            var tree = single(1)
            tree.split(targetLeafID: pane(1), direction: .right, with: tab(2), movingFromSource: false,
                       ratio: asked, splitID: splitID(1))
            #expect(tree.splitRatio(for: splitID(1)) == stored)
        }

        var tree = nested()
        let r63 = tree.setRatio(0.02, forSplit: splitID(3))
        #expect(r63)
        #expect(tree.splitRatio(for: splitID(3)) == WorkspaceTree.minRatio)
        let r64 = tree.setRatio(.infinity, forSplit: splitID(2))
        #expect(r64)
        #expect(tree.splitRatio(for: splitID(2)) == WorkspaceTree.maxRatio)
        #expect(tree.splitRatio(for: splitID(1)) == 0.5)
        let before = tree
        let r65 = tree.setRatio(0.5, forSplit: splitID(9))
        #expect(!r65)
        let r66 = tree.setRatio(.nan, forSplit: splitID(1))
        #expect(!r66)
        #expect(tree == before)
    }

    @Test("Deep nesting built by splitting collapses back to one pane")
    func deepRoundTrip() {
        var tree = single(1)
        var target = pane(1)
        let directions: [SplitDirection] = [.right, .bottom, .left, .top, .right, .bottom]
        for (offset, direction) in directions.enumerated() {
            let made = tree.split(
                targetLeafID: target, direction: direction, with: tab(offset + 2), movingFromSource: false,
                newLeafID: pane(offset + 2))
            #expect(made == pane(offset + 2))
            target = pane(offset + 2)
            #expect(tree.invariantsHold)
        }
        #expect(tree.leafCount == 7)

        for number in (2...7).reversed() {
            let r67 = tree.closeTab(tab(number))
            #expect(r67 == .updated(removedTabID: tab(number), collapsedLeafID: pane(number)))
            #expect(tree.invariantsHold)
        }
        #expect(tree.root == leaf(1, [1]))
        #expect(tree.activeLeafID == pane(1))
    }
}

@Suite("Workspace tree geometry")
struct WorkspaceTreeGeometryTests {
    private static let bounds = CGRect(x: 10, y: 20, width: 1000, height: 800)

    @Test("Pane rectangles, y downwards")
    func flippedRects() {
        let rects = nested().leafRects(in: Self.bounds)
        #expect(rects[pane(1)] == CGRect(x: 10, y: 20, width: 500, height: 800))
        #expect(rects[pane(2)] == CGRect(x: 510, y: 20, width: 500, height: 400))
        #expect(rects[pane(3)] == CGRect(x: 510, y: 420, width: 250, height: 400))
        #expect(rects[pane(4)] == CGRect(x: 760, y: 420, width: 250, height: 400))
        #expect(rects.count == 4)
    }

    @Test("Pane rectangles, y upwards: first is still the visual top")
    func unflippedRects() {
        let tree = WorkspaceTree(
            root: node(1, .vertical, leaf(1, [1]), leaf(2, [2]), ratio: 0.25), activeLeafID: pane(1))
        let rects = tree.leafRects(in: Self.bounds, isFlipped: false)
        #expect(rects[pane(1)] == CGRect(x: 10, y: 620, width: 1000, height: 200))
        #expect(rects[pane(2)] == CGRect(x: 10, y: 20, width: 1000, height: 600))
    }

    @Test("Focus navigation is visual, in either coordinate system", arguments: [true, false])
    func navigation(isFlipped: Bool) {
        let tree = nested()
        func next(_ from: Int, _ direction: NavigationDirection) -> LeafID? {
            tree.adjacentLeaf(from: pane(from), direction: direction, in: Self.bounds, isFlipped: isFlipped)
        }
        // Pane 1 shares as much of its right edge with 2 as with 3: top wins.
        #expect(next(1, .right) == pane(2))
        #expect(next(1, .left) == nil)
        #expect(next(1, .up) == nil)
        #expect(next(1, .down) == nil)
        #expect(next(2, .left) == pane(1))
        #expect(next(2, .down) == pane(3))
        #expect(next(2, .up) == nil)
        #expect(next(3, .up) == pane(2))
        #expect(next(3, .right) == pane(4))
        #expect(next(3, .left) == pane(1))
        #expect(next(3, .down) == nil)
        #expect(next(4, .left) == pane(3))
        #expect(next(4, .up) == pane(2))
        #expect(next(4, .right) == nil)
        #expect(next(9, .left) == nil)
    }

    @Test("The neighbour sharing more of the edge wins", arguments: [true, false])
    func largestOverlap(isFlipped: Bool) {
        let tree = WorkspaceTree(
            root: node(1, .horizontal, leaf(1, [1]),
                       node(2, .vertical, leaf(2, [2]), leaf(3, [3]), ratio: 0.3)),
            activeLeafID: pane(1))
        #expect(tree.adjacentLeaf(from: pane(1), direction: .right, in: Self.bounds, isFlipped: isFlipped) == pane(3))
    }

    @Test("Thirds do not defeat adjacency through rounding")
    func fractional() {
        let tree = WorkspaceTree(
            root: node(1, .horizontal,
                       node(2, .horizontal, leaf(1, [1]), leaf(2, [2]), ratio: 1.0 / 3.0),
                       leaf(3, [3]), ratio: 0.7),
            activeLeafID: pane(1))
        let bounds = CGRect(x: 0.1, y: 0.2, width: 1001, height: 333)
        #expect(tree.adjacentLeaf(from: pane(2), direction: .right, in: bounds) == pane(3))
        #expect(tree.adjacentLeaf(from: pane(3), direction: .left, in: bounds) == pane(2))
        #expect(tree.adjacentLeaf(from: pane(1), direction: .right, in: bounds) == pane(2))
    }
}

@Suite("Workspace tree persistence")
struct WorkspaceTreePersistenceTests {
    @Test("Codable round trip keeps the whole layout")
    func codable() throws {
        var tree = nested(focus: 3)
        tree.setRatio(0.7, forSplit: splitID(2))
        tree.openTab(tab(5), in: pane(2), activate: false)
        let data = try JSONEncoder().encode(tree)
        #expect(try JSONDecoder().decode(WorkspaceTree.self, from: data) == tree)
    }

    @Test("A well-formed tree normalizes to itself")
    func unchanged() {
        #expect(nested(focus: 4).normalized() == nested(focus: 4))
        #expect(sideBySide().normalized(validTabIDs: [tab(1), tab(2), tab(3)]) == sideBySide())
    }

    @Test("Invalid tabs are pruned and emptied panes collapse")
    func prunes() throws {
        let result = try #require(nested(focus: 3).normalized(validTabIDs: [tab(1), tab(4)]))
        #expect(result.root == node(1, .horizontal, leaf(1, [1]), leaf(4, [4])))
        #expect(result.activeLeafID == pane(1))
        #expect(result.invariantsHold)

        let kept = try #require(nested(focus: 4).normalized(validTabIDs: [tab(4)]))
        #expect(kept.root == leaf(4, [4]))
        #expect(kept.activeLeafID == pane(4))
    }

    @Test("A pruned selection moves right, else left")
    func prunedSelection() throws {
        let right = try #require(single(4, active: 2).normalized(validTabIDs: [tab(1), tab(4)]))
        #expect(right.activeTabID == tab(4))
        let left = try #require(single(4, active: 3).normalized(validTabIDs: [tab(1), tab(2)]))
        #expect(left.activeTabID == tab(2))
    }

    @Test("Nothing valid left gives no tree")
    func nothingLeft() {
        #expect(nested().normalized(validTabIDs: []) == nil)
        #expect(WorkspaceTree(root: leaf(1, []), activeLeafID: pane(1)).normalized() == nil)
    }

    @Test("Duplicates, ratios, selection and focus are repaired")
    func repairs() throws {
        let broken = WorkspaceTree(
            root: node(1, .horizontal,
                       leaf(1, [1, 1, 2], active: 9),
                       node(1, .vertical,
                            leaf(1, [2, 3], active: 3),
                            leaf(3, [1]),
                            ratio: .nan),
                       ratio: 5),
            activeLeafID: pane(9))
        let result = try #require(broken.normalized())
        #expect(result.invariantsHold)
        #expect(result.allTabIDs == [1, 2, 3].map(tab))
        #expect(result.leafCount == 2)
        #expect(result.activeLeafID == pane(1))
        #expect(result.activeTabID == tab(1))
        #expect(result.splitRatio(for: splitID(1)) == WorkspaceTree.maxRatio)
    }
}
