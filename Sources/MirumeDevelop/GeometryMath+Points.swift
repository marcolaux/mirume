import CoreGraphics
import Foundation
import MirumeCore

// Points through the geometry, for on-canvas tools whose coordinates live
// before it: mask points (docs/DEVELOP.md, Phase 5) are normalised in the
// source's oriented frame before any recipe geometry, so neither quarter
// turns, flips, keystone, straighten nor crop moves them.
//
// Both spaces are normalised with the origin top-left. "Output" is the
// developed picture as shown: what the viewer's document is (flip y for its
// bottom-left points).

extension GeometryMath {
    /// A point of the source's oriented frame → where it lands in the output.
    /// Nil when the output crops it away (still returned when `clamp` is false).
    public static func outputPoint(_ p: NormalizedPoint, geometry: EditRecipe.Geometry?,
                                   keystone: EditRecipe.Keystone?, frame: CGSize) -> NormalizedPoint {
        let g = geometry ?? .init()
        var q = orient(p, g)
        if let keystone, !keystone.isIdentity {
            let k = keystoneMap(CGPoint(x: q.x, y: q.y), keystone: keystone)
            q = NormalizedPoint(x: k.x, y: k.y)
        }
        let size = turned(frame, g)
        let crop = cropRect(g, size: size)
        // Straighten: clockwise on screen (y down) about the oriented frame's centre.
        let c = CGPoint(x: size.width / 2, y: size.height / 2)
        let px = CGPoint(x: q.x * size.width - c.x, y: q.y * size.height - c.y)
        let t = g.angle * .pi / 180
        let r = CGPoint(x: px.x * cos(t) - px.y * sin(t) + c.x, y: px.x * sin(t) + px.y * cos(t) + c.y)
        return NormalizedPoint(x: (r.x / size.width - crop.x) / crop.width,
                               y: (r.y / size.height - crop.y) / crop.height)
    }

    /// The inverse: a point of the output → the source's oriented frame.
    public static func sourcePoint(_ p: NormalizedPoint, geometry: EditRecipe.Geometry?,
                                   keystone: EditRecipe.Keystone?, frame: CGSize) -> NormalizedPoint {
        let g = geometry ?? .init()
        let size = turned(frame, g)
        let crop = cropRect(g, size: size)
        let r = CGPoint(x: (p.x * crop.width + crop.x) * size.width, y: (p.y * crop.height + crop.y) * size.height)
        let c = CGPoint(x: size.width / 2, y: size.height / 2)
        let t = -g.angle * .pi / 180
        let d = CGPoint(x: r.x - c.x, y: r.y - c.y)
        var q = NormalizedPoint(x: (d.x * cos(t) - d.y * sin(t) + c.x) / size.width,
                                y: (d.x * sin(t) + d.y * cos(t) + c.y) / size.height)
        if let keystone, !keystone.isIdentity {
            let k = keystoneUnmap(CGPoint(x: q.x, y: q.y), keystone: keystone)
            q = NormalizedPoint(x: k.x, y: k.y)
        }
        return unorient(q, g)
    }

    /// Flips, then clockwise quarter turns, as `orientation` does to the image.
    static func orient(_ p: NormalizedPoint, _ g: EditRecipe.Geometry) -> NormalizedPoint {
        var q = p
        if g.flipHorizontal { q.x = 1 - q.x }
        if g.flipVertical { q.y = 1 - q.y }
        for _ in 0..<(((g.quarterTurns % 4) + 4) % 4) { q = NormalizedPoint(x: 1 - q.y, y: q.x) }
        return q
    }

    static func unorient(_ p: NormalizedPoint, _ g: EditRecipe.Geometry) -> NormalizedPoint {
        var q = p
        for _ in 0..<(((g.quarterTurns % 4) + 4) % 4) { q = NormalizedPoint(x: q.y, y: 1 - q.x) }
        if g.flipVertical { q.y = 1 - q.y }
        if g.flipHorizontal { q.x = 1 - q.x }
        return q
    }

    static func turned(_ frame: CGSize, _ g: EditRecipe.Geometry) -> CGSize {
        g.quarterTurns % 2 == 1 ? CGSize(width: frame.height, height: frame.width) : frame
    }

    /// The crop in effect, as `apply` cuts it.
    static func cropRect(_ g: EditRecipe.Geometry, size: CGSize) -> NormalizedRect {
        effectiveCrop(g, size: size)
    }
}
