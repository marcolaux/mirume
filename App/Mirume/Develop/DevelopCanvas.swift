import AppKit
import CoreImage
import MirumeCore
import MirumeDevelop
import IOSurface
import Metal
import QuartzCore
import Synchronization

/// The live develop surface: a Metal layer floating over the viewer's scroll
/// view, showing exactly the visible part of the edited picture at device
/// resolution.
///
/// It sits *over* the scroll view rather than inside its document, so the
/// texture is the size of the window, never of a 60 MP frame; the scroll view
/// keeps every gesture (pinch, pan, ⌘-wheel, double-click) and reports where it
/// is looking, and this draws what is there. It never takes the mouse.
final class DevelopCanvasView: NSView {
    let metalLayer = CAMetalLayer()

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        metalLayer.device = DevelopRenderWorker.device
        // Half-float, extended linear P3: wide gamut and headroom survive to
        // the screen, and Core Image converts into it from its working space.
        metalLayer.pixelFormat = .rgba16Float
        metalLayer.colorspace = CGColorSpace(name: CGColorSpace.extendedLinearDisplayP3)
        metalLayer.wantsExtendedDynamicRangeContent = true
        // Core Image writes the drawable from compute kernels.
        metalLayer.framebufferOnly = false
        metalLayer.isOpaque = false
        metalLayer.backgroundColor = .clear
        metalLayer.actions = ["contents": NSNull(), "bounds": NSNull(), "position": NSNull(), "transform": NSNull()]
        // A new frame appears in the same transaction as the transform that
        // places it (`DevelopCanvasController.show`), so a pan or a zoom
        // never shows a frame in the wrong place, even for one refresh.
        metalLayer.presentsWithTransaction = true
        // A sublayer, not the view's backing layer: the canvas transforms it
        // to follow a pan or zoom, and AppKit owns a backing layer's anchor
        // (its corner) and resets its frame on every layout, which with a
        // transform set left the picture shrunk and shifted for good.
        layer?.addSublayer(metalLayer)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    /// Every click, drag and pinch belongs to the scroll view underneath.
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func layout() {
        super.layout()
        syncLayerGeometry()
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        metalLayer.contentsScale = window?.backingScaleFactor ?? 2
        updateDrawableSize()
    }

    /// Keeps the Metal sublayer's bounds, position and drawable size aligned
    /// with the view's current bounds — including right after the canvas was
    /// hidden for a live resize.
    func syncLayerGeometry() {
        // Bounds and position, never `frame`: the frame of a transformed
        // layer is undefined. The anchor stays at the centre, which is what
        // `DevelopCanvasController.follow` folds into its transform.
        let targetBounds = CGRect(origin: .zero, size: bounds.size)
        let targetPosition = CGPoint(x: bounds.midX, y: bounds.midY)
        if metalLayer.bounds != targetBounds || metalLayer.position != targetPosition {
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            metalLayer.bounds = targetBounds
            metalLayer.position = targetPosition
            CATransaction.commit()
        }
        updateDrawableSize()
    }

    private func updateDrawableSize() {
        let scale = window?.backingScaleFactor ?? 2
        let size = CGSize(width: max(bounds.width * scale, 1), height: max(bounds.height * scale, 1))
        if metalLayer.drawableSize != size { metalLayer.drawableSize = size }
    }
}

/// Where the scroll view is looking is `CanvasViewport` in MirumeDevelop,
/// beside `FrameFollow` — the transform that keeps the last frame looking
/// right until the next one lands is geometry the package tests hold (see the
/// 2026-10-13 live-resize double image).

/// Renders frames for one canvas, latest-wins, off the main actor.
///
/// The main actor posts a frame request and returns at once; a serial queue
/// renders the newest request when it is free and drops any it never reached.
/// So a slider drag can post every tick without ever queueing stale work, and
/// at most one frame is in flight (docs/DEVELOP.md: p95 11–15 ms per frame).
nonisolated final class DevelopRenderWorker: Sendable {
    struct Frame: @unchecked Sendable {
        let source: DevelopSource
        let recipe: EditRecipe
        let viewport: CanvasViewport
        /// The layer to draw into. Touched only on the render queue, where
        /// `nextDrawable` is safe to call.
        let layer: CAMetalLayer
        let generation: Int
        /// Mark clipped highlights and shadows (Capture One's exposure
        /// warning). Drawn over the developed picture, never saved.
        let showsClipping: Bool
        /// Focus peaking (F), with its strength 0…1.
        let showsFocusPeaking: Bool
        let focusStrength: Double
        /// The zone display: the tonal zones hatched on the picture, none
        /// when empty. A viewing aid like the two above.
        let zones: Set<Int>
        /// Before/after compare (Y): nil when off. The request travels with
        /// each frame because compare survives zoom, pan and slider edits.
        let compare: CompareRequest?
        /// The window is being resized by hand, so the viewport that asked for
        /// this frame is one of many that follow. Carried rather than read off
        /// the window (the render queue must not touch it), and traced so a
        /// resize run can tell its frames from a slider's or a zoom's.
        let isLiveResize: Bool
        /// The device scale (magnification × backing) that the resize started
        /// at, pinning `renderScale` for its every tick. At fit each tick
        /// changes the magnification, so unpinned each tick changes the
        /// scale, the `EditedKey` misses, and every drain cycle is a full
        /// develop (13–25 ms at 24 MP) that can never keep pace with the
        /// ticks. Pinned, the key holds and each tick re-places the held
        /// graph; the resize's end asks for one frame at the true scale. Nil
        /// outside a hand resize.
        let pinnedDeviceScale: Double?
    }

    /// What a compare frame asks for: the mode, and where the wipe's
    /// divider stands (a fraction of the edited extent's width).
    struct CompareRequest: Sendable, Equatable {
        let mode: CompareMode
        let divider: Double
    }

    static let device: MTLDevice? = MTLCreateSystemDefaultDevice()
    private static let commandQueue = device?.makeCommandQueue()

    /// One interactive context for the process. `cacheIntermediates` keeps the
    /// demosaic between slider ticks; 512 MB is the measured sweet spot
    /// (2048 doubled memory for no speed, 256 thrashed at 100%).
    ///
    /// Core Image's automatic intermediate caching is on. Caching only the
    /// engine's own cut points was 25–45% faster per drag on a synthetic
    /// still, but on a real 24 MP RAW at 100% it peaked at 8.1 GB against
    /// 6.2 GB with automatic caching (developbench --drag, 2026-10-11), and
    /// with this app's jetsam history memory wins.
    static let context: CIContext? = commandQueue.map {
        CIContext(mtlCommandQueue: $0, options: [
            .cacheIntermediates: true,
            .workingFormat: CIFormat.RGBAh,
            .memoryTarget: 512,
            .name: "mirume.develop.interactive",
        ])
    }

    private static let outputSpace = CGColorSpace(name: CGColorSpace.extendedLinearDisplayP3)

    private let queue = DispatchQueue(label: "mirume.develop.render", qos: .userInteractive)
    private let mailbox = Mutex<(pending: Frame?, draining: Bool)>((nil, false))
    /// The shared catalog: a LUT named by the recipe must render here, in
    /// the tiles, in video and in export as the same look.
    private let engine = DevelopEngine(luts: LUTCatalog.shared)

    /// One materialized original, held for compare (see `originalImage`).
    /// A snapshot, not a second live graph: the engine's RAW filter is
    /// stateful per scale, so a second graph would fight the edited one over
    /// it. Pixels answer nothing back.
    private struct Snapshot: @unchecked Sendable {
        let key: SnapshotKey
        let image: CIImage
    }
    /// What a snapshot was rendered for — which picture, which framing, which
    /// scale bucket. Any change means the held pixels answer a different
    /// question and are re-rendered, and the old ones are released: a fit
    /// snapshot of a 24 MP picture is tens of MB, and holding it is the
    /// materialization cost.
    private struct SnapshotKey: Hashable {
        let source: UInt64
        let geometry: EditRecipe.Geometry?
        let scale: Double
    }
    private let snapshot = Mutex<SnapshotStore>(.init())

    /// The cache plus the generation that invalidates it: dropping the image
    /// bumps the generation, so a render already in flight — which baked its
    /// snapshot before the drop — cannot install it back once compare is over.
    /// Without the guard, leaving compare mid-render parks a fit-scale
    /// snapshot (~20 MB on 24 MP) in the cache until the next drop.
    private struct SnapshotStore { var image: Snapshot?; var generation = 0 }

    /// The last frame's assembled edited picture — post-diagnostics,
    /// pre-compare — held while everything that feeds it is unchanged. The
    /// key covers source, recipe, applied scale and the diagnostics, so
    /// any frame whose key still hits — a wipe divider drag, a pan, a
    /// zoom inside one decoder bucket, every tick of a live resize —
    /// re-places this graph instead of re-developing it. Re-evaluating it
    /// costs 3.4 ms at fit / 3.8 ms at 100% on a 24 MP RAW where a full
    /// develop costs 13–25 ms p50 (developbench --wipe, 2026-10-13): Core
    /// Image's intermediate cache carries the demosaic, so the burst never
    /// re-develops. Pixels are *not* materialized — the graph stays lazy,
    /// so holding it is a few KB of nodes — and it is dropped wherever
    /// compare's snapshot drops (compare off, picture moved on), which is
    /// exactly when it stops having a reader. What takes the full path is
    /// a key change — a recipe tick, a zoom across a bucket — as it
    /// always did, and a compare snapshot baked this render (`didBake`):
    /// that reconfigures the shared decoder the lazy graph would read.
    private struct EditedFrame: @unchecked Sendable {
        var key: EditedKey?
        var image: CIImage?
        /// The scale the engine applied when the graph was developed. Every
        /// future frame's `k` re-derives from it: a tick's `deviceScale` is
        /// not necessarily the one the cache was rendered at — a live
        /// tick's moves with the window's edge — and the held pixels must
        /// scale to its drawable exactly.
        var developedScale: Double = 1
    }
    private struct EditedKey: Hashable {
        let source: UInt64
        let recipe: EditRecipe
        let scale: Double
        let showsClipping: Bool
        let showsFocusPeaking: Bool
        let focusStrength: Double
        let zones: Set<Int>
    }
    private let edited = Mutex<(frame: EditedFrame, generation: Int)>((.init(), 0))

    /// One blit destination: an IOSurface-backed texture holding the last
    /// frame's pixels, there so a live resize can start by showing them
    /// instead of by rendering (see `DevelopCanvasController`'s still). Three
    /// rotate — a surface a still on screen displays is two presents behind
    /// before the blit writes it again, so WindowServer is never reading a
    /// surface mid-write. Render-queue only.
    private struct BlitBuffer: @unchecked Sendable {
        let surface: IOSurfaceRef
        let texture: MTLTexture
        let size: CGSize
    }
    /// `BlitBuffer` holds types Swift cannot prove Sendable, and the worker
    /// is — the same spelling the snapshot store uses.
    private struct BlitStore: @unchecked Sendable {
        var buffers: [BlitBuffer] = []
        var cursor = 0
        /// The pixel format the metal layer's drawable surfaces carry,
        /// learned from the first one; our own are created with the same
        /// code.
        var pixelFormat: UInt32?
        /// Bumped whenever `releaseBlitBuffers()` clears the pool so an
        /// in-flight allocation does not re-populate the pool after the viewer
        /// closed.
        var releaseGeneration = 0
    }
    private let blit = Mutex<BlitStore>(.init())

    /// Allocates or rotates an IOSurface blit destination for `drawableTexture`.
    private func blitDestination(for drawableTexture: MTLTexture) -> BlitBuffer? {
        let width = drawableTexture.width, height = drawableTexture.height
        guard width > 0, height > 0 else { return nil }
        let pixelFormatHint = drawableTexture.iosurface.map { IOSurfaceGetPixelFormat($0) }
        let snapshot = blit.withLock { store -> (buffer: BlitBuffer?, pixelFormat: UInt32?, releaseGen: Int) in
            if store.pixelFormat == nil, let pixelFormatHint {
                store.pixelFormat = pixelFormatHint
            }
            if store.buffers.first?.texture.width == width,
               store.buffers.first?.texture.height == height,
               !store.buffers.isEmpty {
                let buffer = store.buffers[store.cursor]
                store.cursor = (store.cursor + 1) % store.buffers.count
                return (buffer, store.pixelFormat, store.releaseGeneration)
            }
            return (nil, store.pixelFormat, store.releaseGeneration)
        }
        if let buffer = snapshot.buffer { return buffer }

        let start = ContinuousClock.now
        let fresh = (0 ..< 3).compactMap { _ in
            Self.makeBlitBuffer(width: width, height: height, pixelFormat: snapshot.pixelFormat)
        }
        guard !fresh.isEmpty else { return nil }
        // Half float, so 8 bytes a pixel. Three surfaces is the whole
        // cost of this feature at rest; the trace states it.
        let bytes = width * height * 8 * fresh.count
        Trace.note("develop blit surface \(width)x\(height) bytes=\(bytes) "
            + "ms=\(String(format: "%.1f", (ContinuousClock.now - start).milliseconds))")
        return blit.withLock { store -> BlitBuffer? in
            // If `releaseBlitBuffers()` ran while we were allocating, return
            // the first surface for this frame without retaining the pool.
            guard store.releaseGeneration == snapshot.releaseGen else { return fresh[0] }
            store.buffers = fresh
            store.cursor = 1 % fresh.count
            return fresh[0]
        }
    }

    /// Releases cached resize-still IOSurfaces (called when the viewer closes
    /// or clears its source).
    func releaseBlitBuffers() {
        blit.withLock { store in
            store.buffers = []
            store.cursor = 0
            store.releaseGeneration &+= 1
        }
    }

    /// An IOSurface with the drawable's own tags — pixel format, serialized
    /// extended-linear-P3 colourspace, which is what lets a plain layer show
    /// it with the metal layer's exact colour and headroom — plus the Metal
    /// texture to blit into it.
    private static func makeBlitBuffer(width: Int, height: Int, pixelFormat: UInt32?) -> BlitBuffer? {
        var keys: [CFString: Any] = [
            kIOSurfaceWidth: width,
            kIOSurfaceHeight: height,
            kIOSurfaceBytesPerElement: 8,
        ]
        if let pixelFormat { keys[kIOSurfacePixelFormat] = pixelFormat }
        if let tag = outputSpace?.copyPropertyList() { keys[kIOSurfaceColorSpace] = tag }
        guard let surface = IOSurfaceCreate(keys as CFDictionary),
              let texture = device?.makeTexture(
                  descriptor: {
                      let descriptor = MTLTextureDescriptor.texture2DDescriptor(
                          pixelFormat: .rgba16Float, width: width, height: height, mipmapped: false)
                      descriptor.usage = [.shaderRead, .shaderWrite]
                      descriptor.storageMode = .shared
                      return descriptor
                  }(),
                  iosurface: surface, plane: 0)
        else { return nil }
        return BlitBuffer(surface: surface, texture: texture, size: CGSize(width: width, height: height))
    }

    /// Drops the materialized original: compare ended, or the picture moved
    /// on. Called from the main actor; the image itself is only ever touched
    /// on the render queue. The edited cache drops with it — its only reader
    /// is a compare frame.
    func dropCompareSnapshot() {
        snapshot.withLock { $0.image = nil; $0.generation += 1 }
        edited.withLock { $0.frame = .init(); $0.generation += 1 }
    }

    /// The held edited frame, when the key matches: the assembled picture
    /// (still lazy) and the scale it was developed at.
    private func cachedEdited(key: EditedKey) -> (image: CIImage, developedScale: Double)? {
        edited.withLock { box in
            guard box.frame.key == key, let image = box.frame.image else { return nil }
            return (image, box.frame.developedScale)
        }
    }

    /// The original side of compare, as pixels: the recipe's framing, none of
    /// its look — identity tools with the geometry kept, keystone aside (the
    /// plan's "original" semantics; keystoneing the original would
    /// misrepresent the file).
    ///
    /// Rendered once per source, framing and scale bucket. The scale is fit —
    /// device pixels per document point when the picture just fills the
    /// viewport, capped at full resolution — so zooming in past fit upscales
    /// the snapshot rather than re-rendering, which is the point: comparing
    /// at 100% compares the file, not a second decode. Snapped to eighths so
    /// a window resize mostly keeps the snapshot it has.
    ///
    /// Returns whether the image was *held* (a key hit) rather than baked
    /// this call: a bake reconfigures the shared per-scale decoder for the
    /// identity recipe, so a caller about to re-evaluate a lazily-held
    /// edited graph must take the full path instead (see `render`).
    @discardableResult
    private func originalImage(for frame: Frame, context: CIContext) -> (image: CIImage?, held: Bool) {
        let document = frame.viewport.document
        guard document.width > 0, document.height > 0 else { return (nil, false) }
        // In split the picture fills half the doubled document.
        let halves = frame.compare?.mode == .split ? 2.0 : 1.0
        let fit = min(Double(frame.viewport.drawableSize.width) * halves / Double(document.width),
                      Double(frame.viewport.drawableSize.height) / Double(document.height))
        let scale = min(max((min(fit, 1) * 8).rounded() / 8, 0.125), 1)
        var original = EditRecipe()
        original.geometry = frame.recipe.geometry
        let key = SnapshotKey(source: frame.source.instanceID,
                              geometry: original.geometry, scale: scale)
        let (held, generation) = snapshot.withLock { ($0.image, $0.generation) }
        if let held, held.key == key { return (held.image, true) }
        let start = ContinuousClock.now
        let rendered = engine.render(frame.source, recipe: original, scale: scale)
        // Materialize before the next render reconfigures the shared filter,
        // and the caller goes further for the edited side: the snapshot is
        // baked before the edited graph is built, so the decoder's last
        // configuration before evaluation is the recipe's own. The context's
        // working space is extended linear sRGB — the engine's own — so the
        // pixels land tagged exactly as rendered.
        guard let cg = context.createCGImage(rendered.image, from: rendered.image.extent,
                                             format: .RGBAh,
                                             colorSpace: CGColorSpace(name: CGColorSpace.extendedLinearSRGB))
        else { return (nil, false) }
        let image = CIImage(cgImage: cg)
        // Compare may have ended while this render was in flight; a snapshot
        // from before that drop belongs to no one and is not re-installed.
        snapshot.withLock { if $0.generation == generation { $0.image = Snapshot(key: key, image: image) } }
        Trace.note("develop compare snapshot scale=\(String(format: "%.3f", scale)) "
            + "\(Int(cg.width))x\(Int(cg.height)) ms=\(String(format: "%.1f", (ContinuousClock.now - start).milliseconds))")
        return (image, false)
    }
    /// A finished frame, still to be shown: called on the render queue with
    /// the frame's generation, the viewport it was drawn for, and the
    /// drawable, which the main actor presents (the layer presents with
    /// transactions).
    private let onFrame: @Sendable (Int, CanvasViewport, Drawable) -> Void
    /// Called on the render queue once a frame finishes rendering: `needsHistogram`
    /// is false for held ticks (wipe/pan/live-resize) where the edit did not change.
    private let onPresented: @Sendable (Int, Bool) -> Void

    /// A drawable crossing to the main actor to be presented there, with the
    /// frame's pixels blitted out of it into an IOSurface-backed texture
    /// (see `blitDestination`) so a live resize can re-present them without
    /// a render.
    struct Drawable: @unchecked Sendable {
        let drawable: CAMetalDrawable
        let still: StillSurface?
    }

    /// The last frame's pixels, blitted out of the canvas's drawable into an
    /// IOSurface-backed texture (see `blitDestination`) so a live resize can
    /// re-present them without a render: the drag's first act copies them
    /// into the still layer's own drawable (`liveResizeStarted`). The
    /// surface under the texture is what the render queue rotates, and
    /// `MTLTexture` is unannotated for concurrency, so the hop to the main
    /// actor is spelled out here as it is for `Drawable`.
    struct StillSurface: @unchecked Sendable {
        let texture: MTLTexture
        let size: CGSize
    }

    init(onFrame: @escaping @Sendable (Int, CanvasViewport, Drawable) -> Void,
         onPresented: @escaping @Sendable (Int, Bool) -> Void) {
        self.onFrame = onFrame
        self.onPresented = onPresented
    }

    func submit(_ frame: Frame) {
        let start = mailbox.withLock { box -> Bool in
            box.pending = frame
            guard !box.draining else { return false }
            box.draining = true
            return true
        }
        if start { queue.async { [self] in drain() } }
    }

    private func drain() {
        while let frame = mailbox.withLock({ box -> Frame? in
            let next = box.pending
            box.pending = nil
            if next == nil { box.draining = false }
            return next
        }) {
            render(frame)
        }
    }

    /// Int for a trace line, "?" where the value cannot be converted. A
    /// degenerate decode hands the render queue NaN or infinite geometry,
    /// and `Int(...)` traps on it — it took the app down through exactly
    /// these conversions once (a refused RAW decode, 2026-10-13).
    private static func int(_ value: Double) -> String {
        value.isFinite && value.magnitude < 9e15 ? String(Int(value)) : "?"
    }

    /// - Parameter reduction: below 1 after Core Image refused the frame:
    ///   the picture is developed at that fraction of the scale it wanted
    ///   and enlarged, softer but on screen.
    private func render(_ frame: Frame, reduction: Double = 1) {
        guard let context = Self.context, let commandQueue = Self.commandQueue else { return }
        let start = ContinuousClock.now
        let viewport = frame.viewport
        let deviceScale = Double(viewport.magnification * viewport.backingScale)
        // Compare's original is baked *before* the edited graph is built. Both
        // renders share the engine, and through it the per-scale RAW decoder,
        // and a lazily-evaluated graph reads the decoder's configuration at
        // evaluation — startTask, below — not at build. Baking the snapshot
        // first leaves the edited recipe's settings on the filter when the
        // edited graph evaluates; `originalImage`'s own createCGImage fence
        // then only has the snapshot to protect. A snapshot-key hit re-renders
        // nothing, so divider drags don't pay for this ordering.
        var compareOriginal: CIImage?
        /// Whether the snapshot came from the cache (a key hit) or was
        /// baked this call. A bake reconfigures the shared per-scale decoder
        /// for the identity recipe, so the edited side must be re-developed
        /// after it — the full path — or a lazily-held edited graph would
        /// evaluate against the wrong configuration.
        var compareOriginalHeld = false
        /// A snapshot baked this call reconfigures the shared per-scale
        /// decoder for the identity recipe, so a lazily-held edited graph
        /// must not evaluate after it — `heldTick`'s gate refuses below.
        /// A cache hit, or no compare at all, leaves the decoder as the
        /// last full edited render left it.
        var didBake = false
        if let compare = frame.compare, compare.mode != .off {
            (compareOriginal, compareOriginalHeld) = originalImage(for: frame, context: context)
            didBake = !compareOriginalHeld
        }
        // A live resize pins the scale to its first tick: at fit every tick
        // changes the magnification, so unpinned each tick changes the
        // requested scale and — across a bucket boundary — the applied one
        // too, and every drain cycle is a full develop (13–25 ms at 24 MP)
        // that can never keep pace with the ticks. Pinned, the key holds
        // across the whole drag and each tick re-places the held graph;
        // `liveResizeEnded` asks for one frame at the true scale when the
        // drag ends. Some softness during the drag is fine; a stale-looking
        // frame is not.
        //
        // The key asks the engine, not the caller: `appliedScale` snaps a
        // RAW to its decoder bucket and leaves a still exact, and the trace
        // of the drag this was measured on (2026-10-13) showed the miss was
        // the key's fault — frames at an *unchanged* applied scale still
        // averaged 27–31 ms because the key held the unsnapped request,
        // which moves with every tick.
        let renderScale = frame.source.appliedScale(
            forRequested: min(frame.pinnedDeviceScale ?? deviceScale, 1) * reduction)
        let editedKey = EditedKey(
            source: frame.source.instanceID, recipe: frame.recipe,
            scale: renderScale, showsClipping: frame.showsClipping,
            showsFocusPeaking: frame.showsFocusPeaking, focusStrength: frame.focusStrength,
            zones: frame.zones)

        // The fast path, wherever the picture's own pixels did not change:
        // the key covers everything that feeds the held graph — source,
        // recipe, applied scale, diagnostics — so a hit means only the
        // viewport moved: the divider (wipe), the pan origin, the window's
        // edge mid-resize, or a zoom inside the same decoder bucket. The
        // held graph re-evaluates to the same pixels, so the develop, the
        // diagnostics and the histogram probe are all skipped; what a tick
        // pays is the composite and the placement (the measured ~3.5 ms).
        // The graph is lazy, so nothing here can serve a stale picture:
        // between this frame and the one that filled the cache, no render
        // reconfigured the shared decoder, because renders happen only on
        // this serial queue and any key change takes the full path below.
        // A bake this call is the one exception, so `didBake` refuses the
        // gate.
        var image: CIImage
        var k: Double
        /// The scale the engine actually applied — the trace's `scale=`.
        var appliedScale = 1.0
        /// Which reuse path this render took, for the trace; nil means the
        /// full develop.
        var heldTick: String?
        if let held = cachedEdited(key: editedKey), !didBake {
            image = held.image
            // The held graph was developed at its own scale, not this
            // tick's `deviceScale` — a live tick's moves with the window
            // edge. k re-derives from the scale the engine actually
            // applied, so the held pixels scale to the drawable exactly.
            k = deviceScale / held.developedScale
            heldTick = frame.isLiveResize ? "live resize"
                : frame.compare?.mode == .wipe ? "wipe" : "key hit"
        } else {
            // The generation this render may install its cache entry under:
            // compare ending (or the picture changing) mid-render bumps it,
            // and the entry belongs to no one.
            let generation = edited.withLock { $0.generation }
            let developed = engine.render(frame.source, recipe: frame.recipe, scale: renderScale)

            // Developed pixels → document points → device pixels of the drawable.
            k = deviceScale / developed.scale
            appliedScale = developed.scale
            Trace.note("develop frame gen=\(frame.generation) source=\(frame.source.kind) "
                + "oriented=\(Self.int(frame.source.orientedSize.width))x\(Self.int(frame.source.orientedSize.height)) "
                + "device=\(String(format: "%.4f", deviceScale)) reduction=\(reduction) "
                + "applied=\(String(format: "%.4f", developed.scale)) "
                + "extent=\(Self.int(developed.image.extent.width))x\(Self.int(developed.image.extent.height)) "
                + "k=\(String(format: "%.4f", k)) "
                + "origin=(\(Self.int(viewport.origin.x)),\(Self.int(viewport.origin.y))) mag=\(String(format: "%.4f", viewport.magnification)) "
                + "drawable=\(Self.int(viewport.drawableSize.width))x\(Self.int(viewport.drawableSize.height)) "
                + (frame.isLiveResize ? "live=1 " : "") + "ms=\(String(format: "%.1f", (ContinuousClock.now - start).milliseconds))")
            image = developed.image
            // The exposure warning (E): clipped highlights red, crushed shadows
            // blue. On screen only; never in a tile, an export or the histogram.
            // The diagnostics stay on the edited picture: compare's original
            // half is the file as it was, and the aids would read as part of it.
            if frame.showsClipping { image = engine.clippingWarning(image) }
            // The zone display: chosen tonal zones hatched. On screen only.
            if !frame.zones.isEmpty { image = engine.zoneDisplay(image, zones: frame.zones) }
            // Focus peaking (F): the sharpest edges marked green, measured on the
            // render's own pixels (`developed.scale` of them per source pixel).
            if frame.showsFocusPeaking {
                image = engine.focusPeaking(image, scale: developed.scale, strength: frame.focusStrength)
            }
            // What a wipe tick can reuse: the assembled edited picture, still
            // lazy. The diagnostics are part of it because their cost would
            // otherwise return on every tick.
            edited.withLock {
                if $0.generation == generation {
                    $0.frame = EditedFrame(key: editedKey, image: image, developedScale: developed.scale)
                }
            }
        }
        // A picture smaller than its document but of the same shape is a
        // straighten mid-drag, the document held at its size
        // (GeometryMath+Document): stretched to fill it, so the frame stays
        // put and the picture zooms as it turns. Also the first frame after
        // any such change, drawn before the viewer has the new document.
        // Compare keeps its documents exact, so it is left alone.
        var fillOffset = CGPoint.zero
        if frame.compare.map({ $0.mode == .off }) ?? true, deviceScale > 0 {
            let points = CGSize(width: image.extent.width * k / deviceScale,
                                height: image.extent.height * k / deviceScale)
            let fill = GeometryMath.fillFactor(picture: points, document: viewport.document)
            if fill != 1 {
                k *= fill
                let filledW = image.extent.width * k
                let filledH = image.extent.height * k
                let docW = Double(viewport.document.width) * deviceScale
                let docH = Double(viewport.document.height) * deviceScale
                fillOffset = CGPoint(x: (docW - filledW) / 2, y: (docH - filledH) / 2)
            }
        }
        // Compare (Y), in document space — before the viewport transform, so
        // the divider stays glued to the picture while it pans and zooms.
        // For wipe it records where the two render regions divide; split (and
        // wipe's edge cases) fold into the single-image path below.
        var wipeLeft: CIImage?
        var wipeCut: CGFloat?
        if let compare = frame.compare {
            switch compare.mode {
            case .off:
                break
            case .split:
                if let original = compareOriginal {
                    image = CompareCompositor.composite(edited: image, original: original,
                                                        mode: .split, divider: 0)
                }
            case .wipe:
                if let original = compareOriginal {
                    let extent = image.extent
                    let fitted = CompareCompositor.fitted(original: original, onto: extent)
                    // Document x of the divider → drawable x: `cut` is in
                    // developed pixels, so it takes the same k-to-then-origin
                    // mapping `place` applies below — (cut − origin.x) ×
                    // deviceScale would treat it as document points and land
                    // the boundary at developed.scale of where the divider's
                    // chrome (a fraction of the *document*, converted from
                    // the document view) draws it.
                    let cut = extent.minX + compare.divider * extent.width
                    let cutDrawable = cut * k - Double(viewport.origin.x) * deviceScale
                    if cutDrawable >= Double(viewport.drawableSize.width) {
                        // Everything visible is the original's side.
                        image = fitted.composited(over: image)
                    } else if cutDrawable > 0 {
                        // Two regions, split at the divider: Core Image never
                        // evaluates the edited graph under the covered half,
                        // so a divider drag costs geometry, not a second
                        // develop. Where the fitted original does not cover
                        // the edited extent (keystone changed its aspect), the
                        // edited picture stays underneath to fill the bars.
                        let strip = fitted.cropped(to: CGRect(
                            x: extent.minX, y: extent.minY,
                            width: cut - extent.minX, height: extent.height))
                        wipeLeft = CompareCompositor.covers(fitted: fitted, extent: extent)
                            ? strip
                            : strip.composited(over: image)
                        wipeCut = CGFloat(cutDrawable)
                    }
                }
            }
        }
        // Past 100% a photographer checking focus wants the pixels, not a
        // smoothed guess; the viewer's preview layer does the same. The
        // original's half goes through the same placement, so the two sides
        // of the divider never drift apart in filtering.
        func place(_ picture: CIImage) -> CIImage {
            let sharp = deviceScale > 1.0001 ? picture.samplingNearest() : picture
            return sharp
                .transformed(by: CGAffineTransform(scaleX: k, y: k))
                .transformed(by: CGAffineTransform(
                    translationX: -viewport.origin.x * viewport.magnification * viewport.backingScale + fillOffset.x,
                    y: -viewport.origin.y * viewport.magnification * viewport.backingScale + fillOffset.y))
        }
        image = place(image)

        // A degenerate frame — a refused decode behind an empty image, or
        // geometry the scroll math has made non-finite — draws nothing and
        // leaves the previous frame on screen, the same promise the render
        // failure path below makes. Its extent also cannot be converted for
        // the trace line, so it is skipped before that, not trapped in it.
        guard image.extent.minX.isFinite, image.extent.minY.isFinite,
              image.extent.width.isFinite, image.extent.height.isFinite,
              image.extent.width > 0, image.extent.height > 0
        else {
            Trace.note("develop frame gen=\(frame.generation) degenerate extent "
                + "\(Self.int(image.extent.minX)),\(Self.int(image.extent.minY)) "
                + "\(Self.int(image.extent.width))x\(Self.int(image.extent.height)) — skipped")
            return
        }

        guard let drawable = frame.layer.nextDrawable() else { return }
        let bounds = CGRect(x: 0, y: 0, width: drawable.texture.width, height: drawable.texture.height)
        Trace.note("develop frame gen=\(frame.generation) texture=\(drawable.texture.width)x\(drawable.texture.height) "
            + "placed=\(Self.int(image.extent.minX)),\(Self.int(image.extent.minY)) "
            + "\(Self.int(image.extent.width))x\(Self.int(image.extent.height))")
        // Copy the rendered drawable into a rotating IOSurface-backed texture on
        // the final task's command buffer (~0.3 ms GPU blit, no extra command
        // buffer or second GPU wait). Always blitting from the drawable guarantees
        // the resize still is byte-identical to what was just presented (same
        // orientation, strips, wipe and colourspace) with no stale window.
        let inlineBlitBuffer = blitDestination(for: drawable.texture)

        // Each task in its own command buffer, committed the moment it is
        // encoded. **Never two tasks in one uncommitted buffer on this context.**
        // Intermediates a task encodes cannot finish until its buffer commits.
        //
        // Buffers on one queue finish in order, so waiting on the last is
        // waiting on them all. The resize-still blit rides on the final task's
        // command buffer so there is no second command buffer or second GPU wait.
        // A refused task leaves the drawable unpresented, so the frame already
        // on screen stays.
        var lastBuffer: MTLCommandBuffer?
        func startTask(_ task: CIImage, region: CGRect, blitTo target: BlitBuffer? = nil) throws {
            guard let buffer = commandQueue.makeCommandBuffer() else { return }
            let destination = CIRenderDestination(mtlTexture: drawable.texture, commandBuffer: buffer)
            destination.colorSpace = Self.outputSpace
            try context.startTask(toRender: task, from: region, to: destination, at: region.origin)
            if let target, let encoder = buffer.makeBlitCommandEncoder() {
                encoder.copy(from: drawable.texture, to: target.texture)
                encoder.endEncoding()
            }
            buffer.commit()
            lastBuffer = buffer
        }
        // One task over a transparent ground rather than a clear and then a
        // render, so nothing is cleared for a render Core Image then refuses.
        let ground = CIImage(color: .clear).cropped(to: bounds)
        let placedWipeLeft = wipeLeft.map(place)
        do {
            if let cut = wipeCut, let left = placedWipeLeft {
                // The wipe's two regions: the original's half and the edited's,
                // each planned alone (the >4 MP strip idea, at the divider).
                let leftRegion = CGRect(x: 0, y: 0, width: cut, height: bounds.height)
                let rightRegion = CGRect(x: cut, y: 0, width: bounds.width - cut, height: bounds.height)
                try startTask(left.composited(over: ground), region: leftRegion)
                try startTask(image.composited(over: ground), region: rightRegion, blitTo: inlineBlitBuffer)
            } else if bounds.width * bounds.height > 4_000_000 {
                // Two strips above 4 MP: the same pixels for the same time, but
                // Core Image plans each half alone, which took the 100% peak on
                // a 24 MP RAW from 6.1 to 4.2 GB (developbench BENCH_STRIPS,
                // 2026-10-11). More strips cost time for little more.
                let half = (bounds.width / 2).rounded(.down)
                let left = CGRect(x: 0, y: 0, width: half, height: bounds.height)
                let right = CGRect(x: half, y: 0, width: bounds.width - half, height: bounds.height)
                try startTask(image.composited(over: ground), region: left)
                try startTask(image.composited(over: ground), region: right, blitTo: inlineBlitBuffer)
            } else {
                try startTask(image.composited(over: ground), region: bounds, blitTo: inlineBlitBuffer)
            }
        } catch {
            // Seen at 100% on large files ("memory requirement … too big"):
            // a planning refusal, not a lasting one. Try smaller, twice,
            // unless a newer frame is already waiting.
            Trace.note("develop frame gen=\(frame.generation) refused at reduction \(reduction): \(error)")
            if reduction > 0.26, mailbox.withLock({ $0.pending == nil }) {
                render(frame, reduction: reduction / 2)
            }
            return
        }
        lastBuffer?.waitUntilCompleted()

        var actualViewport = viewport
        actualViewport.drawableSize = bounds.size
        let still = inlineBlitBuffer.map { StillSurface(texture: $0.texture, size: $0.size) }
        onFrame(frame.generation, actualViewport, Drawable(drawable: drawable, still: still))

        if let heldTick {
            Trace.note("develop frame gen=\(frame.generation) held tick (\(heldTick)) "
                + "ms=\(String(format: "%.1f", (ContinuousClock.now - start).milliseconds))")
            onPresented(frame.generation, false)
            return
        }
        Trace.note("develop frame gen=\(frame.generation) scale=\(String(format: "%.3f", appliedScale)) "
            + "ms=\(String(format: "%.1f", (ContinuousClock.now - start).milliseconds))")
        onPresented(frame.generation, true)
    }
}

/// Computes the canvas histogram off the serial render queue on its own
/// dedicated, coalesced background queue with a non-caching `CIContext`.
/// Throttled to ~18 Hz during active drags with an immediate final pass on
/// settle, and skipped completely when no histogram view is visible.
nonisolated final class HistogramWorker: Sendable {
    private struct Request: Sendable {
        let source: DevelopSource
        let recipe: EditRecipe
        let generation: Int
        let token: UInt64
        let retries: Int
        let immediate: Bool
    }

    private struct State: @unchecked Sendable {
        var pending: Request?
        var scheduledWork: DispatchWorkItem?
        var draining = false
        var lastRun: ContinuousClock.Instant?
        /// Monotonic token incremented on every submit and cancel so stale
        /// measurements or retries never land after cancellation or newer work.
        var token: UInt64 = 0
        var lastMeasuredGeneration = -1
        var lastWasCurrent = false
    }

    private static let context = CIContext(options: [
        .cacheIntermediates: false,
        .workingFormat: CIFormat.RGBAh,
        .name: "mirume.develop.histogram",
    ])
    /// ~18 Hz cap during continuous drags.
    private static let minInterval: Duration = .milliseconds(55)

    private let queue = DispatchQueue(label: "mirume.develop.histogram", qos: .utility)
    private let engine = DevelopEngine(luts: LUTCatalog.shared)
    private let state = Mutex<State>(.init())
    private let onHistogram: @Sendable (Int, Histogram?) -> Void

    init(onHistogram: @escaping @Sendable (Int, Histogram?) -> Void) {
        self.onHistogram = onHistogram
    }

    func submit(source: DevelopSource, recipe: EditRecipe, generation: Int, immediate: Bool = false) {
        let now = ContinuousClock.now
        let action: (cancel: DispatchWorkItem?, scheduleDelay: Duration?) = state.withLock { state in
            if immediate, state.lastMeasuredGeneration == generation, state.lastWasCurrent, state.pending == nil {
                return (nil, nil)
            }
            state.token &+= 1
            let mergedImmediate = immediate || (state.pending?.immediate ?? false)
            state.pending = Request(source: source, recipe: recipe, generation: generation,
                                    token: state.token, retries: 10, immediate: mergedImmediate)
            guard !state.draining else { return (nil, nil) }
            if let existing = state.scheduledWork {
                if !mergedImmediate { return (nil, nil) }
                state.scheduledWork = nil
                return (existing, .zero)
            }
            if mergedImmediate {
                return (nil, .zero)
            }
            let elapsed = state.lastRun.map { now - $0 } ?? Self.minInterval
            let delay = elapsed >= Self.minInterval ? .zero : (Self.minInterval - elapsed)
            return (nil, delay)
        }
        action.cancel?.cancel()
        if let delay = action.scheduleDelay {
            scheduleDrain(after: delay)
        }
    }

    func cancel() {
        let existing = state.withLock { state -> DispatchWorkItem? in
            let work = state.scheduledWork
            state.scheduledWork = nil
            state.pending = nil
            state.token &+= 1
            state.lastMeasuredGeneration = -1
            state.lastWasCurrent = false
            return work
        }
        existing?.cancel()
    }

    private func scheduleDrain(after delay: Duration) {
        let item = DispatchWorkItem { [weak self] in
            self?.drain()
        }
        let previous = state.withLock { state -> DispatchWorkItem? in
            let old = state.scheduledWork
            state.scheduledWork = item
            return old
        }
        previous?.cancel()
        if delay <= .zero {
            queue.async(execute: item)
        } else {
            queue.asyncAfter(deadline: .now() + .milliseconds(Int(delay.milliseconds.rounded(.up))), execute: item)
        }
    }

    private func drain() {
        while true {
            let next: (request: Request?, reschedule: Duration?) = state.withLock { state in
                state.scheduledWork = nil
                guard let req = state.pending else {
                    state.draining = false
                    return (nil, nil)
                }
                if !req.immediate, let last = state.lastRun {
                    let elapsed = ContinuousClock.now - last
                    if elapsed < Self.minInterval {
                        state.draining = false
                        return (nil, Self.minInterval - elapsed)
                    }
                }
                state.pending = nil
                state.draining = true
                return (req, nil)
            }
            if let delay = next.reschedule {
                scheduleDrain(after: delay)
                return
            }
            guard let request = next.request else { return }
            measure(request)
        }
    }

    private func measure(_ request: Request) {
        let proxy = engine.renderProxy(request.source, recipe: request.recipe, context: Self.context)
        let measured = proxy.flatMap { HistogramProbe(context: Self.context).measure($0.image) }
        let isCurrent = proxy?.isCurrent == true
        let stillLatest = state.withLock { state -> Bool in
            state.lastRun = ContinuousClock.now
            guard state.token == request.token else { return false }
            state.lastMeasuredGeneration = request.generation
            state.lastWasCurrent = isCurrent
            return true
        }
        guard stillLatest else { return }
        onHistogram(request.generation, measured)
        if !isCurrent, request.retries > 0 {
            let retryRequest = Request(source: request.source, recipe: request.recipe,
                                       generation: request.generation, token: request.token,
                                       retries: request.retries - 1, immediate: false)
            queue.asyncAfter(deadline: .now() + .milliseconds(200)) { [weak self] in
                guard let self else { return }
                let shouldRetry = self.state.withLock { state -> Bool in
                    guard state.token == retryRequest.token, state.pending == nil else { return false }
                    state.pending = retryRequest
                    return !state.draining && state.scheduledWork == nil
                }
                if shouldRetry { self.scheduleDrain(after: .zero) }
            }
        }
    }
}

extension Duration {
    nonisolated var milliseconds: Double {
        Double(components.seconds) * 1000 + Double(components.attoseconds) / 1e15
    }
}

/// Owns one window's canvas: what it shows, and when it draws.
///
/// The develop model pushes the source and recipe here directly, so a slider
/// tick reaches the GPU without re-evaluating any SwiftUI view.
@MainActor
final class DevelopCanvasController {
    private(set) var source: DevelopSource?
    private var recipe = EditRecipe()
    private var generation = 0
    /// The generation that last reached the screen. The canvas stays hidden
    /// until the current source has drawn once, so the preview underneath is
    /// what shows while a RAW decodes.
    private var presentedGeneration = -1
    private var sourceGeneration = 0
    private weak var scrollView: MediaScrollView?
    var onHistogram: ((Histogram?) -> Void)?
    /// Every presented frame of the current source — the heartbeat the
    /// develop model's stall watchdog listens for.
    var onPresented: (() -> Void)?
    /// The current source's first frame is on screen: the canvas has just
    /// become visible over whatever the viewer was showing.
    var onFirstFrame: (() -> Void)?
    /// The exposure warning: asks for the frame again when it flips.
    var showsClipping = false {
        didSet {
            guard showsClipping != oldValue else { return }
            generation += 1
            requestFrame()
        }
    }

    /// The zone display: asks for the frame again when the set changes.
    var zones: Set<Int> = [] {
        didSet {
            guard zones != oldValue else { return }
            generation += 1
            requestFrame()
        }
    }

    /// Focus peaking and how much it marks.
    var showsFocusPeaking = false {
        didSet {
            guard showsFocusPeaking != oldValue else { return }
            generation += 1
            requestFrame()
        }
    }
    var focusStrength = 0.5 {
        didSet {
            guard focusStrength != oldValue, showsFocusPeaking else { return }
            generation += 1
            requestFrame()
        }
    }

    /// Before/after compare, pushed by the develop model (which owns when it
    /// is allowed and when it ends). Off is a request too, so the last frame
    /// with the original showing is replaced, and its snapshot is released.
    private var compare: DevelopRenderWorker.CompareRequest?
    /// When the divider tick now in flight was requested, for the drag's
    /// end-to-end trace: mouseDragged's property write reaches `setCompare`
    /// on the same main-actor turn, so request→presented is the span the
    /// drag's latency is made of.
    private var dividerTick: (generation: Int, at: ContinuousClock.Instant)?
    /// The device scale the live resize started at, pinning the render scale
    /// for its every tick (see `Frame.pinnedDeviceScale`). Nil outside a
    /// hand resize.
    private var liveResizeDeviceScale: Double?
    /// The queue the drag-start blit copies the saved pixels to the still
    /// metal layer's drawable on (`liveResizeStarted`). The controller's
    /// own, never the render queue: a frame can still be in flight when the
    /// drag starts, and a blit ordered behind it would hold the drag's
    /// first turn hostage to a full develop. `MTLCommandQueue` is not
    /// annotated for concurrency, but it is thread-safe by contract; this
    /// one is made and used on the main actor alone.
    private static let stillQueue = DevelopRenderWorker.device?.makeCommandQueue()
    /// The live-resize still — the drag's one picture. The moment a hand
    /// resize starts, the pixels already on screen are shown as one image in
    /// a document-space layer AppKit places, and the canvas hides for the
    /// drag's duration, so the picture's geometry has exactly one owner.
    /// Per-tick frames — where the layer bounds, the follow transform and
    /// each new drawable landed in commits that could not all agree — were
    /// the aspect flicker; during the drag, the render queue never touches
    /// the screen.
    private enum LiveStill: Equatable {
        /// No hand resize: the canvas owns the picture, frames render per
        /// tick as always.
        case inactive
        /// The still is on screen and the canvas is hidden; the next frame
        /// presented after the drag ends replaces it.
        case showing(gen: Int)
    }
    private var liveStill: LiveStill = .inactive
    /// How many mid-drag requests the still swallowed this drag; traced at
    /// the drag's end.
    private var suppressedRequests = 0
    /// The pixels the frame on screen was blitted to, and where in the
    /// document they sit: `show` records both at present time, when the
    /// geometry matches the frame. A drag that starts before the next
    /// present shows these — no render, no bake, no wait, and the exact
    /// pixels the eye was already looking at.
    private struct PresentedStill {
        let still: DevelopRenderWorker.StillSurface
        /// The canvas's bounds in document-view coordinates — the whole
        /// visible rectangle, letterbox included.
        let documentRect: CGRect
        let generation: Int
    }
    private var presentedStill: PresentedStill?

    /// The compare state changed: draw with (or without) the original.
    func setCompare(_ mode: CompareMode, divider: Double) {
        let next = DevelopRenderWorker.CompareRequest(mode: mode, divider: divider)
        guard next != compare else { return }
        let dragTick = mode == .wipe && compare?.mode == .wipe && compare?.divider != next.divider
        compare = next
        if mode == .off { worker.dropCompareSnapshot() }
        generation += 1
        if dragTick { dividerTick = (generation, ContinuousClock.now) }
        requestFrame()
    }

    /// The window's edge has started a hand resize (`viewWillStartLiveResize`
    /// arrives before the first tick changes any geometry): the pixels
    /// already on screen become the drag's one picture, synchronously, in
    /// this same runloop turn. The frame that was just presented was
    /// blitted out of its drawable when it completed; here that copy is
    /// blitted into the still metal layer's own drawable and presented —
    /// a copy, not a render, and the still layer's device, pixel format,
    /// colourspace and EDR flag are the canvas's own, so the compositor
    /// gets the same pixels through the same route that showed them at
    /// rest. AppKit then places that document-space layer with the same
    /// magnification as everything else, in the same commit as the
    /// window's first geometry change — the picture cannot disagree with
    /// itself mid-drag, not even for the one drag-start frame an async
    /// bake once flickered on. Per-tick frames, where the layer bounds,
    /// the follow transform and each new drawable landed in commits that
    /// could not all agree, were the aspect flicker.
    ///
    /// The still is the composite as it stands — diagnostics and compare
    /// baked in, so what it shows is what was showing, pixel for pixel. The
    /// compare chrome's own line and labels stay where their view puts them;
    /// the boundary itself is in the pixels.
    func liveResizeStarted() {
        guard source != nil, let scrollView, scrollView.window != nil else { return }
        switch liveStill {
        case .showing:
            // A drag before the last drag's end frame landed: the still on
            // screen is current — nothing about the picture changed, which
            // is the still's whole premise.
            break
        case .inactive:
            guard let viewport = scrollView.canvasViewport() else { return }
            // The pin still holds for the end frame: at the scale the drag
            // starts at, the held graph's key hits and the end frame is a
            // re-place, not a develop.
            if liveResizeDeviceScale == nil {
                liveResizeDeviceScale = Double(viewport.magnification * viewport.backingScale)
            }
            Trace.note("develop live resize start gen=\(generation) "
                + "device=\(String(format: "%.4f", liveResizeDeviceScale ?? 0))")
            // The one gate that matters: a frame of the current source has
            // presented (the same fact the canvas's own visibility turns
            // on). Without it the still would be the previous picture, over
            // a preview of the next.
            if let still = presentedStill, presentedGeneration >= sourceGeneration {
                // The still is the canvas's display route again: the saved
                // pixels are blitted into the still metal layer's own
                // drawable and presented there — same device, format,
                // colourspace, EDR flag — so what shows during the drag is
                // what the compositor showed before it, by construction.
                // This queue is the controller's own, never the render
                // queue: a frame can still be in flight when the drag
                // starts, and blitting behind it would hold the drag's
                // first turn hostage to a full develop.
                if let queue = Self.stillQueue,
                   let drawable = scrollView.takeLiveStillDrawable(size: still.still.size),
                   let buffer = queue.makeCommandBuffer(),
                   let encoder = buffer.makeBlitCommandEncoder() {
                    let blitStart = ContinuousClock.now
                    encoder.copy(from: still.still.texture, to: drawable.texture)
                    encoder.endEncoding()
                    buffer.commit()
                    // Present never races the blit: complete first, then
                    // the transaction below — the pixels the still shows
                    // are the pixels that were on screen, not a half-
                    // written drawable.
                    buffer.waitUntilCompleted()
                    CATransaction.begin()
                    CATransaction.setDisableActions(true)
                    drawable.present()
                    scrollView.showLiveStill(documentFrame: still.documentRect)
                    CATransaction.commit()
                    liveStill = .showing(gen: still.generation)
                    Trace.note("develop still (metal) shown gen=\(still.generation) "
                        + "\(Int(still.still.size.width))x\(Int(still.still.size.height)) "
                        + "blit=\(String(format: "%.2f", (ContinuousClock.now - blitStart).milliseconds))ms "
                        + "— same turn as start")
                } else {
                    Trace.note("develop still gen=\(still.generation) not shown — no queue or drawable; per-tick path")
                }
            }
            // No blit yet — the canvas's first frame is still decoding — and
            // there is nothing on it to protect: per-tick frames keep the
            // old path until the drag ends.
        }
    }

    /// The window's edge has settled: the pin comes off, and one frame at the
    /// true scale is asked for. If the still is on screen it stays there
    /// until that frame presents — the same gate as the preview's (one
    /// picture by construction): never a blank, never two pictures, never a
    /// frame before its own transform.
    func liveResizeEnded() {
        guard liveResizeDeviceScale != nil || liveStill != .inactive else { return }
        liveResizeDeviceScale = nil
        Trace.note("develop live resize end gen=\(generation) suppressed=\(suppressedRequests) requests")
        suppressedRequests = 0
        requestFrame()
    }

    /// The viewport of the frame on screen: until the next one arrives,
    /// that frame is moved and scaled to follow the viewport.
    private var shownViewport: CanvasViewport?

    /// Whether any visible histogram view is observing updates. Synced by
    /// `DevelopModel`'s reference-counted histogram observers.
    var wantsHistogram = false {
        didSet {
            guard wantsHistogram != oldValue else { return }
            if wantsHistogram {
                if let source {
                    histogramWorker.submit(source: source, recipe: recipe, generation: generation, immediate: true)
                }
            } else {
                histogramWorker.cancel()
            }
        }
    }

    /// Triggers an immediate final histogram update once a drag or edit settles
    /// (bypassing the ~18 Hz interactive drag throttle).
    func flushHistogram() {
        guard wantsHistogram, let source else { return }
        histogramWorker.submit(source: source, recipe: recipe, generation: generation, immediate: true)
    }

    private lazy var worker = DevelopRenderWorker(
        onFrame: { [weak self] generation, viewport, drawable in
            DispatchQueue.main.async { MainActor.assumeIsolated { self?.show(generation, viewport, drawable) } }
        },
        onPresented: { [weak self] generation, needsHistogram in
            DispatchQueue.main.async { MainActor.assumeIsolated { self?.presented(generation, needsHistogram: needsHistogram) } }
        }
    )

    private lazy var histogramWorker = HistogramWorker { [weak self] generation, histogram in
        DispatchQueue.main.async { MainActor.assumeIsolated { self?.histogramMeasured(generation, histogram) } }
    }

    var isShowing: Bool { source != nil }

    func attach(_ scrollView: MediaScrollView) {
        guard self.scrollView !== scrollView else { return }
        self.scrollView = scrollView
        scrollView.canvasController = self
        // A new scroll view is a new canvas that has presented nothing, and
        // the generation the old one reached is not evidence about it —
        // without this, a warm controller reopening the viewer would hide
        // the preview (see `MediaScrollView.canvasHasFrame`) over an empty
        // canvas and show a blank where the preview's job is to cover one.
        presentedGeneration = -1
        // The old scroll view's document view carried the still, if one was
        // showing; it went with the view, and the new canvas starts from
        // frames.
        liveStill = .inactive
        suppressedRequests = 0
        presentedStill = nil
        updateVisibility()
        requestFrame()
    }

    func setSource(_ source: DevelopSource?, recipe: EditRecipe) {
        if source !== self.source { worker.dropCompareSnapshot() }
        // A picture switch mid-drag (⌘←/→ at the window's edge) would leave
        // the still — the *old* picture's pixels — over the new preview; it
        // goes, and the drag runs per-tick until the new source's first
        // frame presents.
        if case .showing = liveStill { scrollView?.hideLiveStill() }
        liveStill = .inactive
        presentedStill = nil
        if source == nil {
            worker.releaseBlitBuffers()
            histogramWorker.cancel()
        }
        self.source = source
        self.recipe = recipe
        shownViewport = nil
        generation += 1
        sourceGeneration = generation
        updateVisibility()
        requestFrame()
    }

    func setRecipe(_ recipe: EditRecipe) {
        guard recipe != self.recipe else { return }
        self.recipe = recipe
        generation += 1
        requestFrame()
    }

    /// Something the recipe doesn't capture changed (an AI mask arrived):
    /// draw the same recipe again.
    func refresh() {
        generation += 1
        requestFrame()
    }

    /// The scroll view moved, zoomed or resized: the frame on screen follows
    /// at once, and a new one is asked for.
    func viewportChanged() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        follow()
        CATransaction.commit()
        requestFrame()
    }

    /// Presents a finished frame and places it, in one transaction.
    private func show(_ generation: Int, _ viewport: CanvasViewport, _ drawable: DevelopRenderWorker.Drawable) {
        // A frame of a picture no longer shown is dropped. So is a frame the
        // *previous* scroll view asked for: the viewer can close with a render
        // in flight and reopen onto a fresh canvas, and presenting the old
        // drawable would count as this canvas's first frame — hiding the
        // preview underneath while the layer it actually drew into is gone.
        guard generation >= sourceGeneration, let scrollView,
              drawable.drawable.layer === scrollView.canvas.metalLayer,
              viewport.document == scrollView.documentView?.frame.size else {
            Trace.note("develop frame gen=\(generation) dropped before showing "
                + "(superseded by a viewport, source or canvas change)")
            return
        }
        // The still owns the drag's screen. A frame arriving mid-drag was
        // in flight before the still showed — the last request before the
        // drag's own — and is stale by construction; dropped, never
        // presented beside the still.
        if case .showing = liveStill, scrollView.window?.inLiveResize == true {
            Trace.note("develop frame gen=\(generation) dropped — the live-resize still owns the drag")
            return
        }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        drawable.drawable.present()
        if let tick = dividerTick, tick.generation == generation {
            dividerTick = nil
            Trace.note("develop compare drag gen=\(generation) presented "
                + "ms=\(String(format: "%.1f", (ContinuousClock.now - tick.at).milliseconds))")
        }
        // The drag's end frame replaces the still in this same transaction:
        // contents appear, the still leaves, one picture throughout.
        if case .showing(let shown) = liveStill, generation >= shown,
           scrollView.window?.inLiveResize != true {
            liveStill = .inactive
            scrollView.hideLiveStill()
            Trace.note("develop still gen=\(shown) replaced by frame gen=\(generation)")
        }
        // What a drag starting right now would show: the frame's blitted
        // pixels, and the exact document-space rectangle those pixels were
        // rendered for. Derived from `viewport` and `still.size` rather than
        // `canvas.bounds` so a bounds change between render and present can
        // never misplace or stretch the still.
        if let still = drawable.still, viewport.magnification > 0, viewport.backingScale > 0 {
            let deviceScale = viewport.magnification * viewport.backingScale
            let documentRect = CGRect(
                origin: viewport.origin,
                size: CGSize(
                    width: still.size.width / deviceScale,
                    height: still.size.height / deviceScale
                )
            )
            presentedStill = PresentedStill(
                still: still,
                documentRect: documentRect,
                generation: generation)
        }
        shownViewport = viewport
        follow()
        presentedGeneration = max(presentedGeneration, generation)
        updateVisibility()
        CATransaction.commit()
    }

    /// Re-places the frame on screen from the viewport it was drawn for to
    /// the current one, via `FrameFollow.transform` — the formula is tested
    /// there, including the resize case where the stale drawable has been
    /// stretched to the layer's new bounds.
    private func follow() {
        let canvas = scrollView?.canvas
        guard let canvas, let then = shownViewport, let now = scrollView?.canvasViewport(),
              then.magnification > 0,
              canvas.bounds.width > 0, canvas.bounds.height > 0,
              then.drawableSize.width > 0, then.drawableSize.height > 0 else {
            canvas?.metalLayer.setAffineTransform(.identity)
            return
        }
        // The canvas view's bounds, not the layer's: the scroll view frames
        // the canvas to the new clip before it calls here, while the layer's
        // own bounds catch up in the same layout pass — and the transform
        // must match the state at display time, after that pass.
        canvas.metalLayer.setAffineTransform(
            FrameFollow.transform(drawnFor: then, to: now, canvasBounds: canvas.bounds.size))
    }

    private func requestFrame() {
        guard let source, let scrollView, let viewport = scrollView.canvasViewport() else { return }
        let live = scrollView.window?.inLiveResize == true
        // The first tick of a resize pins the scale the drag renders at;
        // ticks until the edge settles inherit it. viewDidEndLiveResize
        // clears it.
        if live, liveResizeDeviceScale == nil {
            liveResizeDeviceScale = Double(viewport.magnification * viewport.backingScale)
        } else if !live {
            liveResizeDeviceScale = nil
        }
        Trace.note("develop request gen=\(generation) canvas=\(scrollView.canvas.frame.size) "
            + "layer=\(scrollView.canvas.metalLayer.bounds.size) clip=\(scrollView.contentView.frame.size) "
            + "document=\(scrollView.documentView?.frame.size ?? .zero) visible=\(scrollView.documentVisibleRect)")
        // Mid-drag, the still is the picture, whatever generation now asks:
        // a drag is one hand on one edge, so a generation that moved arrived
        // by keyboard (Y, a panel) and its frame is caught up at the drag's
        // end. Frames never render during the drag — that is what keeps the
        // picture's geometry AppKit's alone.
        if live, case .showing(let shown) = liveStill {
            suppressedRequests += 1
            if shown != generation {
                Trace.note("develop still gen=\(shown) stale for gen=\(generation) — kept, caught up at drag end")
            }
            return
        }
        scrollView.canvas.syncLayerGeometry()
        worker.submit(.init(source: source, recipe: recipe, viewport: viewport,
                            layer: scrollView.canvas.metalLayer, generation: generation,
                            showsClipping: showsClipping,
                            showsFocusPeaking: showsFocusPeaking, focusStrength: focusStrength,
                            zones: zones,
                            compare: compare,
                            isLiveResize: live,
                            pinnedDeviceScale: liveResizeDeviceScale))
    }

    private func presented(_ generation: Int, needsHistogram: Bool) {
        guard generation >= sourceGeneration else { return }
        onPresented?()
        if needsHistogram, wantsHistogram, let source {
            histogramWorker.submit(source: source, recipe: recipe, generation: generation, immediate: false)
        }
    }

    private func histogramMeasured(_ generation: Int, _ histogram: Histogram?) {
        guard generation >= sourceGeneration, wantsHistogram else { return }
        onHistogram?(histogram)
    }

    private func updateVisibility() {
        let visible = source != nil && presentedGeneration >= sourceGeneration
        let wasHidden = scrollView?.canvas.isHidden ?? true
        scrollView?.canvas.isHidden = !visible
        // The same fact the canvas's own visibility turns on is the preview's
        // cue to leave: the current source has a frame on screen, so the
        // preview's job — covering the blank before the first frame — is
        // done, and it stays hidden until the item changes or the source goes.
        scrollView?.canvasHasFrame = visible
        if visible, wasHidden { onFirstFrame?() }
    }
}
