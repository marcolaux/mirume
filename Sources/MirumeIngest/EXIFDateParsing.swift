import Foundation
import MirumeCore

/// Parsing for EXIF's fixed-width date strings.
///
/// Kept free of Foundation's date formatters on purpose: `DateFormatter` is slow
/// enough to matter across 10,000 files, and its locale and calendar defaults
/// are a well-known source of dates that are correct on the developer's machine
/// and wrong on someone else's.
public enum EXIFDateParsing {

    /// Parse `DateTimeOriginal` (`"2024:06:15 14:23:07"`) with an optional
    /// `OffsetTimeOriginal` (`"+02:00"`).
    ///
    /// **When there is no offset the wall-clock time is anchored to UTC.** EXIF
    /// records what the camera's clock said and nothing about where it was, so
    /// there is no correct absolute instant to recover. Anchoring to UTC is the
    /// one interpretation that is stable: interpreting it in the *reader's* time
    /// zone would give the same file two different capture dates depending on
    /// where it was scanned, and a library copied between machines — or a user
    /// who travels — would silently reorder itself.
    ///
    /// The consequence is deliberate and is why `OffsetTime` is read at all: a
    /// clip whose container date is a true instant and a still with no offset
    /// are not on the same timeline, and they can differ by the shooting zone's
    /// offset. `CaptureDate.utcOffsetSeconds == nil` is the flag for that, and
    /// display must not shift such a date.
    public static func captureDate(
        dateTimeOriginal: String,
        offsetTimeOriginal: String? = nil,
        source: CaptureDate.Source = .exifOriginal
    ) -> CaptureDate? {
        guard let components = dateComponents(from: dateTimeOriginal) else { return nil }
        let offsetSeconds = offsetTimeOriginal.flatMap(utcOffsetSeconds(from:))

        var calendar = Calendar(identifier: .gregorian)
        let zone = TimeZone(secondsFromGMT: offsetSeconds ?? 0) ?? TimeZone(identifier: "UTC")!
        calendar.timeZone = zone

        var dateComponents = components
        dateComponents.timeZone = zone
        guard let date = calendar.date(from: dateComponents) else { return nil }

        return CaptureDate(date: date, source: source, utcOffsetSeconds: offsetSeconds)
    }

    /// Accepts the canonical `YYYY:MM:DD HH:MM:SS` and the `YYYY-MM-DD` variant
    /// some software writes. Trailing subsecond digits are ignored.
    public static func dateComponents(from value: String) -> DateComponents? {
        let digits = value.unicodeScalars.filter { CharacterSet.decimalDigits.contains($0) }
        guard digits.count >= 14 else { return nil }
        let numbers = String(String.UnicodeScalarView(digits.prefix(14)))

        func number(_ start: Int, _ length: Int) -> Int? {
            let from = numbers.index(numbers.startIndex, offsetBy: start)
            let to = numbers.index(from, offsetBy: length)
            return Int(numbers[from..<to])
        }
        guard let year = number(0, 4), let month = number(4, 2), let day = number(6, 2),
              let hour = number(8, 2), let minute = number(10, 2), let second = number(12, 2),
              (1...12).contains(month), (1...31).contains(day),
              (0...23).contains(hour), (0...59).contains(minute), (0...60).contains(second)
        else { return nil }

        // Cameras with a dead clock battery write 0000:00:00; treating that as a
        // real date would sort a whole card to the year zero.
        guard year > 1900 else { return nil }

        var components = DateComponents()
        components.year = year
        components.month = month
        components.day = day
        components.hour = hour
        components.minute = minute
        components.second = min(second, 59)
        return components
    }

    /// `"+02:00"`, `"-05:00"`, `"+0200"`, `"Z"`.
    public static func utcOffsetSeconds(from value: String) -> Int? {
        let trimmed = value.trimmingCharacters(in: .whitespaces)
        if trimmed == "Z" || trimmed.uppercased() == "UTC" { return 0 }
        guard let first = trimmed.first, first == "+" || first == "-" else { return nil }
        let sign = first == "-" ? -1 : 1

        let digits = trimmed.dropFirst().filter(\.isNumber)
        guard digits.count >= 4 else { return nil }
        guard let hours = Int(digits.prefix(2)),
              let minutes = Int(digits.dropFirst(2).prefix(2)),
              hours <= 14, minutes < 60 else { return nil }
        return sign * (hours * 3600 + minutes * 60)
    }
}
