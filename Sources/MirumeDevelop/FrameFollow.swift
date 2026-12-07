import CoreGraphics

/// Where the scroll view is looking, in its document's coordinates. The
/// document is the developed picture at scale 1, one point per pixel.
public struct CanvasViewport: Sendable, Equatable {
    /// The clip view's bounds origin, in document points. Negative when a
    /// picture smaller than the window is centred in it.
    public var origin: CGPoint
    public var magnification: CGFloat
    public var backingScale: CGFloat
    /// The drawable, in device pixels.
    public var drawableSize: CGSize
    /// The document's size in points when this was taken. A frame is only
    /// meaningful against the document it was drawn for: when the document is
    /// resized (a RAW whose metadata has no pixel size is first laid out at its
    /// tile's size, then at the real one), a frame drawn for the old size is
    /// not the picture and `FrameFollow` cannot make it one.
    public var document: CGSize

    public init(origin: CGPoint, magnification: CGFloat, backingScale: CGFloat,
                drawableSize: CGSize, document: CGSize) {
        self.origin = origin
        self.magnification = magnification
        self.backingScale = backingScale
        self.drawableSize = drawableSize
        self.document = document
    }
}

/// Keeps the last presented frame looking right where it is until the next
/// one lands: the transform that takes a frame drawn for one viewport to
/// where the current viewport shows that same picture.
///
/// Two mappings stand between the frame's pixels and the screen, and the
/// transform has to be their exact inverse-and-forward composite:
///
/// 1. Core Animation stretches the layer's contents — the last presented
///    drawable — to the layer's *current* bounds (`contentsGravity` .resize).
///    In the steady state the drawable was drawn for exactly those bounds, so
///    this is 1:1. Between a window resize and the frame that catches up, it
///    is not: the stale frame is stretched by how much the resize has moved
///    on since it was drawn. Until 2026-10-13 the transform ignored this, and
///    a horizontal drag showed the stale frame ≈5% wider than the picture it
///    covers — the live-resize double image, one developed copy drawn at the
///    picture's true aspect over a stale copy distorted the other way.
/// 2. The transform itself, applied about the layer's anchor (its centre),
///    so the centre is folded into the translation.
///
/// What the composite must achieve, for any document point `p`: the pixel
/// the frame drew `p` at — `(p − then.origin) × then.magnification` in layer
/// points, wherever the stretch then left it — must sit on screen where the
/// current viewport shows `p`: `(p − now.origin) × now.magnification`.
public enum FrameFollow {
    public static func transform(drawnFor then: CanvasViewport,
                                 to now: CanvasViewport,
                                 canvasBounds: CGSize) -> CGAffineTransform {
        let s = now.magnification / then.magnification
        let tx = (then.origin.x - now.origin.x) * now.magnification
        let ty = (then.origin.y - now.origin.y) * now.magnification
        // How much the stale drawable is stretched to the canvas view's
        // bounds, in points per drawn point. The contents' natural size is
        // the drawable over the *current* contents scale.
        let stretchX = canvasBounds.width * now.backingScale / then.drawableSize.width
        let stretchY = canvasBounds.height * now.backingScale / then.drawableSize.height
        let sx = s / stretchX, sy = s / stretchY
        let c = CGPoint(x: canvasBounds.width / 2, y: canvasBounds.height / 2)
        return CGAffineTransform(a: sx, b: 0, c: 0, d: sy,
                                 tx: tx + sx * c.x - c.x, ty: ty + sy * c.y - c.y)
    }
}