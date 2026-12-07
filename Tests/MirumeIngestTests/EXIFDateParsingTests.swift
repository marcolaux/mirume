import Foundation
import Testing
import MirumeCore
@testable import MirumeIngest

@Suite("EXIF date parsing")
struct EXIFDateParsingTests {

    @Test("Canonical EXIF timestamp")
    func canonicalFormat() throws {
        let capture = try #require(EXIFDateParsing.captureDate(dateTimeOriginal: "2024:06:15 14:23:07"))
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "UTC")!
        let parts = calendar.dateComponents([.year, .month, .day, .hour, .minute, .second], from: capture.date)
        #expect(parts.year == 2024)
        #expect(parts.month == 6)
        #expect(parts.day == 15)
        #expect(parts.hour == 14)
        #expect(parts.minute == 23)
        #expect(parts.second == 7)
        #expect(capture.source == .exifOriginal)
    }

    /// The multi-camera merge case. Two bodies, two zones, same instant: without
    /// the offset tags the timeline drifts by the difference between them.
    @Test("The offset tag places the timestamp on a real timeline")
    func offsetApplied() throws {
        let berlin = try #require(EXIFDateParsing.captureDate(
            dateTimeOriginal: "2024:06:15 14:00:00", offsetTimeOriginal: "+02:00"
        ))
        let newYork = try #require(EXIFDateParsing.captureDate(
            dateTimeOriginal: "2024:06:15 08:00:00", offsetTimeOriginal: "-04:00"
        ))
        #expect(berlin.date == newYork.date)
        #expect(berlin.utcOffsetSeconds == 7200)
        #expect(newYork.utcOffsetSeconds == -14400)
    }

    /// Without an offset there is no correct absolute instant, so the wall clock
    /// is anchored to UTC. The property that matters is that the answer does not
    /// depend on the machine doing the scanning — otherwise a library would
    /// reorder itself when copied to another Mac, or when its owner travels.
    @Test("A timestamp with no offset does not depend on the reader's time zone")
    func noOffsetIsTimeZoneIndependent() throws {
        let capture = try #require(EXIFDateParsing.captureDate(dateTimeOriginal: "2024:06:15 14:23:07"))
        #expect(capture.utcOffsetSeconds == nil)

        var utc = Calendar(identifier: .gregorian)
        utc.timeZone = TimeZone(identifier: "UTC")!
        let expected = utc.date(from: DateComponents(
            year: 2024, month: 6, day: 15, hour: 14, minute: 23, second: 7
        ))
        #expect(capture.date == expected)
    }

    @Test("Offset formats cameras actually write")
    func offsetFormats() {
        #expect(EXIFDateParsing.utcOffsetSeconds(from: "+02:00") == 7200)
        #expect(EXIFDateParsing.utcOffsetSeconds(from: "+0200") == 7200)
        #expect(EXIFDateParsing.utcOffsetSeconds(from: "-05:30") == -19800)
        #expect(EXIFDateParsing.utcOffsetSeconds(from: "Z") == 0)
        #expect(EXIFDateParsing.utcOffsetSeconds(from: "") == nil)
        #expect(EXIFDateParsing.utcOffsetSeconds(from: "garbage") == nil)
    }

    @Test("The dash-separated variant some software writes")
    func dashSeparator() {
        #expect(EXIFDateParsing.captureDate(dateTimeOriginal: "2024-06-15 14:23:07") != nil)
    }

    /// A camera with a flat clock battery writes zeroes. Accepting it would sort
    /// an entire card to the year zero and drag the grid's ordering with it.
    @Test("A dead-clock timestamp is rejected rather than sorted to year zero")
    func rejectsEmptyClock() {
        #expect(EXIFDateParsing.captureDate(dateTimeOriginal: "0000:00:00 00:00:00") == nil)
        #expect(EXIFDateParsing.captureDate(dateTimeOriginal: "") == nil)
        #expect(EXIFDateParsing.captureDate(dateTimeOriginal: "not a date") == nil)
        #expect(EXIFDateParsing.captureDate(dateTimeOriginal: "2024:13:45 99:99:99") == nil)
    }

    @Test("A leap second clamps instead of failing")
    func leapSecond() {
        #expect(EXIFDateParsing.captureDate(dateTimeOriginal: "2016:12:31 23:59:60") != nil)
    }
}
