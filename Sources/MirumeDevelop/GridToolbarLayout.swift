import CoreGraphics
import Foundation

/// Pure responsive layout rules for a grid pane's header toolbar.
///
/// Each grid pane owns its own header bar (constrained to the grid view, never
/// spanning sibling split panes). As a pane narrows — from splitting, dragging
/// a divider, or resizing the window — controls progressively collapse into
/// popovers rather than clipping or forcing a minimum window width.
///
/// Kept in `MirumeDevelop` so its breakpoints and tier transitions are
/// unit-tested under `swift test`.
public struct GridToolbarLayout: Equatable, Sendable {
    /// Progressive density tiers from widest to narrowest.
    public enum Tier: Int, CaseIterable, Comparable, Sendable {
        /// All controls inline: Rating, Type, Tags, Sort, Thumbnail Size slider,
        /// optional item count, and inline Filename search field.
        case full = 0
        /// Filename search collapses to a popover button; size slider stays inline.
        case compactSearch = 1
        /// Both Thumbnail Size and Filename search collapse to popover buttons.
        case compactSizeAndSearch = 2
        /// Rating, Type and Tags collapse into a single Filter popover button;
        /// Sort, Size and Search remain individual buttons/popovers.
        case collapsedFilters = 3
        /// Ultra-narrow pane: Filters, Sort and Size collapse into one combined
        /// Filter & View popover button alongside the Search popover button.
        case minimal = 4

        public static func < (lhs: Tier, rhs: Tier) -> Bool {
            lhs.rawValue < rhs.rawValue
        }
    }

    /// Minimum available widths (in points, after subtracting any window chrome
    /// insets on the same horizontal band) for each layout feature.
    public enum Threshold {
        public static let itemCount: CGFloat = 760
        public static let full: CGFloat = 650
        public static let compactSearch: CGFloat = 500
        public static let compactSizeAndSearch: CGFloat = 390
        public static let collapsedFilters: CGFloat = 290
    }

    public let tier: Tier
    /// Whether the inline item count ("1,234 items") fits beside the controls.
    public let showsItemCount: Bool
    /// Whether the filename search field is rendered inline (false = popover button).
    public let showsInlineSearch: Bool
    /// Whether the thumbnail size slider is rendered inline (false = popover button or inside combined popover).
    public let showsInlineThumbnailSize: Bool
    /// Whether Rating, Type and Tags are separate menu buttons (false = collapsed into Filter popover).
    public let showsSeparateFilterMenus: Bool
    /// Whether Sort has its own top-level menu button (false = inside combined Filter & View popover).
    public let showsSeparateSortMenu: Bool
    /// Whether Thumbnail Size has its own top-level popover button (false = inline or inside combined popover).
    public let showsSeparateSizePopover: Bool

    public init(availableWidth: CGFloat) {
        let width = max(availableWidth, 0)
        if width >= Threshold.full {
            tier = .full
            showsItemCount = width >= Threshold.itemCount
            showsInlineSearch = true
            showsInlineThumbnailSize = true
            showsSeparateFilterMenus = true
            showsSeparateSortMenu = true
            showsSeparateSizePopover = false
        } else if width >= Threshold.compactSearch {
            tier = .compactSearch
            showsItemCount = false
            showsInlineSearch = false
            showsInlineThumbnailSize = true
            showsSeparateFilterMenus = true
            showsSeparateSortMenu = true
            showsSeparateSizePopover = false
        } else if width >= Threshold.compactSizeAndSearch {
            tier = .compactSizeAndSearch
            showsItemCount = false
            showsInlineSearch = false
            showsInlineThumbnailSize = false
            showsSeparateFilterMenus = true
            showsSeparateSortMenu = true
            showsSeparateSizePopover = true
        } else if width >= Threshold.collapsedFilters {
            tier = .collapsedFilters
            showsItemCount = false
            showsInlineSearch = false
            showsInlineThumbnailSize = false
            showsSeparateFilterMenus = false
            showsSeparateSortMenu = true
            showsSeparateSizePopover = true
        } else {
            tier = .minimal
            showsItemCount = false
            showsInlineSearch = false
            showsInlineThumbnailSize = false
            showsSeparateFilterMenus = false
            showsSeparateSortMenu = false
            showsSeparateSizePopover = false
        }
    }

    /// Computes the layout for a pane of `paneWidth` sharing its horizontal band
    /// with optional leading/trailing window-chrome insets (e.g., traffic lights
    /// when the sidebar is collapsed and the tab bar is hidden).
    public static func resolve(
        paneWidth: CGFloat,
        leadingInset: CGFloat = 0,
        trailingInset: CGFloat = 0
    ) -> GridToolbarLayout {
        let usable = max(paneWidth - max(leadingInset, 0) - max(trailingInset, 0), 0)
        return GridToolbarLayout(availableWidth: usable)
    }
}
