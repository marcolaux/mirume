import Testing
import Foundation
@testable import MirumeCore

@Suite("Date axis layout")
struct TimelineLayoutTests {
    /// Days built in the locale's own calendar and at noon, so the test's
    /// year-month labels mean the same on any machine's timezone. Fractions
    /// are whatever the test wants them to be — the math never converts.
    private func day(_ year: Int, _ month: Int, _ dayOfMonth: Int, start: Double, end: Double) -> TimelineDaySpan {
        var parts = DateComponents()
        parts.year = year
        parts.month = month
        parts.day = dayOfMonth
        parts.hour = 12
        let date = Calendar.current.date(from: parts)!
        return TimelineDaySpan(day: date, start: start, end: end)
    }

    @Test("No days draws no marks")
    func empty() {
        #expect(TimelineLayout.monthTurns([]).isEmpty)
        #expect(TimelineLayout.monthMarks([], minimumGap: 0.1).isEmpty)
    }

    @Test("A month has one turnover, on its first day, carrying the year")
    func oneTurnPerMonth() {
        let days = [
            day(2024, 3, 10, start: 0.0, end: 0.3),
            day(2024, 3, 11, start: 0.3, end: 0.6),
            day(2024, 3, 16, start: 0.6, end: 1.0),
        ]
        let turns = TimelineLayout.monthTurns(days)
        #expect(turns.count == 1)
        #expect(turns[0].start == 0.0)
        #expect(turns[0].year == 2024)
        #expect(turns[0].day == days[0].day)
    }

    @Test("Every month boundary turns, years included")
    func turnsAtEachBoundary() {
        let days = [
            day(2023, 11, 5, start: 0.00, end: 0.25),
            day(2023, 11, 20, start: 0.25, end: 0.40),
            day(2023, 12, 7, start: 0.40, end: 0.60),
            day(2024, 1, 3, start: 0.60, end: 0.80),
            day(2024, 1, 4, start: 0.80, end: 1.00),
        ]
        let turns = TimelineLayout.monthTurns(days)
        #expect(turns.map(\.start) == [0.00, 0.40, 0.60])
        #expect(turns.map(\.year) == [2023, 2023, 2024])
    }

    @Test("Marks keep everything when the gap allows, in axis order")
    func noGapSuppressesNothing() {
        let days = [
            day(2024, 1, 9, start: 0.0, end: 0.5),
            day(2024, 2, 9, start: 0.5, end: 1.0),
        ]
        let marks = TimelineLayout.monthMarks(TimelineLayout.monthTurns(days), minimumGap: 0.0)
        #expect(marks.map(\.start) == [0.0, 0.5])
        // The first mark draws a year only because there is no previous one.
        #expect(marks[0].showsYear)
        #expect(!marks[1].showsYear)
    }

    @Test("A turn closer to the last kept mark than the gap is suppressed")
    func spacingSuppression() {
        let turns = [
            TimelineMonthTurn(day: Date(), start: 0.00, year: 2024),
            TimelineMonthTurn(day: Date(), start: 0.05, year: 2024),
            TimelineMonthTurn(day: Date(), start: 0.16, year: 2024),
            TimelineMonthTurn(day: Date(), start: 0.40, year: 2024),
        ]
        let marks = TimelineLayout.monthMarks(turns, minimumGap: 0.1)
        #expect(marks.map(\.start) == [0.00, 0.16, 0.40])
    }

    @Test("A year change hiding behind a suppressed turn shows at the next kept one")
    func suppressedYearSurfaces() {
        let turns = [
            TimelineMonthTurn(day: Date(), start: 0.00, year: 2023),
            TimelineMonthTurn(day: Date(), start: 0.03, year: 2024),
            TimelineMonthTurn(day: Date(), start: 0.20, year: 2024),
        ]
        let marks = TimelineLayout.monthMarks(turns, minimumGap: 0.1)
        #expect(marks.map(\.start) == [0.00, 0.20])
        // The 2024 rollover was too close to draw; the reader still learns
        // the year at the first kept mark of 2024, before any month label
        // could lie to them about it.
        #expect(marks[1].showsYear)
    }

    @Test("A turn exactly one gap away is kept, and the first turn survives any gap")
    func gapBoundaryIsInclusive() {
        let turns = [
            TimelineMonthTurn(day: Date(), start: 0.0, year: 2024),
            TimelineMonthTurn(day: Date(), start: 0.1, year: 2024),
        ]
        let marks = TimelineLayout.monthMarks(turns, minimumGap: 0.1)
        #expect(marks.map(\.start) == [0.0, 0.1])
    }

    @Test("A kept mark names the turn it came from, not the i-th turn")
    func suppressedTurnIndicesSkipped() {
        // Five turns, the 2nd and 3rd and 5th suppressed: the labels the
        // caller holds for the turns are a parallel array, so a kept mark must
        // carry the *turn's* index. Zipping filtered marks against that array
        // paired the 4th mark with the 2nd label — wrong month, wrong year,
        // at the right position.
        let turns = [
            TimelineMonthTurn(day: Date(), start: 0.00, year: 2023),
            TimelineMonthTurn(day: Date(), start: 0.01, year: 2023),
            TimelineMonthTurn(day: Date(), start: 0.02, year: 2024),
            TimelineMonthTurn(day: Date(), start: 0.50, year: 2024),
            TimelineMonthTurn(day: Date(), start: 0.51, year: 2024),
        ]
        let marks = TimelineLayout.monthMarks(turns, minimumGap: 0.1)
        #expect(marks.map(\.index) == [0, 3])
        #expect(marks.map(\.start) == [0.00, 0.50])
        // The 2024 rollover hid behind a suppression; the kept mark that
        // resurfaces it is the turn it happened on.
        #expect(marks[1].showsYear)
    }
}