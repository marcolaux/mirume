import AppKit
import Foundation
import SwiftUI

// Capture One's colour tools: the colour balance wheel, the Color Editor's
// hue-range wheel and the Basic tab's swatches. Everything here is Canvas
// drawing plus a DragGesture; the only state is what a drag needs to be
// relative (⌥ fine adjustment) and to bracket itself for undo.
//
// Angles are math angles throughout: degrees, 0° at 3 o'clock, counter-
// clockwise. Screen y points down, so `Polar` is the one place that flips it.

// MARK: - OKLCh

/// OKLCh ↔ linear sRGB (Björn Ottosson's OKLab). The hue rings are drawn in
/// OKLCh at constant lightness and chroma so every hue looks equally bright;
/// HSV rings do not (yellow glares, blue sinks).
nonisolated enum OKLCh {
    /// OKLCh (hue in degrees) to linear sRGB. Not clamped: out-of-gamut
    /// colours come back outside 0…1.
    static func oklchToLinearSRGB(lightness: Double, chroma: Double, hue: Double) -> SIMD3<Double> {
        let radians = hue * .pi / 180
        let a = chroma * cos(radians)
        let b = chroma * sin(radians)
        let l = pow(lightness + 0.3963377774 * a + 0.2158037573 * b, 3)
        let m = pow(lightness - 0.1055613458 * a - 0.0638541728 * b, 3)
        let s = pow(lightness - 0.0894841775 * a - 1.2914855480 * b, 3)
        return SIMD3(
            4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
            -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
            -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s)
    }

    /// Linear sRGB to OKLCh; hue is 0..<360 and 0 for greys.
    static func linearSRGBToOKLCh(_ rgb: SIMD3<Double>) -> (lightness: Double, chroma: Double, hue: Double) {
        let l = cbrt(0.4122214708 * rgb.x + 0.5363325363 * rgb.y + 0.0514459929 * rgb.z)
        let m = cbrt(0.2119034982 * rgb.x + 0.6806995451 * rgb.y + 0.1073969566 * rgb.z)
        let s = cbrt(0.0883024619 * rgb.x + 0.2817188376 * rgb.y + 0.6299787005 * rgb.z)
        let lightness = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s
        let a = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s
        let b = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s
        let chroma = (a * a + b * b).squareRoot()
        var hue = atan2(b, a) * 180 / .pi
        if hue < 0 { hue += 360 }
        if hue >= 360 { hue -= 360 }
        return (lightness, chroma, chroma < 1e-9 ? 0 : hue)
    }

    /// A display colour: clamped to the sRGB gamut and gamma encoded.
    static func color(lightness: Double, chroma: Double, hue: Double, opacity: Double = 1) -> Color {
        let linear = oklchToLinearSRGB(lightness: lightness, chroma: chroma, hue: hue)
        func encode(_ v: Double) -> Double {
            let c = min(max(v, 0), 1)
            return c <= 0.0031308 ? 12.92 * c : 1.055 * pow(c, 1 / 2.4) - 0.055
        }
        return Color(.sRGB, red: encode(linear.x), green: encode(linear.y), blue: encode(linear.z), opacity: opacity)
    }
}

// MARK: - Shared geometry

/// Math angles ↔ canvas points.
private enum Polar {
    static func point(_ center: CGPoint, radius: Double, degrees: Double) -> CGPoint {
        let radians = degrees * .pi / 180
        return CGPoint(x: center.x + radius * cos(radians), y: center.y - radius * sin(radians))
    }

    static func of(_ p: CGPoint, from center: CGPoint) -> (radius: Double, degrees: Double) {
        let dx = Double(p.x - center.x), dy = Double(center.y - p.y)
        return (hypot(dx, dy), normalized(atan2(dy, dx) * 180 / .pi))
    }

    /// An arc as a polyline: one-degree steps are smooth at any size here and
    /// sidestep addArc's clockwise-in-flipped-space convention.
    static func arc(_ center: CGPoint, radius: Double, from: Double, to: Double) -> Path {
        var path = Path()
        let steps = max(Int((abs(to - from) / 2).rounded(.up)), 1)
        for i in 0...steps {
            let p = point(center, radius: radius, degrees: from + (to - from) * Double(i) / Double(steps))
            if i == 0 { path.move(to: p) } else { path.addLine(to: p) }
        }
        return path
    }

    /// A pie slice from the centre out to `radius`.
    static func pie(_ center: CGPoint, radius: Double, from: Double, to: Double) -> Path {
        var path = Path()
        path.move(to: center)
        path.addLine(to: point(center, radius: radius, degrees: from))
        path.addPath(arc(center, radius: radius, from: from, to: to), transform: .identity)
        path.closeSubpath()
        return path
    }

    static func line(_ center: CGPoint, from inner: Double, to outer: Double, degrees: Double) -> Path {
        var path = Path()
        path.move(to: point(center, radius: inner, degrees: degrees))
        path.addLine(to: point(center, radius: outer, degrees: degrees))
        return path
    }

    /// Degrees into 0..<360.
    static func normalized(_ degrees: Double) -> Double {
        let r = degrees.truncatingRemainder(dividingBy: 360)
        let wrapped = r < 0 ? r + 360 : r
        return wrapped >= 360 ? 0 : wrapped
    }

    /// The shortest signed way from `b` to `a`, in -180...180.
    static func difference(_ a: Double, _ b: Double) -> Double {
        var d = (a - b).truncatingRemainder(dividingBy: 360)
        if d > 180 { d -= 360 }
        if d < -180 { d += 360 }
        return d
    }
}

/// The hue rings' gradients, built once. Conic gradients run clockwise on
/// screen from 3 o'clock, our hues run counter-clockwise, so stop `t` is hue
/// `-360 t`.
private enum RingGradient {
    static func make(lightness: Double, chroma: Double, opacity: Double) -> Gradient {
        let count = 72
        return Gradient(stops: (0...count).map { i in
            let t = Double(i) / Double(count)
            return .init(color: OKLCh.color(lightness: lightness, chroma: chroma,
                                            hue: Polar.normalized(-360 * t), opacity: opacity),
                         location: t)
        })
    }

    static let ring = make(lightness: 0.75, chroma: 0.15, opacity: 1)
    static let translucent = make(lightness: 0.75, chroma: 0.15, opacity: 0.5)
}

private func clamp(_ v: Double, _ range: ClosedRange<Double>) -> Double {
    min(max(v, range.lowerBound), range.upperBound)
}

private var isFineAdjust: Bool { NSEvent.modifierFlags.contains(.option) }

// MARK: - Colour balance wheel

/// Capture One's colour balance wheel: drag the puck to push shadows, mid-tones
/// or highlights toward a hue, and the arcs either side for saturation (left)
/// and lightness (right). Double-click the disc to zero the amount (the hue is
/// kept, so the direction survives), or an arc to zero it. ⌥ drags at a tenth
/// of the speed.
struct ColorWheel: View {
    @Binding var hue: Double
    @Binding var amount: Double
    @Binding var saturation: Double
    @Binding var lightness: Double
    var title: LocalizedStringKey? = nil
    let onGesture: (Bool) -> Void

    private enum Zone { case puck, saturation, lightness, ignored }

    private struct Active {
        var zone: Zone
        var lastLocation: CGPoint
        var lastAngle: Double
        /// The puck as a vector in the unit disc, y up.
        var puck: SIMD2<Double>
        /// Set once the pointer has travelled: a click alone, or the first
        /// click of a double-click, must not snap the puck to the pointer.
        var hasMoved = false
    }

    @State private var active: Active?

    /// Arc spans, in math degrees. Centre of each is zero.
    private static let saturationCentre = 180.0
    private static let lightnessCentre = 0.0
    private static let arcHalfSpan = 60.0

    private struct Layout {
        let center: CGPoint
        let h: Double
        init(size: CGSize) {
            center = CGPoint(x: size.width / 2, y: size.height / 2)
            h = Double(min(size.width, size.height)) / 2
        }
        var ringOuter: Double { h * 0.80 }
        var ringInner: Double { h * 0.70 }
        var disc: Double { h * 0.67 }
        var arc: Double { h * 0.92 }
    }

    var body: some View {
        VStack(spacing: 2) {
            if let title {
                Text(title)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            GeometryReader { proxy in
                let size = proxy.size
                Canvas { context, size in
                    draw(&context, size: size)
                }
                .contentShape(Rectangle())
                .gesture(drag(size: size))
                .simultaneousGesture(SpatialTapGesture(count: 2).onEnded { tap in
                    reset(at: tap.location, size: size)
                })
            }
            .aspectRatio(1, contentMode: .fit)
        }
        .help("Double-click to reset")
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(title ?? "Color Balance"))
        .accessibilityValue(Text("\(Int(amount.rounded())) percent"))
        .accessibilityAdjustableAction { direction in
            let step = direction == .increment ? 5.0 : -5.0
            onGesture(true)
            amount = clamp(amount + step, 0...100)
            onGesture(false)
        }
    }

    // MARK: Drawing

    private func draw(_ context: inout GraphicsContext, size: CGSize) {
        let layout = Layout(size: size)
        let c = layout.center

        // Hue ring.
        let ringRadius = (layout.ringOuter + layout.ringInner) / 2
        context.stroke(
            Path(ellipseIn: CGRect(x: c.x - ringRadius, y: c.y - ringRadius, width: ringRadius * 2, height: ringRadius * 2)),
            with: .conicGradient(RingGradient.ring, center: c),
            lineWidth: layout.ringOuter - layout.ringInner)

        // Disc, with guide lines through the centre.
        let disc = layout.disc
        let discRect = CGRect(x: c.x - disc, y: c.y - disc, width: disc * 2, height: disc * 2)
        context.fill(Path(ellipseIn: discRect), with: .color(Color(white: 0.11)))
        context.stroke(Path(ellipseIn: discRect), with: .color(.white.opacity(0.08)), lineWidth: 1)
        var guides = Path()
        guides.move(to: CGPoint(x: c.x - disc, y: c.y)); guides.addLine(to: CGPoint(x: c.x + disc, y: c.y))
        guides.move(to: CGPoint(x: c.x, y: c.y - disc)); guides.addLine(to: CGPoint(x: c.x, y: c.y + disc))
        context.stroke(guides, with: .color(.white.opacity(0.07)), lineWidth: 1)

        // Puck.
        let radius = clamp(amount, 0...100) / 100 * disc
        let puck = Polar.point(c, radius: radius, degrees: hue)
        if radius > 1 {
            context.stroke(Polar.line(c, from: 0, to: radius, degrees: hue), with: .color(.white.opacity(0.25)), lineWidth: 1)
        }
        let puckColor = OKLCh.color(lightness: 0.75, chroma: 0.15, hue: hue)
        let puckRect = CGRect(x: puck.x - 6, y: puck.y - 6, width: 12, height: 12)
        context.fill(Path(ellipseIn: puckRect), with: .color(puckColor.opacity(radius > 1 ? 1 : 0.4)))
        context.stroke(Path(ellipseIn: puckRect.insetBy(dx: -1, dy: -1)), with: .color(.black.opacity(0.7)), lineWidth: 1)
        context.stroke(Path(ellipseIn: puckRect), with: .color(.white), lineWidth: 1.5)

        // Saturation (left) and lightness (right) arcs.
        drawArc(&context, layout: layout, centre: Self.saturationCentre, reversed: true,
                value: saturation,
                from: Color(white: 0.5), to: OKLCh.color(lightness: 0.65, chroma: 0.22, hue: 25))
        drawArc(&context, layout: layout, centre: Self.lightnessCentre, reversed: false,
                value: lightness,
                from: Color(white: 0.12), to: Color(white: 0.95))
    }

    /// One value arc. `reversed` puts positive values toward the lower angle
    /// (the left arc, whose top is positive); the right arc's top is positive
    /// too, which is the higher angle.
    private func drawArc(_ context: inout GraphicsContext, layout: Layout, centre: Double,
                         reversed: Bool, value: Double, from: Color, to: Color) {
        let c = layout.center, r = layout.arc
        let span = Self.arcHalfSpan
        // Start at the negative end so the gradient runs negative → positive.
        let negative = reversed ? centre + span : centre - span
        let positive = reversed ? centre - span : centre + span
        let path = Polar.arc(c, radius: r, from: negative, to: positive)
        context.stroke(path,
                       with: .linearGradient(Gradient(colors: [from, to]),
                                             startPoint: Polar.point(c, radius: r, degrees: negative),
                                             endPoint: Polar.point(c, radius: r, degrees: positive)),
                       style: StrokeStyle(lineWidth: 5, lineCap: .round))
        // Zero mark.
        context.stroke(Polar.line(c, from: r - 6, to: r + 6, degrees: centre),
                       with: .color(.white.opacity(0.4)), lineWidth: 1)
        // Handle.
        let degrees = centre + (reversed ? -1 : 1) * clamp(value, -100...100) / 100 * span
        let p = Polar.point(c, radius: r, degrees: degrees)
        let rect = CGRect(x: p.x - 4.5, y: p.y - 4.5, width: 9, height: 9)
        context.fill(Path(ellipseIn: rect), with: .color(.white))
        context.stroke(Path(ellipseIn: rect), with: .color(.black.opacity(0.6)), lineWidth: 1)
    }

    // MARK: Interaction

    private func zone(at point: CGPoint, layout: Layout) -> Zone {
        let (r, a) = Polar.of(point, from: layout.center)
        if r <= layout.ringOuter * 1.02 { return .puck }
        // A little wider than the arcs so their ends are easy to hit.
        let margin = Self.arcHalfSpan + 12
        if abs(Polar.difference(a, Self.saturationCentre)) <= margin { return .saturation }
        if abs(Polar.difference(a, Self.lightnessCentre)) <= margin { return .lightness }
        return .ignored
    }

    private func drag(size: CGSize) -> some Gesture {
        DragGesture(minimumDistance: 0)
            .onChanged { gesture in
                let layout = Layout(size: size)
                let fine = isFineAdjust
                if active == nil {
                    let zone = zone(at: gesture.startLocation, layout: layout)
                    if zone != .ignored { onGesture(true) }
                    let h = hue * .pi / 180, m = clamp(amount, 0...100) / 100
                    active = Active(zone: zone, lastLocation: gesture.startLocation,
                                    lastAngle: Polar.of(gesture.startLocation, from: layout.center).degrees,
                                    puck: SIMD2(m * cos(h), m * sin(h)))
                }
                guard var state = active, state.zone != .ignored else { return }
                let location = gesture.location
                if !state.hasMoved {
                    guard hypot(location.x - gesture.startLocation.x, location.y - gesture.startLocation.y) > 2 else { return }
                    state.hasMoved = true
                }
                let angle = Polar.of(location, from: layout.center).degrees
                let step = Polar.difference(angle, state.lastAngle)
                switch state.zone {
                case .puck:
                    if fine {
                        state.puck += SIMD2(Double(location.x - state.lastLocation.x),
                                            Double(state.lastLocation.y - location.y)) / layout.disc * 0.1
                    } else {
                        state.puck = SIMD2(Double(location.x - layout.center.x),
                                           Double(layout.center.y - location.y)) / layout.disc
                    }
                    let length = (state.puck.x * state.puck.x + state.puck.y * state.puck.y).squareRoot()
                    if length > 1 { state.puck /= length }
                    let clamped = min(length, 1)
                    // Straight through the centre the angle is meaningless:
                    // keep the hue the user last had.
                    if clamped > 1e-4 { hue = Polar.normalized(atan2(state.puck.y, state.puck.x) * 180 / .pi) }
                    amount = clamped * 100
                case .saturation:
                    let scale = 100 / Self.arcHalfSpan
                    saturation = clamp(fine ? saturation - step * scale * 0.1
                                            : -Polar.difference(angle, Self.saturationCentre) * scale, -100...100)
                case .lightness:
                    let scale = 100 / Self.arcHalfSpan
                    lightness = clamp(fine ? lightness + step * scale * 0.1
                                           : Polar.difference(angle, Self.lightnessCentre) * scale, -100...100)
                case .ignored:
                    break
                }
                state.lastLocation = location
                state.lastAngle = angle
                active = state
            }
            .onEnded { _ in
                if let state = active, state.zone != .ignored { onGesture(false) }
                active = nil
            }
    }

    private func reset(at point: CGPoint, size: CGSize) {
        let target = zone(at: point, layout: Layout(size: size))
        guard target != .ignored else { return }
        onGesture(true)
        switch target {
        case .puck: amount = 0
        case .saturation: saturation = 0
        case .lightness: lightness = 0
        case .ignored: break
        }
        onGesture(false)
    }
}

// MARK: - Hue range editor

/// Capture One's Color Editor wheel: a range of hues with a core and a soft
/// edge. Drag inside to rotate the range, an edge line to widen or narrow it,
/// the tick on the ring to feather it. ⌥ drags at a tenth of the speed;
/// double-click inside resets width and smoothness.
struct HueRangeEditor: View {
    @Binding var hue: Double
    @Binding var width: Double
    @Binding var smoothness: Double
    var tint: Color = .accentColor
    /// Other ranges to draw faintly for context (centre, width), not editable.
    var others: [(hue: Double, width: Double)] = []
    let onGesture: (Bool) -> Void

    private enum Zone { case rotate, width, smoothness, ignored }

    private struct Active {
        var zone: Zone
        var lastAngle: Double
        var lastDistance: Double
        /// Pointer-to-centre offset at the grab, so a rotation does not jump.
        var offset: Double
    }

    @State private var active: Active?

    private static let widthRange = 4.0...180.0
    private static let defaultWidth = 30.0
    private static let defaultSmoothness = 20.0

    private struct Layout {
        let center: CGPoint
        let h: Double
        init(size: CGSize) {
            center = CGPoint(x: size.width / 2, y: size.height / 2)
            h = Double(min(size.width, size.height)) / 2
        }
        var ringOuter: Double { h * 0.96 }
        var ringInner: Double { h * 0.80 }
        var handleInner: Double { ringOuter * 0.35 }
    }

    /// Feather on each side, in degrees; capped so both sides never overlap.
    private var feather: Double {
        let w = clamp(width, Self.widthRange)
        return min(w * clamp(smoothness, 0...100) / 100, (360 - w) / 2)
    }

    var body: some View {
        GeometryReader { proxy in
            let size = proxy.size
            Canvas { context, size in
                draw(&context, size: size)
            }
            .contentShape(Rectangle())
            .gesture(drag(size: size))
            .simultaneousGesture(SpatialTapGesture(count: 2).onEnded { tap in
                reset(at: tap.location, size: size)
            })
        }
        .aspectRatio(1, contentMode: .fit)
        .help("Double-click to reset")
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text("Hue range"))
        .accessibilityValue(Text("Hue \(Int(hue.rounded())) degrees, width \(Int(width.rounded())) degrees"))
        .accessibilityAdjustableAction { direction in
            let step = direction == .increment ? 5.0 : -5.0
            onGesture(true)
            hue = Polar.normalized(hue + step)
            onGesture(false)
        }
    }

    // MARK: Drawing

    private func draw(_ context: inout GraphicsContext, size: CGSize) {
        let layout = Layout(size: size)
        let c = layout.center
        let w = clamp(width, Self.widthRange), half = w / 2
        let f = feather
        let centre = Polar.normalized(hue)

        // Hue ring.
        let ringRadius = (layout.ringOuter + layout.ringInner) / 2
        context.stroke(
            Path(ellipseIn: CGRect(x: c.x - ringRadius, y: c.y - ringRadius, width: ringRadius * 2, height: ringRadius * 2)),
            with: .conicGradient(RingGradient.ring, center: c),
            lineWidth: layout.ringOuter - layout.ringInner)

        // Backdrop, so the translucent sector reads on the dark panel.
        let inner = layout.ringInner - 2
        let backdrop = CGRect(x: c.x - inner, y: c.y - inner, width: inner * 2, height: inner * 2)
        context.fill(Path(ellipseIn: backdrop), with: .color(Color(white: 0.11)))
        context.stroke(Path(ellipseIn: backdrop), with: .color(.white.opacity(0.08)), lineWidth: 1)

        // Other ranges: outlines only.
        for other in others {
            let oh = other.width / 2
            let from = other.hue - oh, to = other.hue + oh
            var outline = Polar.line(c, from: layout.handleInner, to: inner, degrees: from)
            outline.addPath(Polar.line(c, from: layout.handleInner, to: inner, degrees: to))
            outline.addPath(Polar.arc(c, radius: inner, from: from, to: to))
            context.stroke(outline, with: .color(.white.opacity(0.22)), lineWidth: 1)
        }

        // Feather: ten slices a side, fading out.
        if f > 0.05 {
            let slices = 10
            let each = f / Double(slices)
            for i in 0..<slices {
                let opacity = 0.4 * (1 - (Double(i) + 0.5) / Double(slices))
                let near = Double(i) * each
                context.fill(Polar.pie(c, radius: inner, from: centre + half + near, to: centre + half + near + each),
                             with: .color(tint.opacity(opacity)))
                context.fill(Polar.pie(c, radius: inner, from: centre - half - near - each, to: centre - half - near),
                             with: .color(tint.opacity(opacity)))
            }
        }

        // Core.
        context.fill(Polar.pie(c, radius: inner, from: centre - half, to: centre + half),
                     with: .conicGradient(RingGradient.translucent, center: c))

        // Core edges, feather limits on the ring, centre dot.
        for sign in [-1.0, 1.0] {
            let edge = centre + sign * half
            context.stroke(Polar.line(c, from: layout.handleInner, to: inner, degrees: edge),
                           with: .color(.white.opacity(0.9)), style: StrokeStyle(lineWidth: 1.5, lineCap: .round))
            let tick = centre + sign * (half + f)
            context.stroke(Polar.line(c, from: layout.ringInner, to: layout.ringOuter, degrees: tick),
                           with: .color(.black.opacity(0.7)), style: StrokeStyle(lineWidth: 4, lineCap: .round))
            context.stroke(Polar.line(c, from: layout.ringInner, to: layout.ringOuter, degrees: tick),
                           with: .color(.white), style: StrokeStyle(lineWidth: 2, lineCap: .round))
        }
        let dot = Polar.point(c, radius: inner * 0.82, degrees: centre)
        let dotRect = CGRect(x: dot.x - 4, y: dot.y - 4, width: 8, height: 8)
        context.fill(Path(ellipseIn: dotRect), with: .color(.white))
        context.stroke(Path(ellipseIn: dotRect), with: .color(.black.opacity(0.6)), lineWidth: 1)
    }

    // MARK: Interaction

    /// What a press at `point` grabs, and the pointer's angular distance from
    /// the range centre.
    private func zone(at point: CGPoint, layout: Layout) -> (zone: Zone, angle: Double, distance: Double) {
        let (r, a) = Polar.of(point, from: layout.center)
        let signed = Polar.difference(a, hue)
        let distance = abs(signed)
        let half = clamp(width, Self.widthRange) / 2
        let inner = layout.ringInner - 2

        let dot = Polar.point(layout.center, radius: inner * 0.82, degrees: hue)
        if hypot(Double(point.x - dot.x), Double(point.y - dot.y)) < 9 { return (.rotate, a, distance) }
        if r >= layout.ringInner * 0.96, r <= layout.ringOuter * 1.05, abs(distance - (half + feather)) < 5 {
            return (.smoothness, a, distance)
        }
        if r >= layout.handleInner, r < layout.ringInner * 0.96, abs(distance - half) < 6 {
            return (.width, a, distance)
        }
        if r <= layout.ringOuter * 1.02 { return (.rotate, a, distance) }
        return (.ignored, a, distance)
    }

    private func drag(size: CGSize) -> some Gesture {
        DragGesture(minimumDistance: 0)
            .onChanged { gesture in
                let layout = Layout(size: size)
                let fine = isFineAdjust
                if active == nil {
                    let hit = zone(at: gesture.startLocation, layout: layout)
                    if hit.zone != .ignored { onGesture(true) }
                    // Inside the range the grab keeps its offset from the
                    // centre; anywhere else on the wheel the centre snaps to it.
                    let inside = hit.distance <= clamp(width, Self.widthRange) / 2
                    active = Active(zone: hit.zone, lastAngle: hit.angle, lastDistance: hit.distance,
                                    offset: inside ? Polar.difference(hue, hit.angle) : 0)
                }
                guard var state = active, state.zone != .ignored else { return }
                let (_, angle) = Polar.of(gesture.location, from: layout.center)
                let distance = abs(Polar.difference(angle, hue))
                switch state.zone {
                case .rotate:
                    hue = Polar.normalized(fine ? hue + Polar.difference(angle, state.lastAngle) * 0.1
                                                : angle + state.offset)
                case .width:
                    width = clamp(fine ? width + (distance - state.lastDistance) * 2 * 0.1
                                       : distance * 2, Self.widthRange)
                case .smoothness:
                    let w = clamp(width, Self.widthRange)
                    let delta = (distance - state.lastDistance) / w * 100
                    smoothness = clamp(fine ? smoothness + delta * 0.1
                                            : (distance - w / 2) / w * 100, 0...100)
                case .ignored:
                    break
                }
                state.lastAngle = angle
                // Width and smoothness measure from the centre, which a width
                // change does not move, so the new distance is the next base.
                state.lastDistance = distance
                active = state
            }
            .onEnded { _ in
                if let state = active, state.zone != .ignored { onGesture(false) }
                active = nil
            }
    }

    private func reset(at point: CGPoint, size: CGSize) {
        let layout = Layout(size: size)
        let hit = zone(at: point, layout: layout)
        let half = clamp(width, Self.widthRange) / 2
        guard hit.zone != .ignored, hit.distance <= half + feather + 5 || hit.zone != .rotate else { return }
        onGesture(true)
        width = Self.defaultWidth
        smoothness = Self.defaultSmoothness
        onGesture(false)
    }
}

// MARK: - Swatches

/// The Basic tab's colour swatches: pick which colour range the sliders below
/// edit. A dot under a swatch says that range already has an adjustment.
struct ColorSwatchRow: View {
    struct Swatch: Identifiable {
        let id: String
        let color: Color
        let isModified: Bool
        let help: String
    }

    let swatches: [Swatch]
    @Binding var selection: String

    var body: some View {
        // Eight swatches must fit the narrowest inspector (240 pt): each takes
        // an equal share, up to 22 pt, rather than a fixed 22 + padding.
        HStack(spacing: 3) {
            ForEach(swatches) { swatch in
                let selected = swatch.id == selection
                Button {
                    selection = swatch.id
                } label: {
                    VStack(spacing: 3) {
                        RoundedRectangle(cornerRadius: 4)
                            .fill(swatch.color)
                            .aspectRatio(1, contentMode: .fit)
                            .frame(maxWidth: 22, maxHeight: 22)
                            .overlay(
                                RoundedRectangle(cornerRadius: 4)
                                    .strokeBorder(.black.opacity(0.35), lineWidth: 0.5))
                            .padding(2)
                            .overlay(
                                RoundedRectangle(cornerRadius: 6)
                                    .strokeBorder(Color.orange, lineWidth: 2)
                                    .opacity(selected ? 1 : 0))
                        Circle()
                            .fill(.secondary)
                            .frame(width: 4, height: 4)
                            .opacity(swatch.isModified ? 1 : 0)
                    }
                    .frame(maxWidth: .infinity)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(swatch.help)
                .accessibilityLabel(Text(swatch.help))
                .accessibilityValue(Text(swatch.isModified ? "Modified" : ""))
                .accessibilityAddTraits(selected ? .isSelected : [])
            }
        }
    }
}
