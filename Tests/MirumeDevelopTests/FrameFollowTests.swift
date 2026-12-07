import CoreGraphics
import Testing
@testable import MirumeDevelop

/// `FrameFollow.transform` — the transform that keeps the last presented
/// frame looking right until the next one lands. Tested through what
/// actually stands between the frame's pixels and the screen: Core
/// Animation stretches the layer's stale contents to the canvas view's
/// current bounds (contentsGravity .resize), then applies the transform
/// about the layer's centre, with the layer positioned at that centre
/// (`DevelopCanvasView.layout`).
@Suite("Frame follow")
struct FrameFollowTests {
    /// Where a document point lands on screen, drawn for `then` and shown
    /// against `now` — the whole pipeline, so the test asserts the composed
    /// result, not the matrix in isolation.
    private func screen(_ p: CGPoint, drawnFor then: CanvasViewport, to now: CanvasViewport,
                        canvasBounds: CGSize, transform: CGAffineTransform) -> CGPoint {
        // The pixel the frame drew p at, in layer points.
        let u = CGPoint(x: (p.x - then.origin.x) * then.magnification,
                        y: (p.y - then.origin.y) * then.magnification)
        // Core Animation's stretch of those contents to the current bounds.
        let stretch = CGPoint(x: canvasBounds.width * now.backingScale / then.drawableSize.width,
                              y: canvasBounds.height * now.backingScale / then.drawableSize.height)
        let x = CGPoint(x: u.x * stretch.x, y: u.y * stretch.y)
        // The transform, about the layer's centre, where the layer sits.
        let c = CGPoint(x: canvasBounds.width / 2, y: canvasBounds.height / 2)
        return CGPoint(
            x: c.x + transform.a * (x.x - c.x) + transform.c * (x.y - c.y) + transform.tx,
            y: c.y + transform.b * (x.x - c.x) + transform.d * (x.y - c.y) + transform.ty)
    }

    /// The viewport a clip of `clip` points holds, fitted to and centred on a
    /// document of `document`, at the given backing scale — the state
    /// MediaScrollView's fit leaves behind.
    private func viewport(clip: CGSize, document: CGSize, backing: CGFloat) -> CanvasViewport {
        let mag = min(clip.width / document.width, clip.height / document.height)
        let visible = CGSize(width: clip.width / mag, height: clip.height / mag)
        return CanvasViewport(
            origin: CGPoint(x: (document.width - visible.width) / 2,
                            y: (document.height - visible.height) / 2),
            magnification: mag, backingScale: backing,
            drawableSize: CGSize(width: clip.width * backing, height: clip.height * backing),
            document: document)
    }

    private func expectPlaced(_ document: CGSize, then: CanvasViewport, now: CanvasViewport,
                              canvasBounds: CGSize, sourceLocation: SourceLocation = #_sourceLocation) {
        let transform = FrameFollow.transform(drawnFor: then, to: now, canvasBounds: canvasBounds)
        for p in [CGPoint(x: 0, y: 0), CGPoint(x: document.width, y: 0),
                  CGPoint(x: 0, y: document.height), CGPoint(x: document.width, y: document.height),
                  CGPoint(x: document.width / 2, y: document.height / 2)] {
            let got = screen(p, drawnFor: then, to: now, canvasBounds: canvasBounds, transform: transform)
            let want = CGPoint(x: (p.x - now.origin.x) * now.magnification,
                               y: (p.y - now.origin.y) * now.magnification)
            #expect(abs(got.x - want.x) < 1e-6 && abs(got.y - want.y) < 1e-6,
                    "point \(p): placed (\(got.x), \(got.y)), want (\(want.x), \(want.y))",
                    sourceLocation: sourceLocation)
        }
    }

    /// The steady state: the drawable was drawn for the viewport it is in, so
    /// nothing moves and the transform is the identity.
    @Test("A frame drawn for the current viewport is not moved")
    func steadyIsIdentity() {
        let then = viewport(clip: CGSize(width: 1705, height: 1136),
                            document: CGSize(width: 4024, height: 6048), backing: 2)
        let transform = FrameFollow.transform(drawnFor: then, to: then,
                                              canvasBounds: CGSize(width: 1705, height: 1136))
        #expect(transform == .identity)
    }

    /// Pan and zoom, the transform's original job: same bounds, the frame
    /// drawn for the old origin and magnification follows to the new ones.
    @Test("Pan and zoom re-place the frame exactly")
    func panAndZoom() {
        let document = CGSize(width: 4024, height: 6048)
        var then = viewport(clip: CGSize(width: 1705, height: 1136), document: document, backing: 2)
        then.magnification = 1  // zoomed to 100%, panned somewhere
        then.origin = CGPoint(x: 1000, y: 2000)
        var now = then
        now.origin = CGPoint(x: 1200, y: 1980)  // a pan
        expectPlaced(document, then: then, now: now, canvasBounds: CGSize(width: 1705, height: 1136))
        now.magnification = 1.5  // and a zoom on top of the pan
        expectPlaced(document, then: then, now: now, canvasBounds: CGSize(width: 1705, height: 1136))
    }

    /// The live-resize regression (2026-10-13): a horizontal drag between two
    /// presented frames. The picture's fit is height-bound, so the
    /// magnification does not move, but the stale drawable has been stretched
    /// to the wider canvas — by 1705/1622 = 1.051, which is what drew the
    /// developed copy 5% wider than the preview it was supposed to cover.
    /// The transform must undo the stretch: the placed picture's width is
    /// exactly the current fit's, aspect undistorted.
    @Test("A horizontal resize between frames places the stale frame exactly")
    func horizontalResizeUndoesTheStretch() {
        let document = CGSize(width: 4024, height: 6048)
        // The last presented frame: drawn for a viewer 83 pt narrower, at the
        // same height-bound fit (magnification unchanged by the width).
        let then = viewport(clip: CGSize(width: 1622, height: 1136), document: document, backing: 2)
        let now = viewport(clip: CGSize(width: 1705, height: 1136), document: document, backing: 2)
        #expect(now.magnification == then.magnification)
        expectPlaced(document, then: then, now: now, canvasBounds: CGSize(width: 1705, height: 1136))
    }

    /// A resize that moves the fit as well: a vertical shrink of a
    /// width-bound landscape changes both the magnification and the bounds,
    /// and the stale frame still lands exactly.
    @Test("A resize that refits places the stale frame exactly")
    func resizeWithRefit() {
        let document = CGSize(width: 6000, height: 4000)
        let then = viewport(clip: CGSize(width: 1705, height: 1136), document: document, backing: 2)
        let now = viewport(clip: CGSize(width: 1705, height: 1000), document: document, backing: 2)
        #expect(now.magnification != then.magnification)
        expectPlaced(document, then: then, now: now, canvasBounds: CGSize(width: 1705, height: 1000))
    }
}