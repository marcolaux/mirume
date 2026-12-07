import CoreGraphics
import Foundation
import MirumeCore

/// Keystone from guide lines, as Capture One's: the user draws lines along
/// edges that are vertical (or horizontal) in the world, and this finds the
/// keystone that makes them parallel and the straighten angle that makes them
/// upright.
///
/// Searched rather than solved in closed form: `GeometryMath.keystoneMap` is
/// the engine's own mapping, so whatever it does to the picture, the answer
/// agrees with it. A search costs a few thousand homography evaluations,
/// well under a millisecond each.
public enum KeystoneSolver {
    /// A guide line in the uncorrected oriented frame, normalised, origin top-left.
    public struct Line: Sendable, Hashable {
        public var start: CGPoint
        public var end: CGPoint
        public init(_ start: CGPoint, _ end: CGPoint) {
            self.start = start
            self.end = end
        }
    }

    public struct Solution: Sendable, Equatable {
        public var keystone: EditRecipe.Keystone
        /// The straighten angle, degrees, clockwise positive (the recipe's).
        public var angle: Double
    }

    /// - Parameters:
    ///   - lines: guides; each is vertical or horizontal by its steeper axis.
    ///   - frame: the oriented frame in pixels, to measure angles in pixels
    ///     rather than in stretched normalised units.
    ///   - aspect: kept from the current keystone.
    /// - Returns: nil without a usable guide (all lines degenerate).
    public static func solve(_ lines: [Line], frame: CGSize, aspect: Double = 100) -> Solution? {
        let usable = lines.filter { length($0, frame) > 4 }
        let verticals = usable.filter { isVertical($0, frame) }
        let horizontals = usable.filter { !isVertical($0, frame) }
        guard !usable.isEmpty else { return nil }

        var keystone = EditRecipe.Keystone()
        keystone.aspect = aspect
        // Two guides of a kind fix that axis' keystone; one only says which
        // way is up. The axes interact a little, so alternate a few rounds.
        for _ in 0..<(verticals.count >= 2 && horizontals.count >= 2 ? 4 : 1) {
            if verticals.count >= 2 {
                keystone.vertical = search { value in
                    var k = keystone
                    k.vertical = value
                    return spread(verticals, keystone: k, frame: frame, vertical: true)
                }
            }
            if horizontals.count >= 2 {
                keystone.horizontal = search { value in
                    var k = keystone
                    k.horizontal = value
                    return spread(horizontals, keystone: k, frame: frame, vertical: false)
                }
            }
        }

        // Upright: the mean lean of the verticals after the keystone, or of
        // the horizontals when there are no verticals.
        let guides = verticals.isEmpty ? horizontals : verticals
        let leans = guides.map { pixelLean($0, keystone, frame, vertical: !verticals.isEmpty) }
        let mean = leans.reduce(0, +) / Double(leans.count)
        let angle = min(max(-mean * 180 / .pi, -45), 45)
        return Solution(keystone: keystone, angle: (angle * 100).rounded() / 100)
    }

    // MARK: - Pieces

    static func isVertical(_ line: Line, _ frame: CGSize) -> Bool {
        let d = delta(line, frame)
        return abs(d.dy) >= abs(d.dx)
    }

    static func length(_ line: Line, _ frame: CGSize) -> Double {
        let d = delta(line, frame)
        return hypot(d.dx, d.dy)
    }

    /// In pixels, y down.
    static func delta(_ line: Line, _ frame: CGSize) -> CGVector {
        CGVector(dx: (line.end.x - line.start.x) * frame.width, dy: (line.end.y - line.start.y) * frame.height)
    }

    static func mapped(_ line: Line, _ keystone: EditRecipe.Keystone, _ frame: CGSize) -> Line {
        Line(GeometryMath.keystoneMap(line.start, keystone: keystone),
             GeometryMath.keystoneMap(line.end, keystone: keystone))
    }

    /// How far a line leans from upright (vertical) or level (horizontal),
    /// radians, in screen terms (y down): positive when a vertical's bottom
    /// is right of its top, or a horizontal's right end is lower. Rotating
    /// the picture anticlockwise by this much rights it.
    static func lean(_ line: Line, vertical: Bool) -> Double {
        var d = CGVector(dx: line.end.x - line.start.x, dy: line.end.y - line.start.y)
        if vertical {
            if d.dy < 0 { d = CGVector(dx: -d.dx, dy: -d.dy) }
            return atan2(d.dx, d.dy)
        }
        if d.dx < 0 { d = CGVector(dx: -d.dx, dy: -d.dy) }
        return atan2(d.dy, d.dx)
    }

    /// How far from parallel the guides are after `keystone`: the range of
    /// their leans, in pixel space.
    static func spread(_ lines: [Line], keystone: EditRecipe.Keystone, frame: CGSize, vertical: Bool) -> Double {
        let leans = lines.map { pixelLean($0, keystone, frame, vertical: vertical) }
        return (leans.max() ?? 0) - (leans.min() ?? 0)
    }

    /// A guide's lean after `keystone`, measured in pixels: normalised units
    /// are stretched whenever the frame is not square.
    static func pixelLean(_ line: Line, _ keystone: EditRecipe.Keystone, _ frame: CGSize, vertical: Bool) -> Double {
        let m = mapped(line, keystone, frame)
        let pixels = Line(CGPoint(x: m.start.x * frame.width, y: m.start.y * frame.height),
                          CGPoint(x: m.end.x * frame.width, y: m.end.y * frame.height))
        return lean(pixels, vertical: vertical)
    }

    /// The value in −100…100 minimising `cost`: a coarse sweep, then a
    /// golden-section refinement around the best step.
    static func search(_ cost: (Double) -> Double) -> Double {
        var best = 0.0, bestCost = cost(0)
        for step in stride(from: -100.0, through: 100.0, by: 2) {
            let c = cost(step)
            if c < bestCost { best = step; bestCost = c }
        }
        var lo = max(best - 2, -100), hi = min(best + 2, 100)
        let ratio = (sqrt(5) - 1) / 2
        for _ in 0..<30 {
            let a = hi - ratio * (hi - lo), b = lo + ratio * (hi - lo)
            if cost(a) < cost(b) { hi = b } else { lo = a }
        }
        let value = (lo + hi) / 2
        return abs(value) < 0.05 ? 0 : (value * 10).rounded() / 10
    }
}
