import CoreGraphics
import Foundation

// The viewer's document while a slider drags.
//
// A straighten with no crop cuts the largest upright rectangle of the frame's
// shape, so every angle tick shrinks the output without changing its shape.
// Fed through to the viewer, each tick re-fit the zoom, changed the render
// scale and missed every cache: two develops per tick, the first thrown away
// (trace 2026-11-28, 40–200 ms a tick). During a drag the document holds its
// size instead and the canvas stretches the picture to fill it; the real size
// lands once, on release.
extension GeometryMath {
    /// Whether two sizes have the same shape, allowing for the whole-pixel
    /// rounding `outputSize` does.
    public static func sameShape(_ a: CGSize, _ b: CGSize, tolerance: Double = 0.005) -> Bool {
        let (aw, ah, bw, bh) = (Double(a.width), Double(a.height), Double(b.width), Double(b.height))
        guard aw > 0, ah > 0, bw > 0, bh > 0 else { return false }
        return abs(aw * bh - ah * bw) / (aw * bh) < tolerance
    }

    /// The document while a drag is in progress: the one already shown when
    /// the next only differs in size, else the next.
    public static func heldDocument(current: CGSize?, next: CGSize?) -> CGSize? {
        guard let current, let next, sameShape(current, next) else { return next }
        return current
    }

    /// The factor that stretches a picture `picture` points big to fill
    /// `document`, or 1 when it already does or the shapes differ (a picture
    /// of another shape is a document about to change, not one being held).
    public static func fillFactor(picture: CGSize, document: CGSize) -> Double {
        guard sameShape(picture, document) else { return 1 }
        let factor = min(Double(document.width) / Double(picture.width),
                         Double(document.height) / Double(picture.height))
        return abs(factor - 1) < 1e-4 ? 1 : factor
    }
}
