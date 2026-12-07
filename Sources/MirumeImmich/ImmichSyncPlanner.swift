import Foundation

public struct ImmichSyncPlanner {
    /// Calendar-month windows (UTC) covering `oldest...newest`, newest first.
    ///
    /// Search paginates by offset, so the initial sync walks narrow `takenAt`
    /// windows instead of one deep cursor. Windows never overlap: each ends one
    /// millisecond before the next month starts. The first window's upper bound
    /// is at or after `newest`, the last window's lower bound at or before
    /// `oldest`. Empty when `newest < oldest`.
    public static func initialWindows(newest: Date, oldest: Date) -> [ClosedRange<Date>] {
        guard newest >= oldest else { return [] }
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "UTC") ?? .gmt

        guard let first = calendar.dateInterval(of: .month, for: newest),
              let last = calendar.dateInterval(of: .month, for: oldest)
        else { return [] }

        var windows: [ClosedRange<Date>] = []
        var start = first.start
        var end = first.end
        while start >= last.start {
            windows.append(start...end.addingTimeInterval(-0.001))
            guard let previous = calendar.date(byAdding: .month, value: -1, to: start) else { break }
            end = start
            start = previous
        }
        return windows
    }
}
