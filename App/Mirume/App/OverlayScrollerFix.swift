import AppKit

extension NSView {
    /// Restores overlay scrollers to the plain scroll views SwiftUI hosts
    /// inside this view, and answers how many it changed.
    ///
    /// A hosted SwiftUI `ScrollView` backs itself with an NSScrollView
    /// subclass, `HostingScrollView`, that sets `scrollerStyle = .legacy` on
    /// its own. A legacy scroller is a permanent, full-height track standing at
    /// the pane's trailing edge with a proportional knob riding it, and it is
    /// what the "phantom scroller strip" in docs/APPKIT-SHELL-PLAN.md turned
    /// out to be (diagnosed in a harness, screenshot-confirmed; see memory
    /// `phantom-list-scroller-strip`). It is not SwiftUI losing the user's
    /// preference — `NSScroller.preferredScrollerStyle` still reports
    /// `.overlay` — it is the subclass configuring itself this way. Once set,
    /// `.overlay` stays: harness-measured 2026-10-15 through content growth,
    /// safe-area changes and resizes.
    ///
    /// **Never a `List`'s scroll view.** `ListCoreScrollView` does not let it
    /// stay: SwiftUI's `ScrollViewHelper` puts `.legacy` back on its next
    /// update and re-tiles from *inside* the graph update. The clip view
    /// changes width by the scroller's, every row re-lays out its cell host
    /// re-entrantly, and AttributeGraph aborts ("precondition failure" in
    /// `ViewGraph.beginNextUpdate`) — the crash of 2026-10-15, reproduced
    /// frame for frame in a harness that flipped a sidebar `List` and toggled
    /// a disclosure group, and gone when the list was left alone. A list's
    /// scroll view is recognised by its document view, a table; lists get
    /// their scroller through `.scrollIndicators` instead (see `SidebarView`).
    ///
    /// Call on each hosting root, never on a whole window: scoping to the roots
    /// that host SwiftUI scrollable content keeps the grid's own NSScrollView
    /// — one we configure and never set to `.legacy` — out of reach by
    /// construction rather than by luck. The guard on `== .legacy` also makes a
    /// repeat call a no-op, which is what a re-assert costs.
    ///
    /// Re-asserting is required, not optional: at install time nothing matches,
    /// because SwiftUI lays out its scroll views after the hosting root
    /// reaches the window (the harness measured nothing changed at t=0, all of
    /// them on the first layout tick after) — and SwiftUI can rebuild them when
    /// hosted content swaps, as the inspector does between its info and edit
    /// branches.
    @discardableResult
    func assertOverlayScrollers(depth: Int = 0) -> Int {
        var changed = 0
        if let scrollView = self as? NSScrollView {
            // A list's whole subtree is SwiftUI's: nothing below it is ours to
            // change either.
            if scrollView.documentView is NSTableView { return 0 }
            if scrollView.scrollerStyle == .legacy {
                scrollView.scrollerStyle = .overlay
                changed += 1
            }
        }
        guard depth < 12 else { return changed }
        for subview in subviews {
            changed += subview.assertOverlayScrollers(depth: depth + 1)
        }
        return changed
    }
}
