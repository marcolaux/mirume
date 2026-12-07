import CoreGraphics
import Foundation

// Where a dragged tab or image would land among a window's panes
// (docs/TABS-AND-SPLITS-PLAN.md §4.4, D8), as pure geometry. It is here rather
// than in the app target because the app has no test target.

/// The part of a pane a drag is over.
public enum DropZone: String, Equatable, Hashable, Sendable {
    case left, right, top, bottom, center

    /// The side a new pane is split off on. Nil for `center`, which splits nothing.
    public var splitDirection: SplitDirection? {
        switch self {
        case .left: return .left
        case .right: return .right
        case .top: return .top
        case .bottom: return .bottom
        case .center: return nil
        }
    }
}

/// The thresholds of the drop zones.
public struct DropSizeLimits: Equatable, Sendable {
    /// A pane narrower than twice this offers no left or right split.
    public var minPaneWidth: CGFloat
    /// A pane shorter than twice this offers no top or bottom split.
    public var minPaneHeight: CGFloat
    /// The share of a pane's width the left and right bands each take.
    public var horizontalEdgeFraction: CGFloat
    /// The share of a pane's height the top and bottom bands each take.
    public var verticalEdgeFraction: CGFloat

    public init(
        minPaneWidth: CGFloat = 280,
        minPaneHeight: CGFloat = 220,
        horizontalEdgeFraction: CGFloat = 0.28,
        verticalEdgeFraction: CGFloat = 0.25
    ) {
        self.minPaneWidth = minPaneWidth
        self.minPaneHeight = minPaneHeight
        self.horizontalEdgeFraction = horizontalEdgeFraction
        self.verticalEdgeFraction = verticalEdgeFraction
    }

    public static let `default` = DropSizeLimits()
}

/// What is being dragged, and what the drop rules need to know about it.
public enum DragKind: Equatable, Sendable {
    /// A tab pill, from a pane holding `sourceLeafTabCount` tabs.
    case tab(sourceLeafID: LeafID, sourceLeafTabCount: Int)
    /// One or more images. `sourceLeafID` is nil when they come from no pane of
    /// this tree (another window). `targetShowsViewer` describes the pane under
    /// the pointer, not the source.
    case asset(sourceLeafID: LeafID?, targetShowsViewer: Bool)
}

/// A drop that would do something.
public struct DropTarget: Equatable, Sendable {
    public var leafID: LeafID
    public var zone: DropZone
    /// The half or whole of the pane to highlight, already inset.
    public var previewRect: CGRect

    public init(leafID: LeafID, zone: DropZone, previewRect: CGRect) {
        self.leafID = leafID
        self.zone = zone
        self.previewRect = previewRect
    }
}

/// Drop-zone classification.
///
/// `isFlipped` says whether y grows downwards (SwiftUI, a flipped view) or
/// upwards (a plain `NSView`), as in `WorkspaceTree.leafRects`; `top` is the
/// visual top either way.
public enum SplitDropGeometry {
    /// The zone of `rect` that `point` is in, or nil outside it.
    ///
    /// A pane too small to be split on an axis has no edge bands on that axis;
    /// those areas belong to `center`, or to the other axis's bands in a corner.
    public static func classify(
        point: CGPoint, in rect: CGRect, limits: DropSizeLimits = .default, isFlipped: Bool = true
    ) -> DropZone? {
        guard rect.width > 0, rect.height > 0, rect.contains(point) else { return nil }

        let nx = (point.x - rect.minX) / rect.width
        let ny = (isFlipped ? point.y - rect.minY : rect.maxY - point.y) / rect.height

        let horizontal = rect.width >= 2 * limits.minPaneWidth
            ? edge(at: nx, band: limits.horizontalEdgeFraction, leading: .left, trailing: .right)
            : nil
        let vertical = rect.height >= 2 * limits.minPaneHeight
            ? edge(at: ny, band: limits.verticalEdgeFraction, leading: .top, trailing: .bottom)
            : nil

        // In a corner the edge that is nearer, relative to its band, wins; an
        // exact tie goes to the horizontal one.
        if let horizontal, let vertical {
            return vertical.depth < horizontal.depth ? vertical.zone : horizontal.zone
        }
        return horizontal?.zone ?? vertical?.zone ?? .center
    }

    /// The area a drop on `zone` of `rect` would fill: a half, or all of it for
    /// `center`, shrunk by `inset` on every side. The inset never takes a width
    /// or height below zero, and a negative one counts as zero.
    public static func previewRect(
        for zone: DropZone, in rect: CGRect, isFlipped: Bool = true, inset: CGFloat = 6
    ) -> CGRect {
        let halfWidth = rect.width / 2
        let halfHeight = rect.height / 2
        var x = rect.minX
        var y = rect.minY
        var width = rect.width
        var height = rect.height

        switch zone {
        case .left:
            width = halfWidth
        case .right:
            x += halfWidth
            width = halfWidth
        case .top:
            if !isFlipped { y += halfHeight }
            height = halfHeight
        case .bottom:
            if isFlipped { y += halfHeight }
            height = halfHeight
        case .center:
            break
        }

        let dx = min(max(inset, 0), width / 2)
        let dy = min(max(inset, 0), height / 2)
        return CGRect(x: x + dx, y: y + dy, width: width - 2 * dx, height: height - 2 * dy)
    }

    /// What dropping `drag` at `point` would do, or nil when it would do nothing
    /// and no preview should show: outside every pane, or onto itself.
    ///
    /// `leafRects` are the panes' content rects, which do not overlap.
    public static func resolveTarget(
        at point: CGPoint,
        leafRects: [LeafID: CGRect],
        drag: DragKind,
        limits: DropSizeLimits = .default,
        isFlipped: Bool = true,
        previewInset: CGFloat = 6
    ) -> DropTarget? {
        guard let (leafID, rect) = leafRects.first(where: { $0.value.contains(point) }),
              let zone = classify(point: point, in: rect, limits: limits, isFlipped: isFlipped)
        else { return nil }

        switch drag {
        case .tab(let sourceLeafID, let sourceLeafTabCount):
            // A sole tab can neither split nor join its own pane; one of several
            // can split off it, but is already in its centre.
            if leafID == sourceLeafID, sourceLeafTabCount <= 1 || zone == .center { return nil }
        case .asset(let sourceLeafID, let targetShowsViewer):
            // A short drag within the source grid must not take the grid over.
            // Its edges still split, even when it is the only pane.
            if leafID == sourceLeafID, !targetShowsViewer, zone == .center { return nil }
        }

        return DropTarget(
            leafID: leafID,
            zone: zone,
            previewRect: previewRect(for: zone, in: rect, isFlipped: isFlipped, inset: previewInset)
        )
    }

    /// The slot in a tab strip a drop at `x` inserts into: before the first pill
    /// whose middle is right of `x`, else after the last one.
    ///
    /// `pillFrames` are in strip order, left to right, in the same coordinates
    /// as `x`.
    public static func tabInsertionIndex(forX x: CGFloat, pillFrames: [CGRect]) -> Int {
        pillFrames.firstIndex { x < $0.midX } ?? pillFrames.count
    }

    /// The band of one axis that a normalized position is in, if either, and how
    /// deep into it: 0 on the pane's edge, 1 on the band's inner boundary.
    private static func edge(
        at position: CGFloat, band: CGFloat, leading: DropZone, trailing: DropZone
    ) -> (zone: DropZone, depth: CGFloat)? {
        let fromLeading = position
        let fromTrailing = 1 - position
        let distance = min(fromLeading, fromTrailing)
        guard band > 0, distance <= band else { return nil }
        return (fromLeading <= fromTrailing ? leading : trailing, distance / band)
    }
}
