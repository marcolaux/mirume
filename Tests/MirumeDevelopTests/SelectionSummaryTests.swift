import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("SelectionSummary")
struct SelectionSummaryTests {

    private func makeItem(
        fileID: FileID = FileID(),
        copyID: VirtualCopyID? = nil,
        kind: MediaKind = .photo,
        size: Int64 = 1_000_000,
        captureDate: Date? = nil,
        cameraMake: String? = nil,
        cameraModel: String? = nil,
        pixelWidth: Int? = nil,
        pixelHeight: Int? = nil,
        durationSeconds: Double? = nil,
        folderPath: String = "/Photos/Trip",
        isMissing: Bool = false,
        rating: Rating = Rating(),
        isImmichArchived: Bool = false,
        isImmichFavorite: Bool = false
    ) -> SelectionSummary.Item {
        let assetID = AssetID(fileID, copy: copyID)
        return SelectionSummary.Item(
            assetID: assetID,
            fileID: fileID,
            isVirtualCopy: copyID != nil,
            kind: kind,
            size: size,
            captureDate: captureDate,
            cameraMake: cameraMake,
            cameraModel: cameraModel,
            pixelWidth: pixelWidth,
            pixelHeight: pixelHeight,
            durationSeconds: durationSeconds,
            folderPath: folderPath,
            isMissing: isMissing,
            rating: rating,
            isImmichArchived: isImmichArchived,
            isImmichFavorite: isImmichFavorite
        )
    }

    @Test("Homogeneous selection collapses shared values and ranges to singletons")
    func homogeneousSelection() {
        let f1 = FileID()
        let f2 = FileID()
        let t1 = Date(timeIntervalSince1970: 1_750_000_000)
        let t2 = Date(timeIntervalSince1970: 1_750_000_120)

        let items = [
            makeItem(
                fileID: f1, kind: .raw, size: 30_000_000, captureDate: t1,
                cameraMake: "Sony", cameraModel: "ILCE-7M4",
                pixelWidth: 7008, pixelHeight: 4672,
                rating: Rating(stars: 4, label: ColorLabel.orange.xmpName)
            ),
            makeItem(
                fileID: f2, kind: .raw, size: 32_000_000, captureDate: t2,
                cameraMake: "Sony", cameraModel: "ILCE-7M4",
                pixelWidth: 7008, pixelHeight: 4672,
                rating: Rating(stars: 4, label: ColorLabel.orange.xmpName)
            ),
        ]

        var m1 = FileMetadata()
        m1.lensModel = "FE 35mm F1.4 GM"
        m1.iso = 200
        m1.exposureTimeSeconds = 1.0 / 500.0
        m1.fNumber = 1.4
        m1.focalLengthMM = 35
        m1.bitsPerComponent = 14

        var m2 = m1
        m2.iso = 200

        let summary = SelectionSummary.build(from: items, metadata: [f1: m1, f2: m2])
        #expect(summary.count == 2)
        #expect(summary.distinctFileCount == 2)
        #expect(summary.totalSize == 62_000_000)
        #expect(summary.rawCount == 2)
        #expect(summary.photoCount == 0)
        #expect(summary.captureDateRange == .init(lower: t1, upper: t2))
        #expect(summary.cameraMakes == .single("Sony"))
        #expect(summary.cameraModels == .single("ILCE-7M4"))
        #expect(summary.lenses == .single("FE 35mm F1.4 GM"))
        #expect(summary.isoRange == .init(lower: 200, upper: 200))
        #expect(summary.isoRange?.isSingle == true)
        #expect(summary.apertureRange?.isSingle == true)
        #expect(summary.focalLengthRange == .init(lower: 35, upper: 35))
        #expect(summary.dimensions == .single(.init(width: 7008, height: 4672)))
        #expect(summary.bitDepthRange == .init(lower: 14, upper: 14))
        #expect(summary.folders == .single("/Photos/Trip"))
        #expect(summary.ratings.uniformStars == 4)
        #expect(summary.ratings.colorLabelState == .all(.orange))
    }

    @Test("Mixed selection computes spans, most-common ordering, and mixed color labels")
    func mixedSelection() {
        let f1 = FileID()
        let f2 = FileID()
        let f3 = FileID()
        let d1 = Date(timeIntervalSince1970: 1_750_000_000)
        let d2 = Date(timeIntervalSince1970: 1_750_200_000)

        let items = [
            makeItem(
                fileID: f1, kind: .raw, size: 40_000_000, captureDate: d2,
                cameraMake: "Sony", cameraModel: "ILCE-7M4",
                pixelWidth: 7008, pixelHeight: 4672,
                folderPath: "/Photos/Day2",
                rating: Rating(stars: 5, label: ColorLabel.green.xmpName)
            ),
            makeItem(
                fileID: f2, kind: .photo, size: 8_000_000, captureDate: d1,
                cameraMake: "Leica", cameraModel: "Q3",
                pixelWidth: 9520, pixelHeight: 6336,
                folderPath: "/Photos/Day1",
                rating: Rating(stars: 3)
            ),
            makeItem(
                fileID: f3, kind: .raw, size: 42_000_000, captureDate: d2,
                cameraMake: "Sony", cameraModel: "ILCE-7M4",
                pixelWidth: 7008, pixelHeight: 4672,
                folderPath: "/Photos/Day2",
                isMissing: true,
                rating: Rating(stars: nil, isRejected: true, label: ColorLabel.red.xmpName)
            ),
        ]

        var m1 = FileMetadata()
        m1.iso = 100
        m1.exposureTimeSeconds = 1.0 / 1000.0
        m1.fNumber = 1.4
        m1.focalLengthMM = 35
        m1.lensModel = "35mm"

        var m2 = FileMetadata()
        m2.iso = 800
        m2.exposureTimeSeconds = 1.0 / 60.0
        m2.fNumber = 5.6
        m2.focalLengthMM = 28
        m2.lensModel = "28mm"

        let summary = SelectionSummary.build(from: items, metadata: [f1: m1, f2: m2])
        #expect(summary.count == 3)
        #expect(summary.rawCount == 2)
        #expect(summary.photoCount == 1)
        #expect(summary.missingCount == 1)
        #expect(summary.captureDateRange == .init(lower: d1, upper: d2))
        // Sony appears twice, Leica once -> Sony comes first.
        #expect(summary.cameraMakes == .multiple(["Sony", "Leica"]))
        #expect(summary.cameraModels == .multiple(["ILCE-7M4", "Q3"]))
        #expect(summary.lenses == .multiple(["35mm", "28mm"]))
        #expect(summary.isoRange == .init(lower: 100, upper: 800))
        #expect(summary.apertureRange == .init(lower: 1.4, upper: 5.6))
        #expect(summary.focalLengthRange == .init(lower: 28, upper: 35))
        #expect(summary.folders == .multiple(["/Photos/Day2", "/Photos/Day1"]))
        #expect(summary.ratings.ratedCount == 2)
        #expect(summary.ratings.rejectedCount == 1)
        #expect(summary.ratings.unratedCount == 0)
        #expect(summary.ratings.starRange == .init(lower: 3, upper: 5))
        #expect(summary.ratings.uniformStars == nil)
        #expect(summary.ratings.colorLabelState == .mixed([.green, .red]))
    }

    @Test("Virtual copies deduplicate file size and video duration")
    func virtualCopiesDeduplicateFileBytesAndDuration() {
        let sharedVideo = FileID()
        let otherVideo = FileID()
        let items = [
            makeItem(fileID: sharedVideo, kind: .video, size: 500_000_000, durationSeconds: 45),
            makeItem(fileID: sharedVideo, copyID: VirtualCopyID(), kind: .video, size: 500_000_000, durationSeconds: 45),
            makeItem(fileID: otherVideo, kind: .video, size: 250_000_000, durationSeconds: 30),
        ]

        var m1 = FileMetadata()
        m1.frameRate = 24
        m1.codecFourCC = "hvc1"

        var m2 = FileMetadata()
        m2.frameRate = 60
        m2.codecFourCC = "hvc1"

        let summary = SelectionSummary.build(from: items, metadata: [sharedVideo: m1, otherVideo: m2])
        #expect(summary.count == 3)
        #expect(summary.distinctFileCount == 2)
        #expect(summary.virtualCopyCount == 1)
        #expect(summary.totalSize == 750_000_000)
        #expect(summary.totalVideoDuration == 75)
        #expect(summary.frameRateRange == .init(lower: 24, upper: 60))
        #expect(summary.codecs == .single("hvc1"))
    }

    @Test("Rating overrides supersede stored ratings for live feedback")
    func ratingOverridesTakePrecedence() {
        let f1 = FileID()
        let f2 = FileID()
        let i1 = makeItem(fileID: f1, rating: Rating(stars: 1, label: ColorLabel.red.xmpName))
        let i2 = makeItem(fileID: f2, rating: Rating(stars: 2))

        let overrides: [AssetID: Rating] = [
            i1.assetID: Rating(stars: 5, label: ColorLabel.blue.xmpName),
            i2.assetID: Rating(stars: 5, label: ColorLabel.blue.xmpName),
        ]

        let summary = SelectionSummary.build(from: [i1, i2], ratingOverrides: overrides)
        #expect(summary.ratings.uniformStars == 5)
        #expect(summary.ratings.colorLabelState == .all(.blue))
    }

    @Test("Same-day capture check respects calendar day boundary")
    func sameDayCaptureCheck() throws {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = try #require(TimeZone(secondsFromGMT: 0))
        let morning = try #require(calendar.date(from: DateComponents(year: 2026, month: 5, day: 12, hour: 9, minute: 0)))
        let evening = try #require(calendar.date(from: DateComponents(year: 2026, month: 5, day: 12, hour: 21, minute: 30)))
        let nextDay = try #require(calendar.date(from: DateComponents(year: 2026, month: 5, day: 13, hour: 8, minute: 0)))

        let sameDay = SelectionSummary.build(from: [
            makeItem(captureDate: morning),
            makeItem(captureDate: evening),
        ])
        #expect(sameDay.isSameCaptureDay(in: calendar))

        let multiDay = SelectionSummary.build(from: [
            makeItem(captureDate: morning),
            makeItem(captureDate: nextDay),
        ])
        #expect(!multiDay.isSameCaptureDay(in: calendar))
    }
}
