import CoreGraphics
import Foundation
import Testing
import MirumeDevelop

private let firstPane = LeafID(UUID(uuid: (4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1)))
private let secondPane = LeafID(UUID(uuid: (4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2)))

/// Large enough to split both ways, and away from the origin so that a
/// forgotten `minX` or `minY` shows.
private let bigPane = CGRect(x: 100, y: 200, width: 1000, height: 800)

/// The point at `nx` from the left and `ny` from the visual top of `rect`.
private func visualPoint(
    _ nx: CGFloat, _ ny: CGFloat, in rect: CGRect = bigPane, isFlipped: Bool = true
) -> CGPoint {
    CGPoint(
        x: rect.minX + nx * rect.width,
        y: isFlipped ? rect.minY + ny * rect.height : rect.maxY - ny * rect.height
    )
}

private func zone(
    _ nx: CGFloat, _ ny: CGFloat, in rect: CGRect = bigPane,
    limits: DropSizeLimits = .default, isFlipped: Bool = true
) -> DropZone? {
    SplitDropGeometry.classify(
        point: visualPoint(nx, ny, in: rect, isFlipped: isFlipped),
        in: rect, limits: limits, isFlipped: isFlipped
    )
}

@Suite("Split drop zone classification")
struct SplitDropClassificationTests {
    @Test("Only split zones name a direction")
    func directions() {
        #expect(DropZone.left.splitDirection == .left)
        #expect(DropZone.right.splitDirection == .right)
        #expect(DropZone.top.splitDirection == .top)
        #expect(DropZone.bottom.splitDirection == .bottom)
        #expect(DropZone.center.splitDirection == nil)
    }

    @Test("The default limits are the planned ones")
    func defaults() {
        let limits = DropSizeLimits.default
        #expect(limits.minPaneWidth == 280)
        #expect(limits.minPaneHeight == 220)
        #expect(limits.horizontalEdgeFraction == 0.28)
        #expect(limits.verticalEdgeFraction == 0.25)
    }

    @Test("A point outside the pane is in no zone", arguments: [
        CGPoint(x: 99, y: 600), CGPoint(x: 1101, y: 600),
        CGPoint(x: 600, y: 199), CGPoint(x: 600, y: 1001),
        // The far edges belong to the neighbouring pane.
        CGPoint(x: 1100, y: 600), CGPoint(x: 600, y: 1000),
    ])
    func outside(point: CGPoint) {
        #expect(SplitDropGeometry.classify(point: point, in: bigPane) == nil)
        #expect(SplitDropGeometry.classify(point: point, in: bigPane, isFlipped: false) == nil)
    }

    @Test("A pane without area has no zones", arguments: [
        CGRect.zero, CGRect.null,
        CGRect(x: 10, y: 10, width: 0, height: 500),
        CGRect(x: 10, y: 10, width: 800, height: 0),
    ])
    func degenerate(rect: CGRect) {
        #expect(SplitDropGeometry.classify(point: CGPoint(x: 10, y: 10), in: rect) == nil)
    }

    @Test("Each side and the middle", arguments: [true, false])
    func zones(isFlipped: Bool) {
        #expect(zone(0.1, 0.5, isFlipped: isFlipped) == .left)
        #expect(zone(0.9, 0.5, isFlipped: isFlipped) == .right)
        #expect(zone(0.5, 0.1, isFlipped: isFlipped) == .top)
        #expect(zone(0.5, 0.9, isFlipped: isFlipped) == .bottom)
        #expect(zone(0.5, 0.5, isFlipped: isFlipped) == .center)
    }

    @Test("A large y is the top only when y grows upwards")
    func flipping() {
        let point = CGPoint(x: 600, y: 950)
        #expect(SplitDropGeometry.classify(point: point, in: bigPane, isFlipped: true) == .bottom)
        #expect(SplitDropGeometry.classify(point: point, in: bigPane, isFlipped: false) == .top)
    }

    @Test("A band includes its inner boundary")
    func boundaries() {
        // Quarter bands on these sides give exact binary fractions.
        let limits = DropSizeLimits(horizontalEdgeFraction: 0.25, verticalEdgeFraction: 0.25)
        let rect = CGRect(x: 0, y: 0, width: 1000, height: 800)
        func at(_ x: CGFloat, _ y: CGFloat) -> DropZone? {
            SplitDropGeometry.classify(point: CGPoint(x: x, y: y), in: rect, limits: limits)
        }
        #expect(at(250, 400) == .left)
        #expect(at(251, 400) == .center)
        #expect(at(750, 400) == .right)
        #expect(at(749, 400) == .center)
        #expect(at(500, 200) == .top)
        #expect(at(500, 201) == .center)
        #expect(at(500, 600) == .bottom)
        #expect(at(500, 599) == .center)
    }

    @Test("In a corner the nearer edge wins", arguments: [true, false])
    func corners(isFlipped: Bool) {
        // Top left.
        #expect(zone(0.05, 0.2, isFlipped: isFlipped) == .left)
        #expect(zone(0.2, 0.05, isFlipped: isFlipped) == .top)
        // Top right.
        #expect(zone(0.95, 0.2, isFlipped: isFlipped) == .right)
        #expect(zone(0.8, 0.05, isFlipped: isFlipped) == .top)
        // Bottom left.
        #expect(zone(0.05, 0.8, isFlipped: isFlipped) == .left)
        #expect(zone(0.2, 0.95, isFlipped: isFlipped) == .bottom)
        // Bottom right.
        #expect(zone(0.95, 0.8, isFlipped: isFlipped) == .right)
        #expect(zone(0.8, 0.95, isFlipped: isFlipped) == .bottom)
    }

    @Test("Nearness is measured against the band, not the pane")
    func relativeDepth() {
        // 0.24 down is a smaller share of the pane than 0.26 across, but deeper
        // into its narrower band.
        #expect(zone(0.26, 0.24) == .left)
    }

    @Test("An exact corner tie goes to the horizontal edge")
    func tie() {
        let limits = DropSizeLimits(horizontalEdgeFraction: 0.25, verticalEdgeFraction: 0.25)
        let square = CGRect(x: 0, y: 0, width: 1024, height: 1024)
        func at(_ x: CGFloat, _ y: CGFloat) -> DropZone? {
            SplitDropGeometry.classify(point: CGPoint(x: x, y: y), in: square, limits: limits)
        }
        #expect(at(64, 64) == .left)
        #expect(at(960, 64) == .right)
        #expect(at(64, 960) == .left)
        #expect(at(960, 960) == .right)
    }

    @Test("A narrow pane does not split sideways", arguments: [true, false])
    func narrow(isFlipped: Bool) {
        let rect = CGRect(x: 0, y: 0, width: 559, height: 800)
        #expect(zone(0.05, 0.5, in: rect, isFlipped: isFlipped) == .center)
        #expect(zone(0.95, 0.5, in: rect, isFlipped: isFlipped) == .center)
        #expect(zone(0.5, 0.1, in: rect, isFlipped: isFlipped) == .top)
        #expect(zone(0.5, 0.9, in: rect, isFlipped: isFlipped) == .bottom)
        // A corner is left to the axis that can still split.
        #expect(zone(0.05, 0.2, in: rect, isFlipped: isFlipped) == .top)
    }

    @Test("A short pane does not split up or down", arguments: [true, false])
    func short(isFlipped: Bool) {
        let rect = CGRect(x: 0, y: 0, width: 1000, height: 439)
        #expect(zone(0.5, 0.1, in: rect, isFlipped: isFlipped) == .center)
        #expect(zone(0.5, 0.9, in: rect, isFlipped: isFlipped) == .center)
        #expect(zone(0.1, 0.5, in: rect, isFlipped: isFlipped) == .left)
        #expect(zone(0.9, 0.5, in: rect, isFlipped: isFlipped) == .right)
        #expect(zone(0.2, 0.05, in: rect, isFlipped: isFlipped) == .left)
    }

    @Test("A pane of exactly two minimum panes still splits")
    func exactMinimum() {
        let rect = CGRect(x: 0, y: 0, width: 560, height: 440)
        #expect(zone(0.05, 0.5, in: rect) == .left)
        #expect(zone(0.5, 0.05, in: rect) == .top)
    }

    @Test("A small pane is all middle")
    func small() {
        let rect = CGRect(x: 0, y: 0, width: 400, height: 300)
        for (nx, ny) in [(0.02, 0.5), (0.98, 0.5), (0.5, 0.02), (0.5, 0.98), (0.02, 0.02)] {
            #expect(zone(CGFloat(nx), CGFloat(ny), in: rect) == .center)
        }
    }
}

@Suite("Split drop preview rects")
struct SplitDropPreviewTests {
    private func preview(_ zone: DropZone, isFlipped: Bool = true, inset: CGFloat = 0) -> CGRect {
        SplitDropGeometry.previewRect(for: zone, in: bigPane, isFlipped: isFlipped, inset: inset)
    }

    @Test("Sides and middle do not depend on the y direction", arguments: [true, false])
    func sidesAndCenter(isFlipped: Bool) {
        #expect(preview(.left, isFlipped: isFlipped) == CGRect(x: 100, y: 200, width: 500, height: 800))
        #expect(preview(.right, isFlipped: isFlipped) == CGRect(x: 600, y: 200, width: 500, height: 800))
        #expect(preview(.center, isFlipped: isFlipped) == bigPane)
    }

    @Test("Top and bottom are visual")
    func topAndBottom() {
        let lowY = CGRect(x: 100, y: 200, width: 1000, height: 400)
        let highY = CGRect(x: 100, y: 600, width: 1000, height: 400)
        #expect(preview(.top, isFlipped: true) == lowY)
        #expect(preview(.bottom, isFlipped: true) == highY)
        #expect(preview(.top, isFlipped: false) == highY)
        #expect(preview(.bottom, isFlipped: false) == lowY)
    }

    @Test("The default inset is six points on every side")
    func defaultInset() {
        #expect(SplitDropGeometry.previewRect(for: .left, in: bigPane)
            == CGRect(x: 106, y: 206, width: 488, height: 788))
        #expect(SplitDropGeometry.previewRect(for: .center, in: bigPane)
            == CGRect(x: 106, y: 206, width: 988, height: 788))
    }

    @Test("The inset stops at an empty rect")
    func insetClamped() {
        let tiny = CGRect(x: 10, y: 20, width: 8, height: 4)
        #expect(SplitDropGeometry.previewRect(for: .center, in: tiny)
            == CGRect(x: 14, y: 22, width: 0, height: 0))
        #expect(SplitDropGeometry.previewRect(for: .left, in: tiny)
            == CGRect(x: 12, y: 22, width: 0, height: 0))
    }

    @Test("A negative inset does not grow the rect")
    func negativeInset() {
        #expect(preview(.center, inset: -10) == bigPane)
    }
}

@Suite("Split drop target resolution")
struct SplitDropTargetTests {
    /// Two panes side by side, each large enough to split both ways.
    private let panes = [
        firstPane: CGRect(x: 0, y: 0, width: 800, height: 600),
        secondPane: CGRect(x: 800, y: 0, width: 800, height: 600),
    ]

    private let edges: [DropZone] = [.left, .right, .top, .bottom]

    /// A point well inside `zone` of `rect`, y growing downwards.
    private func point(_ zone: DropZone, of rect: CGRect) -> CGPoint {
        switch zone {
        case .left: return visualPoint(0.05, 0.5, in: rect)
        case .right: return visualPoint(0.95, 0.5, in: rect)
        case .top: return visualPoint(0.5, 0.05, in: rect)
        case .bottom: return visualPoint(0.5, 0.95, in: rect)
        case .center: return visualPoint(0.5, 0.5, in: rect)
        }
    }

    private func resolve(_ zone: DropZone, of leafID: LeafID, drag: DragKind) -> DropTarget? {
        guard let rect = panes[leafID] else { return nil }
        return SplitDropGeometry.resolveTarget(at: point(zone, of: rect), leafRects: panes, drag: drag)
    }

    @Test("A drag outside every pane has no target")
    func outside() {
        let drag = DragKind.asset(sourceLeafID: nil, targetShowsViewer: false)
        #expect(SplitDropGeometry.resolveTarget(
            at: CGPoint(x: 400, y: 700), leafRects: panes, drag: drag) == nil)
        #expect(SplitDropGeometry.resolveTarget(
            at: CGPoint(x: 400, y: 300), leafRects: [:], drag: drag) == nil)
    }

    @Test("The target is the pane under the pointer, with its preview")
    func picksPane() {
        let drag = DragKind.tab(sourceLeafID: firstPane, sourceLeafTabCount: 2)
        #expect(resolve(.center, of: secondPane, drag: drag) == DropTarget(
            leafID: secondPane, zone: .center,
            previewRect: CGRect(x: 806, y: 6, width: 788, height: 588)))
        #expect(resolve(.right, of: secondPane, drag: drag) == DropTarget(
            leafID: secondPane, zone: .right,
            previewRect: CGRect(x: 1206, y: 6, width: 388, height: 588)))
    }

    @Test("The preview inset and y direction are passed through")
    func passThrough() {
        // A large y is the top here.
        let target = SplitDropGeometry.resolveTarget(
            at: CGPoint(x: 400, y: 570), leafRects: panes,
            drag: .asset(sourceLeafID: nil, targetShowsViewer: false),
            isFlipped: false, previewInset: 0)
        #expect(target == DropTarget(
            leafID: firstPane, zone: .top,
            previewRect: CGRect(x: 0, y: 300, width: 800, height: 300)))
    }

    @Test("A sole tab cannot be dropped on its own pane", arguments: [0, 1])
    func soleTabOnSelf(count: Int) {
        let drag = DragKind.tab(sourceLeafID: firstPane, sourceLeafTabCount: count)
        for zone in edges + [.center] {
            #expect(resolve(zone, of: firstPane, drag: drag) == nil)
        }
    }

    @Test("A sole tab can be dropped on another pane")
    func soleTabElsewhere() {
        let drag = DragKind.tab(sourceLeafID: firstPane, sourceLeafTabCount: 1)
        for zone in edges + [.center] {
            #expect(resolve(zone, of: secondPane, drag: drag)?.zone == zone)
        }
    }

    @Test("One of several tabs splits its own pane but cannot rejoin it")
    func multiTabOnSelf() {
        let drag = DragKind.tab(sourceLeafID: firstPane, sourceLeafTabCount: 2)
        #expect(resolve(.center, of: firstPane, drag: drag) == nil)
        for zone in edges {
            let target = resolve(zone, of: firstPane, drag: drag)
            #expect(target?.leafID == firstPane)
            #expect(target?.zone == zone)
        }
    }

    @Test("An image splits the only pane, a grid, from any edge")
    func onlyGridEdges() {
        let whole = CGRect(x: 0, y: 0, width: 1200, height: 800)
        let drag = DragKind.asset(sourceLeafID: firstPane, targetShowsViewer: false)
        for zone in edges {
            let target = SplitDropGeometry.resolveTarget(
                at: point(zone, of: whole), leafRects: [firstPane: whole], drag: drag)
            #expect(target?.leafID == firstPane)
            #expect(target?.zone == zone)
        }
        #expect(SplitDropGeometry.resolveTarget(
            at: point(.center, of: whole), leafRects: [firstPane: whole], drag: drag) == nil)
    }

    @Test("An image dropped on the middle of its source grid does nothing")
    func sourceGridCenter() {
        let drag = DragKind.asset(sourceLeafID: firstPane, targetShowsViewer: false)
        #expect(resolve(.center, of: firstPane, drag: drag) == nil)
    }

    @Test("An image dropped on the middle of its source viewer is accepted")
    func sourceViewerCenter() {
        let drag = DragKind.asset(sourceLeafID: firstPane, targetShowsViewer: true)
        #expect(resolve(.center, of: firstPane, drag: drag)?.zone == .center)
    }

    @Test("Another pane's middle takes an image, viewer or grid", arguments: [true, false])
    func otherPaneCenter(showsViewer: Bool) {
        let drag = DragKind.asset(sourceLeafID: firstPane, targetShowsViewer: showsViewer)
        let target = resolve(.center, of: secondPane, drag: drag)
        #expect(target?.leafID == secondPane)
        #expect(target?.zone == .center)
    }

    @Test("An image from no pane of this tree is accepted anywhere")
    func foreignImage() {
        let drag = DragKind.asset(sourceLeafID: nil, targetShowsViewer: false)
        for zone in edges + [.center] {
            #expect(resolve(zone, of: firstPane, drag: drag)?.zone == zone)
        }
    }

    @Test("A pane too small to split offers its own drag nothing")
    func smallSelf() {
        let small = [firstPane: CGRect(x: 0, y: 0, width: 500, height: 400)]
        let drags: [DragKind] = [
            .tab(sourceLeafID: firstPane, sourceLeafTabCount: 3),
            .asset(sourceLeafID: firstPane, targetShowsViewer: false),
        ]
        for drag in drags {
            #expect(SplitDropGeometry.resolveTarget(
                at: CGPoint(x: 10, y: 200), leafRects: small, drag: drag) == nil)
        }
    }
}

@Suite("Tab strip insertion slot")
struct TabInsertionIndexTests {
    /// Middles at 60, 170 and 280.
    private let pills = [
        CGRect(x: 10, y: 0, width: 100, height: 24),
        CGRect(x: 120, y: 0, width: 100, height: 24),
        CGRect(x: 230, y: 0, width: 100, height: 24),
    ]

    @Test("An empty strip has one slot")
    func empty() {
        #expect(SplitDropGeometry.tabInsertionIndex(forX: 50, pillFrames: []) == 0)
    }

    @Test("The slot changes at each pill's middle", arguments: [
        (-20.0, 0), (10.0, 0), (59.0, 0),
        (60.0, 1), (115.0, 1), (169.0, 1),
        (171.0, 2), (279.0, 2),
        (281.0, 3), (900.0, 3),
    ])
    func slots(x: Double, expected: Int) {
        #expect(SplitDropGeometry.tabInsertionIndex(forX: CGFloat(x), pillFrames: pills) == expected)
    }
}
