import AppKit
import MirumeCore
import MirumeDB
import MirumeDevelop
import Observation

/// The aspect the crop frame keeps while it is dragged: set by a preset in
/// the Crop section, cleared by "Original", a crop reset or another photo.
/// `width / height` in picture pixels. Shift locks the current aspect for one
/// drag without storing anything.
@MainActor
@Observable
final class CropAspectLock {
    var aspect: Double?
}

/// The viewer's on-canvas tools: the crop frame and the white-balance
/// eyedropper. It floats over the clip view like the canvas, and is
/// transparent to the mouse (`hitTest` nil) until a tool is active, so the
/// viewer keeps every gesture otherwise. Drawing is a handful of
/// `CAShapeLayer`s, re-pathed on a viewport or crop change, never `drawRect`.
@MainActor
final class DevelopOverlayView: NSView {
    weak var model: DevelopModel? {
        didSet {
            guard model !== oldValue else { return }
            observe()
            refresh()
            reportCropping()
        }
    }

    private let dim = CAShapeLayer()
    private let outline = CAShapeLayer()
    private let frameLine = CAShapeLayer()
    private let grid = CAShapeLayer()
    private let handles = CAShapeLayer()
    /// Keystone guides: the lines, and a dot at each end.
    private let guideLines = CAShapeLayer()
    private let guideEnds = CAShapeLayer()
    /// The guide being drawn or moved: its index and which end follows the
    /// pointer (true = end, false = start).
    private var guideDrag: (index: Int, movesEnd: Bool)?

    /// Handle visual and hit sizes, in points.
    private static let handleSize: CGFloat = 8
    private static let hitSlop: CGFloat = 7
    /// Smallest crop, of the frame, per axis.
    private static let minimum = 0.02

    private struct Edges: OptionSet {
        let rawValue: Int
        static let left = Edges(rawValue: 1)
        static let right = Edges(rawValue: 2)
        static let top = Edges(rawValue: 4)      // normalised y = min, the picture's top
        static let bottom = Edges(rawValue: 8)
        var isCorner: Bool { !isDisjoint(with: [.left, .right]) && !isDisjoint(with: [.top, .bottom]) }
    }

    private enum Drag {
        case resize(Edges)
        case move
        /// A fresh frame, anchored where the press began.
        case fresh(CGPoint)
    }

    private struct ActiveDrag {
        let kind: Drag
        let start: CGPoint        // normalised
        let origin: NormalizedRect
        var began = false
        var last: NormalizedRect
    }

    private var active: ActiveDrag?
    private var trackedTargetID: AnyHashable?

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        layer?.backgroundColor = .clear
        dim.fillRule = .evenOdd
        dim.fillColor = NSColor.black.withAlphaComponent(0.55).cgColor
        outline.fillColor = nil
        outline.strokeColor = NSColor.black.withAlphaComponent(0.45).cgColor
        outline.lineWidth = 3
        frameLine.fillColor = nil
        frameLine.strokeColor = NSColor.white.cgColor
        frameLine.lineWidth = 1
        grid.fillColor = nil
        grid.strokeColor = NSColor.white.withAlphaComponent(0.55).cgColor
        grid.lineWidth = 0.5
        handles.fillColor = NSColor.white.cgColor
        handles.strokeColor = NSColor.black.withAlphaComponent(0.6).cgColor
        handles.lineWidth = 0.5
        guideLines.fillColor = nil
        guideLines.strokeColor = NSColor.systemYellow.cgColor
        guideLines.lineWidth = 1.5
        guideLines.shadowColor = NSColor.black.cgColor
        guideLines.shadowOpacity = 0.6
        guideLines.shadowRadius = 1
        guideLines.shadowOffset = .zero
        guideEnds.fillColor = NSColor.systemYellow.cgColor
        guideEnds.strokeColor = NSColor.black.withAlphaComponent(0.6).cgColor
        guideEnds.lineWidth = 0.5
        for shape in [dim, outline, grid, frameLine, handles, guideLines, guideEnds] {
            shape.actions = ["path": NSNull(), "hidden": NSNull(), "frame": NSNull(), "bounds": NSNull(), "position": NSNull()]
            layer?.addSublayer(shape)
            shape.isHidden = true
        }
        addTrackingArea(NSTrackingArea(
            rect: .zero,
            options: [.activeInKeyWindow, .inVisibleRect, .mouseMoved, .cursorUpdate, .mouseEnteredAndExited],
            owner: self, userInfo: nil))
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    /// A press on a handle is a crop gesture, never a window drag — whatever
    /// the window's style says about moving by its background.
    override var mouseDownCanMoveWindow: Bool { false }

    /// Told when the crop tool turns on or off, so the viewer can inset the
    /// picture and give the frame and its handles room on every side.
    var onCroppingChanged: ((Bool) -> Void)?
    private var reportedCropping = false

    private func reportCropping() {
        let cropping = model?.overlayTool == .crop
        guard cropping != reportedCropping else { return }
        reportedCropping = cropping
        onCroppingChanged?(cropping)
    }

    override func mouseExited(with event: NSEvent) {
        if active == nil { model?.cropGestureEngaged = false }
        model?.pointerLeft()
    }

    override var acceptsFirstResponder: Bool { false }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func hitTest(_ point: NSPoint) -> NSView? {
        guard let model, model.overlayTool != .none, model.overlayTool != .mask,
              model.overlayTool != .pickRange, !isHidden,
              frame.contains(point) else { return nil }
        return self
    }

    override func layout() {
        super.layout()
        for shape in [dim, outline, grid, frameLine, handles, guideLines, guideEnds] { shape.frame = bounds }
        refresh()
    }

    // MARK: - Following the model

    private func observe() {
        guard let model else { return }
        withObservationTracking {
            let tool = model.overlayTool
            _ = model.target?.id
            switch tool {
            case .crop:
                _ = model.cropRect
                _ = model.recipe.geometry?.angle
                _ = model.orientedFrameSize
                _ = model.documentSize
            case .keystone:
                _ = model.keystoneGuides
                _ = model.orientedFrameSize
                _ = model.documentSize
            case .none, .whiteBalance, .mask, .pickRange:
                break
            }
        } onChange: { [weak self] in
            Task { @MainActor in
                guard let self else { return }
                self.modelChanged()
                self.observe()
            }
        }
    }

    private func modelChanged() {
        let id = model?.target.map { AnyHashable($0.id) }
        if id != trackedTargetID {
            trackedTargetID = id
            model?.cropAspectLock.aspect = nil
        }
        if model?.overlayTool != .crop {
            active = nil
            model?.cropGestureEngaged = false
        }
        refresh()
        reportCropping()
    }

    /// The scroll view moved, zoomed or resized.
    func viewportChanged() { refresh() }

    // MARK: - Geometry

    private var documentView: NSView? { (superview as? NSScrollView)?.documentView }

    /// The crop in this view's coordinates (origin bottom-left), and the whole
    /// document's.
    private func viewRects(of crop: NormalizedRect) -> (crop: NSRect, document: NSRect)? {
        guard let document = documentView else { return nil }
        let size = document.bounds.size
        guard size.width > 0, size.height > 0 else { return nil }
        let rect = NSRect(x: crop.x * size.width, y: (1 - crop.y - crop.height) * size.height,
                          width: crop.width * size.width, height: crop.height * size.height)
        return (convert(rect, from: document), convert(document.bounds, from: document))
    }

    /// A point of this view as a point of the picture, normalised, origin top-left.
    private func normalized(_ point: NSPoint) -> CGPoint? {
        guard let document = documentView else { return nil }
        let size = document.bounds.size
        guard size.width > 0, size.height > 0 else { return nil }
        let p = document.convert(point, from: self)
        return CGPoint(x: p.x / size.width, y: 1 - p.y / size.height)
    }

    // MARK: - Drawing

    private func refresh() {
        refreshGuides()
        let cropping = model?.overlayTool == .crop
        for shape in [dim, outline, frameLine, handles] { shape.isHidden = !cropping }
        grid.isHidden = !(cropping && active?.began == true)
        guard cropping, let model, let rects = viewRects(of: active?.last ?? model.cropRect) else { return }
        let rect = rects.crop

        let shade = CGMutablePath()
        let angle = model.recipe.geometry?.angle ?? 0
        if abs(angle) > 1e-9, let document = documentView {
            let poly = GeometryMath.rotatedFramePolygon(angle: angle, size: document.bounds.size)
            let points = poly.compactMap { viewPoint($0) }
            if points.count >= 3 {
                shade.addLines(between: points)
                shade.closeSubpath()
            } else {
                shade.addRect(rects.document)
            }
        } else {
            shade.addRect(rects.document)
        }
        shade.addRect(rect)
        dim.path = shade

        let frame = CGPath(rect: rect, transform: nil)
        outline.path = frame
        frameLine.path = frame

        let lines = CGMutablePath()
        for i in 1...2 {
            let f = CGFloat(i) / 3
            lines.move(to: CGPoint(x: rect.minX + rect.width * f, y: rect.minY))
            lines.addLine(to: CGPoint(x: rect.minX + rect.width * f, y: rect.maxY))
            lines.move(to: CGPoint(x: rect.minX, y: rect.minY + rect.height * f))
            lines.addLine(to: CGPoint(x: rect.maxX, y: rect.minY + rect.height * f))
        }
        grid.path = lines

        let h = Self.handleSize
        let marks = CGMutablePath()
        for x in [rect.minX, rect.midX, rect.maxX] {
            for y in [rect.minY, rect.midY, rect.maxY] where !(x == rect.midX && y == rect.midY) {
                marks.addRect(CGRect(x: x - h / 2, y: y - h / 2, width: h, height: h))
            }
        }
        handles.path = marks
    }

    private func refreshGuides() {
        let on = model?.overlayTool == .keystone
        guideLines.isHidden = !on
        guideEnds.isHidden = !on
        guard on, let model else { return }
        let lines = CGMutablePath()
        let ends = CGMutablePath()
        let r: CGFloat = 3.5
        for guide in model.keystoneGuides {
            guard let a = viewPoint(guide.start), let b = viewPoint(guide.end) else { continue }
            lines.move(to: a)
            lines.addLine(to: b)
            for p in [a, b] { ends.addEllipse(in: CGRect(x: p.x - r, y: p.y - r, width: 2 * r, height: 2 * r)) }
        }
        guideLines.path = lines
        guideEnds.path = ends
    }

    /// A normalised picture point (origin top-left) in this view.
    private func viewPoint(_ p: CGPoint) -> CGPoint? {
        guard let document = documentView else { return nil }
        let size = document.bounds.size
        return convert(CGPoint(x: p.x * size.width, y: (1 - p.y) * size.height), from: document)
    }

    /// Most guides a correction uses: two verticals and two horizontals.
    private static let maxGuides = 4

    private func keystoneDown(at point: NSPoint) {
        guard let model, let start = normalized(point) else { return }
        // Grab the nearest end within reach, else start a new line.
        var nearest: (Int, Bool, CGFloat)?
        for (i, guide) in model.keystoneGuides.enumerated() {
            for (isEnd, p) in [(false, guide.start), (true, guide.end)] {
                guard let v = viewPoint(p) else { continue }
                let d = hypot(v.x - point.x, v.y - point.y)
                if d <= Self.hitSlop + 3, d < (nearest?.2 ?? .infinity) { nearest = (i, isEnd, d) }
            }
        }
        if let nearest {
            guideDrag = (nearest.0, nearest.1)
            return
        }
        var guides = model.keystoneGuides
        if guides.count >= Self.maxGuides { guides.removeFirst() }
        let clamped = CGPoint(x: min(max(start.x, 0), 1), y: min(max(start.y, 0), 1))
        guides.append(.init(clamped, clamped))
        model.keystoneGuides = guides
        guideDrag = (guides.count - 1, true)
    }

    private func keystoneDragged(to point: NSPoint) {
        guard let model, let drag = guideDrag, drag.index < model.keystoneGuides.count,
              let p = normalized(point) else { return }
        let clamped = CGPoint(x: min(max(p.x, 0), 1), y: min(max(p.y, 0), 1))
        if drag.movesEnd { model.keystoneGuides[drag.index].end = clamped }
        else { model.keystoneGuides[drag.index].start = clamped }
    }

    private func keystoneUp() {
        guard let model, let drag = guideDrag, drag.index < model.keystoneGuides.count else { return }
        guideDrag = nil
        // A click that never became a line is not a guide.
        let guide = model.keystoneGuides[drag.index]
        if let a = viewPoint(guide.start), let b = viewPoint(guide.end), hypot(a.x - b.x, a.y - b.y) < 6 {
            model.keystoneGuides.remove(at: drag.index)
        }
    }

    // MARK: - Hit testing

    private func edges(at point: NSPoint, in rect: NSRect) -> Edges {
        let slop = Self.hitSlop
        guard point.x >= rect.minX - slop, point.x <= rect.maxX + slop,
              point.y >= rect.minY - slop, point.y <= rect.maxY + slop else { return [] }
        var found: Edges = []
        let dl = abs(point.x - rect.minX), dr = abs(point.x - rect.maxX)
        let db = abs(point.y - rect.minY), dt = abs(point.y - rect.maxY)
        if dl <= slop, dl <= dr { found.insert(.left) } else if dr <= slop { found.insert(.right) }
        // View y is up; the picture's top is the view's maxY.
        if dt <= slop, dt <= db { found.insert(.top) } else if db <= slop { found.insert(.bottom) }
        return found
    }

    private func updateCursor(at point: NSPoint) {
        guard let model else { return }
        switch model.overlayTool {
        case .none, .mask, .pickRange:
            return
        case .whiteBalance, .keystone:
            NSCursor.crosshair.set()
        case .crop:
            guard let rects = viewRects(of: active?.last ?? model.cropRect) else { return }
            let found = edges(at: point, in: rects.crop)
            model.cropGestureEngaged = active != nil || !found.isEmpty
            if !found.isEmpty {
                resizeCursor(found).set()
            } else if rects.crop.contains(point) {
                (active == nil ? NSCursor.openHand : NSCursor.closedHand).set()
            } else {
                NSCursor.crosshair.set()
            }
        }
    }

    private func resizeCursor(_ found: Edges) -> NSCursor {
        let position: NSCursor.FrameResizePosition
        switch (found.contains(.left), found.contains(.right), found.contains(.top), found.contains(.bottom)) {
        case (true, _, true, _): position = .topLeft
        case (_, true, true, _): position = .topRight
        case (true, _, _, true): position = .bottomLeft
        case (_, true, _, true): position = .bottomRight
        case (true, _, _, _): position = .left
        case (_, true, _, _): position = .right
        case (_, _, true, _): position = .top
        default: position = .bottom
        }
        return NSCursor.frameResize(position: position, directions: .all)
    }

    override func mouseMoved(with event: NSEvent) {
        let point = convert(event.locationInWindow, from: nil)
        updateCursor(at: point)
        // The histogram's marker follows the pointer over the picture.
        if let model, let document = documentView {
            model.pointerMoved(toDocumentPoint: document.convert(point, from: self))
        }
    }
    override func cursorUpdate(with event: NSEvent) { updateCursor(at: convert(event.locationInWindow, from: nil)) }

    // MARK: - Mouse

    override func mouseDown(with event: NSEvent) {
        guard let model else { return }
        let point = convert(event.locationInWindow, from: nil)
        switch model.overlayTool {
        case .none, .mask, .pickRange:
            return
        case .whiteBalance:
            guard let document = documentView else { return }
            model.pickWhiteBalance(at: document.convert(point, from: self))
            model.overlayTool = .none
        case .keystone:
            keystoneDown(at: point)
        case .crop:
            guard let rects = viewRects(of: model.cropRect), let start = normalized(point) else { return }
            let found = edges(at: point, in: rects.crop)
            if found.isEmpty, rects.crop.contains(point), event.clickCount == 2 {
                model.overlayTool = .none
                return
            }
            let kind: Drag
            if !found.isEmpty {
                kind = .resize(found)
            } else if rects.crop.contains(point) {
                kind = .move
                NSCursor.closedHand.set()
            } else {
                let angle = model.recipe.geometry?.angle ?? 0
                let frame = documentView?.bounds.size ?? .zero
                let anchor = GeometryMath.clampPointToRotatedFrame(start, angle: angle, size: frame)
                kind = .fresh(anchor)
            }
            active = ActiveDrag(kind: kind, start: start, origin: model.cropRect, last: model.cropRect)
            model.cropGestureEngaged = true
        }
    }

    override func mouseDragged(with event: NSEvent) {
        if model?.overlayTool == .keystone {
            keystoneDragged(to: convert(event.locationInWindow, from: nil))
            return
        }
        guard let model, model.overlayTool == .crop, var drag = active,
              let now = normalized(convert(event.locationInWindow, from: nil)),
              let document = documentView else { return }
        let frame = document.bounds.size
        let pointer = CGPoint(x: min(max(now.x, 0), 1), y: min(max(now.y, 0), 1))
        let lock = model.cropAspectLock.aspect
            ?? (event.modifierFlags.contains(.shift)
                ? (drag.origin.width * frame.width) / max(drag.origin.height * frame.height, 1e-6)
                : nil)

        let angle = model.recipe.geometry?.angle ?? 0
        let next: NormalizedRect
        switch drag.kind {
        case .move:
            let o = drag.origin
            let raw = NormalizedRect(x: min(max(o.x + now.x - drag.start.x, 0), 1 - o.width),
                                     y: min(max(o.y + now.y - drag.start.y, 0), 1 - o.height),
                                     width: o.width, height: o.height)
            next = GeometryMath.constrainCrop(raw, angle: angle, size: frame)
        case .fresh(let anchor):
            let raw = Self.spanning(anchor: anchor, to: pointer, aspect: model.cropAspectLock.aspect, frame: frame)
            next = GeometryMath.clipCropToRotatedFrame(raw, anchor: anchor, angle: angle, size: frame)
        case .resize(let edges):
            let raw = Self.resized(drag.origin, edges: edges, to: pointer, aspect: lock, frame: frame)
            if abs(angle) > 1e-9 {
                if edges.isCorner {
                    let ax = edges.contains(.left) ? drag.origin.x + drag.origin.width : drag.origin.x
                    let ay = edges.contains(.top) ? drag.origin.y + drag.origin.height : drag.origin.y
                    next = GeometryMath.clipCropToRotatedFrame(
                        raw, anchor: CGPoint(x: ax, y: ay), angle: angle, size: frame)
                } else if lock != nil {
                    let anchor: CGPoint
                    if !edges.isDisjoint(with: [.left, .right]) {
                        let ax = edges.contains(.left) ? drag.origin.x + drag.origin.width : drag.origin.x
                        anchor = CGPoint(x: ax, y: drag.origin.y + drag.origin.height / 2)
                    } else {
                        let ay = edges.contains(.top) ? drag.origin.y + drag.origin.height : drag.origin.y
                        anchor = CGPoint(x: drag.origin.x + drag.origin.width / 2, y: ay)
                    }
                    next = GeometryMath.clipCropToRotatedFrame(raw, anchor: anchor, angle: angle, size: frame)
                } else {
                    next = GeometryMath.clipEdgeCropToRotatedFrame(
                        from: drag.origin, to: raw, angle: angle, size: frame)
                }
            } else {
                next = raw
            }
        }

        let phase: DevelopModel.GesturePhase = drag.began ? .changed : .began
        drag.began = true
        drag.last = next
        active = drag
        model.setCrop(next, phase: phase)
        grid.isHidden = false
        refresh()
        updateCursor(at: convert(event.locationInWindow, from: nil))
    }

    override func mouseUp(with event: NSEvent) {
        if model?.overlayTool == .keystone {
            keystoneUp()
            return
        }
        guard let model, let drag = active else { return }
        active = nil
        if drag.began { model.setCrop(drag.last, phase: .ended) }
        grid.isHidden = true
        refresh()
        updateCursor(at: convert(event.locationInWindow, from: nil))
    }

    // MARK: - The viewer keeps zoom and pan

    override func scrollWheel(with event: NSEvent) { superview?.scrollWheel(with: event) }
    override func magnify(with event: NSEvent) { superview?.magnify(with: event) }
    override func smartMagnify(with event: NSEvent) { superview?.smartMagnify(with: event) }

    // MARK: - Resize math (normalised, origin top-left; `frame` is in pixels)

    /// A frame between a fixed corner and the pointer, in either direction.
    private static func spanning(anchor: CGPoint, to pointer: CGPoint, aspect: Double?, frame: CGSize) -> NormalizedRect {
        let dx = pointer.x - anchor.x, dy = pointer.y - anchor.y
        let sx: Double = dx < 0 ? -1 : (dx == 0 && anchor.x > 0.5 ? -1 : 1)
        let sy: Double = dy < 0 ? -1 : (dy == 0 && anchor.y > 0.5 ? -1 : 1)
        var w = abs(dx), h = abs(dy)
        if let aspect, aspect > 0 {
            var wp = w * frame.width, hp = h * frame.height
            if wp / max(hp, 1e-6) > aspect { hp = wp / aspect } else { wp = hp * aspect }
            w = wp / frame.width
            h = hp / frame.height
        }
        w = max(w, minimum)
        h = max(h, minimum)
        if let aspect, aspect > 0 {
            // The minimum may have broken the aspect on one axis.
            let wp = w * frame.width, hp = h * frame.height
            if wp / hp > aspect { h = wp / aspect / frame.height } else { w = hp * aspect / frame.width }
        }
        let roomX = sx > 0 ? 1 - anchor.x : anchor.x
        let roomY = sy > 0 ? 1 - anchor.y : anchor.y
        let k = min(1, roomX / w, roomY / h)
        w *= k
        h *= k
        return NormalizedRect(x: sx > 0 ? anchor.x : anchor.x - w, y: sy > 0 ? anchor.y : anchor.y - h,
                              width: w, height: h)
    }

    private static func resized(_ r: NormalizedRect, edges: Edges, to p: CGPoint, aspect: Double?, frame: CGSize) -> NormalizedRect {
        let x1 = r.x + r.width, y1 = r.y + r.height
        if edges.isCorner {
            let ax = edges.contains(.left) ? x1 : r.x
            let ay = edges.contains(.top) ? y1 : r.y
            return spanning(anchor: CGPoint(x: ax, y: ay), to: p, aspect: aspect, frame: frame)
        }
        var out = r
        if !edges.isDisjoint(with: [.left, .right]) {
            let fixed = edges.contains(.left) ? x1 : r.x
            var w = max(abs(p.x - fixed), minimum)
            // Never past the frame on the moving side.
            w = min(w, edges.contains(.left) ? fixed : 1 - fixed)
            if let aspect, aspect > 0 {
                var h = w * frame.width / aspect / frame.height
                if h > 1 {
                    h = 1
                    w = h * aspect * frame.height / frame.width
                }
                let cy = r.y + r.height / 2
                out.y = min(max(cy - h / 2, 0), 1 - h)
                out.height = h
            }
            out.width = w
            out.x = edges.contains(.left) ? fixed - w : fixed
        } else {
            let fixed = edges.contains(.top) ? y1 : r.y
            var h = max(abs(p.y - fixed), minimum)
            h = min(h, edges.contains(.top) ? fixed : 1 - fixed)
            if let aspect, aspect > 0 {
                var w = h * frame.height * aspect / frame.width
                if w > 1 {
                    w = 1
                    h = w * frame.width / aspect / frame.height
                }
                let cx = r.x + r.width / 2
                out.x = min(max(cx - w / 2, 0), 1 - w)
                out.width = w
            }
            out.height = h
            out.y = edges.contains(.top) ? fixed - h : fixed
        }
        return out
    }
}
