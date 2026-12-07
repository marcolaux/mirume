import CoreGraphics
import Foundation

/// How a gradient mask is grabbed on the picture: the whole shape is the
/// control, not a few dots on it. Capture One's and Lightroom's model.
///
/// Linear: the band between the start and end lines moves the gradient,
/// either line slides along the axis, and anywhere outside the band turns
/// the gradient about its midpoint. Radial: inside the ellipse moves it,
/// the outline resizes it along the direction grabbed, the ring between the
/// outline and the feather line sets the feather, and anywhere beyond turns
/// it. A press that lands on no zone is a press on nothing; it never starts
/// a new gradient.
///
/// Everything here is pure geometry in view points (linear) or in the
/// ellipse's own axes in source pixels (radial), so the overlay's hit
/// testing and drag arithmetic are testable without a window.
public enum GradientHandles {
    /// How close, in view points, a line or outline counts as grabbed.
    public static let slop: Double = 10
    /// Rotation snaps to this many degrees with Shift held.
    public static let snapDegrees: Double = 15

    // MARK: - Linear

    public enum LinearZone: Equatable, Sendable {
        case start, end, inside, outside
    }

    /// Which part of the gradient `p` is over. `start` and `end` are the
    /// lines' positions in view points; the lines run across the whole
    /// picture, so only the position along the axis matters.
    public static func linearZone(at p: CGPoint, start: CGPoint, end: CGPoint, slop: Double = slop) -> LinearZone {
        let axis = CGVector(dx: end.x - start.x, dy: end.y - start.y)
        let length = hypot(axis.dx, axis.dy)
        guard length > 0.001 else {
            // A collapsed gradient: the nearer "line" is the start.
            return hypot(p.x - start.x, p.y - start.y) <= slop ? .start : .outside
        }
        let t = ((p.x - start.x) * axis.dx + (p.y - start.y) * axis.dy) / length
        let toStart = abs(t), toEnd = abs(t - length)
        if toStart <= slop || toEnd <= slop {
            return toStart <= toEnd ? .start : .end
        }
        return t > 0 && t < length ? .inside : .outside
    }

    /// A start or end line dragged to `p`: it slides along the axis, keeping
    /// the angle and staying `minimumLength` short of the other line so the
    /// gradient never flips.
    public static func slid(_ moving: CGPoint, toward fixed: CGPoint, to p: CGPoint,
                            minimumLength: Double = 4) -> CGPoint {
        let axis = CGVector(dx: moving.x - fixed.x, dy: moving.y - fixed.y)
        let length = hypot(axis.dx, axis.dy)
        guard length > 0.001 else { return moving }
        let u = CGVector(dx: axis.dx / length, dy: axis.dy / length)
        // Along the axis from the fixed line, at least the minimum away.
        let t = max(((p.x - fixed.x) * u.dx + (p.y - fixed.y) * u.dy), minimumLength)
        return CGPoint(x: fixed.x + u.dx * t, y: fixed.y + u.dy * t)
    }

    /// The gradient turned about its midpoint by how far the pointer has
    /// swung since the grab; with `snap`, the axis lands on a multiple of
    /// `snapDegrees`. Angles are atan2 of the view points.
    public static func rotated(start: CGPoint, end: CGPoint, grabAngle: Double, pointerAngle: Double,
                               snap: Bool) -> (start: CGPoint, end: CGPoint) {
        let mid = CGPoint(x: (start.x + end.x) / 2, y: (start.y + end.y) / 2)
        let half = hypot(end.x - start.x, end.y - start.y) / 2
        var angle = atan2(end.y - start.y, end.x - start.x) + (pointerAngle - grabAngle)
        if snap { angle = snapped(angle) }
        let d = CGVector(dx: cos(angle) * half, dy: sin(angle) * half)
        return (CGPoint(x: mid.x - d.dx, y: mid.y - d.dy), CGPoint(x: mid.x + d.dx, y: mid.y + d.dy))
    }

    /// Radians rounded to the nearest `snapDegrees`.
    public static func snapped(_ radians: Double) -> Double {
        let step = snapDegrees * .pi / 180
        return (radians / step).rounded() * step
    }

    // MARK: - Radial

    public enum RadialZone: Equatable, Sendable {
        case center, outline, feather, inside, outside
    }

    /// Which part of the ellipse a point is over. `local` is the point in
    /// the ellipse's own axes, source pixels from its centre; the radii are
    /// in source pixels; `scale` is view points per source pixel; `feather`
    /// 0…100 as in the recipe.
    public static func radialZone(local: CGPoint, radiusX: Double, radiusY: Double, feather: Double,
                                  scale: Double, slop: Double = slop) -> RadialZone {
        let rx = max(radiusX, 1e-6), ry = max(radiusY, 1e-6)
        let distance = hypot(local.x, local.y)
        if distance * scale <= slop { return .center }
        let rho = hypot(local.x / rx, local.y / ry)
        guard rho > 0 else { return .center }
        // From the centre to the outline along this ray, in source pixels.
        let reach = distance / rho
        let ring = 1 + feather / 100
        if abs(rho - 1) * reach * scale <= slop { return .outline }
        if feather > 0, abs(rho - ring) * reach * scale <= slop { return .feather }
        if rho < 1 { return .inside }
        if rho < ring { return .feather }
        return .outside
    }

    /// The share of a resize each axis takes, from where on the outline the
    /// grab landed: all on x at the ends of the major axis, all on y at the
    /// top and bottom, split in between. Fixed for the whole drag so the
    /// outline follows the pointer steadily.
    public static func resizeWeights(local: CGPoint, radiusX: Double, radiusY: Double) -> (x: Double, y: Double) {
        let phi = atan2(local.y / max(radiusY, 1e-6), local.x / max(radiusX, 1e-6))
        let c = cos(phi), s = sin(phi)
        return (c * c, s * s)
    }

    /// New radii so the outline passes through the pointer: the pointer's
    /// elliptical distance from the radii as they were at the grab, applied
    /// by the grab's weights, or to both equally when `proportional`.
    /// `anchored` keeps the opposite edge still by moving the centre, and
    /// returns that shift in the ellipse's axes.
    public static func resized(from radiusX: Double, _ radiusY: Double, local: CGPoint,
                               weights: (x: Double, y: Double), proportional: Bool, anchored: Bool,
                               minimumRadius: Double) -> (radiusX: Double, radiusY: Double, centerShift: CGPoint) {
        let rx = max(radiusX, 1e-6), ry = max(radiusY, 1e-6)
        let rho = hypot(local.x / rx, local.y / ry)
        let grow = rho - 1
        let w = proportional ? (x: 1.0, y: 1.0) : weights
        let newX = max(rx * (1 + grow * w.x), minimumRadius)
        let newY = max(ry * (1 + grow * w.y), minimumRadius)
        var shift = CGPoint.zero
        if anchored {
            // The edge opposite the grab stays: the centre moves half the
            // change in that axis, toward the pointer's side.
            shift.x = (newX - rx) * (local.x >= 0 ? 1 : -1) * w.x
            shift.y = (newY - ry) * (local.y >= 0 ? 1 : -1) * w.y
        }
        return (newX, newY, shift)
    }

    /// The ellipse's angle after the pointer swung from `grabAngle` to
    /// `pointerAngle` (degrees, the recipe's clockwise sense), snapped to
    /// `snapDegrees` with Shift.
    public static func rotatedAngle(from angle: Double, grabAngle: Double, pointerAngle: Double, snap: Bool) -> Double {
        var next = angle + (pointerAngle - grabAngle)
        if snap { next = (next / snapDegrees).rounded() * snapDegrees }
        // Keep it in (-180, 180] so the stored number stays readable.
        next = next.truncatingRemainder(dividingBy: 360)
        if next > 180 { next -= 360 }
        if next <= -180 { next += 360 }
        return next
    }

    /// The feather, 0…100, that puts the feather line under the pointer.
    public static func feather(local: CGPoint, radiusX: Double, radiusY: Double) -> Double {
        let rho = hypot(local.x / max(radiusX, 1e-6), local.y / max(radiusY, 1e-6))
        return min(max((rho - 1) * 100, 0), 100)
    }
}
