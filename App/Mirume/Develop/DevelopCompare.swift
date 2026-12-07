import AppKit
import MirumeDevelop

/// The compare chrome over the develop canvas: the wipe's draggable divider,
/// or split's separator and the Before / After labels. Sibling of the crop
/// overlay — same mechanism: floats over the clip view framed to it
/// (`MediaScrollView`'s `layout`), geometry re-pathed on every viewport or
/// model change as `CAShapeLayer` paths, never `drawRect`, and transparent to
/// the mouse (hitTest nil) except where the wipe's handle is. Off hides the
/// view entirely.
///
/// All geometry is taken from the *document view's* bounds via `convert` —
/// the same source of truth the crop overlay maps through, so pan and zoom
/// are already accounted for. What the model contributes is the *semantics*:
/// which mode is up and where the divider's fraction stands. In wipe the
/// document is the edited picture and `compareDivider` is a fraction of its
/// width; in split the document is the doubled size the model computed and
/// the separator stands at half of it — the boundary between the halves.
@MainActor
final class DevelopCompareOverlayView: NSView {
    weak var model: DevelopModel? {
        didSet {
            guard model !== oldValue else { return }
            observe()
            refresh()
        }
    }

    /// The divider's line, drawn twice for readability on any picture: a dark
    /// wider stroke beneath the white one, the crop overlay's pairing.
    private let lineShadow = CAShapeLayer()
    private let line = CAShapeLayer()
    private let handle = CAShapeLayer()
    private let chevrons = CAShapeLayer()
    private let beforeLabel = CATextLayer()
    private let afterLabel = CATextLayer()
    /// The two labels' laid-out sizes, for the fade test.
    private var beforeSize: CGSize = .zero
    private var afterSize: CGSize = .zero

    /// The grab band around the divider, in points.
    private static let hitBand: CGFloat = 12
    /// How close a dragged divider must pass to half to stay there.
    private static let snapDistance = 0.03
    /// Label inset from the picture's top edge, and the slack a half needs
    /// beyond the label before the label fades.
    private static let labelInset: CGFloat = 12
    private static let labelPadding: CGFloat = 10

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        layer?.backgroundColor = .clear
        lineShadow.fillColor = nil
        lineShadow.strokeColor = NSColor.black.withAlphaComponent(0.5).cgColor
        lineShadow.lineWidth = 3
        line.fillColor = nil
        line.strokeColor = NSColor.white.cgColor
        line.lineWidth = 1
        handle.fillColor = NSColor.white.cgColor
        handle.strokeColor = NSColor.black.withAlphaComponent(0.6).cgColor
        handle.lineWidth = 0.5
        chevrons.fillColor = NSColor.black.withAlphaComponent(0.75).cgColor
        // Path, frame and hidden never animate — the divider follows every
        // scroll frame. Opacity is deliberately left alone: the labels are
        // the one thing here allowed to move gradually.
        for shape in [lineShadow, line, handle, chevrons] {
            shape.actions = ["path": NSNull(), "hidden": NSNull(), "frame": NSNull(), "bounds": NSNull(), "position": NSNull()]
            layer?.addSublayer(shape)
            shape.isHidden = true
        }
        beforeLabel.string = Self.label("Before")
        afterLabel.string = Self.label("After")
        for label in [beforeLabel, afterLabel] {
            label.actions = ["path": NSNull(), "hidden": NSNull(), "frame": NSNull(), "bounds": NSNull(), "position": NSNull()]
            label.contentsScale = window?.backingScaleFactor ?? NSScreen.main?.backingScaleFactor ?? 2
            label.shadowColor = NSColor.black.cgColor
            label.shadowOpacity = 0.7
            label.shadowRadius = 2
            label.shadowOffset = .zero
            label.isWrapped = false
            layer?.addSublayer(label)
            label.isHidden = true
        }
        beforeSize = Self.labelSize(beforeLabel)
        afterSize = Self.labelSize(afterLabel)
        addTrackingArea(NSTrackingArea(
            rect: .zero,
            options: [.activeInKeyWindow, .inVisibleRect, .mouseMoved, .cursorUpdate],
            owner: self, userInfo: nil))
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    /// The wipe's divider is the only thing the compare chrome takes from the
    /// viewer's mouse; every other point, and every other mode, belongs to
    /// the viewer — the crop overlay's arrangement.
    override func hitTest(_ point: NSPoint) -> NSView? {
        // AppKit hands the point in the superview's coordinates; the divider
        // below is computed in this view's.
        guard let model, model.compareMode == .wipe, !isHidden,
              frame.contains(point),
              let divider = geometry()?.divider else { return nil }
        let here = convert(point, from: superview)
        return abs(here.x - divider) <= Self.hitBand ? self : nil
    }

    override var acceptsFirstResponder: Bool { false }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override var mouseDownCanMoveWindow: Bool { false }

    override func layout() {
        super.layout()
        for shape in [lineShadow, line, handle, chevrons] { shape.frame = bounds }
        for label in [beforeLabel, afterLabel] {
            label.contentsScale = window?.backingScaleFactor ?? 2
        }
        refresh()
    }

    // MARK: - Following the model

    private func observe() {
        guard let model else { return }
        withObservationTracking {
            _ = model.compareMode
            _ = model.compareDivider
            _ = model.documentSize
        } onChange: { [weak self] in
            Task { @MainActor in
                guard let self else { return }
                self.refresh()
                self.observe()
            }
        }
    }

    /// The scroll view moved, zoomed or resized.
    func viewportChanged() { refresh() }

    // MARK: - Geometry

    private var documentView: NSView? { (superview as? NSScrollView)?.documentView }

    /// The document's rect in this view, and the divider x in it. Nil when
    /// there is nothing on screen to draw over.
    private func geometry() -> (rect: CGRect, divider: CGFloat)? {
        guard let document = documentView else { return nil }
        let bounds = document.bounds
        guard bounds.width > 0, bounds.height > 0 else { return nil }
        let rect = convert(bounds, from: document)
        guard rect.width > 0, rect.height > 0 else { return nil }
        // Wipe: a fraction of the picture's width. Split: the boundary
        // between the doubled document's halves. In wipe the document *is*
        // the picture, so the divider's fraction maps straight on; in split
        // the document is exactly the doubled size the model computed, and
        // half of it is the boundary.
        let fraction = model?.compareMode == .wipe ? (model?.compareDivider ?? 0.5) : 0.5
        return (rect, rect.minX + rect.width * CGFloat(fraction))
    }

    // MARK: - Drawing

    private func refresh() {
        guard let model, model.compareMode != .off, let (rect, divider) = geometry() else {
            for shape in [lineShadow, line, handle, chevrons] { shape.isHidden = true }
            for label in [beforeLabel, afterLabel] { label.isHidden = true }
            return
        }
        let mode = model.compareMode
        lineShadow.isHidden = false
        line.isHidden = false
        let linePath = CGMutablePath()
        linePath.move(to: CGPoint(x: divider, y: rect.minY))
        linePath.addLine(to: CGPoint(x: divider, y: rect.maxY))
        lineShadow.path = linePath
        line.path = linePath

        // The handle exists only in wipe: split has no interaction at all.
        handle.isHidden = mode != .wipe
        chevrons.isHidden = mode != .wipe
        if mode == .wipe {
            let size = CGSize(width: 30, height: 20)
            let pill = CGRect(x: divider - size.width / 2, y: rect.midY - size.height / 2,
                              width: size.width, height: size.height)
            handle.path = CGPath(roundedRect: pill, cornerWidth: size.height / 2,
                                 cornerHeight: size.height / 2, transform: nil)
            // ⇄: a left-pointing head left of centre, a right-pointing one
            // right of it, so the shape names the drag it enables.
            let marks = CGMutablePath()
            for (offset, direction) in [(-5.0, -1.0), (5.0, 1.0)] {
                let centre = divider + CGFloat(offset)
                let dy = CGFloat(3.5)
                marks.move(to: CGPoint(x: centre + CGFloat(direction) * 3.5, y: rect.midY))
                marks.addLine(to: CGPoint(x: centre - CGFloat(direction) * 1.5, y: rect.midY + dy))
                marks.addLine(to: CGPoint(x: centre - CGFloat(direction) * 1.5, y: rect.midY - dy))
                marks.closeSubpath()
            }
            chevrons.path = marks
        }

        refreshLabel(beforeLabel, size: beforeSize, half: rect.minX...divider, top: rect.maxY)
        refreshLabel(afterLabel, size: afterSize, half: divider...rect.maxX, top: rect.maxY)
    }

    /// A label centred in its half, near the picture's top — gone, fading
    /// over 0.15 s, when its half has no room for it.
    private func refreshLabel(_ label: CATextLayer, size: CGSize, half: ClosedRange<CGFloat>, top: CGFloat) {
        guard !half.isEmpty else { label.isHidden = true; return }
        label.isHidden = false
        let width = half.upperBound - half.lowerBound
        label.frame = CGRect(x: half.lowerBound, y: top - Self.labelInset - size.height,
                             width: width, height: size.height)
        let fits = width >= size.width + 2 * Self.labelPadding
        guard label.opacity != (fits ? 1 : 0) else { return }
        CATransaction.begin()
        CATransaction.setAnimationDuration(0.15)
        label.opacity = fits ? 1 : 0
        CATransaction.commit()
    }

    // MARK: - Cursor and mouse

    private func overDivider(_ point: NSPoint) -> Bool {
        guard let model, model.compareMode == .wipe,
              let divider = geometry()?.divider else { return false }
        return abs(point.x - divider) <= Self.hitBand
    }

    private func updateCursor(at point: NSPoint) {
        // Unlike the crop overlay, this view is mostly *not* a cursor zone —
        // only the divider's band is — so leaving the band has to hand the
        // cursor back, or the ⇄ outstays its welcome. Compare on means no
        // tool is, so the viewer's picture cursor is the plain arrow.
        guard let model, model.compareMode == .wipe else { return }
        if overDivider(point) {
            NSCursor.resizeLeftRight.set()
        } else {
            NSCursor.arrow.set()
        }
    }

    override func mouseMoved(with event: NSEvent) { updateCursor(at: convert(event.locationInWindow, from: nil)) }
    override func cursorUpdate(with event: NSEvent) { updateCursor(at: convert(event.locationInWindow, from: nil)) }

    override func mouseDown(with event: NSEvent) {
        guard let model, overDivider(convert(event.locationInWindow, from: nil)) else { return }
        // Double-click resets the divider to half — the same place the
        // drag's snapping makes for, stated once.
        if event.clickCount == 2 {
            model.compareDivider = 0.5
            // A reset persists at once: it is one write, not a drag.
            model.persistCompareDivider()
            return
        }
        dragging = true
        NSCursor.resizeLeftRight.push()
    }

    private var dragging = false

    override func mouseDragged(with event: NSEvent) {
        guard dragging, let model, let document = documentView else { return }
        // Window → overlay first (from: nil — the location is in window
        // coordinates, and this view need not sit at the window's origin),
        // then overlay → document.
        let point = document.convert(convert(event.locationInWindow, from: nil), from: self)
        var fraction = point.x / max(document.bounds.width, 1)
        fraction = min(max(fraction, 0), 1)
        if abs(fraction - 0.5) <= Self.snapDistance { fraction = 0.5 }
        // Raw: the property's didSet clamps and pushes to the canvas — the
        // persistence waits for the drag to end.
        model.compareDivider = fraction
    }

    override func mouseUp(with event: NSEvent) {
        guard dragging else { return }
        dragging = false
        NSCursor.pop()
        // The drag's one persistent write, here rather than per tick.
        model?.persistCompareDivider()
    }

    // The viewer keeps zoom and pan: a hover over the divider never eats a
    // scroll or pinch it did not ask for.
    override func scrollWheel(with event: NSEvent) { superview?.scrollWheel(with: event) }
    override func magnify(with event: NSEvent) { superview?.magnify(with: event) }
    override func smartMagnify(with event: NSEvent) { superview?.smartMagnify(with: event) }

    // MARK: - Label text

    private static func label(_ key: String) -> NSAttributedString {
        let text = NSMutableAttributedString(string: String(localized: String.LocalizationValue(key)))
        let paragraph = NSMutableParagraphStyle()
        paragraph.alignment = .center
        text.addAttributes([
            .font: NSFont.systemFont(ofSize: 11, weight: .semibold),
            .foregroundColor: NSColor.white,
            .paragraphStyle: paragraph,
        ], range: NSRange(location: 0, length: text.length))
        return text
    }

    private static func labelSize(_ label: CATextLayer) -> CGSize {
        (label.string as? NSAttributedString)?.size() ?? .zero
    }
}