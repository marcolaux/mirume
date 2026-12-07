import Foundation
import Testing
@testable import MirumeImmich

@Suite struct ImmichPreviewLocatorTests {
    @Test func derivesShardedPreviewPaths() {
        let urls = ImmichPreviewLocator.candidates(
            mediaRootLocal: "/Volumes/immich", ownerID: "owner-1",
            assetID: "abcd1234-0000-4000-8000-000000000000")
        #expect(urls.map(\.path) == [
            "/Volumes/immich/thumbs/owner-1/ab/cd/abcd1234-0000-4000-8000-000000000000_preview.jpeg",
            "/Volumes/immich/thumbs/owner-1/ab/cd/abcd1234-0000-4000-8000-000000000000_preview.webp",
        ])
    }

    @Test func tolerantOfTrailingSlashOnTheMount() {
        let urls = ImmichPreviewLocator.candidates(mediaRootLocal: "/Volumes/immich/", ownerID: "o", assetID: "12345678")
        #expect(urls.first?.path == "/Volumes/immich/thumbs/o/12/34/12345678_preview.jpeg")
    }

    @Test func tooShortIdYieldsNothing() {
        #expect(ImmichPreviewLocator.candidates(mediaRootLocal: "/v", ownerID: "o", assetID: "abc").isEmpty)
        #expect(ImmichPreviewLocator.candidates(mediaRootLocal: "/v", ownerID: "", assetID: "abcdef").isEmpty)
    }
}

@Suite struct ImmichSyncPlannerTests {
    private func utc(_ y: Int, _ m: Int, _ d: Int) -> Date {
        var c = Calendar(identifier: .gregorian)
        c.timeZone = TimeZone(identifier: "UTC")!
        return c.date(from: DateComponents(year: y, month: m, day: d, hour: 12))!
    }

    @Test func monthWindowsNewestFirstAndNonOverlapping() {
        let newest = utc(2024, 3, 15)
        let oldest = utc(2023, 12, 20)
        let windows = ImmichSyncPlanner.initialWindows(newest: newest, oldest: oldest)

        #expect(windows.count == 4)   // Mar, Feb, Jan 2024, Dec 2023
        #expect(windows[0].contains(newest))
        #expect(windows[3].contains(oldest))
        for (later, earlier) in zip(windows, windows.dropFirst()) {
            #expect(earlier.upperBound < later.lowerBound)
            #expect(abs(later.lowerBound.timeIntervalSince(earlier.upperBound) - 0.001) < 0.0001)
        }
        // February 2024 is a leap month.
        let feb = windows[1]
        #expect(abs(feb.upperBound.timeIntervalSince(feb.lowerBound) - (29 * 86_400 - 0.001)) < 0.0001)
    }

    @Test func sameMonthIsOneWindow() {
        let windows = ImmichSyncPlanner.initialWindows(newest: utc(2024, 5, 20), oldest: utc(2024, 5, 2))
        #expect(windows.count == 1)
    }

    @Test func everyInstantInRangeLandsInExactlyOneWindow() {
        let newest = utc(2022, 2, 28)
        let oldest = utc(2020, 11, 1)
        let windows = ImmichSyncPlanner.initialWindows(newest: newest, oldest: oldest)
        var probe = oldest
        while probe <= newest {
            #expect(windows.filter { $0.contains(probe) }.count == 1)
            probe = probe.addingTimeInterval(86_400 * 9 + 3_601)
        }
    }

    @Test func invertedRangeIsEmpty() {
        #expect(ImmichSyncPlanner.initialWindows(newest: utc(2020, 1, 1), oldest: utc(2024, 1, 1)).isEmpty)
    }
}
