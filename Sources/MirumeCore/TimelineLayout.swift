import Foundation

// Layout math for a date axis drawn as bands of the grid's height (the app's
// DateTimelineScroller). Fractions, not points, deliberately: everything that
// has gone wrong with that grid's geometry — a re-sort under the user, a width
// change, content insets — changes what a point means and leaves a fraction
// alone. Where a rule *is* a screen-size rule (the minimum spacing between
// month labels), it travels as a fraction, so its caller supplies the height
// and this file supplies the testable arithmetic.

/// One day of a library's extent on the axis, as fractions of the whole grid.
public struct TimelineDaySpan: Sendable, Hashable {
    /// Start of the day, which is also the section's identity.
    public let day: Date
    /// Where this day's items begin and end, as a fraction of the whole grid.
    public let start: Double
    public let end: Double

    public init(day: Date, start: Double, end: Double) {
        self.day = day
        self.start = start
        self.end = end
    }

    public var span: Double { max(0, end - start) }
}

/// Where the axis's month turns over, before any spacing rule is applied.
public struct TimelineMonthTurn: Sendable, Hashable {
    /// The first day of the month, at `start`.
    public let day: Date
    /// The turnover's position, as a fraction of the whole grid.
    public let start: Double
    public let year: Int
}

/// One drawn month mark: a rule and a label, kept or suppressed by spacing.
public struct TimelineMonthMark: Sendable, Hashable {
    /// The mark's position in the turns array — the caller's labels for the
    /// turns are a parallel array, and suppression makes a filtered subset,
    /// so a mark must say *which* turn it is rather than rely on order.
    public let index: Int
    /// The rule's position, as a fraction of the whole grid.
    public let start: Double
    /// Whether the year shows under the month's name — the year under the
    /// turn *when that turns over too*, as drawn.
    public let showsYear: Bool
}

public enum TimelineLayout {
    /// The months where the axis turns over: each day whose year-month
    /// differs from the day before it, in axis order.
    public static func monthTurns(_ days: [TimelineDaySpan]) -> [TimelineMonthTurn] {
        guard !days.isEmpty else { return [] }
        let calendar = Calendar.current
        var turns: [TimelineMonthTurn] = []
        var lastMonth: DateComponents?
        for day in days {
            let parts = calendar.dateComponents([.year, .month], from: day.day)
            guard parts != lastMonth else { continue }
            lastMonth = parts
            turns.append(TimelineMonthTurn(
                day: day.day, start: day.start, year: parts.year ?? 0))
        }
        return turns
    }

    /// Turns spaced for legibility: a mark is kept only when it stands at
    /// least `minimumGap` (also a fraction of the whole grid) from the last
    /// *kept* one, so a densely shot stretch reads as an axis, not a smear.
    ///
    /// One week of shooting has one month in it, ten years has a hundred and
    /// twenty, and labels closer than a label's height are a smear — hence the
    /// gap, not the count. The year's visibility follows the kept marks: a
    /// year change on a suppressed turn shows at the next kept one, the first
    /// time the gap allows it.
    public static func monthMarks(_ turns: [TimelineMonthTurn], minimumGap: Double) -> [TimelineMonthMark] {
        var marks: [TimelineMonthMark] = []
        var lastKept: Double?
        var lastYear: Int?
        for (index, turn) in turns.enumerated() {
            if let lastKept, turn.start - lastKept < minimumGap { continue }
            lastKept = turn.start
            let showsYear = turn.year != lastYear
            lastYear = turn.year
            marks.append(TimelineMonthMark(index: index, start: turn.start, showsYear: showsYear))
        }
        return marks
    }
}