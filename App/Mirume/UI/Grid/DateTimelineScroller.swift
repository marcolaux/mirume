import AppKit
import MirumeCore
import SwiftUI

/// One day of the library, as a band of the grid's height.
///
/// Fractions rather than points, deliberately. Everything that has ever gone
/// wrong with this grid's geometry — a re-sort under the user, a width change,
/// content insets, the compositional layout resolving estimates a pass late —
/// changes what a point means and leaves a fraction alone. The control below
/// never converts a coordinate and so cannot be wrong about one.
struct TimelineDay: Identifiable, Equatable, Sendable {
    /// Start of the day, which is also the section's identity.
    let day: Date
    /// Where this day's items begin and end, as a fraction of the whole grid.
    let start: Double
    let end: Double

    var id: Date { day }
    var span: Double { max(0, end - start) }
}

/// The date axis down the left edge of the grid (the right edge until
/// 2026-12-01; the grid's own scroller keeps that one).
///
/// A scrollbar tells you how far through a list you are; this tells you *when*
/// you are, which for a folder off a trip is the question actually being asked.
/// Five thousand frames is a scrollbar thumb a few pixels tall and no way to
/// reach the third day except by dragging and squinting.
///
/// Only under the date sort. Against a filename or size order the axis would be
/// a lie — the same reason day headers only appear there.
///
/// The bands, rules and labels are drawn by one `Canvas`, deliberately: there
/// was one SwiftUI view per day here (and a `Calendar.dateComponents` walk
/// recomputing the month marks on every tick), and profiling a big-library
/// resize had the main thread at 81–100% busy inside this very body — the
/// layout scaled with the library's days instead of with pixels. Nothing is
/// per-day in the layout graph now; the arithmetic that decides which months
/// get marks is `TimelineLayout` in the Core package, with tests. Only the
/// thumb and the readout remain views, because both animate and both are one.
struct DateTimelineScroller: View {
    let days: [TimelineDay]
    /// Which fraction of the grid is on screen, for the thumb.
    let visible: ClosedRange<Double>
    /// "Put this fraction at the top." Called continuously during a drag.
    let onScrub: (Double) -> Void

    /// Wide enough to set a month name the right way up.
    ///
    /// The first version was 26 points with the labels turned on their side,
    /// which is how you fit type into a column too narrow for it — and it read
    /// as cramped because it was. Nothing else about the axis could be fixed
    /// while the width was wrong.
    static let width: CGFloat = 52

    /// Room for a rule, a month and sometimes a year: marks closer than this
    /// (in points) are suppressed.
    private static let minimumLabelGap: CGFloat = 30
    /// Where the rule and its labels start: inset from the edge, not flush.
    private static let labelInset: CGFloat = 6

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var isDragging = false
    @State private var hover: Double?
    /// The month turns of `days`, with the strings the axis draws for them,
    /// formatted once per `days` change rather than once per resize tick.
    /// Neither the walk nor the formatting is affected by a resize, which
    /// changes only `visible` and the height. Empty until the first compute
    /// lands, so the axis briefly draws without marks — they are cosmetic.
    @State private var turnLabels: [TurnLabel] = []

    var body: some View {
        GeometryReader { proxy in
            let height = proxy.size.height
            ZStack(alignment: .topLeading) {
                Rectangle().fill(.quaternary.opacity(0.22))
                axis
                thumb(height: height)
                if let hover, !isDragging { readout(at: hover, height: height) }
            }
            .clipped()
            .contentShape(Rectangle())
            .onContinuousHover { phase in
                switch phase {
                case .active(let point): hover = clamped(point.y / max(height, 1))
                case .ended: hover = nil
                }
            }
            .gesture(
                DragGesture(minimumDistance: 0)
                    .onChanged { value in
                        isDragging = true
                        // Centred on the pointer rather than pinned to the top:
                        // a click halfway down the axis means "show me the
                        // middle of the trip", not "put the middle at the top".
                        onScrub(clamped(value.location.y / max(height, 1) - visibleSpan / 2))
                    }
                    .onEnded { _ in isDragging = false }
            )
            // The scrubber is a canvas gesture to VoiceOver as drawn. As one
            // adjustable whose value is the day where the viewport sits, its
            // steps move a day — the keyboard's arrows step what the hand
            // drags — centred on that day, the way a drag centred on the
            // pointer is.
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(Text("Date Timeline"))
            .accessibilityValue(Text(verbatim: scrubberValue))
            .accessibilityAdjustableAction { direction in scrubOneDay(direction == .increment ? 1 : -1) }
        }
        .frame(width: Self.width)
        // `.task(id:)` compares rather than holds, so the equal-but-new `days`
        // arrays a re-layout emits do not retrigger the walk.
        .task(id: days) {
            let labels = await Self.turnLabels(for: days)
            guard !Task.isCancelled else { return }
            turnLabels = labels
        }
    }

    private var visibleSpan: Double { max(0, visible.upperBound - visible.lowerBound) }

    private func clamped(_ value: Double) -> Double { min(max(value, 0), 1) }

    /// The day the viewport is on, said in words: which date the middle of
    /// the visible span falls in.
    private var scrubberValue: String {
        guard let date = day(at: visible.lowerBound + visibleSpan / 2) else {
            return String(localized: "No dates")
        }
        return date.formatted(date: .long, time: .omitted)
    }

    /// One adjustable step, a day in either direction: centres the neighbour
    /// day the way a drag landing on it would have centred the pointer. At
    /// either end of the axis with nobody beyond it, the step is nothing.
    private func scrubOneDay(_ step: Int) {
        let fraction = visible.lowerBound + visibleSpan / 2
        guard let current = days.firstIndex(where: { fraction >= $0.start && fraction < $0.end }) else { return }
        // Day indices are plain array positions: clamp the step at both ends
        // and stay put when there is no neighbour to move to.
        let target = min(max(current + step, 0), days.count - 1)
        guard target != current else { return }
        let day = days[target]
        onScrub(clamped(day.start + day.span / 2 - visibleSpan / 2))
    }

    // MARK: - The axis, drawn

    /// Every day as a band, alternating in weight, and the month marks on top.
    ///
    /// This is the density readout and it costs nothing to draw: a day's band
    /// is as tall as that day's pictures take, so a morning with four frames is
    /// a hairline and an afternoon with three hundred is a slab. The
    /// alternation is what makes the rhythm legible — without it a fortnight of
    /// steady shooting is one undifferentiated column.
    private var axis: some View {
        Canvas { context, size in
            var even = Path()
            var odd = Path()
            for (index, day) in days.enumerated() {
                let band = CGRect(x: 0,
                                  y: day.start * size.height,
                                  width: size.width,
                                  height: max(1, day.span * size.height))
                if index.isMultiple(of: 2) { even.addRect(band) } else { odd.addRect(band) }
            }
            context.fill(even, with: .color(.secondary.opacity(0.16)))
            context.fill(odd, with: .color(.secondary.opacity(0.07)))

            // A rule and a label where the month turns over, and the year under
            // it when that turns over too — suppressed when the last label is
            // within a label's height, as before. The 30-point gap becomes the
            // fraction of the axis height it actually means; `TimelineLayout`
            // does the arithmetic and carries the tests.
            let gap = Self.minimumLabelGap / max(size.height, 1)
            // A mark addresses its label by the turn's index — the marks are a
            // *filtered subset* of the turns, so zipping them against the
            // labels would hand every mark after a suppressed turn the
            // previous turn's month name (and year).
            let marks = TimelineLayout.monthMarks(turnLabels.map(\.turn), minimumGap: gap)
            for mark in marks {
                let label = turnLabels[mark.index]
                let y = mark.start * size.height
                rule(from: CGPoint(x: Self.labelInset, y: y), to: size.width, in: &context)
                context.draw(
                    Text(verbatim: label.month)
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(.secondary),
                    at: CGPoint(x: Self.labelInset, y: y + 1), anchor: .topLeading)
                if mark.showsYear {
                    // The year stacks below the month as it always did: one
                    // rule's width of inset, one month line-height down.
                    context.draw(
                        Text(verbatim: label.year)
                            // Above the 10-point floor: a year is text, and the
                            // 52-point column has the room for it.
                            .font(.system(size: 10))
                            .foregroundStyle(.secondary),
                        at: CGPoint(x: Self.labelInset, y: y + 1 + Self.monthLineHeight),
                        anchor: .topLeading)
                }
            }
        }
    }

    private static let monthLineHeight = NSFont.systemFont(ofSize: 10, weight: .semibold)
        .boundingRectForFont.height

    private func rule(from origin: CGPoint, to maxX: CGFloat, in context: inout GraphicsContext) {
        var path = Path()
        path.move(to: origin)
        path.addLine(to: CGPoint(x: maxX, y: origin.y))
        context.stroke(path, with: .color(.secondary.opacity(0.55)), lineWidth: 1)
    }

    /// The turns' labels: one `Calendar.dateComponents` walk and the
    /// `Date.formatted` calls for every month, off the main actor. A resize
    /// tick never runs here — `days` has not changed.
    @concurrent
    private static func turnLabels(for days: [TimelineDay]) async -> [TurnLabel] {
        let spans = days.map { TimelineDaySpan(day: $0.day, start: $0.start, end: $0.end) }
        return TimelineLayout.monthTurns(spans).map { turn in
            TurnLabel(turn: turn,
                      month: turn.day.formatted(.dateTime.month(.abbreviated)),
                      year: turn.day.formatted(.dateTime.year()))
        }
    }

    /// Where the viewport is, as a block rather than a line — the grid shows a
    /// range of days at once and a hairline would claim otherwise.
    private func thumb(height: CGFloat) -> some View {
        RoundedRectangle(cornerRadius: 4)
            .fill(.tint.opacity(isDragging ? 0.30 : 0.20))
            .overlay(
                RoundedRectangle(cornerRadius: 4)
                    .strokeBorder(.tint.opacity(0.85), lineWidth: 1.5)
            )
            .frame(
                width: Self.width - 4,
                // A floor, because a hundred days of shooting makes the true
                // proportion a sliver nobody can see or aim at.
                height: max(22, visibleSpan * height)
            )
            .offset(x: 2, y: visible.lowerBound * height)
            // The thumb jumps rather than glides under Reduce Motion.
            .animation(reduceMotion ? nil : .snappy(duration: 0.12), value: visible.lowerBound)
    }

    /// What you would land on, shown before you commit to it.
    ///
    /// Inside the axis, not floating out over the grid. The first version hung
    /// it to the left and it was clipped by whatever the axis is placed in —
    /// which is not this view's business to know. A readout that fits in its
    /// own column cannot be cropped by someone else's layout.
    private func readout(at fraction: Double, height: CGFloat) -> some View {
        let date = day(at: fraction)
        return VStack(spacing: 0) {
            if let date {
                Text(date.formatted(.dateTime.day()))
                    .font(.system(size: 11, weight: .bold))
                Text(date.formatted(.dateTime.month(.abbreviated)))
                    .font(.system(size: 10))
            }
        }
        .foregroundStyle(.primary)
        .frame(width: Self.width - 4)
        .padding(.vertical, 3)
        // Glass, not a pre-glass recipe: material, a hairline stroke and a
        // drop shadow were three ways of doing what glass carries in one.
        // Same 5-pt corner so the bubble still reads with the 4-pt thumb.
        .glassEffect(.regular, in: RoundedRectangle(cornerRadius: 5, style: .continuous))
        // Kept inside the track at both ends, so pointing at the first or last
        // day does not push the readout half off the axis.
        .offset(x: 2, y: min(max(fraction * height - 16, 0), max(0, height - 34)))
        .allowsHitTesting(false)
    }

    /// Which day a fraction falls in. Days are in order and do not overlap, so
    /// the first whose band contains it is the answer.
    private func day(at fraction: Double) -> Date? {
        days.first { fraction >= $0.start && fraction < $0.end }?.day ?? days.last?.day
    }
}

/// A month turn with the strings the axis draws for it — computed off the
/// main actor, since `Date.formatted` is a formatter walk per call.
private struct TurnLabel: Sendable {
    let turn: TimelineMonthTurn
    let month: String
    let year: String
}
