import AVFoundation
import AppKit
import MirumeDevelop
import SwiftUI

/// The zoomable, pannable surface the viewer draws media on.
///
/// `NSScrollView` with `allowsMagnification`, for the reason PLAN.md gives for
/// the canvas: pinch, momentum scrolling and rubber-band all come for free, and
/// all three are what make a zoom feel native rather than approximated. The
/// SwiftUI alternative is `scaleEffect` plus `offset` plus a reimplementation of
/// each of them.
///
/// The still and the player layer live in the **same document view**, so a clip
/// zooms and pans exactly like the poster frame beneath it. Two transforms kept
/// in step by hand would agree right up until they didn't, and the failure looks
/// like the video sliding out from under its own preview.
///
/// Arrow keys are deliberately not touched here. `←`/`→` mean previous/next
/// media at every zoom level (PLAN.md's key map); panning is trackpad scroll and
/// click-drag.
struct ZoomableMediaView: NSViewRepresentable {
    /// The still, or the clip's poster frame — always drawn, so there is never
    /// a blank frame while the video decodes its first.
    let image: CGImage?
    let player: AVPlayer
    let showsVideo: Bool
    /// The media's own pixel size, which is what "100%" is a percentage of.
    /// Falls back to the image's when metadata has not arrived.
    let naturalSize: CGSize?
    /// True when `naturalSize` is the develop document's size — already
    /// oriented, and legitimately reshaped by the edit (a crop reframes it,
    /// split compare doubles it), so the preview's shape is never evidence
    /// against it. False for plain metadata, which a quarter-turned decode
    /// can contradict. See `DocumentSizing.resolve`.
    var naturalSizeIsAuthoritative: Bool = false
    let zoom: ViewerModel.Zoom
    /// Bumped on every explicit zoom request, so pressing `Z` twice still
    /// re-applies even though the enum value is unchanged.
    let zoomToken: Int
    /// Changes when the viewer moves to another item, which resets to fit.
    let itemToken: Int
    /// Double-click and trackpad smart-zoom, reported so the model stays the one
    /// place that knows which mode we are in.
    let onToggleZoom: () -> Void
    /// A plain click on the picture, anywhere. Pausing a clip by clicking it is
    /// what every player does, and the transport pill is hover-only chrome —
    /// so without this the only way to pause with the mouse is to summon a
    /// control and aim at it.
    let onClick: () -> Void
    /// True once the picture is drawn at or past 100%, however the user got
    /// there. The loupe tier stops being enough up there and the full-
    /// resolution render has to land, and it is never started speculatively.
    let onMagnifiedChanged: (Bool) -> Void
    /// The mouse did something. Lets the viewer put the pointer back and
    /// re-arm its auto-hide, which a scroll or a pinch would otherwise miss —
    /// neither is a mouse *move*, so nothing else notices them.
    let onPointerActivity: () -> Void
    /// A wheel detent, `+1` forward. The wheel steps through the media rather
    /// than scrolling a picture that has nowhere to scroll.
    let onStep: (Int) -> Void
    /// The window's live develop canvas. It draws over the picture once the
    /// current frame's edit has rendered, and the document takes its size.
    var develop: DevelopCanvasController? = nil
    /// The model whose on-canvas tools (crop frame, eyedropper) the viewer hosts.
    var overlayModel: DevelopModel? = nil
    /// Receives where the viewer is looking, for the Navigator.
    var viewport: ViewportModel? = nil
    /// Brush, Show Mask and the active mask component, for the mask overlay.
    var layerState: LayerEditState? = nil
    /// Compare (Y) is on, so the canvas owns the picture and the preview must
    /// get out of its way. In split the document is doubled and this layer
    /// would aspect-fit the *whole* doubled document — centred exactly on
    /// the split line, straddling it wherever the canvas has not drawn yet
    /// (the first frame while the snapshot bakes, a stale follow frame). The
    /// blank it leaves behind is the honest state: only the canvas knows
    /// what compare looks like.
    var hidesPreviewForCompare: Bool = false

    func makeNSView(context: Context) -> MediaScrollView {
        let view = MediaScrollView()
        view.onToggleZoom = onToggleZoom
        view.onClick = onClick
        view.onMagnifiedChanged = onMagnifiedChanged
        view.onPointerActivity = onPointerActivity
        view.onStep = onStep
        return view
    }

    func updateNSView(_ view: MediaScrollView, context: Context) {
        view.onToggleZoom = onToggleZoom
        view.onClick = onClick
        view.onMagnifiedChanged = onMagnifiedChanged
        view.onPointerActivity = onPointerActivity
        view.onStep = onStep
        view.hidesPreviewForCompare = hidesPreviewForCompare
        if let develop { develop.attach(view) }
        if view.overlay.model !== overlayModel { view.overlay.model = overlayModel }
        if view.viewport !== viewport { view.viewport = viewport }
        if view.maskOverlay.model !== overlayModel { view.maskOverlay.model = overlayModel }
        if view.maskOverlay.state !== layerState { view.maskOverlay.state = layerState }
        if view.maskPreview.model !== overlayModel { view.maskPreview.model = overlayModel }
        if view.maskPreview.state !== layerState { view.maskPreview.state = layerState }
        if view.layerSliders.model !== overlayModel { view.layerSliders.model = overlayModel }
        if view.layerSliders.state !== layerState { view.layerSliders.state = layerState }
        if view.compareOverlay.model !== overlayModel { view.compareOverlay.model = overlayModel }
        view.update(
            image: image,
            player: player,
            showsVideo: showsVideo,
            naturalSize: naturalSize,
            naturalSizeIsAuthoritative: naturalSizeIsAuthoritative,
            zoom: zoom,
            zoomToken: zoomToken,
            itemToken: itemToken
        )
    }

    static func dismantleNSView(_ view: MediaScrollView, coordinator: ()) {
        view.stopZoomAnimation()
        view.viewport = nil
        view.detachPlayer()
    }
}

/// Keeps content centred when it is smaller than the viewport.
///
/// Without this an image zoomed out below the window sits in the top-left
/// corner, which is the classic giveaway of a scroll view being used as a
/// zoomer. PLAN.md names the same override for the canvas.
private final class CenteringClipView: NSClipView {
    override func constrainBoundsRect(_ proposedBounds: NSRect) -> NSRect {
        var rect = super.constrainBoundsRect(proposedBounds)
        guard let document = documentView else { return rect }
        if rect.width > document.frame.width {
            rect.origin.x = (document.frame.width - rect.width) / 2
        }
        if rect.height > document.frame.height {
            rect.origin.y = (document.frame.height - rect.height) / 2
        }
        return rect
    }
}

/// The document: one still layer with the player layer directly above it, both
/// filling the media's natural size.
private final class MediaContentView: NSView {
    let imageLayer = CALayer()
    let playerLayer = AVPlayerLayer()
    /// The live-resize still (see `DevelopCanvasController`): the last
    /// frame's pixels, blitted out of the canvas's drawable by the render
    /// queue and re-presented here in a second metal layer, placed only
    /// by AppKit in the same transaction as the window's geometry.
    let liveStillLayer = CAMetalLayer()
    var onToggleZoom: (() -> Void)?
    var onClick: (() -> Void)?

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        layer?.backgroundColor = .clear
        // `.nearest` above 100% is deliberate: someone checking critical focus
        // wants to see the pixels, not a smoothed guess at them. Below 100% the
        // default minification filter keeps downscaling clean.
        imageLayer.magnificationFilter = .nearest
        // `.resizeAspect`, never `.resize`. When the document and the picture
        // agree — which is now the normal case — the two are identical; when
        // they disagree, this letterboxes and `.resize` *stretches*, and a
        // silently stretched frame is the worst possible failure in a tool
        // people use to judge images.
        imageLayer.contentsGravity = .resizeAspect
        playerLayer.videoGravity = .resizeAspect
        playerLayer.backgroundColor = .clear
        layer?.addSublayer(imageLayer)
        layer?.addSublayer(playerLayer)
        // The live-resize still is the canvas's own display route, again:
        // a second metal layer with the same device, pixel format,
        // colourspace and EDR flag as `DevelopCanvasView.metalLayer`, so
        // the last frame's pixels are presented to the compositor exactly
        // as the canvas presents them. A plain CALayer over the blitted
        // IOSurface was tried instead (6f73077) and the still came up
        // tone-shifted — a picture that read as unedited, animating in
        // from the bottom-left; no headless harness could settle whether
        // the surface's colourspace tag or the dynamic-range property was
        // at fault, and a second CAMetalLayer settles nothing: it shows
        // the same pixels through the same route, by construction.
        liveStillLayer.device = DevelopRenderWorker.device
        liveStillLayer.pixelFormat = .rgba16Float
        liveStillLayer.colorspace = CGColorSpace(name: CGColorSpace.extendedLinearDisplayP3)
        liveStillLayer.wantsExtendedDynamicRangeContent = true
        // The drag's first act is a blit into the still's drawable; a
        // framebuffer-only texture refuses blit writes.
        liveStillLayer.framebufferOnly = false
        liveStillLayer.isOpaque = false
        liveStillLayer.backgroundColor = .clear
        // One present per drag, nothing held: two drawables is the whole
        // pool this layer ever needs.
        liveStillLayer.maximumDrawableCount = 2
        // The present rides the same CATransaction as the frame and unhide
        // the drag's first turn writes (the canvas's own contract, line for
        // line): pixels, placement and visibility land in one commit, so
        // the still never shows a refresh at its old geometry.
        liveStillLayer.presentsWithTransaction = true
        // The drag-start frame write and unhide land inside the caller's
        // disabled-actions transaction; these null the implicit actions
        // for any write that ever happens outside one — the still once
        // grew in from the bottom-left corner exactly this way (6f73077:
        // the layer's model frame was still .zero at its first show).
        liveStillLayer.actions = ["contents": NSNull(), "bounds": NSNull(),
                                  "position": NSNull(), "hidden": NSNull()]
        // The same placement contract as the preview beside it: document
        // space, aspect-fit. Linear magnification keeps enlarging smooth
        // during a live resize; at rest the canvas uses nearest above 100%.
        liveStillLayer.contentsGravity = .resizeAspect
        liveStillLayer.magnificationFilter = .linear
        liveStillLayer.isHidden = true
        layer?.addSublayer(liveStillLayer)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    override func layout() {
        super.layout()
        // No implicit animation: these move on every scroll frame, and a
        // quarter-second fade on each one is the whole budget. The still
        // layer is absent: layout must not touch its frame — it is the
        // rectangle the drag started with, and a layout here would stomp it.
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        imageLayer.frame = bounds
        playerLayer.frame = bounds
        CATransaction.commit()
    }

    /// Where a drag started, in window points, and where the clip view was.
    private var dragOrigin: (mouse: NSPoint, bounds: NSPoint)?

    /// Set once a press has travelled far enough to be a pan rather than a
    /// click, so letting go does not also toggle playback.
    private var didDrag = false
    /// Whether the preceding first click actually fired `onClick?()` (false if
    /// click 1 dragged past the slop threshold), so click 2 only undoes a real
    /// playback toggle.
    private var firstClickFired = false

    override func mouseDown(with event: NSEvent) {
        if event.clickCount == 2 {
            // The first click of a double already fired on its own mouse-up
            // (unless it dragged), so undo it before zooming. The alternative
            // is holding every click for the double-click interval, which puts
            // half a second of latency on the most common action there is.
            if firstClickFired {
                firstClickFired = false
                onClick?()
            }
            onToggleZoom?()
            return
        }
        didDrag = false
        firstClickFired = false
        guard let clip = enclosingScrollView?.contentView else { return }
        dragOrigin = (event.locationInWindow, clip.bounds.origin)
    }

    private var canPan: Bool { (enclosingScrollView as? MediaScrollView)?.canPan ?? false }

    /// Click-drag pans, the way every image viewer's does. The scroll view
    /// gives trackpad panning for free and mouse panning not at all.
    override func mouseDragged(with event: NSEvent) {
        guard let origin = dragOrigin, let scrollView = enclosingScrollView else { return }
        // A few pixels of slop, so a click that trembles is still a click.
        if abs(event.locationInWindow.x - origin.mouse.x) > 3
            || abs(event.locationInWindow.y - origin.mouse.y) > 3 {
            didDrag = true
        }
        // A fitted frame has nothing outside the window to bring into it, so
        // dragging it only slides it off the centre it was just fitted to and
        // rubber-bands it back on release — motion that undoes itself, over the
        // one thing the user is trying to look at. `didDrag` is still set
        // above, deliberately: the gesture was a drag even though it moved
        // nothing, and letting go of it must not toggle playback.
        guard canPan else { return }
        let clip = scrollView.contentView
        // Window points to document points: the document is drawn magnified.
        let scale = max(scrollView.magnification, 0.0001)
        let dx = (event.locationInWindow.x - origin.mouse.x) / scale
        let dy = (event.locationInWindow.y - origin.mouse.y) / scale
        clip.scroll(to: NSPoint(x: origin.bounds.x - dx, y: origin.bounds.y - dy))
        scrollView.reflectScrolledClipView(clip)
    }

    override func mouseUp(with event: NSEvent) {
        dragOrigin = nil
        guard event.clickCount == 1, !didDrag else { return }
        firstClickFired = true
        onClick?()
    }

    /// Trackpad double-tap. Toggling fit ↔ 100% is what a photo viewer means by
    /// it; the system default would magnify by an arbitrary factor.
    override func smartMagnify(with event: NSEvent) {
        onToggleZoom?()
    }
}

final class MediaScrollView: NSScrollView {
    var onToggleZoom: (() -> Void)? {
        didSet { content.onToggleZoom = onToggleZoom }
    }
    var onClick: (() -> Void)? {
        didSet { content.onClick = onClick }
    }
    /// Compare is on: the still preview hides so it cannot straddle the
    /// canvas's split boundary (see `ZoomableMediaView.hidesPreviewForCompare`).
    var hidesPreviewForCompare = false {
        didSet {
            guard hidesPreviewForCompare != oldValue else { return }
            content.imageLayer.isHidden = hidesPreviewForCompare || canvasHasFrame
        }
    }
    /// The develop canvas has drawn the *current* item — the preview
    /// underneath has done its job, which was only ever "not a blank frame
    /// before the canvas has something", and hides for good: through live
    /// resizes, pans and zooms, until the item changes or the canvas is torn
    /// down (both of which reset it, in `DevelopCanvasController.updateVisibility`).
    ///
    /// One picture by construction. Two layers that can each show the
    /// photograph are two chances to disagree about its aspect, and during a
    /// live resize they took both: the preview at the new geometry, the
    /// canvas's stale frame at the old one — the "double image" a stretch
    /// made worse. The canvas's own stale frame remains the only thing on
    /// screen between resize ticks, placed by `FrameFollow.transform`.
    var canvasHasFrame = false {
        didSet {
            guard canvasHasFrame != oldValue else { return }
            content.imageLayer.isHidden = hidesPreviewForCompare || canvasHasFrame
        }
    }
    var onMagnifiedChanged: ((Bool) -> Void)?
    var onPointerActivity: (() -> Void)?
    /// One step through the media, `+1` forward.
    var onStep: ((Int) -> Void)?
    private var reportedMagnified = false
    /// Wheel travel banked towards the next step, and when it last moved.
    private var wheelTravel: CGFloat = 0
    private var lastWheelTime: TimeInterval = 0
    /// A line, which is what one detent of a wheel reports.
    private static let wheelDetent: CGFloat = 1

    /// Whether the picture overflows the window — the only case in which
    /// scrolling or dragging has anything to bring into view.
    ///
    /// A point of slack, because a frame fitted to the window lands on sizes
    /// that agree to within a rounding error rather than exactly. Compared
    /// exactly, that error is "something to scroll": the picture slides a
    /// couple of points under a two-finger scroll and springs back, which is
    /// the whole of the bug — an image at full height that moves when it has
    /// nowhere to go.
    var canPan: Bool {
        let visible = contentView.bounds.size
        let document = documentView?.frame.size ?? .zero
        return document.width - visible.width > 1 || document.height - visible.height > 1
    }
    /// Long enough that one turn of the wheel stays one gesture, short enough
    /// that a fresh turn starts from nothing.
    private static let wheelIdleReset: TimeInterval = 0.4

    private let content = MediaContentView(frame: .zero)
    /// The develop canvas, over the clip view and never inside the document:
    /// its texture is the window's size, not the picture's. Hidden until a
    /// develop controller has drawn into it.
    let canvas = DevelopCanvasView(frame: .zero)
    /// The crop frame and eyedropper, above the canvas; transparent to the
    /// mouse unless a tool is active.
    let overlay = DevelopOverlayView(frame: .zero)
    /// The active layer's mask, above the other overlay.
    let maskOverlay = DevelopMaskOverlayView(frame: .zero)
    /// The engine's mask in red, beneath the handles.
    let maskPreview = DevelopMaskPreviewView(frame: .zero)
    /// The active layer's sliders, beside its selection, above the mask.
    let layerSliders = LayerSliderStackView(frame: .zero)
    /// Compare chrome — the wipe's divider, split's separator and its
    /// Before/After labels — above everything else here.
    let compareOverlay = DevelopCompareOverlayView(frame: .zero)
    /// Told about every change of what is visible, so the canvas follows a
    /// pinch or a pan frame by frame.
    weak var canvasController: DevelopCanvasController?

    /// The window's edge is starting a hand resize. This arrives before the
    /// first tick changes any geometry, which is why the still exists: the
    /// last frame's pixels go up in the same runloop turn, before there is a
    /// frame whose placement could disagree (see
    /// `DevelopCanvasController.liveResizeStarted`).
    override func viewWillStartLiveResize() {
        super.viewWillStartLiveResize()
        canvasController?.liveResizeStarted()
    }

    /// The still layer's next drawable, sized for the pixels it is about to
    /// be given — the blit that fills it happens on the caller's side (see
    /// `DevelopCanvasController.liveResizeStarted`).
    func takeLiveStillDrawable(size: CGSize) -> CAMetalDrawable? {
        content.liveStillLayer.drawableSize = size
        return content.liveStillLayer.nextDrawable()
    }

    /// The still takes the screen: the last frame's pixels, in a document-
    /// space layer AppKit places with the same magnification as everything
    /// else — at `documentFrame`, the visible rectangle those pixels were
    /// drawn for. The caller's transaction is the one the pixels' present
    /// landed in, so the still appears placed and pixelled in a single
    /// commit. The canvas hides in the same commit — one picture by
    /// construction, the preview's rule (0fba6b8).
    func showLiveStill(documentFrame: CGRect) {
        content.liveStillLayer.frame = documentFrame
        content.liveStillLayer.isHidden = false
        canvas.isHidden = true
    }

    /// The drag is over and a frame at the true scale has presented: the
    /// still leaves. The presented drawable stays where it is until the
    /// next drag presents over it.
    func hideLiveStill() {
        content.liveStillLayer.isHidden = true
    }

    /// The edge has settled: the canvas's resize pin comes off and one
    /// full-quality frame is asked for. NSView sends this to views whose
    /// frame changed during the drag — this scroll view's does, with the
    /// window's. The last live tick can land after the final layout, so
    /// the request this triggers is what guarantees the sharp frame, not
    /// the drag itself.
    override func viewDidEndLiveResize() {
        super.viewDidEndLiveResize()
        canvasController?.liveResizeEnded()
    }
    private var appliedZoomToken = -1
    private var appliedItemToken = -1
    /// The document's size, and `.zero` until something has said what it should
    /// be. **Not** a plausible default: seeding this with 1920×1080 meant any
    /// media that really was 1920×1080 compared equal to it, skipped the
    /// assignment below, and kept the document view's initial zero frame — a
    /// black viewer with the audio playing, for the most common video size
    /// there is.
    private var mediaSize: CGSize = .zero
    /// What the fallback becomes when nothing else has answered yet.
    private static let assumedSize = CGSize(width: 1920, height: 1080)

    override init(frame: NSRect) {
        super.init(frame: frame)
        contentView = CenteringClipView()
        documentView = content
        // No automatic insets. The viewer ignores the safe area, so in a
        // full-size-content window this scroll view runs under the titlebar,
        // and AppKit would set a top inset there. Nothing here is laid out
        // for one: the fit, the canvas viewport and every overlay measure the
        // whole clip view, and `CenteringClipView` centres without it — so an
        // inset could only show zoomed in, as `super.constrainBoundsRect`
        // letting the picture scroll past its own top edge by the titlebar's
        // height. Traces so far show the inset at zero (the visible rect at
        // fit is the whole document); this keeps it there whatever window
        // hosts the viewer.
        automaticallyAdjustsContentInsets = false
        contentInsets = NSEdgeInsets()
        hasVerticalScroller = false
        hasHorizontalScroller = false
        drawsBackground = false
        // The whole point.
        allowsMagnification = true
        maxMagnification = 16
        minMagnification = 0.02
        // No rubber-band, in either axis. Elasticity is for a document with an
        // end you want to feel; this is a photograph, and letting it slide off
        // its own centre and spring back is the bug the drag fix names — the
        // frame is fitted, there is nothing past the edge, and the only thing
        // the bounce can show is background.
        verticalScrollElasticity = .none
        horizontalScrollElasticity = .none
        postsBoundsChangedNotifications = false
        canvas.isHidden = true
        addSubview(canvas)
        addSubview(overlay)
        addSubview(maskPreview)
        addSubview(maskOverlay)
        addSubview(layerSliders)
        addSubview(compareOverlay)
        // A slider drag on the picture is judged on the picture: the mask's
        // handles and its red step back while it lasts.
        layerSliders.onDragChanged = { [weak maskOverlay, weak maskPreview] dragging in
            maskOverlay?.animator().alphaValue = dragging ? 0 : 1
            maskPreview?.animator().alphaValue = dragging ? 0 : 1
        }
        maskPreview.onShow = { [weak maskOverlay] layer in maskOverlay?.maskShown(layer) }
        overlay.onCroppingChanged = { [weak self] cropping in self?.setCropping(cropping) }
    }

    // MARK: - Room for the crop frame

    /// True while the crop tool is up: the fit leaves a margin on every side.
    private var isCropping = false

    /// A handle's reach: half its square plus the hit slop around it.
    private static let handleReach: CGFloat = 4 + 7
    /// Matches the viewer's edge-peek band, so a handle's grab zone ends where
    /// the filmstrip and inspector bands begin and never overlaps them.
    private static let peekBand: CGFloat = 24
    /// Measured against nothing: a plausible titlebar height for when the window
    /// reports none, so the top margin still clears the drag region.
    private static let assumedTitlebar: CGFloat = 28
    /// The window's own resize grab reaches a few points inside its edge.
    private static let resizeSlop: CGFloat = 6

    /// How far the fitted picture stays from each edge while cropping.
    ///
    /// The frame starts on the picture's edge, so its handles sit exactly where
    /// the window edge, the titlebar's drag region and the viewer's edge peeks
    /// are — and a press there moved or resized the window, or opened the
    /// filmstrip, instead of the crop. Capture One and Lightroom inset the
    /// picture for the same reason. One value for top and bottom keeps the
    /// picture centred; it is sized for the titlebar, the taller of the two.
    private var fitInset: CGSize {
        guard isCropping else { return .zero }
        let side = max(Self.handleReach + Self.peekBand, Self.handleReach + Self.resizeSlop)
        var titlebar = Self.assumedTitlebar
        if let window {
            titlebar = max(titlebar, window.frame.height - window.contentLayoutRect.height)
        }
        let vertical = max(side, titlebar + Self.handleReach + Self.resizeSlop)
        return CGSize(width: side, height: vertical)
    }

    private func setCropping(_ cropping: Bool) {
        guard cropping != isCropping else { return }
        // Whether the picture was fitted *before* the margin changes the fit.
        let wasFitted = abs(magnification - lastFitMagnification) < 0.001
        isCropping = cropping
        if wasFitted, fitMagnification > 0 {
            animateMagnification(to: fitMagnification)
        } else {
            minMagnification = min(fitMagnification, 1, magnification)
        }
    }

    /// Where the clip view is looking, for the develop canvas. Nil before the
    /// view is in a window: there is no backing scale to render for.
    func canvasViewport() -> CanvasViewport? {
        guard let window, magnification > 0 else { return nil }
        let scale = window.backingScaleFactor
        let size = contentView.frame.size
        return CanvasViewport(
            origin: contentView.bounds.origin,
            magnification: magnification,
            backingScale: scale,
            drawableSize: CGSize(width: size.width * scale, height: size.height * scale),
            document: documentView?.frame.size ?? .zero
        )
    }

    /// Every scroll, pinch and programmatic zoom passes through here.
    override func reflectScrolledClipView(_ clipView: NSClipView) {
        super.reflectScrolledClipView(clipView)
        canvasController?.viewportChanged()
        overlay.viewportChanged()
        maskPreview.viewportChanged()
        maskOverlay.viewportChanged()
        layerSliders.viewportChanged()
        compareOverlay.viewportChanged()
        schedulePublish()
    }

    // MARK: - The Navigator

    /// Told where the viewer is looking. Set by `ZoomableMediaView`.
    weak var viewport: ViewportModel? {
        didSet {
            guard viewport !== oldValue else { return }
            oldValue?.detach(self)
            viewport?.attach(self)
            schedulePublish()
        }
    }
    private var publishPending = false

    /// At most once a run-loop turn, and never from inside layout, where
    /// changing an observed value would invalidate SwiftUI mid-update.
    private func schedulePublish() {
        guard viewport != nil, !publishPending else { return }
        publishPending = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.publishPending = false
            self.publishViewport()
        }
    }

    private func publishViewport() {
        guard let viewport, let document = documentView else { return }
        let size = document.bounds.size
        guard size.width > 0, size.height > 0 else { return }
        let seen = contentView.bounds.intersection(document.bounds)
        guard !seen.isNull else { return }
        let rect = CGRect(x: seen.minX / size.width, y: 1 - seen.maxY / size.height,
                          width: seen.width / size.width, height: seen.height / size.height)
        let scale = window?.backingScaleFactor ?? 2
        viewport.update(visible: rect, zoomPercent: Double(magnification * scale * 100))
    }

    /// Centres the view on a point of the picture, 0…1 from the top left.
    func scroll(toNormalizedCenter point: CGPoint) {
        guard let document = documentView else { return }
        let size = document.bounds.size
        let visible = contentView.bounds.size
        let wanted = NSRect(x: point.x * size.width - visible.width / 2,
                            y: (1 - point.y) * size.height - visible.height / 2,
                            width: visible.width, height: visible.height)
        contentView.scroll(to: contentView.constrainBoundsRect(wanted).origin)
        reflectScrolledClipView(contentView)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    // MARK: - Zooming by hand

    /// The wheel steps through the media; the trackpad keeps panning.
    ///
    /// A mouse wheel is discrete clicks and a folder of photographs is a
    /// discrete list, so one is the obvious control for the other — and a
    /// photograph fitted to the window has nothing to scroll, which is what
    /// the wheel would otherwise be doing with a frame nobody has zoomed. The
    /// trackpad keeps two-finger panning: it is continuous, pinch is already
    /// its zoom, and taking the pan away would leave a magnified frame
    /// reachable only by dragging. Holding ⌘ zooms with either, which is the
    /// zoom the wheel used to be.
    override func scrollWheel(with event: NSEvent) {
        // Only for a wheel actually over the picture. The filmstrip is a
        // separate scroll view in the same window, and a wheel meant to run
        // along it must not step the media underneath as well — one gesture,
        // two things moving, is the reading nobody wants.
        guard bounds.contains(convert(event.locationInWindow, from: nil)) else { return }

        let precise = event.hasPreciseScrollingDeltas
        let zooms = event.modifierFlags.contains(.command)

        if !zooms, !precise {
            onPointerActivity?()
            stepWithWheel(event)
            return
        }
        guard zooms || !precise else {
            // Two-finger panning, but only when there is something to pan.
            guard canPan else { return }
            super.scrollWheel(with: event)
            return
        }
        onPointerActivity?()
        let delta = precise ? event.scrollingDeltaY : event.deltaY
        guard delta != 0 else { return }
        // Exponential, so every notch is the same *proportional* step. Adding
        // a constant instead crawls when zoomed out and lurches when zoomed
        // in, because the same increment is a different fraction each time.
        // The two rates differ by as much as their inputs do: a wheel reports
        // whole lines, a trackpad reports points, and one constant for both
        // makes ⌘-scrolling fly off the end.
        let rate: CGFloat = precise ? 0.004 : 0.10
        let step = min(max(exp(delta * rate), 0.5), 2)
        zoom(to: magnification * step, at: event.locationInWindow)
    }

    /// One detent, one frame.
    ///
    /// Accumulated rather than stepped per event: a wheel sends a burst of
    /// events per physical click, and one step each would fly through a folder.
    /// The travel resets after a pause so a slow, deliberate half-turn does not
    /// bank credit towards a jump nobody asked for.
    ///
    /// The direction is taken from the device rather than from the sign of
    /// `deltaY`, which macOS has already flipped when natural scrolling is on.
    /// Reading the flipped value would make the wheel go the right way for
    /// exactly one of the two settings.
    private func stepWithWheel(_ event: NSEvent) {
        let now = event.timestamp
        if now - lastWheelTime > Self.wheelIdleReset { wheelTravel = 0 }
        lastWheelTime = now

        let raw = event.deltaY != 0 ? event.deltaY : event.scrollingDeltaY
        guard raw != 0 else { return }
        wheelTravel += event.isDirectionInvertedFromDevice ? -raw : raw

        while abs(wheelTravel) >= Self.wheelDetent {
            let forward = wheelTravel > 0
            wheelTravel -= forward ? Self.wheelDetent : -Self.wheelDetent
            // Wheel away from you is the next frame, towards you the previous.
            onStep?(forward ? 1 : -1)
        }
    }

    /// Pinch. `NSScrollView` does the work; this is here to notice that it
    /// happened, since the magnification it sets is what decides whether the
    /// preview on screen still has the detail to justify itself.
    override func magnify(with event: NSEvent) {
        stopZoomAnimation()
        onPointerActivity?()
        super.magnify(with: event)
        reportMagnification()
    }

    /// Magnify around a point in window coordinates, keeping whatever is under
    /// the pointer under the pointer.
    private func zoom(to target: CGFloat, at locationInWindow: NSPoint) {
        let clamped = min(max(target, minMagnification), maxMagnification)
        guard abs(clamped - magnification) > 0.0001 else { return }
        setMagnification(clamped, centeredAt: contentView.convert(locationInWindow, from: nil))
        reportMagnification()
    }

    /// Only on a change: this is a request for a multi-second read at the far
    /// end, not a readout.
    private func reportMagnification() {
        let magnified = magnification >= actualMagnification * 0.95
        guard magnified != reportedMagnified else { return }
        reportedMagnified = magnified
        onMagnifiedChanged?(magnified)
    }

    func detachPlayer() {
        content.playerLayer.player = nil
    }

    func update(
        image: CGImage?,
        player: AVPlayer,
        showsVideo: Bool,
        naturalSize: CGSize?,
        naturalSizeIsAuthoritative: Bool,
        zoom: ViewerModel.Zoom,
        zoomToken: Int,
        itemToken: Int
    ) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        content.imageLayer.contents = image
        content.playerLayer.isHidden = !showsVideo
        CATransaction.commit()

        if content.playerLayer.player !== player {
            content.playerLayer.player = player
        }

        // Where the size comes from, and when the preview's shape may
        // overrule it, is `DocumentSizing.resolve`'s one rule — tested there.
        // The develop document is authoritative (it is what the canvas draws
        // into, and its shape legitimately departs from the preview's: a crop
        // reframes it, split compare doubles it); metadata is second-guessed
        // against the preview, which is what is actually drawn.
        let size = DocumentSizing.resolve(
            natural: naturalSize,
            preview: image.map { CGSize(width: $0.width, height: $0.height) },
            naturalIsAuthoritative: naturalSizeIsAuthoritative,
            mediaSize: mediaSize,
            assumedSize: Self.assumedSize)
        // Against the frame the document actually has, never against a
        // remembered value: the remembered one can agree with reality while the
        // view has never been sized at all, which is precisely how this failed.
        if size.width > 0, size.height > 0, content.frame.size != size {
            mediaSize = size
            content.frame = CGRect(origin: .zero, size: size)
            appliedItemToken = -1  // a new size needs a fresh fit
        }

        if itemToken != appliedItemToken {
            appliedItemToken = itemToken
            appliedZoomToken = zoomToken
            // A new item always starts fitted, whatever the last one was left
            // at. Inheriting a 400% zoom into the next frame is disorienting and
            // makes the arrow keys feel broken.
            applyFit()
            return
        }

        if zoomToken != appliedZoomToken {
            appliedZoomToken = zoomToken
            switch zoom {
            case .fit: animateMagnification(to: fitMagnification)
            case .actual: animateMagnification(to: actualMagnification)
            }
        }
    }

    override func layout() {
        super.layout()
        canvas.frame = contentView.frame
        overlay.frame = contentView.frame
        maskOverlay.frame = contentView.frame
        maskPreview.frame = contentView.frame
        layerSliders.frame = contentView.frame
        compareOverlay.frame = contentView.frame
        defer {
            canvasController?.viewportChanged()
            overlay.viewportChanged()
            maskPreview.viewportChanged()
            maskOverlay.viewportChanged()
            layerSliders.viewportChanged()
            compareOverlay.viewportChanged()
            schedulePublish()
        }
        // Re-fit on a window resize, but only while the image is *at* fit —
        // resizing must not throw away a zoom the user set.
        let fit = fitMagnification
        minMagnification = min(fit, 1)
        if abs(magnification - lastFitMagnification) < 0.001 {
            magnification = fit
        }
        lastFitMagnification = fit
    }

    private var lastFitMagnification: CGFloat = 1

    /// The magnification at which the whole frame is visible.
    private var fitMagnification: CGFloat {
        let inset = fitInset
        let available = CGSize(width: contentView.frame.width - 2 * inset.width,
                               height: contentView.frame.height - 2 * inset.height)
        guard mediaSize.width > 0, mediaSize.height > 0,
              available.width > 0, available.height > 0
        else { return 1 }
        return min(available.width / mediaSize.width, available.height / mediaSize.height)
    }

    /// 100%: one image pixel per *device* pixel, which is what a photographer
    /// means by it. On a Retina display that is half a point per pixel, so the
    /// magnification is the reciprocal of the backing scale rather than 1.
    private var actualMagnification: CGFloat {
        1 / (window?.backingScaleFactor ?? 2)
    }

    private func animateMagnification(to target: CGFloat) {
        guard target > 0 else { return }
        minMagnification = min(min(fitMagnification, 1), target)
        lastFitMagnification = fitMagnification
        // Around the middle of what is on screen, not the document's origin:
        // zooming to 100% should stay where you were looking.
        let centre = NSPoint(
            x: contentView.bounds.midX,
            y: contentView.bounds.midY
        )
        // Reduce Motion: the zoom lands on its target in one step, around the
        // same centre, and reports as the last animated step would.
        if Motion.isReduced {
            stopZoomAnimation()
            setMagnification(target, centeredAt: centre)
            reportMagnification()
            return
        }
        // Stepped by the display, not handed to Core Animation: an animator
        // moves the picture's layer without the scroll view reporting the
        // steps, so the develop canvas over it stood still and then jumped —
        // two pictures moving differently. Each step here is a real
        // magnification the canvas and overlays follow.
        zoomAnimation = ZoomAnimation(from: magnification, to: target, centre: centre, start: CACurrentMediaTime())
        if zoomLink == nil {
            let link = displayLink(target: self, selector: #selector(stepZoom(_:)))
            link.add(to: .main, forMode: .common)
            zoomLink = link
        }
    }

    private struct ZoomAnimation {
        let from: CGFloat
        let to: CGFloat
        /// In document coordinates: the point that stays put.
        let centre: NSPoint
        let start: CFTimeInterval
        static let duration: CFTimeInterval = 0.22
    }

    private var zoomAnimation: ZoomAnimation?
    private var zoomLink: CADisplayLink?

    @objc private func stepZoom(_ link: CADisplayLink) {
        guard let animation = zoomAnimation, animation.from > 0, animation.to > 0 else {
            stopZoomAnimation()
            return
        }
        let t = min((CACurrentMediaTime() - animation.start) / ZoomAnimation.duration, 1)
        let eased = 1 - pow(1 - t, 3)
        // In log space, so zooming in and out feel the same speed.
        let value = exp(log(animation.from) + (log(animation.to) - log(animation.from)) * eased)
        setMagnification(value, centeredAt: animation.centre)
        if t >= 1 {
            stopZoomAnimation()
            reportMagnification()
        }
    }

    func stopZoomAnimation() {
        zoomAnimation = nil
        zoomLink?.invalidate()
        zoomLink = nil
    }

    private func applyFit() {
        stopZoomAnimation()
        let fit = fitMagnification
        guard fit > 0 else { return }
        minMagnification = min(fit, 1)
        lastFitMagnification = fit
        magnification = fit
        reportMagnification()
    }
}
