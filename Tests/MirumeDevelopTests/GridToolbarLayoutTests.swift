import CoreGraphics
import Testing
@testable import MirumeDevelop

@Suite("GridToolbarLayout")
struct GridToolbarLayoutTests {
    @Test("Wide pane shows all controls inline including item count")
    func widePaneShowsItemCount() {
        let layout = GridToolbarLayout(availableWidth: 820)
        #expect(layout.tier == .full)
        #expect(layout.showsItemCount)
        #expect(layout.showsInlineSearch)
        #expect(layout.showsInlineThumbnailSize)
        #expect(layout.showsSeparateFilterMenus)
        #expect(layout.showsSeparateSortMenu)
        #expect(!layout.showsSeparateSizePopover)
    }

    @Test("Full tier below item-count threshold hides count but keeps inline search and size")
    func fullTierWithoutCount() {
        let layout = GridToolbarLayout(availableWidth: 680)
        #expect(layout.tier == .full)
        #expect(!layout.showsItemCount)
        #expect(layout.showsInlineSearch)
        #expect(layout.showsInlineThumbnailSize)
        #expect(layout.showsSeparateFilterMenus)
        #expect(layout.showsSeparateSortMenu)
        #expect(!layout.showsSeparateSizePopover)
    }

    @Test("Compact search tier moves search into popover while keeping size slider inline")
    func compactSearchTier() {
        let layout = GridToolbarLayout(availableWidth: 560)
        #expect(layout.tier == .compactSearch)
        #expect(!layout.showsItemCount)
        #expect(!layout.showsInlineSearch)
        #expect(layout.showsInlineThumbnailSize)
        #expect(layout.showsSeparateFilterMenus)
        #expect(layout.showsSeparateSortMenu)
        #expect(!layout.showsSeparateSizePopover)
    }

    @Test("Compact size-and-search tier collapses slider to popover while keeping individual filter menus")
    func compactSizeAndSearchTier() {
        let layout = GridToolbarLayout(availableWidth: 420)
        #expect(layout.tier == .compactSizeAndSearch)
        #expect(!layout.showsInlineSearch)
        #expect(!layout.showsInlineThumbnailSize)
        #expect(layout.showsSeparateFilterMenus)
        #expect(layout.showsSeparateSortMenu)
        #expect(layout.showsSeparateSizePopover)
    }

    @Test("Collapsed filters tier merges Rating/Type/Tags into one popover")
    func collapsedFiltersTier() {
        let layout = GridToolbarLayout(availableWidth: 320)
        #expect(layout.tier == .collapsedFilters)
        #expect(!layout.showsSeparateFilterMenus)
        #expect(layout.showsSeparateSortMenu)
        #expect(layout.showsSeparateSizePopover)
        #expect(!layout.showsInlineSearch)
        #expect(!layout.showsInlineThumbnailSize)
    }

    @Test("Minimal tier collapses filters, sort and size into one combined popover")
    func minimalTier() {
        let layout = GridToolbarLayout(availableWidth: 240)
        #expect(layout.tier == .minimal)
        #expect(!layout.showsSeparateFilterMenus)
        #expect(!layout.showsSeparateSortMenu)
        #expect(!layout.showsSeparateSizePopover)
        #expect(!layout.showsInlineSearch)
        #expect(!layout.showsInlineThumbnailSize)
    }

    @Test("Leading and trailing chrome insets reduce available width")
    func chromeInsetsAffectTier() {
        let unconstrained = GridToolbarLayout.resolve(paneWidth: 680)
        #expect(unconstrained.tier == .full)

        let inset = GridToolbarLayout.resolve(paneWidth: 680, leadingInset: 140, trailingInset: 44)
        #expect(inset.tier == .compactSizeAndSearch)
    }

    @Test("Exact boundary widths match their target tiers monotonically")
    func boundaryWidthsAreMonotonic() {
        let widths: [CGFloat] = [0, 200, 289, 290, 389, 390, 499, 500, 649, 650, 759, 760, 1200]
        let tiers = widths.map { GridToolbarLayout(availableWidth: $0).tier }
        for index in 1..<tiers.count {
            #expect(tiers[index] <= tiers[index - 1])
        }
        #expect(GridToolbarLayout(availableWidth: -50).tier == .minimal)
    }
}
