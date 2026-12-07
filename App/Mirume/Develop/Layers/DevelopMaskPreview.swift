import AppKit
import CoreImage
import CoreImage.CIFilterBuiltins
import MirumeCore
import MirumeDevelop
import Observation
import Synchronization

/// Renders one layer's mask for the canvas, latest-wins, off the main actor.
///
/// Like `DevelopRenderWorker`: the main actor posts a request and returns, a
/// serial queue renders the newest one it is free for. The image is the
/// engine's own mask (`DevelopEngine.maskImage`: AI, face, range and brush
/// components as the engine builds them), at the viewport's size and no
/// larger, turned into translucent red.
nonisolated final class DevelopMaskWorker: Sendable {
    struct Request: @unchecked Sendable {
        let source: DevelopSource
        let recipe: EditRecipe
        let layer: EditRecipe.Layer
        let viewport: CanvasViewport
        let generation: Int
        /// The red's strength at full mask.
        let alpha: Float
    }

    struct Result: @unchecked Sendable {
        let image: CGImage?
        let viewport: CanvasViewport
        let generation: Int
        /// The layer as it was drawn: which brush points the picture holds.
        let layer: EditRecipe.Layer
    }

    /// The red, as sRGB components. The overlay paints a stroke in progress
    /// in the same colour, so the engine's mask replaces it seamlessly.
    static let red = (r: 1.0, g: 0.15, b: 0.1)

    private static let sRGB = CGColorSpace(name: CGColorSpace.sRGB)
    /// Dedicated non-caching CIContext so mask previews never contend with
    /// `DevelopRenderWorker.context` or evict its interactive demosaic cache.
    private static let context = CIContext(options: [
        .cacheIntermediates: false,
        .workingFormat: CIFormat.RGBAh,
        .name: "mirume.develop.mask",
    ])

    private let queue = DispatchQueue(label: "mirume.develop.mask", qos: .userInitiated)
    private let mailbox = Mutex<(pending: Request?, draining: Bool)>((nil, false))
    private let engine = DevelopEngine()
    private let onResult: @Sendable (Result) -> Void

    init(onResult: @escaping @Sendable (Result) -> Void) {
        self.onResult = onResult
    }

    func submit(_ request: Request) {
        let start = mailbox.withLock { box -> Bool in
            box.pending = request
            guard !box.draining else { return false }
            box.draining = true
            return true
        }
        if start { queue.async { [self] in drain() } }
    }

    private func drain() {
        while let request = mailbox.withLock({ box -> Request? in
            let next = box.pending
            box.pending = nil
            if next == nil { box.draining = false }
            return next
        }) {
            onResult(render(request))
        }
    }

    private func render(_ request: Request) -> Result {
        let context = Self.context
        let viewport = request.viewport
        let deviceScale = Double(viewport.magnification * viewport.backingScale)
        let mask = engine.maskImage(for: request.layer, source: request.source, recipe: request.recipe,
                                    scale: min(deviceScale, 1))

        // Mask pixels → document points → device pixels of the viewport, as
        // the developed picture is placed (see `DevelopRenderWorker`).
        let k = deviceScale / mask.scale
        let placed = mask.image
            .transformed(by: CGAffineTransform(scaleX: k, y: k))
            .transformed(by: CGAffineTransform(
                translationX: -viewport.origin.x * viewport.magnification * viewport.backingScale,
                y: -viewport.origin.y * viewport.magnification * viewport.backingScale))

        // Red, with the mask as its alpha. The matrix output is unpremultiplied
        // red; Core Image premultiplies it.
        let matrix = CIFilter.colorMatrix()
        matrix.inputImage = placed
        matrix.rVector = CIVector(x: 0, y: 0, z: 0, w: 0)
        matrix.gVector = CIVector(x: 0, y: 0, z: 0, w: 0)
        matrix.bVector = CIVector(x: 0, y: 0, z: 0, w: 0)
        matrix.aVector = CIVector(x: CGFloat(request.alpha), y: 0, z: 0, w: 0)
        matrix.biasVector = CIVector(x: Self.red.r, y: Self.red.g, z: Self.red.b, w: 0)
        let red = matrix.outputImage ?? placed

        // The viewport and no more: never the picture at full size.
        let bounds = CGRect(x: 0, y: 0, width: viewport.drawableSize.width, height: viewport.drawableSize.height)
        let image = context.createCGImage(red, from: bounds, format: .RGBA8, colorSpace: Self.sRGB)
        return Result(image: image, viewport: viewport, generation: request.generation, layer: request.layer)
    }
}

/// Draws the active layer's mask in red over the canvas, from the engine.
///
/// Shown for Show Mask (`M`), and, more faintly, while a stroke or gradient
/// is being drawn, so the mask being drawn is what the engine will use. It re-renders
/// when the recipe, the layer or the viewport change, and until the new image
/// arrives it keeps showing the last one, moved and scaled to where the
/// viewport now is, so a pan or a pinch stays smooth. Hit-test transparent.
@MainActor
final class DevelopMaskPreviewView: NSView {
    weak var model: DevelopModel? {
        didSet { if model !== oldValue { observe(); refresh() } }
    }
    weak var state: LayerEditState? {
        didSet { if state !== oldValue { observe(); refresh() } }
    }
    /// Told the layer each time its mask picture lands on screen, so the
    /// overlay can stop drawing the stroke points the picture now holds.
    var onShow: ((EditRecipe.Layer) -> Void)?

    /// The red's strength: Show Mask (M), and the fainter one while editing.
    static let shownAlpha: Float = 0.55
    static let editingAlpha: Float = 0.3

    private let imageLayer = CALayer()
    private var shown: DevelopMaskWorker.Result?
    private var generation = 0
    private var observeGeneration = 0
    private var scheduled = false
    /// What the last request was made for, so an unchanged mask and viewport
    /// is not rendered again (layout runs more often than anything moves).
    private var requested: (signature: Signature, viewport: CanvasViewport)?

    /// Everything a layer's mask picture depends on. A range component is
    /// measured on the edited picture, so those also depend on the recipe.
    private struct Signature: Equatable {
        var layer: UUID
        var mask: EditRecipe.Mask
        var geometry: EditRecipe.Geometry?
        var keystone: EditRecipe.Keystone?
        var lens: EditRecipe.LensCorrection?
        var picture: EditRecipe?
        var alpha: Float
        var masksVersion: Int
    }
    private lazy var worker = DevelopMaskWorker { [weak self] result in
        Task { @MainActor in self?.arrived(result) }
    }

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        layer?.backgroundColor = .clear
        imageLayer.actions = ["contents": NSNull(), "bounds": NSNull(), "position": NSNull(), "hidden": NSNull()]
        imageLayer.isHidden = true
        imageLayer.magnificationFilter = .linear
        layer?.addSublayer(imageLayer)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    // MARK: Following the model

    private func observe() {
        guard let model, let state else { return }
        observeGeneration &+= 1
        let gen = observeGeneration
        withObservationTracking {
            _ = model.activeLayerID
            _ = model.overlayTool
            _ = model.canUseOverlay
            _ = state.showMask
            _ = state.isDrawing
            if strength != nil {
                _ = model.recipe
                _ = model.masksVersion
            }
        } onChange: { [weak self] in
            Task { @MainActor in
                guard let self, self.observeGeneration == gen else { return }
                self.refresh()
                self.observe()
            }
        }
    }

    /// Whether the mask is on show, and how strongly.
    private var strength: Float? {
        guard let model, let state, model.canUseOverlay, model.source != nil else { return nil }
        guard model.activeLayerID != nil else { return nil }
        // With the crop or keystone tool the canvas shows an uncropped frame;
        // the mask is in the cropped picture's space, so it waits.
        switch model.overlayTool {
        case .crop, .keystone, .whiteBalance: return nil
        case .none, .mask, .pickRange: break
        }
        if state.showMask { return Self.shownAlpha }
        // Fainter, and only while a stroke or gradient is being drawn: a
        // selected layer keeps the mask tool on, and the red mustn't stay.
        return model.overlayTool == .mask && state.isDrawing ? Self.editingAlpha : nil
    }

    private var activeLayer: EditRecipe.Layer? {
        guard let model, let id = model.activeLayerID else { return nil }
        return model.layers.first { $0.id == id }
    }

    /// The scroll view moved, zoomed or resized.
    func viewportChanged() {
        place()
        refresh(throttled: true)
    }

    // MARK: Rendering

    /// Strips stages that do not feed a range mask's source picture (`layers`,
    /// LUTs, look match, sharpening, defringe, vignette, grain, burn-edges,
    /// geometry, keystone) so editing unrelated tools or a layer's own sliders
    /// never triggers a redundant mask re-render.
    private static func maskPictureRecipe(from recipe: EditRecipe) -> EditRecipe {
        var stripped = recipe
        stripped.layers = nil
        stripped.luts = nil
        stripped.lookMatch = nil
        stripped.sharpening = nil
        stripped.purpleFringe = nil
        stripped.vignette = nil
        stripped.grain = nil
        stripped.burnEdges = nil
        stripped.geometry = nil
        stripped.keystone = nil
        return stripped.normalized
    }

    private var currentSignature: Signature? {
        guard let model, let alpha = strength, let layer = activeLayer else { return nil }
        let recipe = model.recipe.normalized
        let measured = layer.mask.components.contains { $0.shape.readsPicture }
        return Signature(layer: layer.id, mask: layer.mask, geometry: recipe.geometry, keystone: recipe.keystone,
                         lens: recipe.lens, picture: measured ? Self.maskPictureRecipe(from: recipe) : nil,
                         alpha: alpha * Self.opacityShare(layer),
                         masksVersion: model.masksVersion)
    }

    private func refresh(throttled: Bool = false) {
        guard let signature = currentSignature else {
            shown = nil
            requested = nil
            imageLayer.isHidden = true
            imageLayer.contents = nil
            generation += 1   // anything in flight is stale
            return
        }
        let viewport = (superview as? MediaScrollView)?.canvasViewport()
        if let requested, requested.signature == signature, requested.viewport == viewport { return }
        if throttled {
            // At display rate: a pan posts many viewports per frame.
            guard !scheduled else { return }
            scheduled = true
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.0 / 60.0) { [weak self] in
                self?.scheduled = false
                self?.submit()
            }
        } else {
            submit()
        }
    }

    private func submit() {
        guard let model, let source = model.source, let alpha = strength, let layer = activeLayer,
              let viewport = (superview as? MediaScrollView)?.canvasViewport() else { return }
        generation += 1
        if let signature = currentSignature { requested = (signature, viewport) }
        var maskRecipe = model.recipe
        maskRecipe.layers = nil
        worker.submit(.init(source: source, recipe: maskRecipe, layer: layer, viewport: viewport,
                            generation: generation, alpha: alpha * Self.opacityShare(layer)))
    }

    /// The red shows the layer's reach: at 50% opacity the layer does half,
    /// and the red says so.
    private static func opacityShare(_ layer: EditRecipe.Layer) -> Float {
        Float(min(max(layer.opacity, 0), 100) / 100)
    }

    private func arrived(_ result: DevelopMaskWorker.Result) {
        // Only the newest request's answer: an older one is already wrong.
        guard result.generation == generation, strength != nil else { return }
        shown = result
        imageLayer.contents = result.image
        place()
        onShow?(result.layer)
    }

    /// Puts the last image where its viewport is now: the document rectangle
    /// it was rendered for, in this view's coordinates.
    private func place() {
        guard let shown, shown.image != nil,
              let document = (superview as? NSScrollView)?.documentView else {
            imageLayer.isHidden = true
            return
        }
        let v = shown.viewport
        let perPoint = max(v.magnification * v.backingScale, 0.0001)
        let docRect = NSRect(x: v.origin.x, y: v.origin.y,
                             width: v.drawableSize.width / perPoint, height: v.drawableSize.height / perPoint)
        let rect = convert(docRect, from: document)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        imageLayer.frame = rect
        imageLayer.isHidden = false
        CATransaction.commit()
    }
}
