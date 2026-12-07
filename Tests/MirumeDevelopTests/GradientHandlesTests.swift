import CoreGraphics
import Foundation
import Testing
@testable import MirumeDevelop

@Suite("Gradient handles")
struct GradientHandlesTests {
    // A horizontal gradient: start at x 100, end at x 300, lines vertical.
    let start = CGPoint(x: 100, y: 200)
    let end = CGPoint(x: 300, y: 200)

    @Test("Linear zones: the lines, the band, and the rest")
    func linearZones() {
        func zone(_ x: Double, _ y: Double) -> GradientHandles.LinearZone {
            GradientHandles.linearZone(at: CGPoint(x: x, y: y), start: start, end: end)
        }
        // The lines run across the whole picture: far above the dots still counts.
        #expect(zone(100, 20) == .start)
        #expect(zone(306, 900) == .end)
        #expect(zone(94, 200) == .start)
        // Inside the band moves; outside rotates.
        #expect(zone(200, 50) == .inside)
        #expect(zone(120, 200) == .inside)
        #expect(zone(40, 200) == .outside)
        #expect(zone(400, 10) == .outside)
        // Between two lines that are both in reach, the nearer one wins.
        let narrow = GradientHandles.linearZone(at: CGPoint(x: 107, y: 0), start: start, end: CGPoint(x: 112, y: 200))
        #expect(narrow == .end)
    }

    @Test("A line slides along the axis and never crosses the other")
    func slide() {
        // Dragging the end line to a point off the axis keeps the angle.
        let moved = GradientHandles.slid(end, toward: start, to: CGPoint(x: 250, y: 320))
        #expect(abs(moved.y - 200) < 1e-9)
        #expect(abs(moved.x - 250) < 1e-9)
        // Past the start line it stops a hair short, on the start's far side.
        let crossed = GradientHandles.slid(end, toward: start, to: CGPoint(x: 20, y: 200))
        #expect(crossed.x > start.x && crossed.x <= start.x + 4.001)
    }

    @Test("Rotation turns about the midpoint and keeps the width")
    func rotate() {
        let mid = CGPoint(x: 200, y: 200)
        let grab = atan2(100 - mid.y, 200 - mid.x)      // straight below (y up)
        let pointer = atan2(200 - mid.y, 100 - mid.x)   // a quarter turn later
        let turned = GradientHandles.rotated(start: start, end: end, grabAngle: grab, pointerAngle: pointer, snap: false)
        #expect(abs(hypot(turned.end.x - turned.start.x, turned.end.y - turned.start.y) - 200) < 1e-6)
        #expect(abs((turned.start.x + turned.end.x) / 2 - mid.x) < 1e-6)
        #expect(abs((turned.start.y + turned.end.y) / 2 - mid.y) < 1e-6)
        // Horizontal became vertical.
        #expect(abs(turned.start.x - turned.end.x) < 1e-6)

        // Shift snaps a 37° swing to 30°.
        let swung = GradientHandles.rotated(start: start, end: end, grabAngle: 0, pointerAngle: 37 * .pi / 180, snap: true)
        let angle = atan2(swung.end.y - swung.start.y, swung.end.x - swung.start.x) * 180 / .pi
        #expect(abs(angle - 30) < 1e-6)
    }

    @Test("Radial zones, from the centre out")
    func radialZones() {
        // Radii 200 × 100 source px, feather 50 (ring at 1.5×), 1 view pt per px.
        func zone(_ x: Double, _ y: Double, feather: Double = 50) -> GradientHandles.RadialZone {
            GradientHandles.radialZone(local: CGPoint(x: x, y: y), radiusX: 200, radiusY: 100,
                                       feather: feather, scale: 1)
        }
        #expect(zone(4, -3) == .center)
        #expect(zone(80, 0) == .inside)
        #expect(zone(0, 70) == .inside)
        #expect(zone(205, 0) == .outline)
        #expect(zone(0, -96) == .outline)
        // On the outline at a diagonal: x = 200 cos 45°, y = 100 sin 45°.
        #expect(zone(141.4, 70.7) == .outline)
        #expect(zone(250, 0) == .feather)        // between outline and ring
        #expect(zone(0, 150) == .feather)        // on the ring
        #expect(zone(400, 0) == .outside)
        // No feather: no ring, and just outside is already "outside".
        #expect(zone(230, 0, feather: 0) == .outside)
        #expect(zone(208, 0, feather: 0) == .outline)
    }

    @Test("Zoomed out, the same slop in view points reaches further in pixels")
    func radialSlopScalesWithZoom() {
        // At 0.25 view pt per px, 10 pt of slop is 40 px.
        let z = GradientHandles.radialZone(local: CGPoint(x: 235, y: 0), radiusX: 200, radiusY: 100,
                                           feather: 0, scale: 0.25)
        #expect(z == .outline)
        let far = GradientHandles.radialZone(local: CGPoint(x: 245, y: 0), radiusX: 200, radiusY: 100,
                                             feather: 0, scale: 0.25)
        #expect(far == .outside)
    }

    @Test("Resizing follows the grabbed direction")
    func resize() {
        let rx = 200.0, ry = 100.0
        // Grabbed on the major axis: only x changes, and the pointer lands on the outline.
        let onX = GradientHandles.resizeWeights(local: CGPoint(x: 200, y: 0), radiusX: rx, radiusY: ry)
        let widened = GradientHandles.resized(from: rx, ry, local: CGPoint(x: 260, y: 0), weights: onX,
                                              proportional: false, anchored: false, minimumRadius: 1)
        #expect(abs(widened.radiusX - 260) < 1e-6)
        #expect(abs(widened.radiusY - 100) < 1e-6)
        #expect(widened.centerShift == .zero)

        // Grabbed on the minor axis: only y.
        let onY = GradientHandles.resizeWeights(local: CGPoint(x: 0, y: -100), radiusX: rx, radiusY: ry)
        let taller = GradientHandles.resized(from: rx, ry, local: CGPoint(x: 0, y: -150), weights: onY,
                                             proportional: false, anchored: false, minimumRadius: 1)
        #expect(abs(taller.radiusX - 200) < 1e-6)
        #expect(abs(taller.radiusY - 150) < 1e-6)

        // Proportional: both scale by the pointer's elliptical distance.
        let both = GradientHandles.resized(from: rx, ry, local: CGPoint(x: 0, y: -150), weights: onY,
                                           proportional: true, anchored: false, minimumRadius: 1)
        #expect(abs(both.radiusX - 300) < 1e-6)
        #expect(abs(both.radiusY - 150) < 1e-6)

        // Anchored on the far edge: the centre moves half the growth toward the pointer.
        let anchored = GradientHandles.resized(from: rx, ry, local: CGPoint(x: 260, y: 0), weights: onX,
                                               proportional: false, anchored: true, minimumRadius: 1)
        #expect(abs(anchored.centerShift.x - 60) < 1e-6)
        #expect(abs(anchored.centerShift.y) < 1e-6)
        // -x grab: the centre moves the other way.
        let left = GradientHandles.resized(from: rx, ry, local: CGPoint(x: -260, y: 0), weights: onX,
                                           proportional: false, anchored: true, minimumRadius: 1)
        #expect(abs(left.centerShift.x + 60) < 1e-6)

        // Never below the floor.
        let tiny = GradientHandles.resized(from: rx, ry, local: CGPoint(x: 0.5, y: 0), weights: onX,
                                           proportional: false, anchored: false, minimumRadius: 2)
        #expect(tiny.radiusX == 2)
    }

    @Test("Angle swings with the pointer, snaps on Shift, stays in range")
    func angle() {
        #expect(abs(GradientHandles.rotatedAngle(from: 10, grabAngle: 0, pointerAngle: 25, snap: false) - 35) < 1e-9)
        #expect(abs(GradientHandles.rotatedAngle(from: 10, grabAngle: 0, pointerAngle: 27, snap: true) - 30) < 1e-9)
        #expect(abs(GradientHandles.rotatedAngle(from: 170, grabAngle: 0, pointerAngle: 30, snap: false) + 160) < 1e-9)
    }

    @Test("Feather from the pointer's distance past the outline")
    func feather() {
        #expect(abs(GradientHandles.feather(local: CGPoint(x: 250, y: 0), radiusX: 200, radiusY: 100) - 25) < 1e-9)
        #expect(GradientHandles.feather(local: CGPoint(x: 50, y: 0), radiusX: 200, radiusY: 100) == 0)
        #expect(GradientHandles.feather(local: CGPoint(x: 900, y: 0), radiusX: 200, radiusY: 100) == 100)
    }
}
