import AppKit
import MirumeCore
import MirumeDB
import MirumeDevelop
import Observation
import QuartzCore

/// The layer mask on the canvas: what is being drawn, and the handles to
/// draw it with.
///
/// Mask points are stored in the source's oriented frame, before any recipe
/// geometry (docs/DEVELOP.md, Phase 5), so a stroke stays on the thing it was
/// painted on through crops, turns and straightening. This view maps both
/// ways with `GeometryMath.sourcePoint` / `outputPoint` and the viewer's
/// document (one point per output pixel, origin bottom-left).
///
/// The mask's own picture is `DevelopMaskPreviewView`'s (the engine's mask
/// image); this view draws what is on top of it: stroke outlines, gradient
/// handles, AI points, and the heal and clone markers.
@MainActor
final class DevelopMaskOverlayView: NSView {
    weak var model: DevelopModel? {
        didSet {
            guard model !== oldValue else { return }
            observe()
            updateBrushCursor()
            needsDisplay = true
        }
    }
    weak var state: LayerEditState? {
        didSet {
            guard state !== oldValue else { return }
            observe()
            updateBrushCursor()
            needsDisplay = true
        }
    }

    private var observeGeneration = 0
    private let brushCursorLayer = CALayer()
    private let brushOuterHalo = CAShapeLayer()
    private let brushOuterLine = CAShapeLayer()
    private let brushInnerHalo = CAShapeLayer()
    private let brushInnerLine = CAShapeLayer()
    private var lastCursorRadius: CGFloat = -1
    private var lastCursorHardness: Double = -1

    private var hover: NSPoint?
    private var drag: Drag? {
        didSet {
            // Moving a heal source isn't drawing the mask.
            let drawing: Bool
            switch drag {
            case nil, .retouchSource: drawing = false
            default: drawing = true
            }
            if state?.isDrawing != drawing { state?.isDrawing = drawing }
        }
    }

    /// The brush stroke being painted, drawn here in the preview's red at
    /// the speed of the mouse. The engine's mask picture takes seconds'
    /// worth of frames to follow a long stroke; `maskShown` trims what it
    /// already holds, so only the part it hasn't caught up with is drawn
    /// here, and the stroke is dropped once the picture has all of it.
    private var live: LiveStroke?

    private struct LiveStroke {
        let layer: UUID
        let component: UUID
        let index: Int
        var points: [NormalizedPoint]
        /// One per point once the device reports pressure; nil for a mouse.
        var pressures: [Double]?
        let radius: Double
        let hardness: Double
        let flow: Double
        let erases: Bool
        let pressureSizes: Bool
        var ended = false
        /// How many of `points` the mask picture on screen already holds.
        var shown = 0

        /// The brush's radius at a point, a fraction of the long edge.
        func radius(at i: Int) -> Double {
            guard pressureSizes, let pressures, i < pressures.count else { return radius }
            return radius * EditRecipe.BrushPressure.size(pressures[i])
        }
    }

    // MARK: - Pressure

    /// A Force Touch trackpad's pressure arrives in its own events during a
    /// drag; a pen's rides on the mouse events themselves. Both are read
    /// through `pressure(of:)`, which says nil for a mouse so its strokes
    /// stay constant.
    private var forcePressure: Double?

    override func pressureChange(with event: NSEvent) {
        // Stage 0 is the finger lifting; the configuration's one stage runs
        // the full range of the sensor.
        forcePressure = event.stage >= 1 ? Double(event.pressure) : nil
    }

    private func pressure(of event: NSEvent) -> Double? {
        if event.subtype == .tabletPoint { return Double(event.pressure) }
        return forcePressure
    }

    /// Gradients are grabbed by zone (`GradientHandles`): the shape is the
    /// control. Every gradient drag remembers the gradient as it was at the
    /// grab, so a long drag is arithmetic from one fixed state and never
    /// drifts.
    private enum Drag {
        /// A brush stroke in progress: the layer, component and stroke
        /// index, and the last point stored with its pressure.
        case stroke(layer: UUID, component: UUID, start: Int, last: NormalizedPoint, lastPressure: Double?)
        /// The start or end line slides along the axis.
        case linearLine(start: Bool, from: EditRecipe.LinearGradient)
        case linearMove(grab: NormalizedPoint, from: EditRecipe.LinearGradient)
        /// About the midpoint; the angle is the pointer's about it, in view space.
        case linearRotate(grabAngle: Double, from: EditRecipe.LinearGradient)
        case radialMove(grab: NormalizedPoint, from: EditRecipe.RadialGradient)
        /// From the outline: the grab's axis weights, Option anchors the far edge.
        case radialResize(weights: (x: Double, y: Double), anchored: Bool, from: EditRecipe.RadialGradient)
        /// The yellow knob: the angle is the pointer's about the centre.
        case radialKnob
        /// Anywhere beyond the feather line; degrees in the mask's frame.
        case radialRotate(grabAngle: Double, from: EditRecipe.RadialGradient)
        case radialFeather
        /// ⌘-drag: draw the gradient afresh from here.
        case newLinear
        case newRadial(center: NormalizedPoint)
        /// The heal/clone source marker, moved with the target's centroid
        /// as the fixed reference.
        case retouchSource(centroid: NormalizedPoint)
    }

    /// What the pointer rests on, for the cursor and the highlight.
    private enum Hover: Equatable {
        case linear(GradientHandles.LinearZone)
        case radial(GradientHandles.RadialZone)
        /// The angle knob, or the feather dot: the two dots that stay.
        case knob, featherDot
    }

    private var hoverZone: Hover? {
        didSet { if hoverZone != oldValue { needsDisplay = true } }
    }

    /// For the dots that remain (AI points, the source marker, the knob).
    private static let handleSlop: CGFloat = 9

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        layer?.backgroundColor = .clear
        let noActions: [String: any CAAction] = [
            "path": NSNull(), "hidden": NSNull(), "position": NSNull(), "bounds": NSNull(), "frame": NSNull(),
        ]
        brushCursorLayer.actions = noActions
        brushCursorLayer.isHidden = true
        for (shape, color, width, dashed) in [
            (brushOuterHalo, NSColor.black.withAlphaComponent(0.45), CGFloat(3), false),
            (brushOuterLine, NSColor.white, CGFloat(1), false),
            (brushInnerHalo, NSColor.black.withAlphaComponent(0.45), CGFloat(3), false),
            (brushInnerLine, NSColor.white, CGFloat(1), true),
        ] {
            shape.fillColor = nil
            shape.strokeColor = color.cgColor
            shape.lineWidth = width
            if dashed { shape.lineDashPattern = [5, 4] }
            shape.actions = noActions
            brushCursorLayer.addSublayer(shape)
        }
        layer?.addSublayer(brushCursorLayer)
        addTrackingArea(NSTrackingArea(
            rect: .zero,
            options: [.activeInKeyWindow, .inVisibleRect, .mouseMoved, .cursorUpdate, .mouseEnteredAndExited],
            owner: self, userInfo: nil))
        // A Force Touch trackpad reports pressure through the drag events
        // with the drawing behaviour, over its whole range, and a hard press
        // on the picture no longer force-clicks a dictionary lookup out of
        // the brush. Tablets report pressure whatever this says.
        pressureConfiguration = NSPressureConfiguration(pressureBehavior: .primaryGeneric)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    /// Which end of a pen is near the tablet. Proximity events go to the
    /// first responder, which this view never is, so they are watched
    /// app-wide; the flag lives in `LayerEditState` where the brush is.
    private var proximityMonitor: Any?

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let proximityMonitor { NSEvent.removeMonitor(proximityMonitor) }
        proximityMonitor = nil
        guard window != nil else { return }
        proximityMonitor = NSEvent.addLocalMonitorForEvents(matching: .tabletProximity) { [weak self] event in
            MainActor.assumeIsolated {
                self?.state?.penIsEraser = event.isEnteringProximity && event.pointingDeviceType == .eraser
            }
            return event
        }
    }

    override var acceptsFirstResponder: Bool { false }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    // MARK: - What is being edited

    private var activeLayer: EditRecipe.Layer? {
        guard let model, let id = model.activeLayerID else { return nil }
        return model.layers.first { $0.id == id }
    }

    private var component: EditRecipe.MaskComponent? { state?.component(in: activeLayer) }

    private var isEditing: Bool { model?.overlayTool == .mask }

    /// Whether the active component has anything to draw with the mouse.
    private var isInteractive: Bool {
        guard isEditing, model?.source != nil, let shape = component?.shape else { return false }
        switch shape {
        case .brush, .linear, .radial, .select: return true
        default: return false
        }
    }

    /// The range eyedropper is waiting for a click on the picture.
    private var isPicking: Bool { model?.overlayTool == .pickRange && model?.source != nil }

    override func hitTest(_ point: NSPoint) -> NSView? {
        guard isInteractive || isPicking, !isHidden, frame.contains(point) else { return nil }
        return self
    }

    // MARK: - Following the model

    private func observe() {
        guard let model, let state else { return }
        observeGeneration &+= 1
        let gen = observeGeneration
        withObservationTracking {
            let tool = model.overlayTool
            if tool == .mask {
                _ = model.recipe
                _ = model.activeLayerID
                _ = model.documentSize
                _ = state.showMask
                _ = state.activeComponentID
                _ = state.brushRadius
                _ = state.brushHardness
            }
        } onChange: { [weak self] in
            Task { @MainActor in
                guard let self, self.observeGeneration == gen else { return }
                self.updateBrushCursor()
                self.needsDisplay = true
                self.window?.invalidateCursorRects(for: self)
                self.observe()
            }
        }
    }

    func viewportChanged() {
        updateBrushCursor()
        if isEditing { needsDisplay = true }
    }

    // MARK: - Geometry

    private struct Mapper {
        let frame: CGSize
        let geometry: EditRecipe.Geometry?
        let keystone: EditRecipe.Keystone?
        let document: NSView
        let owner: NSView

        var documentSize: CGSize { document.bounds.size }
        var long: CGFloat { max(frame.width, frame.height) }
        /// View points per source pixel.
        var scale: CGFloat { owner.convert(NSSize(width: 1, height: 0), from: document).width }

        func view(_ p: NormalizedPoint) -> NSPoint {
            let o = GeometryMath.outputPoint(p, geometry: geometry, keystone: keystone, frame: frame)
            let size = documentSize
            return owner.convert(NSPoint(x: o.x * size.width, y: (1 - o.y) * size.height), from: document)
        }

        func mask(_ v: NSPoint) -> NormalizedPoint {
            let d = document.convert(v, from: owner)
            let size = documentSize
            let out = NormalizedPoint(x: d.x / max(size.width, 1), y: 1 - d.y / max(size.height, 1))
            return GeometryMath.sourcePoint(out, geometry: geometry, keystone: keystone, frame: frame)
        }
    }

    private var mapper: Mapper? {
        guard let model, let source = model.source,
              let document = (superview as? NSScrollView)?.documentView,
              document.bounds.width > 0, document.bounds.height > 0 else { return nil }
        let recipe = model.recipe
        return Mapper(frame: source.orientedSize, geometry: recipe.geometry, keystone: recipe.keystone,
                      document: document, owner: self)
    }

    /// Distance in source pixels between two mask points.
    private func pixels(_ a: NormalizedPoint, _ b: NormalizedPoint, frame: CGSize) -> Double {
        hypot((a.x - b.x) * frame.width, (a.y - b.y) * frame.height)
    }

    // MARK: - Drawing

    override func draw(_ dirtyRect: NSRect) {
        guard let ctx = NSGraphicsContext.current?.cgContext, let mapper, let layer = activeLayer else { return }
        let editing = isEditing
        guard editing else { return }

        // The mask itself is the engine's image, drawn by
        // `DevelopMaskPreviewView` beneath this one; what is left here are the
        // handles and markers.
        if let live { drawLive(live, layer: layer, in: ctx, mapper: mapper) }
        guard editing, let component else { return }
        if layer.retouch != nil { drawRetouch(of: layer, in: ctx, mapper: mapper) }
        switch component.shape {
        case .linear(let g): drawLinearHandles(g, in: ctx, mapper: mapper)
        case .radial(let g): drawRadialHandles(g, in: ctx, mapper: mapper)
        case .select(let s): drawPoints(s, in: ctx, mapper: mapper)
        case .brush: break
        default: break
        }
    }

    // MARK: Heal and clone

    /// The strokes that paint a retouch layer's target.
    private func targetStrokes(of layer: EditRecipe.Layer) -> [EditRecipe.BrushStrokes.Stroke] {
        layer.mask.components.flatMap { component -> [EditRecipe.BrushStrokes.Stroke] in
            if case .brush(let brush) = component.shape { return brush.strokes.filter { !$0.isEraser } }
            return []
        }
    }

    /// Where the repair lands, as the mean of every point painted.
    private func targetCentroid(of layer: EditRecipe.Layer) -> NormalizedPoint? {
        let points = targetStrokes(of: layer).flatMap(\.points)
        guard !points.isEmpty else { return nil }
        let n = Double(points.count)
        return NormalizedPoint(x: points.map(\.x).reduce(0, +) / n, y: points.map(\.y).reduce(0, +) / n)
    }

    /// The painted target outlined, the same outline displaced to the source
    /// (dashed), a line between them and a marker on the source: what
    /// Capture One draws for its heal and clone tools.
    private func drawRetouch(of layer: EditRecipe.Layer, in ctx: CGContext, mapper: Mapper) {
        guard let retouch = layer.retouch, let centroid = targetCentroid(of: layer) else { return }
        let offset = retouch.offset
        func outline(_ stroke: EditRecipe.BrushStrokes.Stroke, shifted: Bool) -> CGPath {
            let points = stroke.points.map { point in
                mapper.view(shifted ? NormalizedPoint(x: point.x + offset.x, y: point.y + offset.y) : point)
            }
            let radii = stroke.points.indices.map { max(stroke.radius(at: $0) * mapper.long * mapper.scale, 1) }
            return Self.brushOutline(points, radii: radii)
        }
        for part in targetStrokes(of: layer) {
            stroke(ctx, outline(part, shifted: false))
            stroke(ctx, outline(part, shifted: true), dashed: true)
        }
        let from = mapper.view(centroid)
        let to = mapper.view(NormalizedPoint(x: centroid.x + offset.x, y: centroid.y + offset.y))
        let link = CGMutablePath()
        link.move(to: from)
        link.addLine(to: to)
        stroke(ctx, link, dashed: true)
        dot(ctx, at: from, radius: 3)
        // The source marker: a ring with a cross, the thing to drag.
        let ring = CGPath(ellipseIn: CGRect(x: to.x - 8, y: to.y - 8, width: 16, height: 16), transform: nil)
        stroke(ctx, ring)
        let cross = CGMutablePath()
        cross.move(to: CGPoint(x: to.x - 12, y: to.y)); cross.addLine(to: CGPoint(x: to.x + 12, y: to.y))
        cross.move(to: CGPoint(x: to.x, y: to.y - 12)); cross.addLine(to: CGPoint(x: to.x, y: to.y + 12))
        stroke(ctx, cross)
    }

    // MARK: Handles

    /// A white line on a dark halo; `lit`, the line the pointer is over:
    /// thicker and in the accent colour, so the zone about to be grabbed
    /// says so before the press.
    private func stroke(_ ctx: CGContext, _ path: CGPath, dashed: Bool = false, lit: Bool = false) {
        ctx.saveGState()
        ctx.addPath(path)
        ctx.setStrokeColor(NSColor.black.withAlphaComponent(0.45).cgColor)
        ctx.setLineWidth(lit ? 4 : 3)
        ctx.strokePath()
        ctx.addPath(path)
        ctx.setStrokeColor((lit ? NSColor.controlAccentColor : NSColor.white).cgColor)
        ctx.setLineWidth(lit ? 2 : 1)
        if dashed { ctx.setLineDash(phase: 0, lengths: [5, 4]) }
        ctx.strokePath()
        ctx.restoreGState()
    }

    private func dot(_ ctx: CGContext, at p: NSPoint, radius: CGFloat = 5, fill: NSColor = .white) {
        let rect = CGRect(x: p.x - radius, y: p.y - radius, width: 2 * radius, height: 2 * radius)
        ctx.setFillColor(fill.cgColor)
        ctx.fillEllipse(in: rect)
        ctx.setStrokeColor(NSColor.black.withAlphaComponent(0.6).cgColor)
        ctx.setLineWidth(1)
        ctx.strokeEllipse(in: rect)
    }

    /// The zone a drag in progress holds, or the one under the pointer.
    private var litLinear: GradientHandles.LinearZone? {
        switch drag {
        case .linearLine(let start, _): return start ? .start : .end
        case .linearMove: return .inside
        case .linearRotate: return .outside
        case .some: return nil
        case nil:
            if case .linear(let zone) = hoverZone { return zone }
            return nil
        }
    }

    private var litRadial: GradientHandles.RadialZone? {
        switch drag {
        case .radialMove: return .inside
        case .radialResize: return .outline
        case .radialFeather: return .feather
        case .radialRotate: return .outside
        case .some: return nil
        case nil:
            if case .radial(let zone) = hoverZone { return zone }
            return nil
        }
    }

    private func drawLinearHandles(_ g: EditRecipe.LinearGradient, in ctx: CGContext, mapper: Mapper) {
        let s = mapper.view(g.start), e = mapper.view(g.end)
        let mid = NSPoint(x: (s.x + e.x) / 2, y: (s.y + e.y) / 2)
        let axis = CGVector(dx: e.x - s.x, dy: e.y - s.y)
        let length = max(hypot(axis.dx, axis.dy), 0.001)
        // A line across the whole view, perpendicular to the axis.
        let across = CGVector(dx: -axis.dy / length, dy: axis.dx / length)
        let reach = hypot(bounds.width, bounds.height)
        let lit = litLinear
        for (point, dashed, zone) in [(s, false, GradientHandles.LinearZone.start), (e, false, .end), (mid, true, .inside)] {
            let path = CGMutablePath()
            path.move(to: CGPoint(x: point.x - across.dx * reach, y: point.y - across.dy * reach))
            path.addLine(to: CGPoint(x: point.x + across.dx * reach, y: point.y + across.dy * reach))
            stroke(ctx, path, dashed: dashed, lit: lit == zone)
        }
        // Turning: the axis shows, so the eye has something that rotates.
        if lit == .outside {
            let path = CGMutablePath()
            path.move(to: s)
            path.addLine(to: e)
            stroke(ctx, path, dashed: true, lit: true)
        }
        dot(ctx, at: s, radius: 6)
        dot(ctx, at: e, radius: 6)
        dot(ctx, at: mid, radius: 4)
    }

    /// The ellipse's outline at `scale` × its radii, in view space.
    private func ellipsePath(_ g: EditRecipe.RadialGradient, mapper: Mapper, scale: Double) -> CGPath {
        let path = CGMutablePath()
        let rx = g.radiusX * mapper.long * scale, ry = g.radiusY * mapper.long * scale
        let t = g.angle * .pi / 180
        let steps = 72
        for i in 0...steps {
            let a = Double(i) / Double(steps) * 2 * .pi
            let lx = rx * cos(a), ly = ry * sin(a)
            // Source pixel offsets, rotated clockwise on screen (y down).
            let dx = lx * cos(t) - ly * sin(t), dy = lx * sin(t) + ly * cos(t)
            let p = NormalizedPoint(x: g.center.x + dx / mapper.frame.width, y: g.center.y + dy / mapper.frame.height)
            let v = mapper.view(p)
            i == 0 ? path.move(to: v) : path.addLine(to: v)
        }
        path.closeSubpath()
        return path
    }

    /// A point given in the ellipse's own axes (source pixels from its
    /// centre), in view space.
    private func radialView(_ g: EditRecipe.RadialGradient, _ lx: Double, _ ly: Double, mapper: Mapper) -> NSPoint {
        let t = g.angle * .pi / 180
        let dx = lx * cos(t) - ly * sin(t), dy = lx * sin(t) + ly * cos(t)
        return mapper.view(NormalizedPoint(x: g.center.x + dx / mapper.frame.width,
                                           y: g.center.y + dy / mapper.frame.height))
    }

    private func radialHandlePoints(_ g: EditRecipe.RadialGradient, mapper: Mapper) -> (x: [NSPoint], y: [NSPoint]) {
        let rx = g.radiusX * mapper.long, ry = g.radiusY * mapper.long
        return ([radialView(g, rx, 0, mapper: mapper), radialView(g, -rx, 0, mapper: mapper)],
                [radialView(g, 0, ry, mapper: mapper), radialView(g, 0, -ry, mapper: mapper)])
    }

    /// The angle knob: off the +x end of the major axis, a fixed distance on
    /// screen so it never hides under the axis handle.
    private func radialKnob(_ g: EditRecipe.RadialGradient, mapper: Mapper) -> NSPoint {
        let rx = g.radiusX * mapper.long
        return radialView(g, rx + 26 / max(mapper.scale, 0.001), 0, mapper: mapper)
    }

    /// The feather handle: on the feather ring at 45°, away from the axis handles.
    private func radialFeatherHandle(_ g: EditRecipe.RadialGradient, mapper: Mapper) -> NSPoint {
        let k = 1 + g.feather / 100, c = cos(Double.pi / 4)
        return radialView(g, g.radiusX * mapper.long * k * c, g.radiusY * mapper.long * k * c, mapper: mapper)
    }

    /// A view point in the ellipse's own axes, source pixels from its centre.
    private func radialLocal(_ g: EditRecipe.RadialGradient, _ view: NSPoint, mapper: Mapper) -> (x: Double, y: Double) {
        let p = mapper.mask(view)
        let dx = (p.x - g.center.x) * mapper.frame.width, dy = (p.y - g.center.y) * mapper.frame.height
        let t = g.angle * .pi / 180
        return (dx * cos(t) + dy * sin(t), -dx * sin(t) + dy * cos(t))
    }

    private func drawRadialHandles(_ g: EditRecipe.RadialGradient, in ctx: CGContext, mapper: Mapper) {
        let lit = litRadial
        stroke(ctx, ellipsePath(g, mapper: mapper, scale: 1), lit: lit == .outline || lit == .outside)
        if g.feather > 0 {
            stroke(ctx, ellipsePath(g, mapper: mapper, scale: 1 + g.feather / 100), dashed: true, lit: lit == .feather)
        }
        let handles = radialHandlePoints(g, mapper: mapper)
        for p in handles.x + handles.y { dot(ctx, at: p, radius: 4) }
        dot(ctx, at: mapper.view(g.center), radius: lit == .inside || lit == .center ? 6 : 4)
        // The angle knob on a short stem off the +x end.
        let stem = CGMutablePath()
        stem.move(to: handles.x[0])
        let knob = radialKnob(g, mapper: mapper)
        stem.addLine(to: knob)
        stroke(ctx, stem)
        dot(ctx, at: knob, radius: hoverZone == .knob ? 6 : 5, fill: .systemYellow)
        dot(ctx, at: radialFeatherHandle(g, mapper: mapper), radius: hoverZone == .featherDot ? 6 : 4, fill: .systemTeal)
    }

    // MARK: Zones

    /// The gradient zone under a view point, dots first.
    private func zone(at view: NSPoint, mapper: Mapper) -> Hover? {
        switch component?.shape {
        case .linear(let g):
            return .linear(GradientHandles.linearZone(at: view, start: mapper.view(g.start), end: mapper.view(g.end)))
        case .radial(let g):
            if distance(view, radialKnob(g, mapper: mapper)) <= Self.handleSlop { return .knob }
            if distance(view, radialFeatherHandle(g, mapper: mapper)) <= Self.handleSlop { return .featherDot }
            let local = radialLocal(g, view, mapper: mapper)
            return .radial(GradientHandles.radialZone(
                local: CGPoint(x: local.x, y: local.y), radiusX: g.radiusX * mapper.long, radiusY: g.radiusY * mapper.long,
                feather: g.feather, scale: Double(mapper.scale)))
        default:
            return nil
        }
    }

    /// The pointer's angle about the ellipse's centre, degrees in the mask's
    /// frame (clockwise on screen, y down): what the recipe's angle means.
    private func radialPointerAngle(_ g: EditRecipe.RadialGradient, _ view: NSPoint, mapper: Mapper) -> Double {
        let p = mapper.mask(view)
        let dx = (p.x - g.center.x) * mapper.frame.width, dy = (p.y - g.center.y) * mapper.frame.height
        return atan2(dy, dx) * 180 / .pi
    }

    /// The pointer's angle about the linear gradient's midpoint, in view space.
    private func linearPointerAngle(_ g: EditRecipe.LinearGradient, _ view: NSPoint, mapper: Mapper) -> Double {
        let s = mapper.view(g.start), e = mapper.view(g.end)
        return atan2(view.y - (s.y + e.y) / 2, view.x - (s.x + e.x) / 2)
    }

    private func drawPoints(_ selection: EditRecipe.AISelection, in ctx: CGContext, mapper: Mapper) {
        for p in selection.include { dot(ctx, at: mapper.view(p), radius: 6, fill: .systemGreen) }
        for p in selection.exclude { dot(ctx, at: mapper.view(p), radius: 6, fill: .systemRed) }
    }

    /// The mask picture landed: keep drawing only what it doesn't hold yet.
    func maskShown(_ layer: EditRecipe.Layer) {
        guard var live, layer.id == live.layer else { return }
        guard let component = layer.mask.components.first(where: { $0.id == live.component }),
              case .brush(let brush) = component.shape, live.index < brush.strokes.count else { return }
        live.shown = brush.strokes[live.index].points.count
        self.live = live.ended && live.shown >= live.points.count ? nil : live
        needsDisplay = true
    }

    /// The part of the stroke the picture doesn't show yet, as a soft round
    /// brush: the hard core opaque and the falloff at half, composited as one
    /// layer so overlapping dabs don't build up, then faded to the preview's
    /// strength. Erasing shows as a pale band over the red.
    private func drawLive(_ live: LiveStroke, layer: EditRecipe.Layer, in ctx: CGContext, mapper: Mapper) {
        // An undo or a layer change took the stroke away.
        guard layer.id == live.layer, let state else { self.live = nil; return }
        let from = max(live.shown - 1, 0)
        var points = live.points.dropFirst(from).map(mapper.view)
        var radii = (from..<live.points.count).map { live.radius(at: $0) * mapper.long * mapper.scale }
        if !live.ended, drag != nil, let hover {
            points.append(hover)
            radii.append(radii.last ?? live.radius * mapper.long * mapper.scale)
        }
        guard !points.isEmpty else { return }
        // The width follows the pressure, so the band is the union of the
        // dabs rather than one stroked line; both passes are single fills, so
        // nothing builds up where the band overlaps itself.
        let outer = Self.brushOutline(points, radii: radii)
        let inner = Self.brushOutline(points, radii: radii.map { max($0 * live.hardness / 100, 0.5) })

        let strength = state.showMask ? DevelopMaskPreviewView.shownAlpha : DevelopMaskPreviewView.editingAlpha
        let red = DevelopMaskWorker.red
        let color = live.erases ? NSColor(white: 1, alpha: 1)
                                : NSColor(srgbRed: red.r, green: red.g, blue: red.b, alpha: 1)
        ctx.saveGState()
        ctx.setAlpha(CGFloat(strength) * live.flow / 100 * (live.erases ? 0.6 : 1))
        ctx.beginTransparencyLayer(auxiliaryInfo: nil)
        ctx.addPath(outer)
        ctx.setFillColor(color.withAlphaComponent(0.5).cgColor)
        ctx.fillPath(using: .winding)
        ctx.addPath(inner)
        ctx.setFillColor(color.cgColor)
        ctx.fillPath(using: .winding)
        ctx.endTransparencyLayer()
        ctx.restoreGState()
    }

    /// The area a brush covers along `points` with a radius at each: a disc
    /// at every point and a quad between neighbours, every piece wound the
    /// same way so a nonzero fill is their union, however they overlap.
    static func brushOutline(_ points: [NSPoint], radii: [Double]) -> CGPath {
        let path = CGMutablePath()
        for (p, r) in zip(points, radii) {
            path.addArc(center: p, radius: max(r, 0.5), startAngle: 0, endAngle: 2 * .pi, clockwise: false)
            path.closeSubpath()
        }
        for i in 1..<max(points.count, 1) {
            let a = points[i - 1], b = points[i]
            let dx = b.x - a.x, dy = b.y - a.y
            let length = hypot(dx, dy)
            guard length > 0.01 else { continue }
            // The left normal, so the quad runs forward on one side and back
            // on the other: counter-clockwise, as the arcs are.
            let n = CGVector(dx: -dy / length, dy: dx / length)
            let ra = max(radii[i - 1], 0.5), rb = max(radii[i], 0.5)
            path.move(to: CGPoint(x: a.x - n.dx * ra, y: a.y - n.dy * ra))
            path.addLine(to: CGPoint(x: b.x - n.dx * rb, y: b.y - n.dy * rb))
            path.addLine(to: CGPoint(x: b.x + n.dx * rb, y: b.y + n.dy * rb))
            path.addLine(to: CGPoint(x: a.x + n.dx * ra, y: a.y + n.dy * ra))
            path.closeSubpath()
        }
        return path
    }

    /// Positions and sizes the lightweight `CAShapeLayer` brush cursor without
    /// triggering a full-view `draw(_:)` redraw on mouse movement.
    private func updateBrushCursor() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        defer { CATransaction.commit() }
        guard isEditing, let hover, let state, let mapper,
              case .brush = component?.shape else {
            brushCursorLayer.isHidden = true
            return
        }
        let r = state.brushRadius * mapper.long * mapper.scale
        let hardness = state.brushHardness
        if abs(r - lastCursorRadius) > 0.1 || hardness != lastCursorHardness {
            lastCursorRadius = r
            lastCursorHardness = hardness
            let outer = CGPath(ellipseIn: CGRect(x: -r, y: -r, width: 2 * r, height: 2 * r), transform: nil)
            brushOuterHalo.path = outer
            brushOuterLine.path = outer
            if hardness < 95 {
                let innerR = r * hardness / 100
                let inner = CGPath(ellipseIn: CGRect(x: -innerR, y: -innerR, width: 2 * innerR, height: 2 * innerR), transform: nil)
                brushInnerHalo.path = inner
                brushInnerLine.path = inner
                brushInnerHalo.isHidden = false
                brushInnerLine.isHidden = false
            } else {
                brushInnerHalo.isHidden = true
                brushInnerLine.isHidden = true
            }
        }
        brushCursorLayer.position = hover
        brushCursorLayer.isHidden = false
    }

    // MARK: - Cursor

    override func mouseMoved(with event: NSEvent) {
        let view = convert(event.locationInWindow, from: nil)
        hover = view
        updateBrushCursor()
        hoverZone = isInteractive ? mapper.flatMap { zone(at: view, mapper: $0) } : nil
        updateCursor()
    }

    override func mouseEntered(with event: NSEvent) { mouseMoved(with: event) }

    override func mouseExited(with event: NSEvent) {
        hover = nil
        hoverZone = nil
        updateBrushCursor()
        if live != nil { needsDisplay = true }
    }

    override func cursorUpdate(with event: NSEvent) { updateCursor() }

    /// The cursor names the zone: a hand to move, a two-headed arrow along
    /// the direction a line or an outline will go, a turning arrow to
    /// rotate. The brush's circle and the AI points keep the crosshair.
    private func updateCursor() {
        guard isInteractive || isPicking else { return }
        cursor().set()
    }

    private func cursor() -> NSCursor {
        guard let mapper, let hover else { return .crosshair }
        if let drag {
            switch drag {
            case .linearMove, .radialMove: return .closedHand
            case .linearRotate, .radialRotate, .radialKnob: return MaskCursors.rotate
            case .linearLine, .radialResize, .radialFeather: return resizeCursor(at: hover, mapper: mapper)
            default: return .crosshair
            }
        }
        switch hoverZone {
        case .linear(.inside), .radial(.inside), .radial(.center): return .openHand
        case .linear(.outside), .radial(.outside), .knob: return MaskCursors.rotate
        case .linear(.start), .linear(.end), .radial(.outline), .radial(.feather), .featherDot:
            return resizeCursor(at: hover, mapper: mapper)
        case nil: return .crosshair
        }
    }

    /// The two-headed arrow turned to the direction the grab moves along:
    /// the axis for a linear line, the ray from the centre for an ellipse.
    private func resizeCursor(at view: NSPoint, mapper: Mapper) -> NSCursor {
        switch component?.shape {
        case .linear(let g):
            let s = mapper.view(g.start), e = mapper.view(g.end)
            return MaskCursors.resize(angle: atan2(e.y - s.y, e.x - s.x))
        case .radial(let g):
            let c = mapper.view(g.center)
            return MaskCursors.resize(angle: atan2(view.y - c.y, view.x - c.x))
        default:
            return .crosshair
        }
    }

    // MARK: - Mouse

    override func mouseDown(with event: NSEvent) {
        if isPicking {
            pick(at: convert(event.locationInWindow, from: nil))
            return
        }
        guard isInteractive, let model, let state, let layer = activeLayer, let component, let mapper else { return }
        let view = convert(event.locationInWindow, from: nil)
        let p = mapper.mask(view)
        hover = view
        updateBrushCursor()

        switch component.shape {
        case .brush:
            // A retouch layer: ⌥-click sets the source, and the source marker
            // drags. Everything else paints the target as a brush mask does.
            if let retouch = layer.retouch {
                if event.modifierFlags.contains(.option) {
                    if let centroid = targetCentroid(of: layer) {
                        let source = NormalizedPoint(x: min(max(p.x, 0), 1), y: min(max(p.y, 0), 1))
                        model.updateLayer(layer.id, name: String(localized: "Set Source")) {
                            $0.retouch?.offset = .init(x: source.x - centroid.x, y: source.y - centroid.y)
                        }
                    } else {
                        NSSound.beep()   // nothing painted yet: no target to point from
                    }
                    needsDisplay = true
                    return
                }
                if let centroid = targetCentroid(of: layer) {
                    let marker = mapper.view(NormalizedPoint(x: centroid.x + retouch.offset.x,
                                                             y: centroid.y + retouch.offset.y))
                    if distance(view, marker) <= Self.handleSlop * 1.5 {
                        model.beginGesture()
                        drag = .retouchSource(centroid: centroid)
                        needsDisplay = true
                        return
                    }
                }
            }
            model.beginGesture()
            // The panel's switch, ⌥ for one stroke, or the pen turned round.
            let erases = state.erases || event.modifierFlags.contains(.option) || state.penIsEraser
            let pressure = pressure(of: event)
            let stroke = EditRecipe.BrushStrokes.Stroke(
                points: [p], radius: state.brushRadius, hardness: state.brushHardness,
                flow: state.brushFlow, isEraser: erases, pressures: pressure.map { [$0] },
                pressureSizes: state.pressureSizes, pressureFlows: state.pressureFlows)
            var index = 0
            model.updateLayer(layer.id, live: true) { layer in
                guard let c = layer.mask.components.firstIndex(where: { $0.id == component.id }),
                      case .brush(var brush) = layer.mask.components[c].shape else { return }
                index = brush.strokes.count
                brush.strokes.append(stroke)
                layer.mask.components[c].shape = .brush(brush)
            }
            drag = .stroke(layer: layer.id, component: component.id, start: index, last: p, lastPressure: pressure)
            live = LiveStroke(layer: layer.id, component: component.id, index: index, points: [p],
                              pressures: stroke.pressures, radius: stroke.radius, hardness: stroke.hardness,
                              flow: stroke.flow, erases: erases, pressureSizes: stroke.pressureSizes)

        // Gradients: ⌘-drag draws afresh from here; otherwise the zone under
        // the pointer decides, and a press on no zone is a press on nothing.
        // The gesture begins only once something will move, so a miss
        // leaves no undo step behind.
        case .linear(let g):
            if event.modifierFlags.contains(.command) {
                model.beginGesture()
                drag = .newLinear
                setLinear(layer.id, component.id, .init(start: p, end: p))
                break
            }
            switch GradientHandles.linearZone(at: view, start: mapper.view(g.start), end: mapper.view(g.end)) {
            case .start: drag = .linearLine(start: true, from: g)
            case .end: drag = .linearLine(start: false, from: g)
            case .inside: drag = .linearMove(grab: p, from: g)
            case .outside: drag = .linearRotate(grabAngle: linearPointerAngle(g, view, mapper: mapper), from: g)
            }
            model.beginGesture()

        case .radial(let g):
            if event.modifierFlags.contains(.command) {
                model.beginGesture()
                drag = .newRadial(center: p)
                var fresh = g
                fresh.center = p
                fresh.radiusX = 0.001
                fresh.radiusY = 0.001
                fresh.angle = 0
                setRadial(layer.id, component.id, fresh)
                break
            }
            switch zone(at: view, mapper: mapper) {
            case .knob: drag = .radialKnob
            case .featherDot, .radial(.feather): drag = .radialFeather
            case .radial(.center), .radial(.inside): drag = .radialMove(grab: p, from: g)
            case .radial(.outline):
                let local = radialLocal(g, view, mapper: mapper)
                let weights = GradientHandles.resizeWeights(
                    local: CGPoint(x: local.x, y: local.y), radiusX: g.radiusX * mapper.long, radiusY: g.radiusY * mapper.long)
                drag = .radialResize(weights: weights, anchored: event.modifierFlags.contains(.option), from: g)
            case .radial(.outside): drag = .radialRotate(grabAngle: radialPointerAngle(g, view, mapper: mapper), from: g)
            case .linear, nil: break
            }
            if drag != nil { model.beginGesture() }

        case .select(var selection):
            let exclude = event.modifierFlags.contains(.option)
            // A click on a point removes it.
            let near: (NormalizedPoint) -> Bool = { mapper.view($0).distance(to: view) <= Self.handleSlop }
            if let i = selection.include.firstIndex(where: near) {
                selection.include.remove(at: i)
            } else if let i = selection.exclude.firstIndex(where: near) {
                selection.exclude.remove(at: i)
            } else if exclude {
                selection.exclude.append(p)
            } else {
                selection.include.append(p)
            }
            model.updateLayer(layer.id, name: String(localized: "Selection Point")) { layer in
                guard let c = layer.mask.components.firstIndex(where: { $0.id == component.id }) else { return }
                layer.mask.components[c].shape = .select(selection)
            }
            model.masksChanged()

        default:
            break
        }
        needsDisplay = true
    }

    override func mouseDragged(with event: NSEvent) {
        guard let model, let drag, let mapper, let layer = activeLayer else { return }
        let view = convert(event.locationInWindow, from: nil)
        let p = mapper.mask(view)
        hover = view
        updateBrushCursor()

        switch drag {
        case .stroke(let layerID, let componentID, let index, let last, let lastPressure):
            let pressure = pressure(of: event)
            // A point is worth storing when the brush has moved a quarter of
            // its current radius, or when the pen has pressed harder or
            // softer where it stands: that changes the dab too.
            let radius = max(live?.radius(at: max((live?.points.count ?? 1) - 1, 0)) ?? state?.brushRadius ?? 0.04, 0.001)
            let moved = pixels(last, p, frame: mapper.frame) >= radius * mapper.long / 4
            let pressed = abs((pressure ?? 1) - (lastPressure ?? 1)) >= 0.05
            guard moved || pressed else { break }
            model.updateLayer(layerID, live: true) { layer in
                guard let c = layer.mask.components.firstIndex(where: { $0.id == componentID }),
                      case .brush(var brush) = layer.mask.components[c].shape, index < brush.strokes.count else { return }
                brush.strokes[index].points.append(p)
                Self.append(pressure, to: &brush.strokes[index].pressures, count: brush.strokes[index].points.count)
                layer.mask.components[c].shape = .brush(brush)
            }
            live?.points.append(p)
            if var live { Self.append(pressure, to: &live.pressures, count: live.points.count); self.live = live }
            self.drag = .stroke(layer: layerID, component: componentID, start: index, last: p, lastPressure: pressure)

        case .linearLine, .linearMove, .linearRotate, .newLinear:
            guard let comp = component, case .linear(var g) = comp.shape else { break }
            let shift = event.modifierFlags.contains(.shift)
            switch drag {
            case .linearLine(let start, let from):
                let s = mapper.view(from.start), e = mapper.view(from.end)
                if start {
                    g.start = mapper.mask(GradientHandles.slid(s, toward: e, to: view))
                } else {
                    g.end = mapper.mask(GradientHandles.slid(e, toward: s, to: view))
                }
            case .linearMove(let grab, let from):
                let dx = p.x - grab.x, dy = p.y - grab.y
                g.start = .init(x: from.start.x + dx, y: from.start.y + dy)
                g.end = .init(x: from.end.x + dx, y: from.end.y + dy)
            case .linearRotate(let grabAngle, let from):
                let turned = GradientHandles.rotated(
                    start: mapper.view(from.start), end: mapper.view(from.end), grabAngle: grabAngle,
                    pointerAngle: linearPointerAngle(from, view, mapper: mapper), snap: shift)
                g.start = mapper.mask(turned.start)
                g.end = mapper.mask(turned.end)
            case .newLinear:
                g.end = p
            default: break
            }
            setLinear(layer.id, comp.id, g)

        case .retouchSource(let centroid):
            let source = NormalizedPoint(x: min(max(p.x, 0), 1), y: min(max(p.y, 0), 1))
            model.updateLayer(layer.id, live: true) {
                $0.retouch?.offset = .init(x: source.x - centroid.x, y: source.y - centroid.y)
            }

        case .radialMove, .radialResize, .radialKnob, .radialRotate, .radialFeather, .newRadial:
            guard let comp = component, case .radial(var g) = comp.shape else { break }
            let shift = event.modifierFlags.contains(.shift)
            switch drag {
            case .radialMove(let grab, let from):
                g.center = .init(x: from.center.x + p.x - grab.x, y: from.center.y + p.y - grab.y)
            case .radialResize(let weights, let anchored, let from):
                // Everything from the gradient as grabbed: the pointer in its
                // axes, the radii it had, and (with Option) the centre it
                // moves from, so a drag never chases its own last step.
                let local = radialLocal(from, view, mapper: mapper)
                let sized = GradientHandles.resized(
                    from: from.radiusX * mapper.long, from.radiusY * mapper.long, local: CGPoint(x: local.x, y: local.y),
                    weights: weights, proportional: shift, anchored: anchored, minimumRadius: 0.002 * mapper.long)
                g.radiusX = sized.radiusX / mapper.long
                g.radiusY = sized.radiusY / mapper.long
                // The centre's shift is in the ellipse's axes; back into the frame.
                let t = from.angle * .pi / 180
                let dx = sized.centerShift.x * cos(t) - sized.centerShift.y * sin(t)
                let dy = sized.centerShift.x * sin(t) + sized.centerShift.y * cos(t)
                g.center = .init(x: from.center.x + dx / mapper.frame.width, y: from.center.y + dy / mapper.frame.height)
            case .radialKnob:
                // Clockwise on screen: y runs down in the mask's frame.
                var degrees = radialPointerAngle(g, view, mapper: mapper)
                if shift { degrees = (degrees / GradientHandles.snapDegrees).rounded() * GradientHandles.snapDegrees }
                g.angle = degrees
            case .radialRotate(let grabAngle, let from):
                g.angle = GradientHandles.rotatedAngle(
                    from: from.angle, grabAngle: grabAngle,
                    pointerAngle: radialPointerAngle(from, view, mapper: mapper), snap: shift)
            case .radialFeather:
                let local = radialLocal(g, view, mapper: mapper)
                g.feather = GradientHandles.feather(local: CGPoint(x: local.x, y: local.y),
                                                    radiusX: g.radiusX * mapper.long, radiusY: g.radiusY * mapper.long)
            case .newRadial:
                let dx = (p.x - g.center.x) * mapper.frame.width, dy = (p.y - g.center.y) * mapper.frame.height
                g.radiusX = max(abs(dx) / mapper.long, 0.002)
                g.radiusY = max(abs(dy) / mapper.long, 0.002)
            default: break
            }
            setRadial(layer.id, comp.id, g)
        }
        updateCursor()
        needsDisplay = true
    }

    /// Keeps a stroke's pressures one per point. The first pressure to
    /// arrive mid-stroke (a trackpad's events start just after the press)
    /// is taken for the points before it; a device that stops reporting
    /// keeps the last value.
    private static func append(_ pressure: Double?, to pressures: inout [Double]?, count: Int) {
        switch (pressure, pressures) {
        case (nil, nil): return
        case (let p?, nil): pressures = Array(repeating: p, count: count)
        case (let p?, var list?):
            list.append(p)
            pressures = list
        case (nil, var list?):
            list.append(list.last ?? 1)
            pressures = list
        }
    }

    override func mouseUp(with event: NSEvent) {
        forcePressure = nil
        guard let model, let drag else { return }
        self.drag = nil
        switch drag {
        case .stroke:
            live?.ended = true
            // The picture may already hold every point: nothing more lands.
            // With Show Mask off the red goes with the mouse button.
            if let live, live.shown >= live.points.count || state?.showMask != true { self.live = nil }
            model.endGesture(String(localized: "Brush Stroke"))
        case .retouchSource: model.endGesture(String(localized: "Move Source"))
        case .linearLine, .linearMove, .linearRotate, .newLinear: model.endGesture(String(localized: "Gradient"))
        case .radialMove, .radialResize, .radialKnob, .radialRotate, .radialFeather, .newRadial:
            model.endGesture(String(localized: "Gradient"))
        }
        // The zone under the pointer may have changed with the shape.
        if let mapper, let hover { hoverZone = zone(at: hover, mapper: mapper) }
        updateCursor()
        needsDisplay = true
    }

    private func setLinear(_ layerID: UUID, _ componentID: UUID, _ g: EditRecipe.LinearGradient) {
        model?.updateLayer(layerID, live: true) { layer in
            guard let c = layer.mask.components.firstIndex(where: { $0.id == componentID }) else { return }
            layer.mask.components[c].shape = .linear(g)
        }
    }

    private func setRadial(_ layerID: UUID, _ componentID: UUID, _ g: EditRecipe.RadialGradient) {
        model?.updateLayer(layerID, live: true) { layer in
            guard let c = layer.mask.components.firstIndex(where: { $0.id == componentID }) else { return }
            layer.mask.components[c].shape = .radial(g)
        }
    }

    /// The range eyedropper's click: sets the active range component from
    /// the colour or brightness under the pointer, as one undo step.
    private func pick(at view: NSPoint) {
        guard let model, let document = (superview as? NSScrollView)?.documentView,
              let layerID = activeLayer?.id, let component else { return }
        let point = document.convert(view, from: self)
        Task {
            let sample = await model.sampleColor(at: point)
            model.overlayTool = .mask
            guard let sample else {
                NSSound.beep()
                return
            }
            model.updateLayer(layerID, name: String(localized: "Pick Range")) { layer in
                guard let index = layer.mask.components.firstIndex(where: { $0.id == component.id }) else { return }
                switch layer.mask.components[index].shape {
                case .colorRange(var range):
                    range.hue = sample.hue
                    layer.mask.components[index].shape = .colorRange(range)
                case .luminanceRange(var range):
                    range.low = max(sample.luminance - 0.1, 0)
                    range.high = min(sample.luminance + 0.1, 1)
                    layer.mask.components[index].shape = .luminanceRange(range)
                default:
                    break
                }
            }
        }
    }

    private func distance(_ a: NSPoint, _ b: NSPoint) -> CGFloat { hypot(a.x - b.x, a.y - b.y) }

    // MARK: - The viewer keeps zoom and pan

    override func scrollWheel(with event: NSEvent) { superview?.scrollWheel(with: event) }
    override func magnify(with event: NSEvent) { superview?.magnify(with: event) }
    override func smartMagnify(with event: NSEvent) { superview?.smartMagnify(with: event) }
}

private extension NSPoint {
    func distance(to other: NSPoint) -> CGFloat { hypot(x - other.x, y - other.y) }
}
