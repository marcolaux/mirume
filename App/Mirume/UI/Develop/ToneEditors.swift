import MirumeCore
import MirumeDevelop
import SwiftUI

/// The developed picture's histogram: red, green and blue as lines over a
/// filled luma, with clipping marked at the ends.
struct HistogramView: View {
    let histogram: Histogram?
    var showsLuma = true
    /// The colour under the pointer, display-encoded 0…1 per channel: a line
    /// per channel where that pixel is counted, and the values as numbers.
    var marker: SIMD3<Float>? = nil

    var body: some View {
        Canvas { context, size in
            context.fill(Path(CGRect(origin: .zero, size: size)), with: .color(.black.opacity(0.25)))
            for i in 1..<4 {
                let x = size.width * CGFloat(i) / 4
                context.stroke(Path { $0.move(to: .init(x: x, y: 0)); $0.addLine(to: .init(x: x, y: size.height)) },
                               with: .color(.white.opacity(0.06)))
            }
            guard let histogram else { return }
            // Square-root scaled, as every editor's is: a linear scale is one
            // spike and a flat line.
            let peak = sqrt(max(histogram.luma.max() ?? 0, histogram.red.max() ?? 0,
                                histogram.green.max() ?? 0, histogram.blue.max() ?? 0, 1e-6))
            func path(_ bins: [Float], closed: Bool) -> Path {
                Path { p in
                    let n = bins.count
                    p.move(to: CGPoint(x: 0, y: size.height))
                    for (i, v) in bins.enumerated() {
                        let x = size.width * CGFloat(i) / CGFloat(n - 1)
                        let y = size.height * (1 - CGFloat(sqrt(v) / peak) * 0.95)
                        p.addLine(to: CGPoint(x: x, y: y))
                    }
                    if closed {
                        p.addLine(to: CGPoint(x: size.width, y: size.height))
                        p.closeSubpath()
                    }
                }
            }
            if showsLuma {
                context.fill(path(histogram.luma, closed: true), with: .color(.white.opacity(0.18)))
            }
            context.stroke(path(histogram.red, closed: false), with: .color(.red.opacity(0.85)), lineWidth: 1)
            context.stroke(path(histogram.green, closed: false), with: .color(.green.opacity(0.85)), lineWidth: 1)
            context.stroke(path(histogram.blue, closed: false), with: .color(.blue.opacity(0.9)), lineWidth: 1)

            // Clipping: a mark at an end once more than 0.5% of pixels sit there.
            if histogram.clippedShadows > 0.005 {
                context.fill(Path(CGRect(x: 0, y: 0, width: 3, height: size.height)), with: .color(.blue))
            }
            if histogram.clippedHighlights > 0.005 {
                context.fill(Path(CGRect(x: size.width - 3, y: 0, width: 3, height: size.height)), with: .color(.red))
            }

            // The pointer's pixel: where each channel of it sits, and its
            // numbers in the 0…255 the bins are read in.
            guard let marker else { return }
            let channels: [(Float, Color)] = [(marker.x, .red), (marker.y, .green), (marker.z, .blue)]
            for (value, color) in channels {
                let x = (size.width * CGFloat(min(max(value, 0), 1))).rounded() + 0.5
                context.stroke(Path { $0.move(to: .init(x: x, y: 0)); $0.addLine(to: .init(x: x, y: size.height)) },
                               with: .color(color), lineWidth: 1)
            }
            let numbers = channels.map { String(Int((min(max($0.0, 0), 1) * 255).rounded())) }.joined(separator: "  ")
            context.draw(Text(verbatim: numbers).font(.caption2.monospacedDigit()).foregroundStyle(.white),
                         at: CGPoint(x: 6, y: 4), anchor: .topLeading)
        }
        .clipShape(RoundedRectangle(cornerRadius: 6))
    }
}

/// Renders `develop.histogram` inside a dedicated child view so parent tool
/// views (such as `AdjustTools`) do not observe per-frame histogram updates.
struct LiveHistogramBox: View {
    @Environment(DevelopModel.self) private var develop: DevelopModel?
    var showsLuma = true

    var body: some View {
        HistogramView(histogram: develop?.histogram, showsLuma: showsLuma)
    }
}

/// Which curve or levels channel is being edited.
enum ToneChannel: String, CaseIterable, Identifiable {
    case rgb, luma, red, green, blue
    var id: String { rawValue }

    var title: LocalizedStringKey {
        switch self {
        case .rgb: "RGB"
        case .luma: "Luma"
        case .red: "Red"
        case .green: "Green"
        case .blue: "Blue"
        }
    }

    var tint: Color {
        switch self {
        case .rgb, .luma: .white
        case .red: .red
        case .green: .green
        case .blue: .blue
        }
    }

    var curve: WritableKeyPath<EditRecipe.Curves, [EditRecipe.Curves.Point]> {
        switch self {
        case .rgb: \.rgb
        case .luma: \.luma
        case .red: \.red
        case .green: \.green
        case .blue: \.blue
        }
    }

    /// Levels has no luma channel.
    var levels: WritableKeyPath<EditRecipe.Levels, EditRecipe.Levels.Channel>? {
        switch self {
        case .rgb: \.rgb
        case .luma: nil
        case .red: \.red
        case .green: \.green
        case .blue: \.blue
        }
    }

    /// What VoiceOver calls this channel's curve editor: "Luma curve", not
    /// just "Luma", so the editor is findable among the tone tools.
    var accessibilityName: String {
        switch self {
        case .rgb: String(localized: "RGB curve")
        case .luma: String(localized: "Luma curve")
        case .red: String(localized: "Red curve")
        case .green: String(localized: "Green curve")
        case .blue: String(localized: "Blue curve")
        }
    }
}

/// A point curve over the histogram. Click to add a point, drag to move it,
/// drag it off the side or double-click it to remove it. The end points stay
/// at the ends.
struct CurveEditor: View {
    @Binding var points: [EditRecipe.Curves.Point]
    let channel: ToneChannel
    var histogram: Histogram? = nil
    let onGesture: (Bool) -> Void

    @State private var dragging: Int?
    @State private var hover: CGPoint?

    var body: some View {
        GeometryReader { proxy in
            let size = proxy.size
            ZStack {
                Group {
                    if let histogram {
                        HistogramView(histogram: histogram, showsLuma: true)
                    } else {
                        LiveHistogramBox(showsLuma: true)
                    }
                }
                .opacity(0.8)
                Canvas { context, size in
                    // Thirds grid and the identity diagonal.
                    for i in 1..<4 {
                        let t = CGFloat(i) / 4
                        var grid = Path()
                        grid.move(to: CGPoint(x: size.width * t, y: 0))
                        grid.addLine(to: CGPoint(x: size.width * t, y: size.height))
                        grid.move(to: CGPoint(x: 0, y: size.height * t))
                        grid.addLine(to: CGPoint(x: size.width, y: size.height * t))
                        context.stroke(grid, with: .color(.white.opacity(0.08)))
                    }
                    var diagonal = Path()
                    diagonal.move(to: CGPoint(x: 0, y: size.height))
                    diagonal.addLine(to: CGPoint(x: size.width, y: 0))
                    context.stroke(diagonal, with: .color(.white.opacity(0.15)), style: StrokeStyle(lineWidth: 1, dash: [3, 3]))

                    let curve = MonotoneCurve(points)
                    var line = Path()
                    for i in 0...200 {
                        let x = Double(i) / 200
                        let p = CGPoint(x: size.width * x, y: size.height * (1 - curve.value(at: x)))
                        if i == 0 { line.move(to: p) } else { line.addLine(to: p) }
                    }
                    context.stroke(line, with: .color(channel.tint), lineWidth: 1.5)
                    for (i, point) in points.enumerated() {
                        let rect = CGRect(x: size.width * point.x - 4, y: size.height * (1 - point.y) - 4, width: 8, height: 8)
                        context.fill(Path(rect), with: .color(i == dragging ? .accentColor : channel.tint))
                        context.stroke(Path(rect), with: .color(.black.opacity(0.6)), lineWidth: 1)
                    }
                }
            }
            .contentShape(Rectangle())
            .gesture(
                DragGesture(minimumDistance: 0)
                    .onChanged { gesture in drag(gesture, size: size) }
                    .onEnded { _ in endDrag() }
            )
            .simultaneousGesture(
                SpatialTapGesture(count: 2).onEnded { tap in removePoint(near: tap.location, size: size) }
            )
        }
        .aspectRatio(1, contentMode: .fit)
        .help("Click to add a point, drag to move it, double-click a point to remove it")
        // The pattern the colour balance wheel set: one adjustable element
        // whose value is said in words and whose steps do the one thing the
        // hand does — nudging the midtone.
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(verbatim: channel.accessibilityName))
        .accessibilityValue(Text(String(localized: "Midtone output \(midtoneOutput) percent")))
        .accessibilityAdjustableAction { direction in
            onGesture(true)
            adjustMidtone(by: direction == .increment ? 0.02 : -0.02)
            onGesture(false)
        }
    }

    /// The value the adjustable speaks: what the curve returns at its middle,
    /// as a percentage — 50 is the untouched curve.
    private var midtoneOutput: Int {
        Int((MonotoneCurve(points).value(at: 0.5) * 100).rounded())
    }

    /// The adjustable's step: the nearest interior point to the middle moves
    /// the way the hand would move it; with none, a middle point joins on the
    /// curve, the way a click away from every point adds one.
    private func adjustMidtone(by step: Double) {
        let midX = 0.5
        // Ends are not movable targets here: only the points between them.
        let interior = points.indices.dropFirst().dropLast()
        if let i = interior.min(by: { abs(points[$0].x - midX) < abs(points[$1].x - midX) }),
           abs(points[i].x - midX) < 0.25 {
            points[i].y = min(max(points[i].y + step, 0.01), 0.99)
        } else {
            var next = points
            next.append(.init(midX, min(max(MonotoneCurve(points).value(at: midX) + step, 0.01), 0.99)))
            next.sort { $0.x < $1.x }
            points = next
        }
    }

    private func unit(_ location: CGPoint, _ size: CGSize) -> CGPoint {
        CGPoint(x: min(max(location.x / max(size.width, 1), 0), 1),
                y: min(max(1 - location.y / max(size.height, 1), 0), 1))
    }

    private func index(near location: CGPoint, size: CGSize) -> Int? {
        points.indices.min { a, b in
            distance(points[a], location, size) < distance(points[b], location, size)
        }.flatMap { distance(points[$0], location, size) < 10 ? $0 : nil }
    }

    private func distance(_ point: EditRecipe.Curves.Point, _ location: CGPoint, _ size: CGSize) -> CGFloat {
        hypot(size.width * point.x - location.x, size.height * (1 - point.y) - location.y)
    }

    private func drag(_ gesture: DragGesture.Value, size: CGSize) {
        if dragging == nil {
            onGesture(true)
            if let hit = index(near: gesture.startLocation, size: size) {
                dragging = hit
            } else {
                // A press away from every point adds one on the curve there.
                let u = unit(gesture.startLocation, size)
                let y = MonotoneCurve(points).value(at: u.x)
                var next = points
                next.append(.init(u.x, y))
                next.sort { $0.x < $1.x }
                points = next
                dragging = next.firstIndex { abs($0.x - u.x) < 1e-9 }
            }
        }
        guard let i = dragging, points.indices.contains(i) else { return }
        let u = unit(gesture.location, size)
        let isEnd = i == 0 || i == points.count - 1
        var next = points
        if isEnd {
            // The ends move only vertically… and horizontally along their own
            // edge, Capture One style: black and white points of the curve.
            next[i] = .init(i == 0 ? min(u.x, points[1].x - 0.01) : max(u.x, points[i - 1].x + 0.01), u.y)
        } else {
            let lo = points[i - 1].x + 0.01, hi = points[i + 1].x - 0.01
            next[i] = .init(min(max(u.x, lo), hi), u.y)
        }
        points = next
    }

    private func endDrag() {
        dragging = nil
        onGesture(false)
    }

    private func removePoint(near location: CGPoint, size: CGSize) {
        guard let i = index(near: location, size: size), i != 0, i != points.count - 1 else { return }
        onGesture(true)
        var next = points
        next.remove(at: i)
        points = next
        onGesture(false)
    }
}

/// Levels: black and white input points and a midtone over the histogram,
/// with their numeric readout beneath.
struct LevelsEditor: View {
    @Binding var channel: EditRecipe.Levels.Channel
    var histogram: Histogram? = nil
    let tint: Color
    let onGesture: (Bool) -> Void

    private enum Handle { case black, mid, white
        // What the handles are called, and the number each says: the same
        // figures the readout beneath the histogram shows, so VoiceOver
        // hears the state the row prints.
        var accessibilityName: String {
            switch self {
            case .black: String(localized: "Black Point")
            case .mid: String(localized: "Midtone")
            case .white: String(localized: "White Point")
            }
        }

        func value(of channel: EditRecipe.Levels.Channel) -> Text {
            switch self {
            case .black: Text(channel.inputBlack, format: .number.precision(.fractionLength(2)))
            case .mid: Text(channel.midtone, format: .number.precision(.fractionLength(2)))
            case .white: Text(channel.inputWhite, format: .number.precision(.fractionLength(2)))
            }
        }
    }
    @State private var dragging: Handle?

    var body: some View {
        VStack(spacing: 6) {
            GeometryReader { proxy in
                let width = proxy.size.width
                ZStack(alignment: .topLeading) {
                    // Decoration to VoiceOver: the handles below are the
                    // adjustable elements and say the numbers themselves.
                    Group {
                        if let histogram {
                            HistogramView(histogram: histogram)
                        } else {
                            LiveHistogramBox()
                        }
                    }
                    .accessibilityHidden(true)
                    handleLine(.black, x: width * channel.inputBlack, color: .black)
                    handleLine(.mid, x: width * midPosition, color: .gray)
                    handleLine(.white, x: width * channel.inputWhite, color: .white)
                }
                .contentShape(Rectangle())
                .help("Drag the black, midtone and white handles to set the levels")
                .gesture(
                    DragGesture(minimumDistance: 0)
                        .onChanged { drag($0, width: width) }
                        .onEnded { _ in dragging = nil; onGesture(false) }
                )
            }
            .frame(height: 90)

            HStack {
                Text(channel.inputBlack, format: .number.precision(.fractionLength(2)))
                Spacer()
                Text("Midtone \(channel.midtone, format: .number.precision(.fractionLength(2)))")
                Spacer()
                Text(channel.inputWhite, format: .number.precision(.fractionLength(2)))
            }
            .font(.caption.monospacedDigit())
            .foregroundStyle(.secondary)
        }
    }

    /// One handle, as one adjustable: its value is the number the readout
    /// beneath shows, and its steps move the handle the way the hand does —
    /// a hundredth towards or away, clamped by the same rules the drag uses
    /// (two hundredths of separation between black and white, the midtone
    /// position mapped back through the exponent).
    private func handleLine(_ handle: Handle, x: CGFloat, color: Color) -> some View {
        Rectangle()
            .fill(color)
            .overlay(Rectangle().stroke(.white.opacity(0.4), lineWidth: 0.5))
            .frame(width: 2)
            .offset(x: x - 1)
            .accessibilityElement()
            .accessibilityLabel(Text(verbatim: handle.accessibilityName))
            .accessibilityValue(handle.value(of: channel))
            .accessibilityAdjustableAction { direction in
                onGesture(true)
                nudge(handle, direction == .increment ? 0.01 : -0.01)
                onGesture(false)
            }
    }

    private func nudge(_ handle: Handle, _ step: Double) {
        var next = channel
        switch handle {
        case .black:
            next.inputBlack = min(max(next.inputBlack + step, 0), channel.inputWhite - 0.02)
        case .white:
            next.inputWhite = min(max(next.inputWhite + step, channel.inputBlack + 0.02), 1)
        case .mid:
            let span = channel.inputWhite - channel.inputBlack
            let relative = min(max((midPosition + step - channel.inputBlack) / max(span, 1e-6), 0.02), 0.98)
            next.midtone = log(relative) / log(0.5)
        }
        channel = next
    }

    /// Where the midtone handle sits: the input that maps to 50% output.
    private var midPosition: Double {
        channel.inputBlack + (channel.inputWhite - channel.inputBlack) * pow(0.5, channel.midtone)
    }

    private func handleLine(x: CGFloat, color: Color) -> some View {
        Rectangle()
            .fill(color)
            .overlay(Rectangle().stroke(.white.opacity(0.4), lineWidth: 0.5))
            .frame(width: 2)
            .offset(x: x - 1)
    }

    private func drag(_ gesture: DragGesture.Value, width: CGFloat) {
        let x = Double(min(max(gesture.location.x / max(width, 1), 0), 1))
        if dragging == nil {
            onGesture(true)
            let start = Double(gesture.startLocation.x / max(width, 1))
            let candidates: [(Handle, Double)] = [(.black, channel.inputBlack), (.mid, midPosition), (.white, channel.inputWhite)]
            dragging = candidates.min { abs($0.1 - start) < abs($1.1 - start) }?.0
        }
        var next = channel
        switch dragging {
        case .black: next.inputBlack = min(x, channel.inputWhite - 0.02)
        case .white: next.inputWhite = max(x, channel.inputBlack + 0.02)
        case .mid:
            let span = channel.inputWhite - channel.inputBlack
            let relative = min(max((x - channel.inputBlack) / max(span, 1e-6), 0.02), 0.98)
            next.midtone = log(relative) / log(0.5)
        case nil: break
        }
        channel = next
    }
}
